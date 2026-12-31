// Hosts a counter game for hand tests over Iroh's public relays, serves the
// page on this machine, and prints the links to open.
// node hand-test/host.mjs [players, default 2] [more desktop players, default 0]
// node hand-test/host.mjs join <invite> [desktop players, default 1]
//   for a game that the Android app hosts
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import path from 'node:path';

const PORT = 8080, MOVES = 600;
const PAGES = 'https://themane.github.io/turnnet/';
const web = path.resolve(import.meta.dirname, '..');
const PEER = process.env.TN_PEER ?? path.resolve(web, '../../target/release/turnnet-peer');
const args = process.argv.slice(2);
const joining = args[0] === 'join' && args[1];
const [players, desktops] = (joining ? [8, args[2] ?? 1] : [args[0] ?? 2, args[1] ?? 0]).map(Number);
if (!(players >= 2 && players <= 8 && desktops >= 0 && desktops < players) || (joining && !/^[0-9a-f]+$/.test(joining))) {
  console.error('[players, 2 to 8] [desktop players, fewer than that], or: join <invite> [desktop players]');
  process.exit(1);
}

const TYPES = { '.html': 'text/html', '.js': 'text/javascript', '.wasm': 'application/wasm' };
http.createServer((q, r) => {
  const p = path.normalize(new URL(q.url, 'http://x').pathname);
  const file = p.startsWith('/sdk/') ? path.join(web, 'js/dist', p.slice(5)) : path.join(web, 'hand-test', p === '/' ? 'index.html' : p);
  const type = TYPES[path.extname(file)];
  if (!type || !fs.existsSync(file)) { r.statusCode = 404; r.end(); return; }
  r.setHeader('content-type', type);
  r.end(fs.readFileSync(file));
}).listen(PORT, '127.0.0.1');

const relay = process.env.TN_RELAY ?? 'n0';
const common = ['--moves', MOVES, '--move-delay', 1000, '--timeout', 7200, '--remove-after', 600, '--relay', relay].map(String);
const started = [];
let running = 0;
function peer(name, args) {
  const p = spawn(PEER, [...args, ...common], { stdio: ['ignore', 'pipe', 'inherit'] });
  started.push(p);
  running++;
  let rest = '';
  p.stdout.on('data', (d) => {
    const lines = (rest + d).split('\n');
    rest = lines.pop();
    for (const l of lines) {
      const invite = l.match(/^INVITE ([0-9a-f]+)$/)?.[1];
      if (invite) invited(invite);
      else if (!/^(MOVE|STATE|EV)/.test(l)) console.log(`${new Date().toLocaleTimeString('en-GB')} ${name}: ${l}`);
    }
  });
  p.on('exit', () => { console.log(`${name} has stopped`); if (--running === 0) process.exit(); });
}
function invited(invite) {
  const query = relay === 'n0' ? '' : `?relay=${encodeURIComponent(relay)}`;
  console.log(`\nThis computer, or a phone on USB after "adb reverse tcp:${PORT} tcp:${PORT}":\nhttp://localhost:${PORT}/${query}#${invite}`);
  if (relay === 'n0') console.log(`\nAny phone:\n${PAGES}#${invite}`);
  console.log(`\nAndroid app or desktop player, the invite alone:\n${invite}\n`);
  for (let i = 1; i <= desktops; i++) peer(`desktop ${i}`, ['join', '--invite', invite]);
}
process.on('exit', () => started.forEach((p) => p.kill()));
for (const s of ['SIGINT', 'SIGTERM']) process.on(s, () => process.exit());
if (joining) invited(joining);
else peer('host', ['host', '--players', String(players)]);
