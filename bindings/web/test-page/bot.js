// A player of turnnet-peer's games, on the TypeScript SDK: members move in
// join order, one move each, until `moves` are made. A hidden page does not
// move, as a person would not.
import { TurnNet, inviteFromText, inviteToText } from './sdk/index.js';

export const APP = new TextEncoder().encode('turnnet.peer.counter');
/** The hidden-card game of `turnnet-peer --cards true`. */
export const CARDS = { id: 0x48444e31, kind: 'PublicPrivate' };
export const unhex = (s) => Uint8Array.from(s.match(/../g) ?? [], (x) => parseInt(x, 16));

/** The moves so far: the first 8 bytes of either game's public state. */
export function counterOf(snapshot) {
  const s = snapshot?.gameState?.publicState;
  if (!s || s.length < 8) return 0;
  return Number(new DataView(s.buffer, s.byteOffset).getBigUint64(0));
}

export const cardsIn = (bytes) => new TextDecoder('latin1').decode(bytes ?? new Uint8Array()).match(/CARD-[0-9a-f]{8}-\d+/g) ?? [];

export async function play(cfg, report) {
  const turnnet = await TurnNet.start({ relays: cfg.relays, maxStateBytes: cfg.maxStateBytes });
  const t0 = performance.now();
  const game = { appId: APP, policy: cfg.cards ? CARDS : undefined };
  // turnnet-peer prints invites as hex; a real link carries this text.
  const invite = () => inviteFromText(cfg.invite && inviteToText(unhex(cfg.invite)));
  // A reloaded page is still in its game.
  let session = await turnnet.restore(game);
  let restored = !!session;
  if (session) report({ what: 'restored', me: session.snapshot.myPeerId, counter: counterOf(session.snapshot), ms: Math.round(performance.now() - t0) });
  else session = await turnnet.joinInvite({ ...game, invite: invite() });
  for (;;) {
    const r = await playOne(session, cfg, report, { relayReady: () => turnnet.relayReady, t0, restored });
    // Out of reach for too long: the seat is still there, so try again.
    if (cfg.again && ['ReconnectFailed', 'NoSurvivors', 'NoEligibleHost'].includes(r.ended)) {
      report({ what: 'again', after: r.ended });
      session = await turnnet.restore(game);
      restored = true;
      if (session) continue;
    }
    await turnnet.shutdown();
    return report(r);
  }
}

async function playOne(session, cfg, report, { relayReady, t0, restored }) {
  let info, isHost, paths, ready = false, waiting = false, left = false, ended, error, moves = 0;

  const act = () => {
    const now = session.snapshot;
    if (!now.info || ended) return;
    info = now.info;
    const players = now.peers.filter((p) => p.status === 'Active');
    isHost = players.find((p) => p.isHost)?.isMe;
    // Past the start already, when this page came back from its seat.
    ready ||= restored && counterOf(now) > 0 && info.commitIndex > info.maxPlayers;
    const all = players.length === info.maxPlayers && players.every((p) => p.isMe || p.connectivity === 'Connected');
    ready ||= all;
    if (all) paths ??= now.paths.map((p) => p.path);
    if (!ready || waiting || left || document.hidden) return;
    const counter = counterOf(now);
    if (counter >= cfg.leaveAt) { left = true; session.leave(); return; }
    if (counter < cfg.moves && players[counter % players.length]?.isMe) {
      waiting = true;
      const card = `CARD-${now.myPeerId.slice(0, 8)}-${counter}`;
      session.submitAction(cfg.cards ? new TextEncoder().encode(card) : new Uint8Array([1]));
    }
  };
  document.addEventListener('visibilitychange', act);

  session.onDiagnostic((d) => report({ what: 'diagnostic', text: JSON.stringify(d).slice(0, 300) }));
  await new Promise((over) => {
    session.stopped.then(over);
    const stop = (e) => { error = `${e.type} ${e.reason}`; over(); };
    session.onEvent((e) => {
      switch (e.type) {
        case 'SessionJoined': report({ what: 'joined', me: e.peerId, ms: Math.round(performance.now() - t0) }); break;
        case 'JoinRejected': stop(e); break;
        case 'ActionCommitted': waiting = false; report({ what: 'moved', n: ++moves }); break;
        case 'ActionRejected':
          if (!['StaleContext', 'NotAuthority', 'SessionPaused'].includes(e.reason)) stop(e);
          waiting = false;
          break;
        case 'StateCommitted': report({ what: 'state', counter: counterOf(session.snapshot) }); break;
        case 'SessionEnded': ended = e.reason; // and report it
        default: report({ what: 'event', text: JSON.stringify(e).slice(0, 300) });
      }
      act();
    });
  });
  const { gameState, myPeerId } = session.snapshot;
  const counter = counterOf(session.snapshot);
  const state = gameState?.publicState;
  return {
    what: 'done', error, ended, moves, counter, hash: info?.commitHash, paths, host: isHost, me: myPeerId,
    ms: Math.round(performance.now() - t0), relayReady: relayReady(), seatSaved: session.seatSaved, bytes: state?.length ?? 0,
    // A padded state repeats one byte after its first 24.
    intact: cfg.cards || !state || state.subarray(24).every((x) => x === counter % 251),
    hand: cardsIn(gameState?.privateState), stateKeys: Object.keys(gameState ?? {}),
    memory: cfg.cards ? await cardsInMemory() : undefined,
  };
}

/** Every card anywhere in the page's WebAssembly memory. */
async function cardsInMemory() {
  // The module is loaded already; this returns the same instance.
  const { memory } = await (await import('./sdk/wasm/turnnet_web.js')).default();
  return [...new Set(cardsIn(new Uint8Array(memory.buffer)))];
}
