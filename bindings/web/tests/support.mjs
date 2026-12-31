// Test plumbing: the page server, relays and desktop players.
import { spawn } from 'node:child_process';
import { EventEmitter, once } from 'node:events';
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { test as base } from '@playwright/test';

const web = path.resolve(import.meta.dirname, '..');
const root = path.resolve(web, '../..');
const PEER = process.env.TN_PEER ?? path.join(root, 'target/release/turnnet-peer');
const RELAY = process.env.TN_RELAY_BIN ?? path.join(root, 'target/iroh-relay/bin/iroh-relay');

export const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/** Waits until `get()` gives something truthy; the error says what was missing. */
export async function until(what, get, ms = 30_000) {
  const end = Date.now() + ms;
  for (;;) {
    const v = await get();
    if (v) return v;
    if (Date.now() > end) throw new Error(`timed out waiting for ${typeof what === 'function' ? what() : what}`);
    await sleep(20);
  }
}

export async function freePort() {
  const s = net.createServer().listen(0, '127.0.0.1');
  await once(s, 'listening');
  const { port } = s.address();
  await new Promise((r) => s.close(r));
  return port;
}

export async function startRelay(port) {
  port ??= await freePort();
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'tn-relay-'));
  const config = path.join(dir, 'relay.toml');
  fs.writeFileSync(config, `enable_relay = true\nhttp_bind_addr = "127.0.0.1:${port}"\nenable_metrics = false\n`);
  const proc = spawn(RELAY, ['--config-path', config], { stdio: ['ignore', 'ignore', 'pipe'] });
  let err = '';
  proc.stderr.on('data', (d) => (err += d));
  const url = `http://127.0.0.1:${port}`;
  await until(() => `the relay: ${err.slice(-500)}`, () => fetch(url).then(() => true, () => false), 10_000);
  return {
    url,
    stop: async () => {
      if (proc.exitCode === null) { proc.kill('SIGKILL'); await once(proc, 'exit'); }
      fs.rmSync(dir, { recursive: true });
    },
  };
}

/** A desktop player (`turnnet-peer`). `lines` is all it printed so far. */
class Peer {
  constructor(args) {
    this.lines = [];
    this.proc = spawn(PEER, args, { env: { ...process.env, TN_PEER_DEBUG: '1' }, stdio: ['ignore', 'pipe', 'inherit'] });
    let rest = '';
    this.proc.stdout.on('data', (d) => {
      const parts = (rest + d).split('\n');
      rest = parts.pop();
      for (const text of parts) this.lines.push({ t: Date.now(), text });
    });
  }

  /** The first line that matches, from now or before. */
  line(re, ms) {
    return until(
      () => `${re} from a desktop player; last: ${this.lines.slice(-5).map((l) => l.text.slice(0, 160)).join(' | ')}`,
      () => this.lines.map((l) => l.text.match(re)).find(Boolean), ms);
  }

  kill() { this.proc.kill('SIGKILL'); }
}

const TYPES = { '.html': 'text/html', '.js': 'text/javascript', '.wasm': 'application/wasm' };

/** Serves the test page, the built SDK (at `/sdk/`) and the hand-test page (at `/hand/`), and collects what tabs report. */
async function startServer() {
  const reports = new Map();
  const srv = http.createServer((q, r) => {
    const u = new URL(q.url, 'http://x');
    if (q.method === 'POST') {
      let body = '';
      q.on('data', (d) => (body += d));
      q.on('end', () => { r.end(); reports.get(u.searchParams.get('id'))?.push({ t: Date.now(), ...JSON.parse(body) }); });
      return;
    }
    const hand = u.pathname.startsWith('/hand/');
    const name = path.normalize(hand ? u.pathname.slice(5) : u.pathname);
    const page = name === '/' ? '/index.html' : name;
    const file = page.startsWith('/sdk/') ? path.join(web, 'js/dist', page.slice(5)) : path.join(web, hand ? 'hand-test' : 'test-page', page);
    if (!fs.existsSync(file)) { r.statusCode = 404; r.end(); return; }
    r.setHeader('content-type', TYPES[path.extname(file)] ?? 'text/plain');
    r.end(fs.readFileSync(file));
  }).listen(0, '127.0.0.1');
  await once(srv, 'listening');
  return { url: `http://127.0.0.1:${srv.address().port}/`, reports, close: () => { srv.closeAllConnections(); srv.close(); } };
}

