// The packed SDK as a game gets it: the game in `game/`, built for
// production with Vite, played by clicking its buttons.
import { execFileSync, spawn } from 'node:child_process';
import { once } from 'node:events';
import fs from 'node:fs';
import http from 'node:http';
import path from 'node:path';
import { expect } from '@playwright/test';
import { freePort, seats, sleep, test as base, until } from '../tests/support.mjs';

const { TN_GAME, TN_TGZ, TN_KOTLIN_APP, TN_RELAY } = process.env;
const web = path.resolve(import.meta.dirname, '..');
const APP = 'example.counter.1';
const TYPES = { '.html': 'text/html', '.js': 'text/javascript', '.wasm': 'application/wasm' };
const asText = (hex) => Buffer.from(hex, 'hex').toString('base64url');

const test = base.extend({
  /**
   * The built game in a folder of a site, as on GitHub Pages, under the
   * content security policy of the Integration Guide, §17.3.
   */
  site: async ({}, use) => {
    const served = [];
    const relay = `${TN_RELAY} ${TN_RELAY.replace(/^http/, 'ws')}`;
    const policy = `default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; connect-src 'self' ${relay}; img-src data:`;
    const srv = http.createServer((q, r) => {
      const p = path.normalize(new URL(q.url, 'http://x').pathname);
      served.push(p);
      const f = p.startsWith('/games/counter/') && path.join(TN_GAME, 'dist', p.slice(15) || 'index.html');
      if (!f || !fs.existsSync(f)) { r.statusCode = 404; r.end(); return; }
      r.setHeader('content-type', TYPES[path.extname(f)]);
      r.setHeader('content-security-policy', policy);
      r.end(fs.readFileSync(f));
    }).listen(0, '127.0.0.1');
    await once(srv, 'listening');
    await use({ url: `http://127.0.0.1:${srv.address().port}/games/counter/`, served });
    srv.closeAllConnections();
    srv.close();
  },
  /** App players on the published Kotlin SDK. */
  app: async ({}, use) => {
    const all = [];
    await use((...args) => {
      const lines = [];
      // A group of its own: the start script and its JVM stop together.
      const p = spawn(TN_KOTLIN_APP, args.map(String), { stdio: ['ignore', 'pipe', 'inherit'], detached: true });
      p.stdout.on('data', (d) => lines.push(...String(d).split('\n')));
      const kill = () => { try { process.kill(-p.pid, 'SIGKILL'); } catch { /* It has stopped. */ } };
      all.push(kill);
      return {
        kill,
        line: (re, ms) => until(() => `${re} from an app player; last: ${lines.slice(-4).join(' | ').slice(0, 300)}`,
          () => lines.map((l) => l.match(re)).find(Boolean), ms),
      };
    });
    all.forEach((kill) => kill());
  },
});

const status = (page, text, timeout = 30_000) => expect(page.locator('#status')).toHaveText(text, { timeout });
const count = async (page) => Number(await page.locator('#count').textContent());

/** A person: clicks whenever it is their turn, until the game is over. */
async function clickThrough(page, ms = 90_000) {
  const end = Date.now() + ms;
  let clicks = 0;
  for (;;) {
    // Looks and clicks in one step: the turn may pass between two.
    const [text, clicked] = await page.evaluate(() => {
      const move = document.getElementById('move'), can = !move.disabled;
      if (can) move.click();
      return [document.getElementById('status').textContent, can];
    });
    if (['The game is over.', 'The connection was lost.', 'You were removed from the game.'].includes(text)) return { text, clicks };
    if (clicked) clicks++;
    if (Date.now() > end) throw new Error(`the game did not end: "${text}" at ${await count(page)}`);
    await sleep(20);
  }
}

const HOST = { app: APP, 'invite-only': true };

