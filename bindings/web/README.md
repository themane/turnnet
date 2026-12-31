# TurnNet in a browser

Browser players **join** Internet games; they never host (Decisions PLAT-002). Plan and results: [Web_Implementation_Plan.md](../../docs/Web_Implementation_Plan.md).

**Status (M34):** the runtime works and is tested in Chrome. The interface in `src/` is the raw one; the typed TypeScript SDK comes in M35. Do not build a game on this yet.

| Path | What |
|---|---|
| `src/` | the Rust crate `turnnet-web`, compiled for the browser |
| `build.sh` | builds it into `pkg/` (not in git) |
| `test-page/` | a page that joins by link and plays the counter game of `turnnet-peer` |
| `tests/` | Chrome tests: tabs next to desktop players, through a relay on this machine |

## Build and test

Tools: plan §1.1 (`wasm32-unknown-unknown`, `clang`, `llvm`, `wasm-bindgen-cli`, Node 26), and Google Chrome.

Once, for the relay the tests use:

```bash
cargo install --locked iroh-relay --version 1.7.0 --features server --root target/iroh-relay
```

Then, from the repository root:

```bash
cargo build --release -p turnnet-peer && bindings/web/build.sh
```

```bash
cd bindings/web && npm ci && npx playwright test
```

The run takes about 90 seconds. Chrome slows hidden pages after 10 seconds in these tests instead of 5 minutes. To hide the tab for the plan's full 7 minutes:

```bash
cd bindings/web && TN_HIDDEN_S=420 npx playwright test hidden
```
