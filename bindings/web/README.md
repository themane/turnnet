# TurnNet in a browser

Browser players **join** Internet games; they never host (Decisions PLAT-002). Plan and results: [Web_Implementation_Plan.md](../../docs/Web_Implementation_Plan.md).

**Status:** the TypeScript SDK works, is packed as an npm file (M38), and is tested automatically in Chrome and Firefox (the target browsers, PLAT-003), page reload, host loss and network loss included. Still open: tests on phones by hand (M37), and your own relay (M39).

| Path | What |
|---|---|
| `js/` | the TypeScript SDK, `turnnet-web`: what a game uses |
| `js/check/` | checks that its types describe exactly what the Rust side sends, and a game's code compiled against the finished package |
| `src/` | the Rust crate under it, compiled for the browser |
| `build.sh` | builds everything into `js/dist/` and packs it as `turnnet-web-<version>.tgz` (neither is in git) |
| `test-page/` | a page that joins by link and plays the games of `turnnet-peer` |
| `tests/` | Chrome and Firefox tests: tabs next to desktop players, through a relay on this machine |
| `consumer-check/` | a game project of its own (`game/`, shown in the guide) that knows only the packed file, and its tests |
| `hand-test/` | the page for tests on phones, and the command that hosts a game for it ([checklist](../../docs/Web_Hand_Test_Checklist.md)) |

## Using it

[Game Integration Guide, §17](../../docs/Game_Integration_Guide.md#17-browser-players): the link, installing the package, a complete page, and what the SDK does by itself. All calls, events and codes: [Session_API.md](../../docs/Session_API.md), §12.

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

The packed SDK in a project of its own, outside the repository, installed with npm and built with Vite (about 25 seconds):

```bash
cd bindings/web && npx playwright test -c consumer-check
```

With a JDK (`JAVA_HOME`), `TN_KOTLIN=1` adds games hosted by an app on the published Kotlin SDK. It publishes `turnnet-kotlin` to Maven local first:

```bash
cd bindings/web && TN_KOTLIN=1 npx playwright test -c consumer-check
```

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
