// A player of turnnet-peer's counter game: members move in join order, one
// move each, until the counter reaches `moves`. A hidden page does not move,
// as a person would not.
import init, { Runtime } from './pkg/turnnet_web.js';

const APP = new TextEncoder().encode('turnnet.peer.counter');
const unhex = (s) => Uint8Array.from(s.match(/../g) ?? [], (x) => parseInt(x, 16));

/** The counter in a game state: its first 8 bytes ("init" is zero). */
function counterOf(state) {
  if (!state || state.length < 8) return 0;
  return Number(new DataView(state.buffer, state.byteOffset).getBigUint64(0));
}

export async function play(cfg, report) {
  await init();
  const runtime = await Runtime.start(cfg.relays);
  const t0 = performance.now();
  const session = await runtime.joinInvite(APP, unhex(cfg.invite));
  let snap, paths, ready = false, waiting = false, left = false, ended, error, moves = 0;

  const act = () => {
    const now = JSON.parse(session.snapshot());
    if (now.hash) snap = now;
    if (!snap || ended) return;
    ready ||= snap.peers.length === snap.maxPlayers && snap.peers.every((p) => p.me || p.connected);
    if (ready) paths ??= now.paths;
    if (!ready || waiting || left || document.hidden) return;
    const counter = counterOf(session.headState());
    if (counter >= cfg.leaveAt) { left = true; session.leave(); return; }
    if (counter < cfg.moves && snap.peers[counter % snap.peers.length]?.me) {
      waiting = true;
      session.submitAction(new Uint8Array([1]));
    }
  };
  document.addEventListener('visibilitychange', act);

  (async () => {
    for (let d; (d = await session.nextDiagnostic()) !== undefined;) report({ what: 'diagnostic', text: d.slice(0, 300) });
  })();
  for (let e; (e = await session.nextEvent()) !== undefined;) {
    if (e.startsWith('SessionJoined')) report({ what: 'joined', ms: Math.round(performance.now() - t0) });
    else if (e.startsWith('JoinRejected')) { error = e; break; }
    else if (e.startsWith('ActionCommitted')) { waiting = false; report({ what: 'moved', n: ++moves }); }
    else if (e.startsWith('ActionRejected')) {
      if (!/StaleContext|NotAuthority|SessionPaused/.test(e)) { error = e; break; }
      waiting = false;
    } else {
      if (e.startsWith('SessionEnded')) ended = e;
      if (!e.startsWith('StateCommitted')) report({ what: 'event', text: e.slice(0, 300) });
    }
    act();
  }
  const state = session.headState();
  const counter = counterOf(state);
  const result = {
    what: 'done', error, ended, moves, counter, hash: snap?.hash, paths, host: snap?.peers.find((p) => p.host)?.me,
    ms: Math.round(performance.now() - t0), relayReady: runtime.relayReady(), bytes: state?.length ?? 0,
    // A padded state repeats one byte after its first 24.
    intact: !state || state.subarray(24).every((x) => x === counter % 251),
  };
  await runtime.shutdown();
  report(result);
}
