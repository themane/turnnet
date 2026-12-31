// A page keeps its player's seat (web plan M36): reloads, a second tab, seats
// that cannot be used or saved.
import fs from 'node:fs';
import { expect, sleep, test, handOf, seats } from './support.mjs';

const KEY = 'turnnet.seat.' + Buffer.from('turnnet.peer.counter').toString('hex');

async function sameEnd(tab, host, moves, ms) {
  const d = await tab.done(ms);
  expect(d.error).toBeUndefined();
  expect(d.ended).toBe('Ended');
  const [, hash] = await host.line(new RegExp(`^DONE counter=${moves} .*hash=([0-9a-f]+)`));
  expect(d.hash).toBe(hash);
  return d;
}

for (const players of [2, 4, 8]) {
  test(`reload in a game of ${players}: same player, same hand`, async ({ game, page }) => {
    const moves = players * 6, o = { moves, cards: true, 'move-delay': 60 };
    const { host, invite } = await game.host({ players, ...o });
    const tab = game.tab(invite, { moves, cards: 1 });
    await page.goto(tab.url);
    const { me } = await tab.saw((m) => m.what === 'joined');
    for (let i = 2; i < players; i++) game.join(invite, o);
    for (const n of [2, 4]) {
      await tab.saw((m) => m.what === 'state' && m.counter >= n * players);
      const t = Date.now();
      await page.reload();
      expect((await tab.saw((m) => m.what === 'restored' && m.t >= t)).me).toBe(me);
    }
    const d = await sameEnd(tab, host, moves);
    // Second to join, so every move that is 1 more than a whole round.
    expect(handOf(d)).toEqual(Array.from({ length: 6 }, (_, i) => i * players + 1));
    expect(await seats(page), 'the seat goes when the game ends').toEqual([]);
  });
}

test('20 reloads at random moments lose and repeat nothing', async ({ game, page }) => {
  test.setTimeout(120_000);
  const moves = 150, o = { moves, cards: true, 'move-delay': 40 };
  const { host, invite } = await game.host({ players: 3, ...o });
  const tab = game.tab(invite, { moves, cards: 1 });
  await page.goto(tab.url);
  const { me } = await tab.saw((m) => m.what === 'joined');
  game.join(invite, o);
  await tab.saw((m) => m.what === 'moved');
  const waits = [];
  for (let i = 0; i < 20; i++) {
    waits.push(Math.round(Math.random() * 150));
    await sleep(waits.at(-1));
    const t = Date.now();
    await page.reload();
    const back = await tab.saw((m) => ['restored', 'joined', 'done'].includes(m.what) && m.t >= t);
    expect(back, `reload ${i + 1}, waits ${waits}`).toMatchObject({ what: 'restored', me });
  }
  const at = Math.max(...tab.log.filter((m) => m.what === 'state').map((m) => m.counter));
  expect(at, 'the game was still on').toBeLessThan(moves);
  const d = await sameEnd(tab, host, moves);
  expect(handOf(d), `waits ${waits}`).toEqual(Array.from({ length: 50 }, (_, i) => i * 3 + 1));
});

test('reload with a 1 MiB state', async ({ game, page }) => {
  const { host, invite } = await game.host({ pad: 1 << 20, moves: 12, 'move-delay': 300 });
  const tab = game.tab(invite, { moves: 12 });
  await page.goto(tab.url);
  await tab.saw((m) => m.what === 'state' && m.counter >= 4);
  await page.reload();
  await tab.saw((m) => m.what === 'restored');
  expect((await sameEnd(tab, host, 12)).intact).toBe(true);
});

test('a duplicated tab is refused; the first plays on; later the second may take over', async ({ game, page }) => {
  const o = { moves: 60, 'move-delay': 150 };
  const { host, invite } = await game.host({ players: 2, ...o, 'remove-after': 60 });
  const tab = game.tab(invite, { moves: 60 });
  await page.goto(tab.url);
  const { me } = await tab.saw((m) => m.what === 'joined');
  await tab.saw((m) => m.what === 'moved' && m.n === 2);
  // Opened by the page, a tab starts with a copy of its session storage, as
  // a duplicated tab does.
  const copy = game.tab(invite, { moves: 60 });
  const [second] = await Promise.all([page.waitForEvent('popup'), page.evaluate((u) => void window.open(u), copy.url)]);
  expect((await copy.done()).error).toMatch(/^SeatInUse: /);
  expect(await seats(second), 'the copy is left alone').toEqual([KEY]);
  // window.open hid the first tab.
  await page.bringToFront();
  const t = Date.now();
  await tab.saw((m) => m.what === 'moved' && m.t > t);
  await page.close();
  copy.log.length = 0;
  await second.reload();
  expect((await copy.saw((m) => m.what === 'restored')).me).toBe(me);
  await sameEnd(copy, host, 60);
});

/** Opens `tab` with `seat` (bytes) as if this tab had saved it. */
async function openWith(page, game, tab, seat) {
  await page.goto(game.server.url + 'blank.html');
  await page.evaluate(([k, v]) => sessionStorage.setItem(k, v), [KEY, `${'0'.repeat(32)}.${'1'.repeat(32)}.${seat.toString('latin1')}`]);
  await page.goto(tab.url);
}