for (const players of [2, 4, 8]) {
  test(`the built game plays to the end with ${players} players`, async ({ game, site, page }) => {
    const moves = players * 4, printed = [];
    page.on('console', (m) => printed.push(m.text()));
    const { host, invite } = await game.host({ ...HOST, players, moves });
    for (let i = 2; i < players; i++) game.join(invite, { app: APP, moves });
    await page.goto(`${site.url}#${asText(invite)}`);
    expect(await clickThrough(page)).toEqual({ text: 'The game is over.', clicks: 4 });
    expect(await count(page)).toBe(moves);
    await host.line(new RegExp(`^DONE counter=${moves} `));
    const { version } = JSON.parse(fs.readFileSync(path.join(web, 'js/package.json'), 'utf8'));
    expect(printed).toContain(`TurnNet ${version.replace('-SNAPSHOT', '')}`);
    expect(printed.filter((t) => /content.security.policy/i.test(t)), 'nothing blocked').toEqual([]);
    // Everything came from the game's own folder, the WebAssembly file once.
    expect(site.served.every((p) => p.startsWith('/games/counter/'))).toBe(true);
    expect(site.served.filter((p) => p.endsWith('.wasm'))).toHaveLength(1);
  });
}

test('a reload keeps the seat', async ({ game, site, page }) => {
  const { host, invite } = await game.host({ ...HOST, moves: 12, 'move-delay': 300 });
  await page.goto(`${site.url}#${asText(invite)}`);
  await status(page, 'Your turn');
  await page.locator('#move').click();
  await expect.poll(() => count(page)).toBeGreaterThan(1);
  await page.reload();
  expect((await clickThrough(page)).text).toBe('The game is over.');
  await host.line(/^DONE counter=12 /);
  expect(await seats(page)).toEqual([]);
});

test('a link to another game gives up the old seat', async ({ game, site, page }) => {
  const a = await game.host({ ...HOST, moves: 1000 });
  const b = await game.host({ ...HOST, moves: 6 });
  await page.goto(`${site.url}#${asText(a.invite)}`);
  await status(page, 'Your turn');
  expect(await seats(page)).toHaveLength(1);
  const reloaded = page.waitForEvent('load');
  await page.goto(`${site.url}#${asText(b.invite)}`); // Same page, another `#`.
  await reloaded;
  expect((await clickThrough(page)).text).toBe('The game is over.');
  await b.host.line(/^DONE counter=6 /);
});

test('links that no longer work say so', async ({ game, site, page }) => {
  await page.goto(`${site.url}#${asText('00')}`);
  await status(page, 'This link is not complete.');
  await page.goto('about:blank');
  await page.goto(site.url);
  await status(page, 'This link is not complete.');
  for (const opts of [{ 'invite-revoked': true }, { 'invite-ttl': 1 }]) {
    const { invite } = await game.host({ ...HOST, ...opts });
    await page.goto('about:blank');
    await page.goto(`${site.url}#${asText(invite)}`);
    await status(page, 'This link no longer works. Ask for a new one.');
  }
  const other = await game.host({ app: 'another.game', 'invite-only': true });
  await page.goto('about:blank');
  await page.goto(`${site.url}#${asText(other.invite)}`);
  await status(page, /different versions/);
});

test('a full game, and leaving', async ({ game, site, page, context }) => {
  const { host, invite } = await game.host({ ...HOST, players: 2, moves: 1000 });
  await page.goto(`${site.url}#${asText(invite)}`);
  await status(page, 'Your turn');
  const late = await context.newPage();
  await late.goto(`${site.url}#${asText(invite)}`);
  await status(late, 'This game takes no more players.');
  await page.bringToFront();
  await page.locator('#leave').click();
  await status(page, 'You left the game.');
  await host.line(/^EV PeerLeft .*reason: Voluntary/);
});

test('the development server of Vite plays too', async ({ game, page }) => {
  const port = await freePort();
  const vite = spawn(process.execPath, ['node_modules/vite/bin/vite.js', '--host', '127.0.0.1', '--port', String(port), '--strictPort'], { cwd: TN_GAME, stdio: 'ignore' });
  try {
    const url = `http://127.0.0.1:${port}/`;
    await until('the development server', () => fetch(url).then((r) => r.ok, () => false));
    const { host, invite } = await game.host({ ...HOST, moves: 6 });
    await page.goto(`${url}#${asText(invite)}`);
    expect((await clickThrough(page)).text).toBe('The game is over.');
    await host.line(/^DONE counter=6 /);
  } finally {
    vite.kill();
  }
});

