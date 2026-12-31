// A game's code against the built package, as a project of its own sees it.
// Each `@ts-expect-error` is a mistake the types must catch.
import { TurnNet, TurnNetError, inviteFromText, type ActionRejectReason, type SessionEvent } from "../../dist/index.js";

export async function join(link: string): Promise<void> {
  const turnnet = await TurnNet.start({ relays: ["https://relay.example"] });
  const game = {
    appId: new TextEncoder().encode("example.cards.1"),
    policy: { id: 7, kind: "PublicPrivate" },
  } as const;
  // @ts-expect-error There may be no seat.
  (await turnnet.restore(game)).leave();
  const session = (await turnnet.restore(game)) ?? (await turnnet.joinInvite({ ...game, invite: inviteFromText(link) }));
  const saved: boolean = session.seatSaved;
  console.log(saved);
  const off: () => void = session.onEvent((e) => console.log(describe(e)));
  session.onSnapshot((s) => {
    const mine: Uint8Array | undefined = s.gameState?.privateState;
    const host: string | null = s.host;
    console.log(mine?.length, host, s.peers.filter((p) => p.status === "Active").length);
    // @ts-expect-error A snapshot is read-only.
    s.host = null;
    // @ts-expect-error Pages never get recovery material.
    s.gameState?.recoveryMaterial;
  });
  session.submitAction(new Uint8Array([1]));
  // @ts-expect-error Actions are bytes.
  session.submitAction("draw");
  off();
  await session.stopped;
  await turnnet.shutdown();
}

/** A `switch` over every event: a new one makes this fail to compile. */
function describe(e: SessionEvent): string {
  switch (e.type) {
    case "ActionRejected":
      if (e.reason === "GameRules") return `rules: ${e.code}`;
      // @ts-expect-error Only the game's own refusals have a code.
      e.code;
      return why(e.reason);
    case "ActionCommitted":
      return `${e.actionId} at ${e.commitIndex}`;
    case "SessionEnded":
      return e.reason;
    // @ts-expect-error No such event.
    case "HostDied":
      return "";
    default:
      return e.type;
  }
}

const why = (r: ActionRejectReason): string => r;

export function explain(e: unknown): string {
  return e instanceof TurnNetError && e.code === "NotInBrowser" ? "Use the app." : String(e);
}

// @ts-expect-error A page needs relays.
void TurnNet.start({});
// @ts-expect-error `start` is the only way to make one.
new TurnNet();