test('a damaged seat, and a host\'s, are refused and forgotten', async ({ game, page }, info) => {
  const file = (n) => info.outputPath(n);
  const o = { moves: 1000, 'move-delay': 200, 'remove-after': 3600 };
  const { invite } = await game.host({ players: 3, ...o, blob: file('host') });
  const member = game.join(invite, { ...o, blob: file('member') });
  await member.line(/^JOINED/);
  const third = game.join(invite, { ...o });
  await third.line(/^READY/);
  await sleep(1500);
  member.kill();
  const good = fs.readFileSync(file('member'));
  const flipped = Buffer.from(good);
  flipped[good.length >> 1] ^= 0xff;
  for (const [what, seat] of [['half', good.subarray(0, good.length / 2)], ['a flipped byte', flipped], ['a host\'s', fs.readFileSync(file('host'))]]) {
    const tab = game.tab(invite);
    await openWith(page, game, tab, seat);
    expect((await tab.done()).error, what).toMatch(/^RestoreFailed: /);
    expect(await seats(page), what).toEqual([]);
  }
  await page.evaluate((k) => sessionStorage.setItem(k, 'not a seat'), KEY);
  const tab = game.tab(invite);
  await page.goto(tab.url);
  expect((await tab.done()).error).toMatch(/^RestoreFailed: .*damaged/);
  // The same road with a good seat leads into the game.
  const fine = game.tab(invite);
  await openWith(page, game, fine, good);
  await fine.saw((m) => m.what === 'restored');
  await fine.saw((m) => m.what === 'moved');
});

for (const [what, problem, opts, spoil] of [
  ['a state too large for the storage', 'TooLarge', { pad: 8 << 20, max: { maxState: 16 << 20 } }, () => {}],
  ['blocked storage', 'NoStorage', {}, () => Object.defineProperty(window, 'sessionStorage', { get() { throw new DOMException('no', 'SecurityError'); } })],
  ['no browser locks', 'NoLock', {}, () => Object.defineProperty(navigator, 'locks', { value: undefined })],
]) {
  test(`${what}: reported once, and the game goes on`, async ({ game, page }) => {
    const { max, ...pad } = opts;
    const { host, invite } = await game.host({ moves: 8, ...pad });
    const tab = game.tab(invite, { moves: 8, ...max });
    await page.addInitScript(spoil);
    await page.goto(tab.url);
    await sameEnd(tab, host, 8);
    expect(tab.log.filter((m) => m.text?.includes('SeatNotSaved')).map((m) => JSON.parse(m.text).problem)).toEqual([problem]);
  });
}

test('leaving forgets the seat; a reload then joins as someone new', async ({ game, page }) => {
  // Slow enough that the game still runs when the page is back.
  const o = { moves: 1000, 'move-delay': 100 };
  const { invite } = await game.host({ players: 3, ...o });
  game.join(invite, o);
  const tab = game.tab(invite, { moves: 1000, leaveAt: 6 });
  await page.goto(tab.url);
  const first = await tab.saw((m) => m.what === 'joined');
  expect((await tab.done()).ended).toBe('Left');
  expect(await seats(page)).toEqual([]);
  const t = Date.now();
  await page.reload();
  const back = await tab.saw((m) => m.what === 'joined' && m.t >= t);
  expect(back.me).not.toBe(first.me);
});

test('a player removed while away is told so', async ({ game, page }) => {
  const o = { moves: 1000, 'move-delay': 100, 'remove-after': 3 };
  const { host, invite } = await game.host({ players: 3, ...o });
  game.join(invite, o);
  const tab = game.tab(invite, { moves: 1000 });
  await page.goto(tab.url);
  await tab.saw((m) => m.what === 'moved');
  await page.goto('about:blank');
  await host.line(/^REMOVED_PEER/);
  const t = Date.now();
  await page.goto(tab.url);
  await tab.saw((m) => m.what === 'restored' && m.t >= t);
  expect((await tab.done()).ended).toBe('Removed');
  expect(await seats(page)).toEqual([]);
});

test('restore: no seat, forgetSeat, and after shutdown', async ({ game, page }) => {
  await page.goto(game.server.url + 'blank.html');
  const r = await page.evaluate(async ([relay, key]) => {
    const { TurnNet } = await import('/sdk/index.js');
    const appId = new TextEncoder().encode('turnnet.peer.counter');
    const t = await TurnNet.start({ relays: [relay] });
    const none = await t.restore({ appId });
    sessionStorage.setItem(key, 'x');
    TurnNet.forgetSeat(new Uint8Array([1]));
    const other = sessionStorage.length;
    TurnNet.forgetSeat(appId);
    await t.shutdown();
    return { none, other, left: sessionStorage.length, down: await t.restore({ appId }).catch((e) => e.code) };
  }, [game.relay, KEY]);
  expect(r).toEqual({ none: null, other: 1, left: 0, down: 'ShutDown' });
});