for (const players of [2, 4, 8]) {
  test(`a Kotlin app hosts for ${players - 1} browser players`, async ({ app, site, context }) => {
    test.skip(!TN_KOTLIN_APP, 'needs TN_KOTLIN=1');
    test.setTimeout(120_000);
    const moves = players * 3, versions = [];
    const host = app('host', TN_RELAY, players, moves, site.url);
    const [, link] = await host.line(/^LINK (.+)/, 40_000);
    const pages = [];
    for (let i = 1; i < players; i++) {
      const p = await (await context.browser().newContext()).newPage();
      p.on('console', (m) => versions.push(m.text()));
      await p.goto(link);
      pages.push(p);
    }
    for (const r of await Promise.all(pages.map((p) => clickThrough(p)))) expect(r).toEqual({ text: 'The game is over.', clicks: 3 });
    await host.line(new RegExp(`^ENDED ENDED at ${moves}$`));
    const [, version] = await host.line(/^VERSION (.+)/);
    expect(versions).toEqual(Array(players - 1).fill(`TurnNet ${version}`));
    for (const p of pages) await p.context().close();
  });
}

test('the Kotlin host is closed mid-game; another app player takes over', async ({ app, site, context }) => {
  test.skip(!TN_KOTLIN_APP, 'needs TN_KOTLIN=1');
  test.setTimeout(180_000);
  const moves = 40;
  const host = app('host', TN_RELAY, 4, moves, site.url);
  const [, link] = await host.line(/^LINK (.+)/, 40_000);
  const spare = app('join', TN_RELAY, 4, moves, link);
  const pages = [];
  for (let i = 0; i < 2; i++) {
    const p = await (await context.browser().newContext()).newPage();
    await p.goto(link);
    pages.push(p);
  }
  const games = Promise.all(pages.map((p) => clickThrough(p, 100_000)));
  await expect.poll(() => count(pages[0]), { timeout: 60_000, intervals: [20] }).toBeGreaterThan(5);
  host.kill();
  expect(await count(pages[0]), 'the host was closed before the end').toBeLessThan(moves);
  await spare.line(/^HOST true$/, 60_000);
  for (const r of await games) expect(r.text).toBe('The game is over.');
  for (const p of pages) { expect(await count(p)).toBe(moves); await p.context().close(); }
});

test('the package holds the built SDK and nothing of this machine', () => {
  const files = execFileSync('tar', ['tzf', TN_TGZ], { encoding: 'utf8' }).trim().split('\n').sort();
  const sources = fs.readdirSync(path.join(web, 'js/src')).filter((f) => f.endsWith('.ts')).map((f) => f.slice(0, -3));
  expect(files).toEqual([
    'package/LICENSE-APACHE', 'package/LICENSE-MIT', 'package/README.md', 'package/package.json',
    'package/dist/wasm/turnnet_web.js', 'package/dist/wasm/turnnet_web_bg.wasm',
    ...sources.flatMap((s) => [`package/dist/${s}.js`, `package/dist/${s}.d.ts`]),
  ].sort());
  const all = execFileSync('tar', ['xzOf', TN_TGZ], { maxBuffer: 1 << 26 }).toString('latin1');
  expect(all).not.toMatch(/\/home\/|\/Users\/|\/runner\//);
});

test('the build stops when wasm-bindgen and its tool differ', async ({}, info) => {
  const dir = info.outputPath('bin');
  fs.mkdirSync(dir, { recursive: true });
  fs.writeFileSync(path.join(dir, 'wasm-bindgen'), '#!/bin/sh\necho wasm-bindgen 0.0.1\n', { mode: 0o755 });
  const p = spawn('sh', [path.join(web, 'build.sh')], { env: { ...process.env, PATH: `${dir}:${process.env.PATH}` }, stdio: ['ignore', 'ignore', 'pipe'] });
  let err = '';
  p.stderr.on('data', (d) => (err += d));
  const [code] = await once(p, 'exit');
  expect(code).toBe(1);
  expect(err).toContain('wasm-bindgen 0.0.1 is installed, Cargo.lock needs');
});
