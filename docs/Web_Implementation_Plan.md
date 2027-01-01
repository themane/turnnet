---
document: turnnet_v2_web_implementation_plan
version: 0.9
status: approved 2026-12-31 (PLAT-002, PLAN-WEB-001); M33 and M34 done and merged; M35 and M36 done and merged; M37 merged, its hand tests open; M38 built; M39 waits for the server and the wire freeze
date: 2027-01-01
working_name: TurnNet
derived_from:
  - Turn_Based_Multiplayer_Harness_V2_Decisions.md
  - Turn_Based_Multiplayer_Harness_V2_Implementation_Spec.md
  - Phase4_Implementation_Plan.md
  - Phase5_6_Android_Implementation_Plan.md
  - Wire_Freeze_Plan.md
scope: browser_players_over_the_internet
---

# TurnNet V2 - Web (Browser) Implementation Plan

Goal: **a player opens a link in a browser and joins a 2–8 player Internet game hosted by someone on the Android or desktop app. They can reload the page, lose the network or see the host change, and keep playing. Everything that works today keeps working.**

Precedence: the V2 Decisions file > the V2 Implementation Spec > this plan. Items marked **[P-n]** are proposals; **[Q-n]** are questions for the owner (PROC-001), both in §3. Milestones continue the numbering after the Wire Freeze Plan (M29–M32): **M33–M39**.

This plan was written from reading TurnNet's and Iroh's source. M33, a short trial, then tested the approach in Chrome; its results are in §5, M33.

---

## 1. Tools

TOOL-001: the owner installs these; nothing is installed without that.

### 1.1 Install now, for M33

