import { TurnNet, TurnNetError, decodeInvite, inviteFromText } from "turnnet-web";
import type { JoinRejectReason, SessionEvent, Snapshot } from "turnnet-web";
import { appId, relays } from "./config";

const el = (id: string) => document.getElementById(id) as HTMLButtonElement;
const say = (text: string) => void (el("status").textContent = text);

/** The game's own state format: here the number of moves, in 8 bytes. */
function movesIn(s: Snapshot): number {
  const bytes = s.gameState?.publicState;
  return bytes ? Number(new DataView(bytes.buffer, bytes.byteOffset).getBigUint64(0)) : 0;
}

/** Everything on screen comes from the snapshot, never from a click. */
function render(s: Snapshot): void {
  if (!s.info || s.state === "Ended") return;
  const players = s.peers.filter((p) => p.status === "Active");
  // Only before the first move: later the game goes on without those who left.
  const missing = movesIn(s) === 0 ? s.info.maxPlayers - players.length : 0;
  // Whose turn it is is the game's rule, not TurnNet's.
  const turn = players[movesIn(s) % players.length];
  el("count").textContent = String(movesIn(s));
  el("players").replaceChildren(...players.map((p) => {
    const li = document.createElement("li");
    li.textContent = `Player ${p.joinOrder + 1}${p.isMe ? " (you)" : ""}${p.connectivity === "Unreachable" ? ", reconnecting" : ""}`;
    return li;
  }));
  el("move").disabled = s.state !== "ConnectedClient" || missing > 0 || !turn?.isMe;
  el("leave").disabled = false;
  if (s.state === "Reconnecting") say("Reconnecting");
  else if (s.state === "HostSuspected" || s.state === "Migrating") say("Waiting for the host");
  else if (missing > 0) say(`Waiting for ${missing} more`);
  else say(turn?.isMe ? "Your turn" : "Another player's turn");
}

/** Why the player is not in the game, in words that help. */
function refusal(reason: JoinRejectReason): string {
  switch (reason) {
    case "CapabilityRequired":
    case "CapabilityInvalid":
    case "CapabilityExpired":
      return "This link no longer works. Ask for a new one.";
    case "SessionFull":
    case "NotJoinable":
      return "This game takes no more players.";
    case "AppMismatch":
    case "PolicyMismatch":
    case "ProtocolMismatch":
      return "This page and the app have different versions. Update the app and reload this page.";
    default:
      return "The game cannot be reached.";
  }
}

function over(text: string, again = false): void {
  say(text);
  el("move").disabled = el("leave").disabled = true;
  el("again").hidden = !again;
}

function onEvent(e: SessionEvent): void {
  switch (e.type) {
    case "JoinRejected":
      return over(refusal(e.reason), e.reason === "Unreachable" || e.reason === "Timeout");
    case "SessionEnded":
      if (e.reason === "Ended") return over("The game is over.");
      if (e.reason === "Left") return over("You left the game.");
      if (e.reason === "Removed") return over("You were removed from the game.");
      // Contact was lost, and the seat is kept: a reload tries again.
      return over("The connection was lost.", true);
  }
}

async function start(): Promise<void> {
  const invite = inviteFromText(location.hash.slice(1));
  const { sessionId } = await decodeInvite(invite);
  // A link to another game than the one this tab was in: give that seat up.
  if (sessionStorage.getItem("game") !== sessionId) TurnNet.forgetSeat(appId);
  sessionStorage.setItem("game", sessionId);

  const turnnet = await TurnNet.start({ relays });
  // After a reload the player goes on in the same seat.
  const session = (await turnnet.restore({ appId })) ?? (await turnnet.joinInvite({ appId, invite }));
  session.onEvent((e) => {
    onEvent(e);
    // A refused move changes no state, so no new snapshot comes.
    if (e.type === "ActionRejected") render(session.snapshot);
  });
  session.onSnapshot(render);
  render(session.snapshot);
  el("move").onclick = () => {
    el("move").disabled = true; // The next snapshot decides again.
    session.submitAction(new Uint8Array([1]));
  };
  el("leave").onclick = () => session.leave();
}

el("again").onclick = () => location.reload();
addEventListener("hashchange", () => location.reload()); // Another link in the same tab.
say("Connecting");
console.info(`TurnNet ${await TurnNet.version()}`);
start().catch((e: unknown) => {
  const code = e instanceof TurnNetError ? e.code : undefined;
  if (code === "InvalidInvite") over("This link is not complete.");
  else if (code === "SeatInUse") over("You are playing this game in another tab.");
  else over(`Something went wrong: ${code ?? e}`, true);
});