/** What the test page of one tab reported. */
class Tab {
  constructor(id, url, log) { Object.assign(this, { id, url, log }); }
  saw(f, ms) {
    return until(() => `a report from the tab; last: ${JSON.stringify(this.log.slice(-6))}`, () => this.log.find(f), ms);
  }
  done(ms) { return this.saw((m) => m.what === 'done', ms); }
}

let tabs = 0;

/** `game`: starts desktop players and tabs, and stops them after the test. */
export const test = base.extend({
  game: async ({}, use) => {
    const server = await startServer();
    const peers = [];
    const relay = process.env.TN_RELAY;
    const peer = (role, opts) => {
      const args = Object.entries({ relay, moves: 20, timeout: 120, 'remove-after': 60, ...opts });
      const p = new Peer([role, ...args.flatMap(([k, v]) => [v].flat().flatMap((x) => [`--${k}`, String(x)]))]);
      peers.push(p);
      return p;
    };
    await use({
      server,
      relay,
      /** Hosts a game; returns the player and its invite. */
      host: async (opts) => {
        const p = peer('host', { players: 2, ...opts });
        return { host: p, invite: (await p.line(/^INVITE ([0-9a-f]+)$/))[1] };
      },
      join: (invite, opts) => peer('join', { invite, ...opts }),
      /** The page that joins `invite` and plays; open `tab.url` to start it. */
      tab: (invite, opts = {}) => {
        const id = String(++tabs);
        const log = [];
        server.reports.set(id, log);
        const q = new URLSearchParams(Object.entries({ id, relay, moves: 20, ...opts }).flatMap(([k, v]) => [v].flat().map((x) => [k, String(x)])));
        return new Tab(id, `${server.url}?${q}#${invite}`, log);
      },
    });
    peers.forEach((p) => p.kill());
    server.close();
  },
});

/**
 * Chrome as a player has it. Playwright's own launch turns off everything
 * Chrome does to hidden pages, and that is what the hidden-tab tests need.
 * Pages are slowed after 10 s in the background instead of 5 min.
 */
export async function plainChrome() {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'tn-chrome-'));
  const proc = spawn('google-chrome', [
    '--headless=new', `--user-data-dir=${dir}`, '--remote-debugging-port=0', '--no-first-run', '--disable-gpu',
    ...(process.env.CI ? ['--no-sandbox'] : []),
    '--enable-features=IntensiveWakeUpThrottling:grace_period_seconds/10', 'about:blank',
  ], { stdio: 'ignore' });
  const file = path.join(dir, 'DevToolsActivePort');
  const [port, id] = await until('Chrome', () => {
    const t = fs.existsSync(file) && fs.readFileSync(file, 'utf8').split('\n');
    return t && t[1]?.startsWith('/devtools') && t;
  });
  const ws = new WebSocket(`ws://127.0.0.1:${port}${id}`);
  await new Promise((ok, no) => { ws.onopen = ok; ws.onerror = no; });
  let n = 0;
  const waiting = new Map();
  ws.onmessage = ({ data }) => {
    const m = JSON.parse(data);
    const w = waiting.get(m.id);
    if (w) { waiting.delete(m.id); m.error ? w.no(new Error(m.error.message)) : w.ok(m.result); }
  };
  const send = (method, params = {}, sessionId) => new Promise((ok, no) => {
    waiting.set(++n, { ok, no });
    ws.send(JSON.stringify({ id: n, method, params, sessionId }));
  });
  return {
    open: async (url) => (await send('Target.createTarget', { url })).targetId,
    show: (targetId) => send('Target.activateTarget', { targetId }),
    /** `frozen` stops all of a page's code, as phones do; `active` resumes it. */
    lifecycle: async (targetId, state) => {
      const { sessionId } = await send('Target.attachToTarget', { targetId, flatten: true });
      await send('Page.setWebLifecycleState', { state }, sessionId);
    },
    close: async () => {
      if (proc.exitCode === null) { proc.kill('SIGTERM'); await once(proc, 'exit'); }
      fs.rmSync(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
    },
  };
}

/** The move numbers of the cards a tab holds at the end, in order. */
export const handOf = (d) => d.hand.map((c) => Number(c.split('-')[2])).sort((a, b) => a - b);

/** The seats a tab has saved. */
export const seats = (page) => page.evaluate(() => Object.keys(sessionStorage).filter((k) => k.startsWith('turnnet.seat.')));

export { expect } from '@playwright/test';
