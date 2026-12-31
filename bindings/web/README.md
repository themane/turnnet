# TurnNet in a browser

Browser players **join** Internet games; they never host (Decisions PLAT-002). Plan and results: [Web_Implementation_Plan.md](../../docs/Web_Implementation_Plan.md).

**Status (M35):** the TypeScript SDK works and is tested in Chrome. Saving a seat across a page reload comes in M36, other browsers and phones in M37, the npm package in M38.

| Path | What |
|---|---|
| `js/` | the TypeScript SDK, `turnnet-web`: what a game uses |
| `js/check/` | checks that its types describe exactly what the Rust side sends, and a game's code compiled against the finished package |
| `src/` | the Rust crate under it, compiled for the browser |
| `build.sh` | builds everything into `js/dist/` (not in git) |
| `test-page/` | a page that joins by link and plays the games of `turnnet-peer` |
| `tests/` | Chrome tests: tabs next to desktop players, through a relay on this machine |

## Using it

```ts
import { TurnNet, TurnNetError, inviteFromText } from "turnnet-web";

const turnnet = await TurnNet.start({ relays: ["https://relay.example"] });
const session = await turnnet.joinInvite({
  appId: new TextEncoder().encode("example.game.1"),
  invite: inviteFromText(location.hash.slice(1)),
});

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
- **Hidden cards:** pass `policy: { id, kind: "PublicPrivate" }`, the same id as in your apps. The page gets `publicState` and its own `privateState`, never anybody's recovery material. In the apps, pick backups from `hostCapablePeers` (Integration Guide §7).
- **States over 1 MiB:** set `maxStateBytes` (up to 16 MiB) to the same value as in the apps.
- **The page:** the SDK reconnects by itself when the page comes back into view or goes online. Show "connecting" while `relayReady` is `false`.
- **Errors:** calls throw `TurnNetError` with a stable `code`. What only an app can do gives `NotInBrowser`.
- An invite admits whoever holds it. Keep it after the `#` of a link and out of logs.

## Build and test

Tools: plan §1.1 (`wasm32-unknown-unknown`, `clang`, `llvm`, `wasm-bindgen-cli`, Node 26), and Google Chrome.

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

The run takes about 100 seconds. Chrome slows hidden pages after 10 seconds in these tests instead of 5 minutes. To hide the tab for the plan's full 7 minutes:

```bash
cd bindings/web && TN_HIDDEN_S=420 npx playwright test hidden
```

`js/src/names.ts` and `js/check/samples.ts` are generated from the Rust crate and kept in git; `cargo test` fails when they are out of date. To write them again:

```bash
TN_UPDATE=1 cargo test -p turnnet-web
```