| Tool | Version | Why |
|---|---|---|
| Rust target `wasm32-unknown-unknown` | matches the installed Rust 1.99 | compiles TurnNet for the browser |
| `clang` and `llvm` | 18 (from Ubuntu's packages) | Iroh's crypto library (`ring`) contains C code; `llvm` provides `llvm-ar`, which packs it |
| `wasm-bindgen-cli` | **exactly 0.2.130** | generates the JavaScript glue. It must equal the `wasm-bindgen` version in `Cargo.lock`, so not the newer 0.2.131 |
| Node.js with npm | 26 (current LTS) | runs the test tools and builds the npm package. Ubuntu's own package is version 18, which is out of support |

```bash
rustup target add wasm32-unknown-unknown
```

```bash
sudo apt install clang llvm
```

```bash
cargo install wasm-bindgen-cli --version 0.2.130 --locked
```

Node.js, through its version manager (the method on nodejs.org; no `sudo`):

```bash
curl -o- https://raw.githubusercontent.com/nvm-sh/nvm/v0.42.0/install.sh | bash
```

Then, in a new terminal:

```bash
nvm install 26
```

### 1.2 Already on the dev machine

| Tool | Used for |
|---|---|
| Google Chrome 159 | automated browser tests drive this copy; no second browser is downloaded |
| `iroh-relay` 1.7.0 (`target/iroh-relay/bin`) | a private relay on this machine for the automated tests |
| Rust 1.99, `protoc`, Docker, `adb`, the Android SDK | the existing suites, and opening the test page on a phone |

### 1.3 Fetched by the build (approved through Q-2, nothing to install)

| Where | Packages |
|---|---|
| Rust, direct dependencies | `n0-future`, `wasm-bindgen`, `wasm-bindgen-futures`, `js-sys`; `getrandom` with its browser feature. Iroh already brings in all of them |
| npm, development only | `typescript`, `@playwright/test`; `vite` for the packaging check in M38 |

The published web SDK has no npm dependencies of its own.

### 1.4 Later

| When | What |
|---|---|
| M37 | Your Android phones, and Firefox. **No domain**: see "Address of the test page" in M37 |
| M39 | A server and a domain for your own relay. **Not needed before that** |

### 1.5 Relays used in this plan

| Relay | Used for | Notes |
|---|---|---|
| **Iroh's free public relays** | development, playing by hand, real-network and phone tests (M33, M37) | Free, rate-limited, no uptime guarantee, meant for development and hobby use. Iroh's operators can see IP addresses, times and data amounts, not the game data. Already supported in TurnNet as `RelayConfig::IrohPublic` |
| **A local relay on the dev machine** | all automated tests | Same official software. The tests must stop, restart and overload the relay, which a shared public relay does not allow. Free, already installed |
| **Your own relay** | public launch (M39) | Bought once you are confident |

---

## 2. Scope

### In scope

1. `turnnet-iroh` builds and runs in a browser, for the `INTERNET` profile.
2. A new crate `bindings/web` and a TypeScript package on top of it.
3. Joining by invite, playing, leaving, reconnecting, following a host change, and getting a seat back after a page reload.
4. Automated tests with real Chrome tabs next to desktop players, and hand tests on Android phones (Chrome and Firefox, PLAT-003).
5. Your own relay before the public launch (M39). Access tokens were left out on 2027-01-01 (Q-9).

### Out of scope

- Hosting or creating a session from a browser, and taking over as host.
- Same Wi-Fi discovery and same-room play in a browser. Browsers do not allow either.
- The website, the game's screens and its rules (SCOPE-008, SCOPE-009).
- A direct connection from a browser. Iroh in a browser always goes through a relay; WebRTC stays excluded.
- iOS. It comes after M38 (Q-6, ROAD-006).

### Agreed with the owner on 2026-12-31

| Topic | Agreed |
|---|---|
| Browser play | Wanted. This reverses SCOPE-003, which rules browsers out |
| Limits | Internet only; always relayed; browser players join but do not host, so each game needs an app player who can |
| Relay | Iroh's free relays for development and testing; a server is bought later |

Recorded in the Decisions file as PLAT-002, PLAN-WEB-001 and RELAY-WEB-001, and in the Implementation Spec and AI Context (DOC-003).

---

## 3. Proposals and questions

### Proposals [P-n] (approved with the plan)

| ID | Proposal |
|---|---|
| **P-1** | **One runtime, two builds.** `turnnet-iroh` itself is adapted, not copied. Timers and tasks go through `n0-future`, which uses Tokio on desktop and Android exactly as today, and browser functions in a browser. mDNS and same-room links are left out of the browser build. |
| **P-2** | **No game rules in the browser SDK.** Only the host runs `validate_and_apply` and builds each player's view. A browser never hosts, so the SDK has **no rule callbacks**: the page sends actions and receives states. It needs only the game's `app_id`, its policy id and whether states are full or per-player views. This keeps the SDK small and means a slow or failing page script cannot disturb a session. |
| **P-3** | **Never a host, enforced by the library.** The browser build always reports `host_capable = false`, has no `createSession`, and refuses a recovery blob in which this device was the host. |
| **P-4** | **No wire change expected.** A relay-only route and `host_capable` already exist in the protocol. If M33 finds that a change is needed, work stops and it goes to the owner, before the freeze (M32). |
| **P-5** | **Hidden tabs.** Browsers slow down timers in hidden tabs; Chrome goes down to one check a minute after 5 minutes. The driver runs overdue timers whenever a network message arrives. M33 measures whether that is enough; if not, the SDK runs TurnNet in a background worker. Phones can freeze a hidden page completely, and then the player reconnects on return. |
| **P-6** | **Clear refusals.** LAN and same-room profiles, a bind address and private relay certificates are refused at start with a typed error. |
| **P-7** | **One seat, one tab.** The SDK holds a browser lock per saved seat. A second or duplicated tab gets a clear error instead of fighting over the seat. |
| **P-8** | **Desktop and Android stay as they are** (PLAT-001). Existing tests run unchanged. The public Rust and Kotlin APIs do not change before M39, which may add one optional relay setting. Exception (Q-8, PRIV-010): M35 adds one list to `CommitContext`. |

### Questions [Q-n]

Answered 2026-12-31:

- **Q-2 (a):** all new dependencies approved.
- **Q-3 (a):** one new CI job for the browser build and its Chrome tests.
- **Q-6 (a):** the web work comes first (M34 to M38), iOS after it. This amends ROAD-005 (ROAD-006).
- **Q-1 (a):** the SDK is TypeScript only (SDK-WEB-001).
- **Q-4 (a):** a seat is saved in the tab's session storage, until the tab closes (REC-014).
- **Q-7 (a):** TurnNet never makes a player who cannot host a backup (PRIV-009).
- **Q-8 (a):** the policy is told who can host: one new list in `CommitContext`, in Rust and Kotlin (PRIV-010).
- **A browser player left alone** keeps the 83 s wait for the host (C-7 unchanged); M36's target for that case is 90 s.
- **Q-9 (2027-01-01), relay access tokens:** not now (RELAY-WEB-002). Anyone can read a token in a web page, and Iroh's relay knows only fixed ones. The relay gets traffic limits per player instead; tokens can be added later.
- **M39 (2027-01-01):** nothing is prepared before the server is bought; the web work stops after M38.
- **Q-5, own answer:** Chrome and Firefox; other browsers only if they are needed later (PLAT-003). Both run in the browser job on GitHub (extends Q-3).

| ID | Question | Options | Recommendation | Needed by |
|---|---|---|---|---|
| **Q-1** | **SDK language**, which depends on what your game is built with | (a) TypeScript/JavaScript, usable from any web framework, and from Unity or Godot web exports through their JavaScript bridges. (b) A Kotlin wrapper as well, for a Kotlin web app | (a); add (b) only if the game is in Kotlin | M35 |
| **Q-2** | **New dependencies** (§1.3) | (a) Approve all. (b) Name exceptions | (a) | M33 |
| **Q-3** | **CI** | (a) One new job: browser build, Chrome tests with the local relay, package check. (b) No new job; run them only on the dev machine | (a): otherwise a desktop change can break the browser build unnoticed | M34 |
| **Q-4** | **Saving a seat across a reload.** REC-003 asks for secure storage; browsers have nothing like a phone's keystore | (a) The tab's session storage: survives a reload, gone when the tab closes. (b) Permanent browser storage: also survives closing the browser, but the secret stays on shared computers. (c) No saving: a reload loses the seat | (a), recorded as an exception to REC-003 for browsers. Scripts on your page can read it, so the guide will say to avoid untrusted scripts | M36 |
| **Q-5** | **Supported browsers** | (a) Current Chrome, Edge, Firefox and Safari, on desktop and phones: Chrome tested automatically, the others by hand. (b) Chrome and Edge only at first | (a) | M37 |
| **Q-6** | **Order against the other work** (amends ROAD-005) | (a) M33 now; M34–M38 next; iOS after. (b) M33 now; iOS first, then M34–M38 | (a). In both cases M33 comes before the wire freeze (M32), and the freeze comes before the public launch (M39): a website updates at once while installed apps do not, so old and new builds will meet | M34 |
| **Q-7** | **Browser players as backups in hidden-card games** (found while preparing M35) | (a) TurnNet leaves them out and sends them no recovery material. (b) The game's policy must leave them out. (c) Only document it | (a) | M35 |
| **Q-8** | **How a hidden-card game keeps enough backups** once TurnNet leaves browser players out (M35 work list, gap 2) | (a) Tell the policy who can host: one new list in `CommitContext`, in Rust and Kotlin, so that "the first two who can host" is easy. An additive API change, and an exception to P-8. (b) No API change: the guide tells such games to make every trusted app player a backup | (a): with (b), a game that follows today's guide example loses its only spare host without noticing | M35 step 1 |

---

## 4. Layout after M39

```text
iroh/src/                 the same runtime; browser differences behind build switches (P-1)
bindings/web/             turnnet-web: Rust crate exposed to JavaScript
  js/                     TypeScript package: typed API, page events, seat storage
  test-page/              small counter-game page used by the tests
  tests/                  browser tests (Playwright, real Chrome)
  consumer-check/         the tests of the packed SDK
    game/                 the guide's example: a separate project that uses only the packed SDK
docs/Web_Implementation_Plan.md   this plan, with "as built" sections
```

As with `turnnet-ffi`, only `turnnet-web` may allow generated unsafe code; hand-written `unsafe` stays forbidden.

---

## 5. Milestones

Every milestone is finished only when its exit check passes. The numbers below are targets set in advance; a miss is reported to the owner, never quietly relaxed.

| M | In one line | You can see |
|---|---|---|
| **M33** | Trial: does it work at all? | A Chrome tab playing with a desktop player |
| **M34** | The runtime works properly in a browser | Automated Chrome tests, desktop unchanged |
| **M35** | The complete TypeScript SDK | A test page to join and play |
| **M36** | Recovery | Reload, host loss and network loss survived |
| **M37** | Real networks, Android phones and Firefox | Your own phones joining by link |
| **M38** | Package, docs, acceptance | An installable SDK and a guide |
| **M39** | Your own relay and launch check | The same tests passing on your server |

### M33 — Trial (go or no-go)

**Needs:** the tools of §1.1; Q-2.

**Build:** the smallest changes that let `turnnet-iroh` compile for the browser, and a bare page that joins by invite and plays the counter game against `turnnet-peer`. Trial code stays on its own branch and is not merged as it is.

**Tests**

| # | Test | Pass |
|---|---|---|
| 1 | Chrome tab joins a desktop host through the local relay and plays 20 moves | 20 of 20 runs, both sides end with the same state hash |
| 2 | The same through Iroh's free relays | 5 of 5 runs |
| 3 | Time to connect to a player | 95% under 4 s. Today's limit is 5 s, so slower means the limit must change |
| 4 | Tab hidden for 7 minutes, then shown | still a member; stays connected while hidden, or reconnects within 10 s of return. Measured on the page and in a worker (P-5) |
| 5 | State of 1 MiB sent to the tab | arrives intact |
| 6 | Download size | recorded; over 3 MB compressed is put to the owner |

**Exit:** a short report in this file with the results, any protocol change needed (expected: none), and page or worker chosen. **You decide go or no-go.**

#### M33 report (2026-12-31)

**The owner decided: go.**

**Result: all six tests met their targets. No protocol change is needed. TurnNet can run on the page itself; a worker is not needed for hidden tabs.** Recommendation: go.

Measured with Chrome 159 (headless) on the Linux dev machine, against `turnnet-peer` as host.

| # | Test | Target | Measured |
|---|---|---|---|
| 1 | 20 moves through the local relay | 20 of 20 | **20 of 20**, same hash on both sides. Repeated on the final code: 20 of 20 |
| 2 | Through Iroh's free relays | 5 of 5 | **5 of 5** |
| 3 | Time to connect to a player | 95% under 4 s | Local relay: 50 ms typical, 111 ms worst of 40. Free relays: **2.2 s typical, 3.7 s worst of 16**, so all under 4 s, but 16 is a small sample. Counting the time to reach the relay first, the worst was 3.8 s |
| 4 | Hidden for 7 min | connected, or back within 10 s | Page: **no link lost, next move 28 ms after return**. Worker: the same, 54 ms |
| 5 | 1 MiB state | intact | **Intact**: 9 of 9 games on the page and in a worker, every byte checked |
| 6 | Download size | 3 MB compressed | **1.86 MB** compressed (6.4 MB raw), not yet optimised for size |

Extra checks:

- One tab with desktop players at 4 and at 8 players: 3 of 3 games each.
- Chrome really did slow the hidden page: a one-second timer ran 60 s late. With every timer on the page forced to once a minute for 4 min, the tab still stayed connected, because network messages wake the driver (P-5).
- A page **frozen** for 3 min, as phones do, was dropped by the others after about 33 s and was back in play within 0.1 s of return. The game must keep the seat that long: with the test peer's usual 10 s limit the player would have been removed.

**Findings**

1. **The free relays were slow here because of distance.** The desktop host chose the relay in the US east (about 210 ms away) although the Asia one is about 40 ms away. A move from the tab took about 410 ms; with only the Asia relay configured it took about 80 ms, and joining took 0.5 s. All three host starts that were checked chose the US relay, after a 3 s wait. **Cause, found in M34:** see the M34 notes below. It is not in TurnNet.
2. **Connecting is close to the 5 s dial limit on a far relay** (3.7 s worst). Decided in M34: it stays.

**What changed in the shared runtime** (`turnnet-iroh`): timers and tasks go through `n0-future`; the driver runs an overdue timer before it handles the next message, on every platform; mDNS, binding and hosting are left out of the browser build. Existing tests were not edited. Results: format check and lint clean on both builds, all Rust tests pass in both configurations (420 and 417; the 8 that are always opt-in were not run), and the Kotlin/JVM tests pass (80, with 2 skipped).

**Not tested:** any other browser, a visible (not headless) Chrome, any phone, page reload, host loss with a tab in the game, a network change. The Android build, the offline test and the Docker suites were not run on this branch; the slow suites are due at M34.

**Deviations:** more games went through Iroh's free relays than planned: 21 short games and 3 host starts instead of 5 games, to find the cause of the slow joins. A trial change that dialed the host's relay first did not help and was removed.

**To repeat:** the trial scripts were replaced by the tests in `bindings/web/tests` (M34).

### M34 — The runtime in a browser

**Needs:** go from M33; Q-3, Q-6.

**Build:** P-1, P-3, P-5 and P-6 done properly in `turnnet-iroh`; the `turnnet-web` skeleton; the Chrome test setup, which starts a local relay, desktop peers and tabs; the CI job.

**Tests**

| Area | What is checked |
|---|---|
| Simulator, 2, 4 and 8 players, several seeds | games mixing host-capable and join-only players, with loss, duplication, delay and cuts; join-only players that go silent for 20 s to 3 min and return; the host dies with one, several or no capable players left; invariant checker clean |
| Desktop, in-process | a relay-only player with no direct address joins and plays at 2, 4 and 8; overdue timers run when messages keep arriving |
| Chrome | join, play and leave at 2 players; LAN, same-room, bind address and private certificate each refused with the right error; expired, revoked and damaged invites refused; relay unreachable at start reported |
| Unchanged | all existing Rust and Kotlin tests, with no edits to them |

**Exit:** all of the above pass, and CI builds and tests the browser version.

#### M34 as built: results and deviations (2026-12-31)

**Built**

- `turnnet-web` (`bindings/web/src`): start, join, play, leave, stop. Errors reach JavaScript with a stable `code`, using the Kotlin names plus `NotInBrowser`. Events are still plain text; M35 gives them types. How to build and test: `bindings/web/README.md`.
- A size-optimised build: **1.10 MB compressed** (2.75 MB raw), down from 1.86 MB in M33.
- The Chrome tests (`bindings/web/tests`), which replace the M33 trial scripts, and the CI job `web`.
- The simulator can suspend a player as a phone suspends a page: no timers run and incoming messages wait.

**Tested**

| Area | Result |
|---|---|
| Simulator, mixed players at 2, 4 and 8 | pass: play through loss, duplication, delay and cuts; suspended 20, 45, 90 and 180 s and back within 10 s; only a host-capable player ever replaces a dead host. 56 random fault schedules on every run, and 1,000 more once, invariant checker clean |
| Desktop, in-process, at 2, 4 and 8 | pass: relay-only players join and play; with timers that fire once a minute nobody is reported lost. Without the overdue-timer fix the three timer tests fail, so they do test it |
| Chrome, 23 tests | pass: one tab in games of 2, 4 and 8; two tabs; a 1 MiB state; leaving; a closed tab; every refusal in the table above; a full game; an unreachable relay; a hidden and a frozen tab |
| Chrome, repeated | the 21 tests without the hidden and frozen tabs ran 5 times each. 103 of 105 passed; both failures were one test whose game could finish before the tab closed. It was corrected and passed 9 of 9 |
| Chrome, full length | a tab hidden for 7 min played its next move 14 ms after return, a frozen one after 57 ms; nobody lost the hidden one |
| All Rust tests, both configurations | 431 and 428 pass; the 9 that are always opt-in were not run in this pass. Format check and lints clean, browser build included |
| Kotlin/JVM; Android | 80 pass, 2 skipped; the Android library, its device tests and the sample app build |
| Offline test (`iroh/offline-test.sh`) | 140 pass on the second run. **The first run failed** on one same-room test, see finding 6 |
| Docker: `play`, `faults`, `discover`, `offline`, `internet` | all checks pass. `internet` ran its standard set: easy, strict and mixed routers at up to 8 peers |

**Findings**

1. **Why M33's host chose a far relay.** Iroh measures relays with UDP packets to port 7842. From this network the Asia and Europe relays do not answer there and the two US ones do, so Iroh picks a US one and ignores its slower HTTPS measurements. Nothing in TurnNet changes. Your own relay needs UDP 7842 open (RELAY-WEB-001, M39).
2. **The 5 s dial limit stays.** The worst join in M33 took 3.7 s, including the first connection to the relay, and a game with one relay of its own does not cross two far ones.
3. **An unreachable relay takes 35 s to be reported** (`JoinRejected`, reason `Unreachable`), after all retries. `relayReady()` stays false meanwhile, so a page can show "connecting" and then "offline" earlier.
4. **An expired or revoked invite only keeps people out of invite-only sessions** (`RequireCapability`). An open session, the default, admits them anyway. This is existing behaviour on every platform; it matters more once invites are links. The guide will say so (M38).
5. **A lone browser player left behind waits 83 s for the ending**, more than M36's target of 60 s (see M36).
6. **An existing same-room test fails by chance.** `plays_through_delay_chunking_and_duplicates` repeats each message with a 25% chance and demands at least one repeat per game, but its smallest game sends only about 16 messages. It failed in 25 of 1,450 runs on the code before this branch, and in 73 of 1,450 on this branch. Both send the same number of messages (16.1 and 16.2 per game) and repeats (3.1 and 3.1), measured over 600 games each, so the traffic is unchanged; why the chance differs was not pinned down. **Fixed with the owner's approval:** the test now counts repeats over all five of its games together. It passed 400 of 400 repeated runs.
7. **The first CI run failed on the hidden-tab test, through a fault in the test page.** Chrome wakes a slowed page once a minute at fixed times, and the page counted only waits that had ended, so at some starting points it measured too little (18 s in CI, 11 s when repeated here). It now counts the wait still running: 39 s or more at six starting points spread over a minute. TurnNet was not at fault; the tab stayed connected each time.

**Deviations**

- The size-optimised build profile and `turnnet-peer`'s new test options (`--invite-only`, `--invite-ttl`, `--invite-revoked`) were not in the plan.
- The simulator's existing fault-schedule test file gained the mixed schedules. The old schedules and checks are unchanged. The only other existing test edited is the same-room one of finding 6.
- Chrome slows hidden pages after 10 s in the tests instead of 5 min, to keep a run at about 90 s.
- The M35 to M38 tests for reload, host loss and network change in a real tab are not part of M34 and do not exist yet.

**CI (added later the same day):** the `web` job and all others pass on the pull request, on its second run (finding 7).

**Not tested:** Android on an emulator or device; the longer Docker Internet fault, soak and IPv6 runs; any other browser; a visible (not headless) Chrome; any phone; page reload, host loss or a network change with a real tab in the game (M36, M37). No M34 test used Iroh's public relays; finding 1 took one connection check against them, without a game.

### M35 — The TypeScript SDK

**Needs:** Q-1, Q-7, Q-8 (all answered). **Done**; results under "M35 as built" below.

#### M35 work list (prepared 2026-12-31)

**Starting point.** M34 is merged (PR 20) and its CI passed, the new `web` job included. M35 to M38 go on the branch `web-sdk`, cut from `main`, one commit per milestone and one pull request.

**Gaps found while preparing**

| # | Gap | What M35 does |
|---|---|---|
| 1 | **A browser player picked as a backup in a hidden-card game gets everyone's cards, then fails to join.** The host asks only the game's policy who may be a backup; nothing leaves out players who can never host. Reproduced in the simulator with a player that knows only the policy id and kind (P-2): as a non-backup it joins and plays; as a backup its join ends in `InvalidResponse` ("eligible but cannot rebuild the state"). M34 tested join-only players with open state only | Q-7, PRIV-009: step 1 below |
| 2 | **Skipping it can leave too few backups.** A policy that picks "the first two" players (the Integration Guide's own example) has only the host left as backup if the second is a browser player. If the host then drops, the game ends with `NoEligibleHost` although app players remain | Q-8, PRIV-010: `CommitContext` lists who can host |
| 3 | The browser build always joins with full replication, so a game with its own policy id is refused (`PolicyMismatch`) | policy id and kind become join options |
| 4 | The browser build has no size limits to set, so states over 1 MiB cannot arrive. The host and every player must raise the limit together | limits become start options, up to the 16 MiB cap |
| 5 | `turnnet-peer` has no hidden-card game to test against | a `--cards` option, using the simulator's `HiddenCards` rules and policy |
| 6 | There is no text form of an invite | base64url without padding, after the `#` of the link, which browsers do not send to the web server. Written down in `protocol.md`. An Android app makes the same text with Java's own `Base64.getUrlEncoder()`, so the Kotlin API does not change (P-8) |

**The API, as drafted before the build** (differences: "M35 as built"). Names, events, reasons and error codes follow the Kotlin SDK.

```ts
const turnnet = await TurnNet.start({ relays: ["https://relay.example"], limits });
const session = await turnnet.joinInvite({ appId, invite, policy, displayMetadata });

session.snapshot                      // the session now: players, host, my view of the state
session.onSnapshot(f)                 // each on… returns a function that unsubscribes
session.onEvent(f)                    // typed: { type: "ActionCommitted", actionId, commitIndex }
session.onDiagnostic(f)
session.submitAction(bytes, actionId) // actionId optional; the outcome comes as an event
session.leave()
await session.stopped

turnnet.relayReady
await turnnet.shutdown()

inviteToText(bytes)   inviteFromText(text)   decodeInvite(bytes)
```

- `policy` is `{ id, kind }`; without it, full replication. A state has `publicState` and `privateState`. If recovery material ever arrives, the SDK does not hand it to the page.
- Ids are hex text as in Kotlin; counters are plain numbers.
- Page events are wired inside the SDK: becoming visible, returning from the back/forward cache and coming online each trigger an immediate redial; going online or changing network also calls `network_changed`.
- No new Rust dependency: events and snapshots cross as JSON made of ids, numbers and fixed names; states and actions cross as bytes.

**Build order**

| Step | Work | Proven by |
|---|---|---|
| 1 | **Core, PRIV-009:** a member who has never said it can host is left out of the eligible list and gets no recovery material, wherever a state is built (join, commit, state sync, first commit of a new host). A phone in the background has said so before, so nothing changes for it. No wire change | simulator with hidden cards at 2, 4 and 8, several seeds, with faults: join-only players in every join position, a host change, a reconnect; their cards-only view checked in every delivered frame; existing tests unedited |
| 2 | `turnnet-peer --cards`; the raw browser API gains policy, limits, metadata, action ids and typed events | a Rust test that every event, reason and diagnostic has a name in the browser API |
| 3 | The TypeScript package in `bindings/web/js` (TypeScript 7.1.2, exact version in the lock file); the test page moves onto it | strict compile; the 23 existing Chrome tests pass through the SDK |
| 4 | The Chrome tests of the table below | that table |
| 5 | Docs, "as built", all checks of §6 | |

**Build:** `start`, `joinInvite`, `submitAction`, `leave`, `shutdown`; the live snapshot, events and diagnostics; typed errors; invites to and from link text; page visibility and network changes handled automatically; the test page.

**Tests, in Chrome**

| Area | What is checked |
|---|---|
| Every call | works, and fails cleanly in each wrong situation: before start, twice, after leaving, after shutdown |
| Player counts | one tab plus desktop players at 2, 4 and 8; then as many tabs as possible (7 tabs and 1 desktop host at 8) |
| Exactly-once moves | double clicks and repeated ids apply once; stale and rejected moves are reported with their reason |
| Hidden cards | a tab receives only its own view; other players' cards never appear in anything the page can read |
| Limits | 1 MiB and 16 MiB states arrive intact; oversize actions refused |
| Page errors | an exception in the page's event handler does not end the session |
| Types | the TypeScript declarations compile in strict mode and match the real behaviour |

**Exit:** all pass, and you can open the test page and join a game from a link.

#### M35 as built: results and deviations

**Built**

- **Core:** browser players are never backups (PRIV-009), and a policy sees who can host (PRIV-010). `JoinOnlyPolicy` is the policy of a player who knows only its id and kind.
- **`turnnet-peer --cards true`:** the hidden-card game on the desktop.
- **The TypeScript SDK** in `bindings/web/js`, on a typed Rust layer. How to use it: `bindings/web/README.md`. The browser part is 2.76 MB, 1.10 MB compressed, as in M34.
- **Types held to the Rust side:** the lists of names and one sample of every event, diagnostic and snapshot are generated from Rust. `cargo test` fails when they are out of date, and the build fails when the TypeScript types do not describe them exactly, in either direction. A small game is also compiled against the finished package, with deliberate mistakes that the types must catch.

**Bug found and fixed, on every platform.** A member's action of nearly 64 KiB passed the size check but did not fit its 64 KiB message with the envelope. It was never sent, and the game never got an answer. Such an action now gets `PayloadTooLarge` at once: the most a member can send is 65,024 bytes. Nothing that arrived before is refused, and the wire format is unchanged.

**Tests**

| What | Result |
|---|---|
| Rust, all | 439 passed, 0 failed; with `unredacted-debug` 436 passed, 0 failed; 9 not run in each (seven long soak runs, a debug helper, and one test over public relays) |
| Simulator, new: hidden cards with browser players at 2, 4 and 8, several seeds, faults, host change | pass; with the core fix taken out, 2 of the 4 fail |
| Simulator, new: the action size limit at 2, 4 and 8 | pass |
| Kotlin | 82 passed, 2 of them new: the policy skips a player who cannot host, and the host's death, at 4 and 8 |
| Chrome | 46 passed: the 23 of M34 through the SDK, and 23 new |

The Chrome tests cover the table above. For hidden cards, each test searches the page's whole WebAssembly memory for other players' cards at 2, 4 and 8 players, and finds only the page's own. One further test kills the host of a card game with a tab in it: a desktop player takes over and the tab keeps its hand.

**Deviations**

1. **Limits are two plain start options,** `maxStateBytes` and `maxActionBytes`, not a `limits` object.
2. **`relays: "IrohPublic"`** names Iroh's free relays, instead of a special text in the list.
3. **Going to the background is also told to the session,** not only coming back.
4. **"Before start" is not a wrong call that can happen:** a session only comes from `joinInvite`, and that only from `start`. The types refuse anything else.
5. **One existing test file changed:** `sim/tests/hidden_state.rs` builds a `CommitContext` by hand and needed the new field. Games whose own Rust tests do that need it too. Kotlin has a default for it.
6. **The host-death test with cards** was planned for M36; one case of it is here already.
7. **CI:** the `web` job runs `npm ci` before the build, which now needs TypeScript. That change has not run on GitHub yet.

**Known:** a connection event can come before `SessionJoined`, so a game must wait for that event and not take the first one. A host that dropped out keeps its backup's place until the game removes it (Integration Guide §7).

**Not tested:** the offline and Docker suites (due at M38); other browsers and phones (M37); Android on an emulator or device; page reload and network loss with a real tab (M36); Wi-Fi to mobile data in a browser (M37).

### M36 — Recovery

**Needs:** Q-4 (answered).

#### M36 notes (prepared 2026-12-31)

- **Seat storage (Q-4, REC-014):** the tab's session storage. Saved after joining and after each commit, removed on leaving and at the end of the session. The recovery blob holds this player's view of the state, and session storage is limited (about 5 MB in Chrome, as text), so a large state may not fit: the SDK reports that and the game goes on without a saved seat.
- **A duplicated tab copies session storage**, so the browser lock of P-7 is needed even though the storage belongs to one tab.
- **Already there:** `restore` in the runtime (hosting blobs must be refused, P-3). Not exposed to JavaScript yet.
- **The test setup needs:** a relay that can be stopped and restarted on the same port (`startRelay(port)` can), killing a desktop host (`Peer.kill` can), and turning a tab's network off (Playwright's `setOffline`; whether it cuts an open relay connection has to be checked first).

**Build:** saving and restoring a seat, one tab per seat (P-7), automatic reconnect on return.

**Tests, in Chrome with desktop players, at 2, 4 and 8 unless noted**

| Event | Expected result |
|---|---|
| Host's process killed | an app player takes over; every tab follows and the game goes on, with hidden cards intact (4 and 8 players) |
| Host killed, only browser players left | every tab gets a clear "no player can host" ending within 60 s, never a hang. **A tab left alone: within 90 s.** It is told after 23 s, then waits a minute for the host to return and ends after 83 s (C-7; found in M34). The owner decided on 2026-12-31 that this stays |
| Page reloaded at a random moment, 20 times | same seat, no lost or repeated move |
| Page reloaded while the host is changing | same seat with the new host |
| Network off for 5 s, 30 s and 2 min | reconnects and catches up if the game kept the seat; otherwise a clear message |
| Relay restarted; one of two relays lost | all reconnect; no player is lost |
| Tab hidden for 7 min; tab frozen for 2 min | back in play within 10 s of return |
| Tab duplicated, or the seat opened twice | the second tab is refused; the first keeps playing |
| Saved seat damaged, from a host, or too large to store | refused or reported with a clear error |
| Long mixed run: 30 min of random reloads, cuts and host deaths at 8 players | all remaining players finish with the same state hash |

**Exit:** all pass on three full runs in a row.

#### M36 as built: results and deviations

**Built**

- **The TypeScript SDK gains** `TurnNet.restore`, `TurnNet.forgetSeat`, `session.seatSaved`, the error `SeatInUse` and the diagnostic `SeatNotSaved`. How to use them: `bindings/web/README.md`. How it works: `recovery.md` §5.2.
- **The shared Iroh runtime** changes only in its browser build: `restore` is there and refuses a host's seat, and `relay_connected` is new. Desktop, Android, the core and the wire format are unchanged.

**Problem found and fixed: a slow return after a longer time offline.** A tab that was offline for 30 s took 41 s to play again. Iroh waits longer and longer between attempts to reach a lost relay and does not hurry when the network returns. Now, if the relay is not back 1 s after the page is, the SDK moves the session to a new connection, restored from the seat, without the game noticing. The same tab now plays again after about 1 s.

**Tests**

| What | Result |
|---|---|
| Chrome, the whole suite, three runs in a row | 74 passed, 0 failed, each time (3.9 min a run). An earlier set of three failed 2 tests each time, through a mistake in the test page |
| Reload at 2, 4 and 8; 20 reloads at random moments; 1 MiB state | same seat and hand, no move lost or repeated |
| Host killed at 4 and 8, also with tabs reloaded during the change | an app player takes over, the game is finished with hands intact |
| Host killed, only tabs left | 3 or 7 tabs: a clear end after 32 to 34 s (limit 60 s). One tab: 83 s (limit 90 s) |
| Offline for 5 s, 30 s, 2 min | next move after about 1 s each (limit 10 s). After 2 min the session had already ended (`ReconnectFailed` after 60 s), and the page came back by calling `restore`: a game has to do that itself |
| Removed while away | told `Removed` |
| Relay restarted; the relay everyone uses lost, with a second one there | next move after 2 to 6 s; 30 to 45 s, at times 60 s in Firefox (M38, finding 5). No player removed (the host waits 90 s in the second test) |
| Tab hidden for 7 min; tab frozen for 7 min | next move after 12 ms; 86 ms (limit 10 s) |
| Duplicated tab; seat damaged, a host's, or too large | refused or reported as planned; the first tab plays on |
| 30 min mixed at 8 players (4 desktops, 4 tabs), three seeds | all pass: 999 reloads, 700 cuts of 1 to 25 s and 6 host deaths in total; all remaining players end with the same state and no card twice |
| Rust; with `unredacted-debug`; Kotlin; Android unit tests | 439; 436; 82; 6 passed, 0 failed |

**Deviations**

1. **The seat is kept when only the contact was lost** (`ReconnectFailed`, `NoSurvivors`, `NoEligibleHost`). The notes above said it is removed at every end. A player who was offline for too long can now still try again.
2. **The new connection after an offline spell** was not planned; see above.
3. **Two host deaths per mixed run,** so that an app player who can host remains to the end.
4. **The normal suite plays the mixed game for one minute.** The 30 minutes run when asked: `TN_MIXED_MIN=30`.
5. **The 30-minute runs and the 7-minute hidden and frozen runs came before the last small fix:** a session that ran out of time during the change of connection could have reported its end and then gone on. That moment lasts milliseconds and has no test of its own. The three full runs include the fix.

**Known:** losing the relay in use stops a game for 30 to 45 s, and at times 60 s in Firefox (M38, finding 5), although a second one is there. Iroh takes that long to change relays on every platform: two desktop players alone took 49 s here, and Phase 4 measured 30 to 43 s. A game that removes players sooner than after 90 s may lose some.

The seat grows by about 300 bytes with every move, and session storage holds about 5 MB. With a small state that is well over 10,000 moves. A game whose seat no longer fits goes on, and `seatSaved` and `SeatNotSaved` tell it.

**Not tested:** other browsers and phones, and Wi-Fi to mobile data (M37); a real network loss (the tests use Chrome's own offline switch); the offline and Docker suites (due at M38); Android on an emulator or device.

### M37 — Real networks, Android phones and Firefox

**Needs:** your Android phones; Firefox; for some phone tests, a free HTTPS address (below).

**Address of the test page.** Browsers allow a saved seat only on HTTPS or on `localhost`. No domain is needed before M39:

| Where | Address | Good for |
|---|---|---|
| This machine, Chrome and Firefox | `localhost` | everything on desktop |
| Android phone on a USB cable | `localhost`, forwarded by `adb reverse` | joining, reload, switching between Wi-Fi and mobile data |
| Android phone without a cable | GitHub Pages of this repository, free and HTTPS (approved by the owner, 2026-12-31). The page is public and holds only the counter test game | screen lock and battery (a charging phone sleeps differently), joining by a shared link |

Iroh's free relays already have HTTPS addresses. A later move to a domain changes only the page's address; seats saved under the old address are not carried over.

**Build:** Firefox in the automated tests as far as it allows, a test page that phones can open, a step-by-step checklist, and fixes for what is found.

**Tests, by hand, through Iroh's free relays**

| Who | What |
|---|---|
| Android phone, Chrome | join by link from mobile data and from Wi-Fi; switch between them mid-game; lock the screen for 1 min; reload |
| Android phone, Firefox | the same |
| Desktop Chrome and Firefox | join, play, reload, sleep the computer for 2 min |
| Mixed game | an Android app host, a desktop player and browser players together, at 4 and 8; the host's app is closed mid-game |
| Measurements | data used per minute, join time, memory and battery on one phone |

**Exit:** a table of every device and browser with pass, fail or **not tested**. Rows that need your devices are run by you from the checklist, and are not marked done before.

#### M37 as built so far: results and deviations

**Not finished:** the hand tests in [Web_Hand_Test_Checklist.md](Web_Hand_Test_Checklist.md) are open.

**Built**

- **Firefox runs the same automated tests as Chrome**, except the two for hidden and frozen tabs.
- **A page for phones** (`bindings/web/hand-test`): opens from a link, shows the game and how long each return took, and sends nothing anywhere but to the game. One command hosts a game over Iroh's public relays and prints the links.
- **The offline fix** below (`js/src/socket.ts`). No change to the API, the wire format, Rust, desktop or Android.

**Findings**

1. **Coming back after 2 min offline took 40 s in Firefox.** After every failed attempt Firefox makes a page wait 1.5 times longer before it may connect to that server again, and Iroh keeps trying while the player is offline. The SDK now refuses those attempts itself while the browser says it is offline, except one every 90 s in case the browser is wrong. The next move comes about 1 s after the network returns, after 5, 30, 120 and 300 s offline, in both browsers.
2. **A relay that is down while the player is online is slower.** After 60 s without a relay, play went on after 25 s in Chrome and 51 s in Firefox. The browser cannot tell that case from a slow network, so the fix above does not help. A relay that only restarts costs a few seconds.
3. **One test was at fault, not Firefox:** in "leaving forgets the seat" the other players had finished the game before Firefox had reloaded. They now play slower.

**Measured** (Chrome, one move a second, counter game): a browser player sends and receives 59 KB a minute at 2 players, 61 at 4 and 95 at 8. Memory: 2 MB WebAssembly, 3 MB JavaScript. Over Iroh's public relay in Asia both browsers were in the game about 2 s after opening the link.

**Results of the automated part**

| Checks | Result |
|---|---|
| Browser tests | Chrome 78 passed, Firefox 76 passed, two full runs in a row each. The first Firefox run, before the fix, failed 2 of 72 (findings 1 and 3) |
| Rust | 439 passed, 0 failed, 9 ignored; with `unredacted-debug` 436 passed, 0 failed, 9 ignored; formatting and lints clean |
| The public page | both browsers joined, played and came back to their seat after a reload, over Iroh's public relay |

**Test page:** <https://themane.github.io/turnnet/>, on the branch `gh-pages`, updated by `bindings/web/hand-test/publish.sh`. The branch holds the page and the built SDK, nothing else.

**Deviations:** the build now removes this machine's folder names from the WebAssembly file, which every player downloads. The browser job on GitHub (Q-3) also installs Firefox and runs its tests (approved by the owner, 2026-12-31); it has passed there since (PR 21).

**Not tested:** anything on a phone; a hidden or locked page in Firefox (Playwright's Firefox always counts as visible); a sleeping computer; the Android app as host with browser players; battery; other browsers (PLAT-003). Kotlin and Android tests were not run again, because nothing they use has changed since M36.

### M38 — Package, docs, acceptance

**Build:** an npm package file (`.tgz`) that a game installs locally, as PKG-001 does for Kotlin; nothing is published to a public registry without your approval. A web chapter in the Game Integration Guide, which tells games that share links to create invite-only sessions (`RequireCapability`): an open session, the default, also admits someone with an expired or revoked invite; `Session_API.md`, `protocol.md` and READMEs updated.

**Tests**

| Area | What is checked |
|---|---|
| Packaging | a separate project installs only the package, builds for production with Vite, and plays a game in Chrome |
| Versions | the build fails if `wasm-bindgen` and its tool differ; app and web SDK report the same TurnNet version |
| Guide | the guide's example code is compiled and run by a test |
| Everything | all browser suites, the four cargo checks, Kotlin tests, the offline test, and the Docker LAN and Internet suites |

**Exit:** all pass; "as built" sections complete; a plain summary of what was and was not tested. **You decide whether to buy the server.**

#### M38 as built: results and deviations (2027-01-01)

**Built**

- **The package file** (PKG-004): `build.sh` now also packs `turnnet-web-0.1.0-SNAPSHOT.tgz` (1.1 MB): the SDK, its types, a README and the licences. It is not published anywhere.
- **A game project of its own** (`bindings/web/consumer-check/game`), which knows only that file. The test copies it outside the repository, installs, builds it with Vite and plays it by clicking its buttons.
- **The web chapter of the Integration Guide** (§17). Its code is that game, and a test compares the two. The Kotlin code for hosting and making the link is compiled and run as well.
- **One version** for the web, Kotlin and Android SDKs, held by a test. The web package was `0.1.0-snapshot` and is now `0.1.0-SNAPSHOT` like the others.
- `Session_API.md` §12, `protocol.md` §5.1, Implementation Spec §62.3, AI Context, Decisions and the READMEs.

No change to the SDK's API, the Rust runtime or the wire format.

**Found by the tests, all in the new example, test or guide code**

1. The example page waited for a new player when one was removed for good, so the game stood still after a host loss. It now waits only before the first move.
2. The guide's first Kotlin code did not compile.
3. `npm ci` does not notice a new SDK file under the same version: it silently keeps the old one. The guide says to install the file again after every build.
4. The host-loss test first failed in 3 of 6 runs, through two faults in the test's own players. Corrected, it passed 6 of 6.

**Found by the long runs, in code this milestone did not change**

5. **Changing relays can take 60 s in Firefox, not about 40 s.** "The relay in use is lost" failed once in a full run: a tab was not back within the test's 60 s. Repeated 48 times with Docker loading the machine and a longer limit, every tab came back, after about 30, 40 or 60 s; 13 of 96 needed 60.3 s. Without that load, 28 of 28 were back within 46 s. Nobody is stuck, but a game that removes players after 60 s can lose one. The owner raised the test's limit from 60 to 90 s (2027-01-01); its host now also waits 90 s before removing a player. The guide says so too.
6. **HM-021 shows up more often than noted.** The offline soak flagged one round in each of three runs (3 of 29 rounds; the Decisions file says about 1 in 27). Each time one player was changing its address as the game ended, had the same final state as the others, and ended with `NoSurvivors`.
7. **A 16 MiB state is slow in Firefox on a weak computer.** GitHub's browser job failed twice on "a 16 MiB state arrives intact" (`main` after PR 21, then PR 22): the games were still moving, at move 6 and 7 of 8, when the test's 30 s ran out. Every move sends the whole state. With two processor cores and two games at once it takes 43 to 46 s here, about 20 s without that limit, and the state arrives intact each time. The test now waits 90 s. Nothing in the SDK changed.

**Results**

| Checks | Result |
|---|---|
| Rust | 440 passed, 0 failed, 9 ignored; with `unredacted-debug` 437 passed, 0 failed, 9 ignored; formatting and lints clean, browser build included |
| Kotlin/JVM; Android | 82 passed; the library, unit tests, sample app and release build with R8 |
| No-network test (`iroh/offline-test.sh`) | 140 passed |
| Package check | 30 passed in Chrome and Firefox together: games of 2, 4 and 8, reload, old and broken links, leaving, Vite's development server, a desktop Kotlin app hosting 1, 3 and 7 browser players, and that app closed mid-game |
| Browser suites | Chrome 78 passed, Firefox 76 passed, with the 90 s limit. The full run before it, with 60 s, failed 1 Firefox test (finding 5) |
| Docker `play`, `faults`, `discover`, `internet` | all passed |
| Docker `offline` | **1 check failed** in the full run (finding 6), all others passed |

**Deviations**

- The games with an app host on the Kotlin SDK run on the dev machine only (`TN_KOTLIN=1`), not on GitHub: the browser job there has no Kotlin build. Its new step runs the rest of the package check (approved with Q-3).
- That a build with another `wasm-bindgen` version stops was checked already; it now has a test.
- Work on M39 was not started (owner's choice, §3).

**Not tested:** anything on a phone (M37's checklist); the Android app itself as host for browser players (a desktop app on the same Kotlin SDK was); build tools other than Vite; Vite with a UI framework; browsers other than Chrome and Firefox; Android on an emulator or device.

### M39 — Your own relay and launch check

**Needs:** the server and domain; the wire freeze (M32) done.

**Build:** a written setup guide and configuration for `iroh-relay` 1.7 (HTTPS certificate, **UDP port 7842 open** so that devices can measure the relay (M34 finding), restart after a crash or reboot, traffic limits per player). No access tokens (Q-9).

**Tests**

| Area | What is checked |
|---|---|
| Your relay | the M33, M35 and M36 Chrome suites and the M37 mixed game, on your server |
| Restart | the server reboots mid-game; players reconnect |
| Load | several 8-player relayed games at once for an hour; data and memory recorded, to size the server |
| No leftovers | the release configuration contains no free public relay |

**Exit:** all pass on your relay, for app and browser players.

---

## 6. Checks at every milestone

- `cargo fmt --all --check`
- `cargo clippy --workspace --all-targets -- -D warnings`, and the same for the browser target
- `cargo test --workspace`, and again with `--features turnnet-core/unredacted-debug`
- the Kotlin/JVM tests; from M34, the Chrome tests

The slow suites (offline test, Docker LAN and Internet) run at **M34**, because the shared runtime changes there, and at **M38**.

Work happens on one branch with one commit per milestone. M34 was merged by itself (PR 20); M35–M38 share the branch `web-sdk` and one pull request. M33 is a separate trial; M39 follows later. Commits only when you ask. Each milestone ends with an "as built: deviations" section here.

---

## 7. Risks

| Risk | What we do |
|---|---|
| The browser build fails for a reason not visible in the source | M33 finds out first, before anything else is built |
| Hidden tabs drop out of games | measured in M33; a worker is the fallback. Phones may still freeze the page, so quick reconnect matters more |
| A game with one app player ends if that player leaves for good | agreed limit. The guide tells games to warn players; the SDK reports the ending clearly |
| Free relays slow down, change or go away during development | automated tests do not depend on them. They only officially support the latest Iroh release, which 1.7.0 is today |
| Browser games use more relay data than app games | measured in M37 and M39 before the server is sized |
| Changing the shared runtime breaks desktop or Android | their existing tests run unedited at every milestone |
| Firefox differs from Chrome | tested in M37, automatically where possible and by hand on a phone |
| Players open the game in Safari or another browser | not tested (PLAT-003); the guide names the supported browsers |

---

## 8. Next

1. M37: the owner's hand tests in [Web_Hand_Test_Checklist.md](Web_Hand_Test_Checklist.md), then fixes for what they find.
2. The wire freeze (M29 to M32, `Wire_Freeze_Plan.md`), which waits for the owner's answers and comes before M39.
3. M39, once the server is bought.
