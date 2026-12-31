// The page for hand tests on phones (web plan M37): joins the counter game of
// `turnnet-peer` or the Android sample app from a link, `#<invite>`, and logs
// what a tester needs to know. Nothing is sent anywhere but to the game.
// ?relay= (repeatable; Iroh's public relays without it) &moves=
import { TurnNet, decodeInvite, inviteFromText } from './sdk/index.js';

const $ = (id) => document.getElementById(id);
const q = new URLSearchParams(location.search);
const relays = q.has('relay') ? q.getAll('relay') : 'IrohPublic';
const MOVES = Number(q.get('moves') ?? 600);
const game = { appId: new TextEncoder().encode('turnnet.peer.counter') };

// The log survives a reload, as the seat does.
const lines = JSON.parse(sessionStorage.getItem('hand-test.log') ?? '[]');
function log(text) {
  lines.push(`${new Date().toLocaleTimeString('en-GB')} ${text}`);
  if (lines.length > 400) lines.shift();
  try { sessionStorage.setItem('hand-test.log', JSON.stringify(lines)); } catch { /* full: the seat matters more */ }
  $('log').textContent = [...lines].reverse().join('\n');
}
function show(status, hint = '') { $('status').textContent = status; $('hint').textContent = hint; }

/** Since when the player waits to be back in play, and after what. */
let back;
const returned = (why) => { back = { why, t: performance.now(), from: counterOf(session?.snapshot) ?? -1 }; };
/** The same, when nothing else said so already. */
const alsoReturned = (why) => { if (!back) returned(why); };

const counterOf = (s) => {
  const b = s?.gameState?.publicState;
  return b?.length >= 8 ? Number(new DataView(b.buffer, b.byteOffset).getBigUint64(0)) : undefined;
};

/** The invite in the link: the app and `turnnet-peer` give hex, a game would use text. */
const inviteIn = (s) => /^([0-9a-f]{2})+$/.test(s) ? Uint8Array.from(s.match(/../g), (x) => parseInt(x, 16)) : inviteFromText(s);

let turnnet, session, ready = false, waiting = false, over = false, timer;

function draw() {
  const s = session.snapshot, counter = counterOf(s);
  const players = s.peers.filter((p) => p.status === 'Active');
  $('counter').textContent = counter ?? '–';
  $('players').replaceChildren(...players.map((p, i) => {
    const li = document.createElement('li');
    li.textContent = `Player ${i + 1}${p.isMe ? ' (you)' : ''}${p.isHost ? ', host' : ''}: ${p.isMe && s.state !== 'ConnectedClient' ? s.state : p.isMe ? 'Connected' : p.connectivity}`;
    return li;
  }));
  if (over) return;
  ready ||= !!s.info && players.length === s.info.maxPlayers;
  const mine = ready && !waiting && counter < MOVES && players[counter % players.length]?.isMe;
  $('move').disabled = !mine;
  if (!s.info) show(turnnet.relayReady ? 'Joining' : 'Connecting', 'This can take up to half a minute.');
  else if (!ready) show('Waiting for players', `${players.length} of ${s.info.maxPlayers} are here.`);
  else if (s.state !== 'ConnectedClient') show(s.state, 'The game goes on by itself when the connection is back.');
  else show(mine ? 'Your turn' : 'Playing');
  if (!mine) { clearTimeout(timer); timer = undefined; }
  else if ($('auto').checked && !document.hidden) timer ??= setTimeout(move, 1000);
}

function move() {
  clearTimeout(timer); timer = undefined;
  waiting = true;
  try { session.submitAction(new Uint8Array([1])); } catch (e) { log(`move failed: ${e.code}`); waiting = false; }
  draw();
}

const QUIET = new Set(['StateCommitted', 'ActionSubmitted', 'ActionCommitted']);

function follow() {
  $('again').hidden = true;
  $('leave').disabled = false;
  waiting = over = false;
  session.onSnapshot(draw);
  session.onEvent((e) => {
    if (e.type === 'ActionCommitted' || e.type === 'ActionRejected' || e.type === 'HostChanged') waiting = false;
    if (back && counterOf(session.snapshot) > back.from) {
      log(`BACK IN PLAY ${((performance.now() - back.t) / 1000).toFixed(1)} s after: ${back.why}`);
      back = undefined;
    }
    if (!QUIET.has(e.type)) log([e.type, e.reason, e.connectivity].filter(Boolean).join(' '));
    if (e.type === 'JoinRejected') {
      over = true;
      show('Could not join', `Reason: ${e.reason}. Check the network, or ask for a new link.`);
    } else if (e.type === 'SessionEnded') ended(e.reason);
    else draw();
  });
}

function ended(reason) {
  over = true;
  const lost = ['ReconnectFailed', 'NoSurvivors', 'NoEligibleHost'].includes(reason);
  $('move').disabled = $('leave').disabled = true;
  $('again').hidden = !lost;
  show(lost ? 'Out of reach for too long' : 'The game is over', lost ? 'Your seat is still saved.' : `Reason: ${reason}. Last count: ${counterOf(session.snapshot)}.`);
  log(`END ${reason} at ${counterOf(session.snapshot)}`);
}

function failed(e) {
  log(`${e.code ?? 'error'}: ${e.message}`);
  if (e.code === 'SeatInUse') show('This game is open in another tab', 'Close the other tab, then reload this page.');
  else show('Could not start', e.message);
}

$('move').onclick = move;
$('auto').onchange = () => session && draw();
$('leave').onclick = () => session?.leave();
$('copy').onclick = async () => {
  await navigator.clipboard.writeText([navigator.userAgent, ...lines].join('\n'));
  $('copy').textContent = 'Copied';
  setTimeout(() => ($('copy').textContent = 'Copy the log'), 1500);
};
$('again').onclick = async () => {
  try {
    returned('try again');
    const s = await turnnet.restore(game);
    if (!s) return show('The seat is gone', 'Ask for a new link.');
    session = s;
    follow();
    draw();
  } catch (e) { failed(e); }
};
document.addEventListener('visibilitychange', () => {
  log(document.hidden ? 'page hidden' : 'page shown');
  if (!document.hidden) alsoReturned('page shown');
  if (session) draw();
});
addEventListener('offline', () => log('offline'));
addEventListener('online', () => { log('online'); returned('online'); });
navigator.connection?.addEventListener('change', () => { log(`network changed: ${navigator.connection.type ?? 'unknown'}`); alsoReturned('network change'); });
// A link opened over the old one is another game.
addEventListener('hashchange', () => location.reload());

try {
  log(`page opened, TurnNet ${await TurnNet.version()}`);
  const invite = location.hash.length > 1 && inviteIn(location.hash.slice(1));
  if (invite) {
    const { sessionId } = await decodeInvite(invite);
    if (sessionStorage.getItem('hand-test.game') !== sessionId) TurnNet.forgetSeat(game.appId);
    sessionStorage.setItem('hand-test.game', sessionId);
  }
  returned('page opened');
  turnnet = await TurnNet.start({ relays });
  session = await turnnet.restore(game);
  if (session) { ready = (counterOf(session.snapshot) ?? 0) > 0; back.from = counterOf(session.snapshot) ?? -1; log('back in the saved seat'); }
  else if (invite) session = await turnnet.joinInvite({ ...game, invite });
  if (session) { follow(); draw(); }
  else show('No game in this link', 'Open the link that the host gave you.');
} catch (e) { failed(e); }
