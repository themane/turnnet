# TurnNet in a browser

Browser players **join** Internet games; they never host (Decisions PLAT-002). Plan and results: [Web_Implementation_Plan.md](../../docs/Web_Implementation_Plan.md).

**Status (M37 under way):** the TypeScript SDK works and is tested automatically in Chrome and Firefox (the target browsers, PLAT-003), page reload, host loss and network loss included. Phones are being tested by hand, the npm package in M38.

| Path | What |
|---|---|
| `js/` | the TypeScript SDK, `turnnet-web`: what a game uses |
| `js/check/` | checks that its types describe exactly what the Rust side sends, and a game's code compiled against the finished package |
| `src/` | the Rust crate under it, compiled for the browser |
| `build.sh` | builds everything into `js/dist/` (not in git) |
| `test-page/` | a page that joins by link and plays the games of `turnnet-peer` |
| `tests/` | Chrome and Firefox tests: tabs next to desktop players, through a relay on this machine |
| `hand-test/` | the page for tests on phones, and the command that hosts a game for it ([checklist](../../docs/Web_Hand_Test_Checklist.md)) |

## Using it

```ts
import { TurnNet, TurnNetError, inviteFromText } from "turnnet-web";

const turnnet = await TurnNet.start({ relays: ["https://relay.example"] });
const game = { appId: new TextEncoder().encode("example.game.1") };
// After a reload the player goes on in the same seat.
const session = (await turnnet.restore(game))
  ?? (await turnnet.joinInvite({ ...game, invite: inviteFromText(location.hash.slice(1)) }));

session.onSnapshot((s) => render(s.gameState, s.peers));
session.onEvent((e) => {
  if (e.type === "JoinRejected") show(`Could not join: ${e.reason}`);
  if (e.type === "ActionRejected") undo(e.actionId, e.reason);
  if (e.type === "SessionEnded") show(e.reason);
});

session.submitAction(move);   // Uint8Array
session.leave();              // for good; closing the page is not leaving
await turnnet.shutdown();
```

- **Results come as events.** `submitAction` and `leave` return at once. Each action gets exactly one `ActionCommitted` or `ActionRejected`. A second click on the same state is refused as `StaleContext`; with an `actionId` of your own, sending the same move twice counts once.
- **Reload:** the player's seat is saved in the tab's session storage and is gone when the tab closes. `restore` gives `null` when there is none. The session starts `Reconnecting`, then `ConnectionRestored` or `SessionEnded` follows. A move that was under way is sent again and counts once, so look at the state before repeating it.
  - `restore` throws `SeatInUse` when another tab, such as a duplicate, plays with the seat, and `RestoreFailed` when the seat is damaged.
  - The seat is forgotten when the player leaves, is removed or the game ends. After `ReconnectFailed`, `NoSurvivors` or `NoEligibleHost` it is kept: offer "try again", which calls `restore`. To drop it, call `TurnNet.forgetSeat(appId)`, for example when the player opens a link to a different game: `restore` does not look at the invite.
  - `session.seatSaved` tells whether a reload is safe; the diagnostic `SeatNotSaved` says why not (`TooLarge`, `NoStorage`, `NoLock`). The storage holds about 5 MB, and the seat grows with every move. `NoLock` means the page is not served over HTTPS.
  - **Load no scripts you do not trust on the game's page.** They can read the seat: the player's own cards and the secret that proves who they are.
- **Hidden cards:** pass `policy: { id, kind: "PublicPrivate" }`, the same id as in your apps. The page gets `publicState` and its own `privateState`, never anybody's recovery material. In the apps, pick backups from `hostCapablePeers` (Integration Guide §7).
- **States over 1 MiB:** set `maxStateBytes` (up to 16 MiB) to the same value as in the apps.
- **The page:** the SDK reconnects by itself when the page comes back into view or goes online, over a new connection if the old one is stuck. Show "connecting" while `relayReady` is `false`.
- **Errors:** calls throw `TurnNetError` with a stable `code`. What only an app can do gives `NotInBrowser`.
- An invite admits whoever holds it. Keep it after the `#` of a link and out of logs.

## Build and test

Tools: plan §1.1 (`wasm32-unknown-unknown`, `clang`, `llvm`, `wasm-bindgen-cli`, Node 26), Google Chrome, and Playwright's Firefox (`npx playwright install firefox`).

Once, for the relay the tests use:

```bash
cargo install --locked iroh-relay --version 1.7.0 --features server --root target/iroh-relay
```

Then, from the repository root:

```bash
npm ci --prefix bindings/web && cargo build --release -p turnnet-peer && bindings/web/build.sh
```

```bash
cd bindings/web && npx playwright test
```

This runs both browsers; `--project=chrome` or `--project=firefox` runs one, in about four minutes. Firefox cannot hide a tab in a test, so the hidden-tab tests run in Chrome only.

A run includes one minute of a game at 8 players in which tabs reload, lose the network and the host dies. For the plan's 30 minutes:

```bash
cd bindings/web && TN_MIXED_MIN=30 npx playwright test mixed
```

It prints its seed; `TN_MIXED_SEED` plays the same faults again.

Chrome slows hidden pages after 10 seconds in these tests instead of 5 minutes. To hide the tab for the plan's full 7 minutes:

```bash
cd bindings/web && TN_HIDDEN_S=420 npx playwright test hidden
```

`js/src/names.ts` and `js/check/samples.ts` are generated from the Rust crate and kept in git; `cargo test` fails when they are out of date. To write them again:

```bash
TN_UPDATE=1 cargo test -p turnnet-web
```
