---
document: turnnet_v2_phase5_6_android_implementation_plan
version: 1.0
status: approved
date: 2026-12-22
working_name: TurnNet
derived_from:
  - Turn_Based_Multiplayer_Harness_V2_Decisions.md
  - Turn_Based_Multiplayer_Harness_V2_Implementation_Spec.md
  - Turn_Based_Multiplayer_Harness_V2_AI_Context.md
  - Phase4_Implementation_Plan.md
scope: phase_5_and_6_android
---

# TurnNet V2 - Phase 5 and 6 Implementation Plan (Android)

This plan covers **Phase 5 (mobile SDK) and Phase 6 (same room) for Android**, Implementation Spec §64 steps 33, 34, 36–37 (Android parts) and 38–41 (Android parts). The owner chose on 2026-12-22 to plan them together for Android, with iOS after them (Decisions ROAD-005, amending the order of ROAD-004). The owner also required that **desktop apps stay supported** next to Android, with iOS later (Decisions PLAT-001).

Goal: **a game on Android phones plays 2–8 players over Local LAN, the Internet and same-room (Nearby, with Wi-Fi Aware as fallback), with host migration and reconnect, through a Kotlin SDK. Every desktop use that works today keeps working.**

Precedence: the V2 Decisions file > the V2 Implementation Spec > this plan. Items marked **[P-n]** are design choices this plan proposes; **[Q-n]** are questions the owner must answer before the code that needs them (PROC-001). Both are in §2.

Milestones continue the numbering: **M20–M28**.

---

## 1. Scope

### In scope

1. **Bindings (step 33).** A new crate that exposes the `turnnet-iroh` runtime (API-001) to Kotlin through a C ABI [P-1, P-2, Q-2].
2. **Kotlin SDK.** A plain-JVM Kotlin facade (usable by desktop JVM apps too) and an Android library (AAR) on top of it [P-1].
3. **Android Iroh integration (step 34).** Native libraries for Android, Android network callbacks to Iroh (IROH-010), multicast for mDNS, app lifecycle to `SetLifecycle` (Spec §48) [P-4, P-5].
4. **Android device matrix for `LOCAL_LAN` and `INTERNET` (steps 36–37, Android parts; Spec §58).** On the owner's phones, mixed with desktop `turnnet-peer` processes to reach 8 players [Q-6].
5. **A platform link seam and the `SAME_ROOM` profile.** The Rust driver runs the session; the Kotlin side supplies links for transports that only exist in the OS (Nearby, Wi-Fi Aware) [P-6, P-7, Q-7].
6. **Google Nearby adapter (`P2P_CLUSTER`) and its migration and reconnect (steps 38–39; ROOM-001, ROOM-002)** [P-8, Q-8].
7. **Wi-Fi Aware adapter and fallback (step 40; ROOM-003 to ROOM-005)** [P-9].
8. **Android same-room device matrix (step 41, Android↔Android only; ROOM-006).**
9. **A sample and test app** with a diagnostics screen (Spec §62.1).

### Out of scope here

- **iOS**: Swift facade, iOS Iroh lifecycle, Android↔iOS tests. They come after this plan (ROAD-005); the owner has a Mac and an iPhone for them (TEST-015). The bindings choice (UniFFI, Q-2) keeps Swift possible.
- Game features of any kind (SCOPE-008, SCOPE-009): no lobbies, chat, timers, matchmaking.
- `P2P_STAR`, unless measurements on phones justify it (ROOM-002); that would be asked.
- Phase 7 hardening, the wire and hash freeze (Phase 4 Q-5, still open), publishing the AAR to a public repository.
- A public hand-written C header for C/C++/C# desktop engines, unless Q-1 asks for it.

---

## 2. Decisions and proposals

### Already decided (do not reopen)

| ID | What it fixes for this plan |
|---|---|
| ROAD-002, TEST-011, TEST-015 | Android is the first phone platform. Test devices: Android phones and tablets, an iPhone, a Mac and a Windows machine. |
| ROAD-005 | One Android plan for Phases 5 and 6; iOS after it. |
| PLAT-001 | Desktop apps stay supported (Linux, Windows, macOS; Rust and Kotlin/JVM apps); Android now; iOS later. |
| TOOL-001 | The owner installs tools. Before a milestone that needs something new, the owner gets the list with commands; nothing is installed on the owner's machines without that. |
| ARCH-002, ARCH-004 | Kotlin facade and native same-room adapters in Kotlin; Iroh embedded in TurnNet Rust; games never use Iroh or `iroh-ffi` directly. |
| ARCH-008, API-001 | Every transport feeds the one deterministic session core; TurnNet ships the driver loop; the Android wrapper never writes it. |
| IROH-008 | Nearby and Wi-Fi Aware are native link adapters, not Iroh custom transports. |
| IROH-010 | Android network changes are passed to Iroh; Android networking context is set up before the endpoint exists. |
| MODE-004, MODE-005 | Same session protocol on all three profiles; the profile is chosen explicitly, no racing between transports. |
| ROOM-001 to ROOM-006 | Nearby first, `P2P_CLUSTER` by default; Wi-Fi Aware when Nearby is unavailable, blocked or fails; Aware is direct P2P, not LAN; feature detection; Android↔Android first. |
| REL-007 | `Lifecycle::Background` makes a device not `host_capable`; a backgrounded host keeps its role while its links work. |
| SCOPE-010 | All three profiles, host migration with fencing and hidden-state recovery, 1 MiB default / 16 MiB cap state payloads. Same room must carry them too. |

### Proposals [P-n] (approve with the plan)

| ID | Proposal |
|---|---|
| **P-1** | **Layout.** New Rust crate `turnnet-ffi` in `bindings/ffi/` (workspace member). New Gradle build in `platform/` with three modules: `platform/kotlin` (`turnnet-kotlin`: the Kotlin facade and generated bindings, plain JVM, no Android dependency, so desktop JVM apps can use it too), `platform/android` (`turnnet-android`, an AAR: native libraries, network and lifecycle helpers, permissions, Nearby and Wi-Fi Aware adapters) and `platform/android/sample` (test app). Device scripts in `platform/android/device-tests/`. Follows Spec §63. `core/`, `iroh/`, `sim/` and `peer/` keep their places. |
| **P-2** | **The FFI exposes the runtime, not the core.** Kotlin gets `TurnNetRuntime` and `SessionHandle` as they are in Rust (start, create, join by invite, idle and discover, restore, commands, events, diagnostics, snapshots, recovery and resume blobs). Rust `async` methods become Kotlin `suspend` functions; the event stream becomes a Kotlin `Flow`. The game adapter and replication policy are Kotlin interfaces the Rust driver calls on its own thread, so they must be quick and must not block; an exception thrown in them is turned into a rejected action or a failed commit, never a crash. The trusted full-replication policy is built in. State and actions stay opaque byte arrays (ARCH-006). |
| **P-3** | **One Tokio runtime per process**, owned by `turnnet-ffi`, with two worker threads. Desktop Rust apps are unaffected: they keep using `turnnet-iroh` with their own runtime. |
| **P-4** | **Android networking.** A `ConnectivityManager` network callback calls a new `TurnNetRuntime::network_changed()` (Rust, additive), which calls Iroh's `Endpoint::network_change()`. Route changes then flow as today (REC-012). A Wi-Fi multicast lock is held only while LAN discovery or advertising runs (Android drops mDNS packets without it). The manifest asks for `INTERNET`, `ACCESS_NETWORK_STATE` and `CHANGE_WIFI_MULTICAST_STATE`. Android's newer local-network permission is checked on the owner's phones in M22. |
| **P-5** | **Lifecycle.** The app process moving to the background or foreground (AndroidX `ProcessLifecycleOwner`) becomes `SetLifecycle` (REL-007). No foreground service and no promise of play in the background (Spec §48). Saving recovery blobs stays with the app; the SDK gives `exportRecoveryBlob()` and the sample app shows how. |
| **P-6** | **The platform link seam (for Q-7).** A new `Profile::SameRoom(PlatformTransport)` in `turnnet-iroh`, where `PlatformTransport` is a trait the Kotlin adapter implements through the FFI: advertise, discover, connect a route, send bytes, send a state stream, close. It reports back link up and down, bytes received, streams received and endpoints found and lost. These map one to one onto the core's existing `Input`/`Output` (`LinkUp`, `Frame`, `StreamFrame`, `Discovery`, `Connect`, `Send`, `SendStream`, `Advertise`, `Discover`). The driver's link handling moves behind an internal trait so the same driver runs Iroh links or platform links. The public desktop API changes only by the new variant. A Rust fake `PlatformTransport` with faults gives in-process tests at 2–8 players on desktop. |
| **P-7** | **Same-room routes and identity.** `TransportKind::Nearby` and `WifiAware` already exist in the wire enum. Each runtime picks a random 16-byte transport identity at start; it is the route's `transport_identity`, and the adapter carries it in its advertisement. Unlike an Iroh `EndpointId` it is not a cryptographic proof, so admission rests on what already protects members: the join rules and reconnect secrets (Spec §43). `PlayProfile::SameRoom` becomes value 3 of the existing `play_profile` field. A new `PlatformAddress` message holds the adapter's dialing data. Both are **additive wire changes**. |
| **P-8** | **Nearby mapping.** Strategy `P2P_CLUSTER`; a service id derived from `app_id`. The host advertises the session (sanitized metadata only, INV-006). Members keep advertising their identity while in a session, so mesh dials, reconnects and a new host after migration can find them (Spec §34). Discovery runs only while joining or while a link is missing. Control frames go as `BYTES` payloads, split to fit Nearby's byte-payload limit; the core already reassembles frames from any chunking. State transfers go as `STREAM` payloads (`Output::SendStream`). Whether `BYTES` payloads arrive in order is checked on phones in M25; if not, the adapter adds a sequence number. |
| **P-9** | **Wi-Fi Aware mapping.** Publish and subscribe for discovery; a data path per link with a passphrase exchanged in the discovery messages, and Aware pairing where the OS supports it (Spec §50.2); then a TCP socket over that path carrying length-prefixed frames as on Iroh. Used only when Nearby is unsupported, unavailable, blocked by permissions or fails at session start (ROOM-003, MODE-005). Feature detection uses `FEATURE_WIFI_AWARE`, `isAvailable()` and the free data-path count. Unsupported devices get a clear error, never a hang (ROOM-005). |
| **P-10** | **Desktop guarantee (PLAT-001).** `turnnet-core` and `turnnet-iroh` change only by additions (new enum variants, new methods). Their existing tests run unchanged. Every milestone runs all desktop checks of §4 and must pass them before it counts as done. A desktop `turnnet-peer` joins phone-hosted LAN and Internet games in the device matrix, so desktop↔Android compatibility is tested, not assumed. |

### Questions for the owner [Q-n] (answer before the milestone that needs them)

| ID | Question | Options | Recommendation | Needed by |
|---|---|---|---|---|
| **Q-1** | **Desktop: which systems and which languages?** (PLAT-001) | Systems: (a) Linux only; (b) Linux, Windows and macOS. Languages: (i) Rust only, as today; (ii) also JVM/Kotlin desktop apps, through `turnnet-kotlin` (P-1); (iii) also C/C++/C# engines, which need a public C header. | Systems (b), with only Linux tested here (no Windows or macOS machine) and Windows/macOS built in CI (Q-4). Languages (i)+(ii); add (iii) when a game needs it. | M20 |
| **Q-2** | **How Kotlin calls Rust** | (a) **UniFFI** (Mozilla): generates the Kotlin layer over a C ABI, uses JNA, supports async and Kotlin-implemented interfaces, and later generates Swift too; Iroh's own Kotlin bindings use it. (b) A hand-written C ABI with hand-written JNI glue. (c) A hand-written C ABI used through JNA. | (a): the least hand-written unsafe code, and iOS later from the same definitions. Cost: one dependency and JNA in the Kotlin library. **Either way `turnnet-ffi` must allow unsafe code**, which the workspace forbids today (FFI entry points are unsafe by nature); only that crate, with no hand-written `unsafe` blocks under (a). | M20 |
| **Q-3** | **New dependencies and tools** | Rust: `uniffi` (0.32 or the latest at M20). Gradle: the Gradle wrapper, Kotlin, kotlinx-coroutines, JNA, AndroidX core and lifecycle, `play-services-nearby` (from M25), JUnit and AndroidX test. Dev machine (user-level, no `sudo`): Android NDK via `sdkmanager`, the Rust Android targets, `cargo-ndk`, and the JDK bundled with Android Studio. | Approve all. Nearby needs Google Play services on the phone; a phone without them can still use Wi-Fi Aware. | M20 (M25 for Nearby) |
| **Q-4** | **CI** | (a) One new job: Kotlin/JVM tests, and cross-compiling the native libraries for Android (no emulator); plus Windows and macOS `cargo test` jobs if Q-1 (b). (b) Also emulator tests in CI (slow, often flaky). (c) No new CI. | (a). | M20 |
| **Q-5** | **Android versions and CPUs** | `minSdk`: 26 (Android 8.0, where Wi-Fi Aware starts), 29 or 31. ABIs: `arm64-v8a` and `x86_64` (emulator), or also `armeabi-v7a` (old 32-bit phones; a bigger AAR). | `minSdk` 26, latest `targetSdk`; `arm64-v8a` and `x86_64`, adding `armeabi-v7a` only if one of your phones needs it. | M20 |
| **Q-6** | **Your phones** | How many Android phones, which models and Android versions? Which support Wi-Fi Aware? | LAN and Internet games at 8 mix phones with desktop `turnnet-peer` processes. Same room needs a phone per player, so it is tested at the number of phones you have, and every summary says what was not reached. | M22 (models), M23 (tests) |
| **Q-7** | **Where the same-room session loop runs** | (a) **In Rust** (P-6): Kotlin supplies links, the Rust driver runs everything else, as on Iroh. (b) Kotlin runs the core through a low-level FFI (inputs in, outputs out): the driver's timers, ordering and stream rules rewritten in Kotlin. (c) A second Rust driver crate for platform links, copied from `turnnet-iroh`. | (a): one driver, one set of tests, and it keeps API-001. Cost: an internal refactor of `turnnet-iroh`'s driver, proven by the existing tests unchanged (P-10). | M24 |
| **Q-8** | **Nearby connection approval** | (a) Accept Nearby connections automatically; Nearby's link encryption protects the bytes, and TurnNet's join rules and reconnect secrets decide membership. (b) Show Nearby's authentication digits to both players to compare before every connection. | (a): for 8 players a full mesh would mean comparing digits up to 28 times; TurnNet admission does not depend on the link's identity (P-7). | M25 |

### Answered by the owner (2026-12-22)

| ID | Answer | Recorded as |
|---|---|---|
| Q-1 | **Linux, Windows and macOS; Rust and Kotlin/JVM desktop apps.** No public C header for now. Windows and macOS are built and tested in CI and on the owner's Windows machine and Mac. | PLAT-001 |
| Q-2 | **UniFFI.** `turnnet-ffi` alone may allow unsafe code, with no hand-written `unsafe` blocks. | PLAN-P56-001 |
| Q-3 | **Approved.** The owner installs the tools from a list given before the milestone that needs them; Gradle and its libraries download on the first build. | TOOL-001, PLAN-P56-001 |
| Q-4 | **(a):** one Kotlin/JVM and Android cross-build job, plus Windows and macOS `cargo test` jobs. | PLAN-P56-001 |
| Q-5 | **`minSdk` 26, latest `targetSdk`; `arm64-v8a` and `x86_64`.** | PLAN-P56-001 |
| Q-6 | **Partly:** the owner has Android phones and tablets, an iPhone and a Mac. **Devices (2026-12-22): Samsung Galaxy S26 Ultra, Samsung Galaxy S21, a OnePlus phone, Samsung Galaxy Tab S8 Ultra** (4 Android devices: same room testable on devices at 2–4 players; 5–8 not reachable). Android versions and Wi-Fi Aware support: the device scripts report them. Tablets count as same-room devices. | TEST-015 |
| Q-7 | **(a):** the Rust driver runs same-room sessions; Kotlin supplies the links. | PLAN-P56-001 |
| Q-8 | **(a):** Nearby connections are accepted automatically; TurnNet's join rules and reconnect secrets decide membership. | PLAN-P56-001 |
| Plan | **Approved as written:** proposals P-1 to P-10, milestones M20 to M28. | PLAN-P56-001 |

Not a question yet: **if phones cannot hold a full mesh over Nearby or Wi-Fi Aware** (see §6), the M25 spike measures it first. The options then (for example host-only links in same room, or `P2P_STAR`) change the architecture and are put to the owner with the measurements before any code.

---

## 3. Repository layout after M28

```text
bindings/ffi/                 turnnet-ffi: UniFFI definitions over turnnet-iroh (P-1, P-2, Q-2)
iroh/src/
  runtime.rs                  Profile::SameRoom(PlatformTransport) (P-6), network_changed() (P-4)
  driver.rs                   link handling behind an internal trait (P-6)
  platform.rs                 PlatformTransport trait, platform links, fake transport for tests
core/                         PlayProfile::SameRoom; PlatformAddress in turnnet.proto (P-7)
platform/
  kotlin/                     turnnet-kotlin: Kotlin facade, generated bindings, JVM tests
  android/                    turnnet-android AAR: native libs, network/lifecycle, permissions,
                              nearby/, wifiaware/
  android/sample/             test app with diagnostics screen
  android/device-tests/       adb scripts for the phone matrix
docs/
  Phase5_6_Android_Implementation_Plan.md   this plan, with "as built" sections
```

---

## 4. Test plan

**Every milestone, desktop first (P-10):** `cargo fmt --all --check`; `cargo clippy --workspace --all-targets -- -D warnings`; `cargo test --workspace`; the same with `turnnet-core/unredacted-debug`; `iroh/offline-test.sh`; the Docker LAN suites (`play`, `faults`, `discover`, `offline`) and the Docker Internet suite (`internet.sh`). From M20 also the Kotlin/JVM tests.

| Area | Desktop, in-process (Rust and JVM) | Emulator | Phones |
|---|---|---|---|
| Bindings | every runtime call from Kotlin at 2–8 runtimes in one JVM, LAN and Internet (in-process relay); errors and refusals reach Kotlin as typed errors | the same tests on an `x86_64` emulator | — |
| Kotlin callbacks | game adapter rejects, exceptions in the adapter and policy, slow callbacks, hidden-state policy written in Kotlin (host migration with recovery material) | — | — |
| Limits | 1 MiB and 16 MiB states through Kotlin; oversize actions and states refused | — | 1 MiB at 8 on LAN |
| Network and lifecycle | `network_changed()` causes a route update | network on/off, background/foreground | Wi-Fi ↔ mobile data, airplane mode for a moment, background/foreground, process kill and restore from blob (Spec §58) |
| Local LAN | — | — | phones plus desktop peers on one Wi-Fi, 2, 4, 8; Internet cut at the router; host death on a phone and on a desktop |
| Internet | — | emulator through a relay on the dev machine | phones on mobile data and on Wi-Fi, through your relay or n0's (development only); direct and relayed paths |
| Platform seam | fake `PlatformTransport` at 2–8 with loss, duplication, delay, cuts, host death, reconnect, migration with hidden state | — | — |
| Nearby | — | — | discovery and join, 2 up to your phone count; host death and migration; intentional host transfer; disconnect and reconnect; no router and no Internet; large states over `STREAM` (Spec §60) |
| Wi-Fi Aware | fallback rules with the fake transport | unsupported device reports a clear error | availability detection; fallback when Nearby is blocked; join, reconnect, migration (Spec §60) |
| Desktop systems | `cargo test` on Windows and macOS in CI and on the owner's machines | — | a desktop peer on Windows or macOS joins a phone-hosted LAN game (M23) |
| Measurements | — | — | idle data, battery (`batterystats`), CPU, memory, migration and reconnect time at the largest count reached (Spec §61) |

Not tested in this plan: iOS (it comes after, on the owner's Mac and iPhone); same room beyond the number of Android devices the owner has; phones without Google Play services unless one is available; many phone makers' battery savers. Every summary says so.

---

## 5. Milestones

| M | Content | Exit check |
|---|---|---|
| M20 | Tools (Q-3); `turnnet-ffi` and `turnnet-kotlin` skeleton (P-1, P-2, P-3); native libraries cross-built for Android; CI job (Q-4) | Kotlin on the desktop JVM creates and joins a LAN game at 2–8 runtimes and plays; the same on the emulator; desktop checks unchanged |
| M21 | The whole Kotlin facade: sessions, invites, discovery, actions, events, diagnostics, recovery and resume blobs, Kotlin game adapter and policy; typed errors | JVM tests of every call, including the failure paths and the hidden-state policy, at 2, 4, 8 |
| M22 | `turnnet-android`: network callback (P-4), multicast lock, lifecycle (P-5), permission helpers; sample app with diagnostics screen | emulator tests of network and lifecycle; the sample app on a phone hosts and joins a LAN game with a desktop peer |
| M23 | Android device matrix, `LOCAL_LAN` and `INTERNET` (Spec §58); adb device scripts; measurements; **Phase 5 Android summary** | the phone rows of §4 for LAN and Internet pass at 2, 4 and 8 (phones plus desktop peers); what was not reached is listed |
| M24 | Platform seam (P-6); `SAME_ROOM` profile and routes (P-7, wire additions); fake transport | in-process at 2–8 with faults, migration and hidden state over the fake transport; Iroh suites unchanged |
| M25 | Nearby: first a spike on phones (mesh connections per phone, payload order and size); then the adapter (P-8) | spike results recorded and any mesh limit put to the owner; join and play over Nearby at 2 up to your phone count |
| M26 | Nearby migration and reconnect (step 39) | host death, intentional transfer, disconnect and reconnect, no router, at every count you can reach |
| M27 | Wi-Fi Aware adapter and fallback (P-9, step 40) | detection on every phone; fallback when Nearby is blocked; join, reconnect, migration on phones that support it |
| M28 | Same-room acceptance (Spec §65 "Same Room", Android only); docs sync; **Phases 5–6 Android summary** | every §65 same-room item ✅ or explained; then remind the owner of iOS (Mac needed) and Phase 7 |

Each milestone ends with an "as built: deviations" section here.

---

## 6. Risks

- **Full mesh over Nearby.** The core links every pair of members (7 links per phone at 8 players). Nearby's `P2P_CLUSTER` runs mostly over Bluetooth, which may hold far fewer simultaneous connections on a phone. M25 measures this first. If it fails, the fix changes the architecture and goes to the owner (§2).
- **Wi-Fi Aware data paths.** Phones support a limited, device-specific number of simultaneous Aware data paths (`getAvailableDataPathsCount`), possibly fewer than 7. Same treatment as the mesh risk.
- **Nearby payload limits.** Google's docs give different byte-payload limits for different versions (32 KB in the overview, about 1 MiB as `MAX_BYTES_DATA_SIZE`). The adapter reads the constant at run time and splits frames to fit; large states use `STREAM` payloads.
- **Iroh on Android.** Iroh supports Android and its network monitor uses netlink there. Android limits what apps may read through netlink, so M20 checks on the emulator and M22 on phones that Iroh sees address changes; the network callback (P-4) is the backup either way.
- **Phone makers' battery savers** may kill sockets or the app in the background beyond what stock Android does. Tested on the phones available; reported, not worked around.
- **Google Play services** is needed for Nearby. Phones without it fall back to Wi-Fi Aware, if they support it.
- **Testing reach.** Same room at 8 needs 8 Android devices (phones or tablets). With fewer, 8-player same-room play is not proven on devices, and every summary says so.
- **Windows and macOS are tested on the owner's machines, not this one.** The dev machine runs Linux; the Docker suites stay Linux-only. Runs there are done by the owner from commands given here, or by CI.

---

## Owner instructions for building M20–M28 (2026-12-22)

- **All of M20–M28 in one session, one commit per milestone, one PR for all of them.**
- **No phones are reachable from the dev machine during this work** (owner's answer, 2026-12-22). Everything is built, and tested on the desktop (JVM and in-process Rust) and on the `x86_64` emulator. The phone rows of §4 (the M23 matrix, the M25 Nearby spike, Wi-Fi Aware on devices, the §65 same-room acceptance) are delivered as device scripts and checklists, and marked **not tested** until the owner runs them.
- **The slow suites run at M23, M26 and M28 only** (owner's answer, 2026-12-22): `iroh/offline-test.sh`, the Docker LAN suites (`play`, `faults`, `discover`, `offline`), the Docker Internet suite (`internet.sh`) and the emulator runs. The four cargo checks and the Kotlin/JVM tests run at every milestone. This narrows P-10's "every milestone runs the Docker suites" for this build.

## M20 as built (2026-12-22)

Built on branch `phase5-6-android` (one branch for M20–M28, as the owner asked). No wire change, no core change.

**What exists**

- **`turnnet-ffi`** (`bindings/ffi/`, workspace member): UniFFI 0.33 proc-macro bindings over `turnnet-iroh`, built as a `cdylib` (and an `rlib` for its Rust tests). A `uniffi-bindgen` binary (feature `bindgen`) generates the Kotlin layer from the built library. Exposed:
  - `startRuntime(settings)` → `NativeRuntime`: `endpointId`, `playProfile`, `hasSession`, `createSession`, `joinInvite` (encoded invite bytes), `idleSession`, `restore` (recovery blob), `shutdown` (idempotent; later calls fail with `ShutDown`).
  - `NativeSession`: `snapshot`, `nextSnapshot` (current one first, then each change), `nextEvent`/`tryNextEvent`, `nextDiagnostic`, every command (`startDiscovery`, `stopDiscovery`, `joinDiscovered(sessionId)`, `setJoinable`, `createInvite`, `revokeInvite`, `submitAction`, `removePeer`, `leave`, `end`, `setLifecycle`), `exportRecoveryBlob`, `exportResumeBlob`, `isStopped`, `waitStopped`, `abort`.
  - Free functions: `defaultSessionSettings(profile)`, `decodeInvite`, `decodeResumeBlob`, `playerLimits`, `turnnetVersion`.
  - Kotlin-implemented interfaces: `GameCallbacks` (`validateAndApply`, `onStateCommitted`) and `ReplicationPolicy` (`policyId`, `representationKind`, `buildRepresentation`, `migrationCapable`, `reconstruct`). `null` policy = trusted full replication, built in.
  - Typed errors: `TurnNetException.{BadBindAddress, BindFailed, BadRelayConfig, Busy, ShutDown, InvalidOptions, CreateFailed, RestoreFailed, ProfileMismatch, InvalidInvite, InvalidResumeBlob, InvalidId, UnknownSession, SessionClosed}`.
- **One Tokio runtime per process** with two worker threads named `turnnet`, created on first use (P-3). Async calls run on it; waits on events, snapshots and diagnostics are cancel-safe (a cancelled Kotlin coroutine loses no event).
- **App callbacks never crash the process (P-2).** The Kotlin facade turns any exception into a contained failure, reported as `Diagnostic.CallbackFailed(callback, message)`: in `validateAndApply` the action is rejected with `GameRules(code = 0)`; in `buildRepresentation` the representation gets the wrong kind on purpose, so the host's commit check refuses it and the commit fails (a state sync built from it is refused by its receiver); `migrationCapable` counts as `false`; `reconstruct` as "not enough". The policy's id and kind are fixed values given when the policy object is made, so they cannot throw.
- **`turnnet-kotlin`** (`platform/kotlin`, Gradle): package `dev.turnnet` with `TurnNetRuntime` (`start`, `createSession`, `joinInvite`, `idleSession`, `restore`, `shutdown`), `Session` (`events: Flow`, `diagnostics: Flow`, `snapshots: StateFlow`, `awaitSnapshot(predicate)`, commands, blobs, `abort`, `close`), `GameAdapter`, `ReplicationPolicy` (abstract class with `policyId` and `kind`), and `TurnNet` helpers (`localLan()`, `internet(relays)`, `defaultSessionSettings`, `decodeInvite`, `decodeResumeBlob`, `MIN_PLAYERS`/`MAX_PLAYERS`, `version`). The Gradle build runs `cargo build -p turnnet-ffi` and the bindings generator itself. Its jar carries the building machine's native library under JNA's `<os>-<arch>/` folder, so a desktop JVM app needs nothing else.
- **`turnnet-android`** (`platform/android`): an AAR with `libturnnet_ffi.so` for `arm64-v8a` and `x86_64` (cargo-ndk, `--platform 26`, release, stripped by AGP: 12 MB AAR), JNA's AAR, the manifest permissions of P-4, `minSdk` 26, `compileSdk` 37.
- **`turnnet-iroh` addition (additive, P-10):** `SessionHandle::into_parts() -> (SessionControl, SessionEvents, SessionDiagnostics)`, so one task can wait for events while another sends commands. `SessionControl` is `Clone`; the session still stops like a process death when every part is dropped.
- **CI (Q-4):** jobs `rust-desktop` (`cargo test --workspace` on `windows-latest` and `macos-latest`) and `kotlin-android` (Kotlin/JVM tests, the AAR and the instrumented-test APK; no emulator).
- `platform/README.md`: tools and build commands.

**Deviations and findings**

- **Kotlin types live in two packages.** The facade classes are in `dev.turnnet`; the records, enums and errors are the generated ones in `dev.turnnet.ffi` (`SessionEvent`, `Snapshot`, `TurnNetException`...). Kotlin type aliases cannot reach the nested classes of a sealed class (`SessionEvent.InviteCreated`), so re-exporting them was not possible. Rust `u32`/`u64` are Kotlin `UInt`/`ULong`.
- **Ids cross as 32-character lowercase hex strings** (full ids, as the app needs them to name peers; not for logs). Invites cross as their encoded bytes. A discovered session is joined by its session id: the bindings remember the latest `SessionDiscovered` of each session.
- **Not exposed:** `GameAdapter::on_session_event` (the app reads the event stream instead, so each event crosses the FFI once) and the adapter's `event` payload (not delivered anywhere yet, Phase 1 D1). Core diagnostics arrive as `Diagnostic.Core(name, detail)` with the variant name and its redacted text, not as one Kotlin type per variant.
- **`unsafe_code = "deny"`, not `allow`, in `turnnet-ffi`:** the workspace's `forbid` cannot be relaxed per crate, so the crate restates the workspace lints. UniFFI's generated code builds under `deny`; hand-written `unsafe` would fail the build (PLAN-P56-001).
- **A session object must be closed.** Its snapshot watcher keeps it alive, so a running `Session` is not garbage-collected on its own; `close()` (without `leave()`) stops it like a process death.
- **Versions:** UniFFI 0.33, Gradle 9.9.1 (wrapper), Android Gradle Plugin 9.5.1 (its built-in Kotlin, made to use Kotlin 2.4.21 by declaring the plugins at the root), JNA 5.17.0, kotlinx-coroutines 1.10.2, NDK 30.0.16248370, JVM target 17. `targetSdk` is an app setting; the sample app sets the latest (37) in M22.
- **cargo-ndk's `-o` copied unrelated dylibs** found in the target directory into the AAR; the build copies only `libturnnet_ffi.so` instead.
- **Disk:** the dev machine ran out of space during M20 (the Rust `target/` had reached 67 GB over earlier phases); `cargo clean` freed it. Android release builds add about 1 GB.

**Tested**

- Kotlin/JVM (`platform/kotlin`, `PlayTest`): create, join by invite, full mesh and every player acting once, at **every count 2–8** in one JVM; every device ends on the same head and `onStateCommitted` saw the last state. 8 tests, all pass.
- Rust (`bindings/ffi/tests/ffi.rs`, driving the bindings as Kotlin does): play at 2, 4, 8; a throwing adapter → `GameRules(0)` plus `CallbackFailed`, then a rule rejection (code 7) and a good action still commit; typed refusals (bad bind address, empty relay list, bad invite, 0/1/9 players, a second session `Busy`, bad id, unknown discovered session, commands after abort `SessionClosed`, calls after shutdown `ShutDown`, shutdown twice); profile defaults. Unit tests: hex ids, settings round trip.
- `iroh/tests/control.rs`: commands through `SessionControl` while another task waits on events; blobs through the control; abort seen by every clone; dropping every part stops the session.
- **Emulator** (`x86_64`, Android 17 / API 37, `EmulatorPlayTest`): the native library loads; play over loopback in one app at 2, 4 and 8. 4 tests, all pass. (Run once in M20 to check the base; the full emulator runs come at M23, M26, M28.)
- `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`: pass. `cargo test --workspace`: 400 passed; with `unredacted-debug`: 397 passed.

**Not tested in M20:** the Windows and macOS jobs (they run on GitHub, not here); a JVM app on Windows or macOS; phones; the Internet profile from Kotlin (M21).

## M21 as built (2026-12-22)

No Rust change in M21: the facade of M20 already covered every runtime call, so M21 is its test suite and the Internet test setup. No wire change.

**What exists**

- The Kotlin/JVM suite of `turnnet-kotlin` (`platform/kotlin/src/test`), 32 tests, all in one JVM over real QUIC on loopback.
- The Internet tests start the official relay server (`iroh-relay` 1.7.0, `server` feature, plain HTTP on a free loopback port) as a separate process. Gradle installs it into `target/iroh-relay` (as the Docker suites do) and passes its path to the tests.
- Test helpers (`TestKit.kt`): a counter game, `act()` (one move, then wait until every player holds the new state), shortened timers for failure paths.

**Tested (Kotlin on the desktop JVM)**

- Play: create, join, full mesh and a move by every player at every count 2–8 (`PlayTest`, 8 tests).
- Invites and refusals (`SessionApiTest`): `RequireCapability`; a one-use invite admits one player and is then refused (`CAPABILITY_INVALID`); a revoked invite (`CAPABILITY_INVALID`); another app (`APP_MISMATCH`); not joinable (`NOT_JOINABLE`), then joinable again; a full session (`SESSION_FULL`); a member's `createInvite` is refused as `Diagnostic.Core(CommandRejected, NotHost)`; `decodeInvite` reads profile, session id and host metadata.
- Actions: rule rejection `GameRules(7)`, `PayloadTooLarge` over `maxActionPayload`, an app-chosen action id reported back in `ActionSubmitted` and `ActionCommitted`, bad ids (`InvalidId`).
- Limits (SCOPE-010): 1 MiB states reach every member; one byte over is refused as `GameRules(0)` with `GameStateTooLarge`; **16 MiB states at 3 players** with the session limits raised to the hard cap; options over the cap are refused (`InvalidOptions`).
- Leave, remove, end: `SessionEnded(LEFT)` and `PeerLeft(VOLUNTARY)`; `SessionEnded(REMOVED)`; a member's `end` refused; the host's `end` ends everyone (`ENDED`), sessions stop, commands then fail with `SessionClosed`, the event stream ends.
- Runtime refusals: bad bind address, bad relay lists (`ftp://`, nine relays), bad invites, 0/1/9 players, empty app id, 257-byte metadata, `Busy` (including `restore` while a session runs), `ProfileMismatch` (a LAN invite in an Internet runtime, nothing started), `RestoreFailed` for a bad blob (the runtime stays free), shutdown twice, `ShutDown` afterwards.
- Idle and discovery commands: `IDLE` → `DISCOVERING` → `IDLE`; `joinDiscovered` with an unknown id (`UnknownSession`); no recovery blob before joining.
- Callbacks: an adapter that throws → `GameRules(0)` and `CallbackFailed(VALIDATE_AND_APPLY, "IllegalStateException: bad move")`; a 300 ms slow adapter still commits; `onStateCommitted` that throws is reported and play goes on.
- Migration (`MigrationTest`): host death at 3, 4 and 8 → one new host, the dead one removed, nothing lost, play goes on; two players → the survivor is `INTERRUPTED`, the host restarts from its recovery blob with a new endpoint and both carry on; a member restarts from its blob at 2, 4 and 8 (same peer id, catches up, plays).
- **Hidden state written in Kotlin** (`HiddenCards`, policy id 42, `PUBLIC_PRIVATE`), at 2, 4 and 8: members see only the 8-byte public part; only the two "heirs" hold the secret deck as recovery material; on host death an heir becomes host, rebuilds the whole state with the deck, and the next move uses it; with 2 players the heir is `INTERRUPTED` (HM-011). A joiner with the trusted policy is refused (`POLICY_MISMATCH`); a policy that throws for one state fails that commit (`GameRules(0)`, `CallbackFailed(BUILD_REPRESENTATION)`), the head stays, the next move commits.
- Resume blob (RES-001): only the host has one; decoding it gives 3 seats and the old session id; a new session starts at the same state; under another policy or garbage it is refused (`InvalidResumeBlob`).
- **Internet from Kotlin** (`InternetTest`): play at 2, 4 and 8 through the local relay; with the host on IPv4 and the members on IPv6, every host link is `RELAYED` and the member–member link `DIRECT`.

**Deviations and findings**

- **Discovery is not tested from Kotlin.** The JVM has no in-memory LAN (that test hook is private to `turnnet-iroh`), and real mDNS on the dev machine is not deterministic. LAN discovery stays covered by the Rust and Docker suites; from Kotlin only the commands and their refusals are tested. On phones it is in the M23 checklist.
- **Two test-side mistakes found and fixed** while writing the suite: a move made before the mover had seen the previous commit is refused as `StaleContext` (C-8, correct behaviour), so the tests wait for every player between moves, as the Rust tests do; and a `restore` on a runtime that holds a session is `Busy` (correct).

**Not tested in M21:** Kotlin on Windows and macOS (CI), Kotlin discovery over real mDNS, phones.

## M22 as built (2026-12-22)

**What exists**

- **`TurnNetRuntime::network_changed()`** (`turnnet-iroh`, additive, P-4): calls Iroh's `Endpoint::network_change()`; harmless when nothing changed. Exposed as `NativeRuntime.networkChanged()` and `TurnNetRuntime.networkChanged()` in Kotlin.
- **`turnnet-android` helpers** (`dev.turnnet.android`):
  - `NetworkWatcher` (`TurnNetAndroid.watchNetwork`): a default-network callback; every change of the default network, its addresses or capabilities becomes one `networkChanged()` call, debounced by 300 ms. Shows the current transport (`wifi`, `cellular`, ...) and how many changes it passed on.
  - `MulticastLockKeeper` (`keepMulticast`): holds a Wi-Fi multicast lock only while mDNS runs. The rule: Local LAN, and the session is `DISCOVERING` or this device is the host (Ended and Leaving excepted). The rule is a pure function, unit-tested on the JVM.
  - `LifecycleBridge` (`followLifecycle`): `ProcessLifecycleOwner` start/stop → `setLifecycle(FOREGROUND/BACKGROUND)` (P-5). It reports the current state when attached and ignores a session that has ended. No foreground service.
  - `TurnNetPermissions`: the runtime permissions a profile needs. Install-time permissions come with the library's manifest.
  - `TurnNetAndroid.support(...)`: multicast and lifecycle for one session, in one `AutoCloseable`.
- **Android 17's local-network permission** (checked in M22, as P-4 asked): API 37 has `android.permission.ACCESS_LOCAL_NETWORK`, protection level `dangerous` (a runtime permission). The library's manifest declares it, `TurnNetPermissions.required()` lists it from API 37 for both profiles (on the Internet profile only direct paths to players on the same network need it), and the sample app asks for it.
- **The sample and test app** (`platform/android/sample`, `dev.turnnet.sample`, `targetSdk` 37): one screen with Host, Join (invite hex), Restore and Stop, and a diagnostics view (Spec §62.1) refreshed twice a second. It shows the TurnNet and Android version, the run, missing permissions, the network transport and the changes passed on, the endpoint prefix and the path counts, and the last 80 lines of the log. Started by adb with intent extras (`tn_role`, `tn_players`, `tn_moves`, `tn_invite`, `tn_relays`, `tn_move_delay`, `tn_remove_after`, `tn_pad`, `tn_port`, `tn_timeout`), it plays that game at once and logs every line to logcat (tag `TurnNetPeer`). It saves the recovery blob on every commit, for restore after a process kill.
- **`dev.turnnet.testing.CounterPeer`** (in `turnnet-kotlin`, test tooling): the Kotlin twin of the Rust `turnnet-peer`. It uses the same app id, the same counter rules and state encoding (`turnnet_sim::Rules::Counter`), the same turn order, the same host rules (remove a member out of touch, wait for every ack, then end) and the same output lines. So the sample app on phones, JVM processes and desktop `turnnet-peer` processes can play one game.
- **Device-test helpers** (`platform/android/device-tests/lib.sh`): install the APK and grant permissions; start a role on a phone; read and wait for its lines; start desktop peers; `tn_game N MOVES player...` (phones by serial, desktop peers as `peer:I`, with one same-hash check); network and lifecycle actions (Wi-Fi, data, airplane mode, home and back, force-stop).

**Deviations and findings**

- **Bug found and fixed: an event could be lost across the FFI.** The Kotlin↔Rust interop test caught it. When a Kotlin coroutine read an event inside `withTimeout`, the timeout could fire just as the event arrived, and `kotlinx.coroutines` then drops the value. The event had already left Rust, so it was gone (seen as a `SessionEnded` that never arrived). M20's note that these waits are "cancel-safe" was true only inside Rust. Fix (an FFI change, additive for Kotlin users):
  - events and diagnostics are numbered; native keeps the last one and sends it again until a later read names it as seen, so a cancelled read loses nothing;
  - the wait with a timeout runs in Rust: `nextEvent(timeoutMs)` and `nextDiagnostic(timeoutMs)` return `Next.Item`, `Next.TimedOut` or `Next.Stopped`, so apps do not need `withTimeout` around a read.
  
  `nextEvent()` with no timeout and the `events` Flow stay. Tested in Rust (unconfirmed → same item; confirmed → next; a read cancelled from outside loses nothing; a zero timeout takes what is waiting; `Stopped` after the end) and by the interop test, which failed before the fix.
- **A test-tool bug found on the way:** my first `CounterPeer` used `tryNextEvent()` to check for "stopped" and threw away the event it took.
- **Android 17 local network on the emulator:** a game between a desktop host and the emulator also worked with `ACCESS_LOCAL_NETWORK` revoked. Either this emulator image does not enforce it, or its NAT hides that the desktop is on the local network. Not settled; it is on the phone checklist (M23).
- **The emulator cannot host for a desktop peer:** it sits behind its own NAT (10.0.2.x), which the desktop cannot dial. Emulator↔desktop tests therefore have the desktop host. Phone hosting is in the M23 scripts.
- **Lifecycle on the session side** (REL-007) is tested from Kotlin on the JVM, not only through the Android bridge: the bridge only maps Android's process lifecycle onto `setLifecycle`.
- `androidx.lifecycle` 2.11.0.

**Tested**

- Rust: `network_changed()` called on every runtime three times mid-game at 2, 4 and 8: no link lost, no host change, play goes on (`iroh/tests/control.rs`). FFI event redelivery (`bindings/ffi/tests/ffi.rs`).
- Kotlin/JVM, 41 tests (the 32 of M21 plus):
  - **Kotlin ↔ Rust interop** (`InteropTest`): the Kotlin `CounterPeer` hosts and `turnnet-peer` processes join, and the other way round, at 2, 4 and 8. Every player ends on the same commit hash.
  - **Background and election** (`LifecycleTest`, REL-007): at 3, 4 and 8 the member that would be elected next is sent to the background. When the host dies, the next foreground member is elected instead, and play goes on after it returns to the foreground.
- Android JVM unit tests (2): the multicast-lock rule for every state and both profiles; the permission list by API level.
- **Emulator** (x86_64, API 37), 8 instrumented tests, all pass:
  - the M20 play tests;
  - `LifecycleBridge` maps CREATED/RESUMED/STARTED to background/foreground, stops after close and ignores an ended session;
  - the multicast lock is held by the LAN host, not by a member, and is released on close;
  - `NetworkWatcher` passes on a change when Wi-Fi and mobile data are switched off, and sees the network come back;
  - the permission helper agrees with the package manager.
- **Emulator ↔ desktop:** a desktop `turnnet-peer` hosts a 2-player LAN game and the sample app on the emulator joins through `lib.sh` (`tn_game`). Both report `DONE` with the same hash, the path is direct, and the game also worked with the permission revoked.
- `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`: pass. `cargo test --workspace`: 402 passed; with `unredacted-debug`: 399 passed.

**Not tested in M22:** a phone hosting for a desktop peer and joining one (the M22 exit check on a phone; no phones were reachable, see the owner instructions above); real Wi-Fi ↔ mobile data switches; Android 17's permission on a phone.

## M23 as built (2026-12-22)

**What exists**

- **The phone matrix scripts** (`platform/android/device-tests/`, see its README for setup and the checklist):
  - `matrix.sh lan|internet`: games at 2, 4 and 8 with every attached phone, filled up with desktop `turnnet-peer` processes; each count once with a phone host and once with a desktop host. Every player must end with the same commit hash.
  - `faults.sh`: Spec §58 faults on a phone mid-game: airplane mode, background and foreground, process kill and restore from the blob, Wi-Fi ↔ mobile data (Internet), a phone host's death, a desktop host's death.
  - `measure.sh`: idle data, battery (`batterystats`), CPU and memory of the sample app at 8 players (Spec §61).
- `turnnet-peer --relay n0`: n0's public relays (development only), so desktop peers can join phones on the Internet without a relay of the owner's.

**Not tested in M23 (no phones reachable): every phone row of §4.** The scripts were checked on the emulator only: the M22 game (a desktop host, the emulator joining) runs through the same `tn_game` helper the matrix uses. The M23 exit check (the phone rows for LAN and Internet at 2, 4 and 8) is open until the owner runs the checklist in `platform/android/device-tests/README.md`.

### Phase 5 Android summary (M20–M23)

**Done and tested on the desktop and the emulator**

- Kotlin SDK: `turnnet-kotlin` (plain JVM, also for desktop Kotlin/Java apps) and `turnnet-android` (AAR, `arm64-v8a` and `x86_64`, `minSdk` 26) over the Rust runtime through UniFFI. Both play profiles, every runtime call, typed errors, Kotlin game adapters and hidden-state policies, recovery and resume blobs.
- Android integration: network changes passed to Iroh, a multicast lock only while mDNS runs, foreground and background reported to the session, the runtime permissions including Android 17's `ACCESS_LOCAL_NETWORK`.
- Tests: 41 Kotlin/JVM tests at 2–8 players, LAN and Internet, including Kotlin↔Rust games in both directions; Rust tests of the bindings; 2 Android JVM tests; 8 instrumented tests on the API 37 emulator; a desktop-hosted LAN game joined from the emulator.
- Desktop unchanged: `turnnet-core` and `turnnet-iroh` changed only by additions (`SessionHandle::into_parts`, `TurnNetRuntime::network_changed`); every earlier test passes unchanged.

**Not done or not tested**

- **Phones: nothing has run on a phone yet.** That covers LAN and Internet games mixing phones and desktop peers, network switches, airplane mode, background, kill and restore, host death on a phone, measurements, discovery between phones, Android 17's permission on a phone, and phone makers' battery savers.
- Windows and macOS: built and tested only in the new CI jobs, which have not run yet (they run on GitHub when the PR is opened); never run on the owner's Windows machine or Mac.
- A JVM desktop app outside the test suite (packaging the jar for another machine).
- iOS (after this plan, ROAD-005).

## M23 checkpoint: the slow suites (2026-12-22)

Run on the M23 commit, in a separate git worktree so that later work could not leak into the Docker images. **All passed:**

| Suite | Result |
|---|---|
| `iroh/offline-test.sh` (only loopback, no network) | 120 passed, 0 failed |
| `docker/play.sh` (2, 4, 8) | 16 checks ok |
| `docker/faults.sh` | 19 checks ok |
| `docker/discover.sh` | 54 checks ok |
| `docker/offline.sh` (control, accept at 2–8, 12-round fault soak) | 73 checks ok |
| `docker/internet.sh` (control, smoke, direct, relayed, mixed at 2, 4, 8) | 23 checks ok |
| Emulator (API 37, x86_64) | the 8 instrumented tests of M22 (same Android code as M23): all pass |

The emulator run is the one made at the end of M22: M23 changed no Android code.

## M24 as built (2026-12-22)

**What exists**

- **`turnnet-core` (additive):** `PlayProfile::SameRoom`, wire code 3 in invites, recovery and resume blobs, with `PlayProfile::code()`/`from_code()`; same-room sessions use the LAN timers (`SessionConfig::for_profile`) until the M25 measurements. `turnnet.proto`: the `PlatformAddress` message (P-7). protocol.md §6 describes the platform routes, the link preamble, the streams and the presence.
- **The platform seam in `turnnet-iroh` (P-6):**
  - `platform::PlatformTransport` is the adapter's side: `start(identity, sink)`, `local_address`, `presence`, `connect(link, identity, address)`, `send`, `send_stream`, `close`, `stop`.
  - `platform::PlatformSink` is where the adapter reports: `link_opened`, `connect_failed`, `incoming` (returns the link's number), `received`, `stream_received`, `link_closed`, `endpoint_found`/`endpoint_lost`, `local_address_changed`.
  - `Profile::SameRoom(PlatformLinks)` carries the adapter and the route kind, `Nearby` or `WifiAware`. `TurnNetRuntime::platform_identity()` is new. `DialError::BadPlatformRoute` is a new variant.
- **One driver for both kinds of link:** the driver's per-link writer is now an Iroh or a platform writer behind one internal type. A per-runtime hub owns the adapter, exchanges the link preamble (protocol.md §6.2) and hands finished links to the session's driver. Platform discovery and route changes reach the driver through the same link-event channel as Iroh's links. Dials, advertise and discover go to the adapter. Iroh-only parts (mDNS, relay readiness, endpoint route watching) are skipped for same room. Link numbers now come from one counter per runtime, shared with the adapter's inbound links.
- **`turnnet-ffi` (additive):** `startSameRoomRuntime(kind, adapter, session)`, the Kotlin-implemented `PlatformAdapter` (every method's exception contained), the `PlatformEvents` sink object, `PlatformPresence`, `SameRoomKind`, `PlayProfile.SAME_ROOM`, `NativeRuntime.platformIdentity()`.
- **Kotlin:** `TurnNetRuntime.startSameRoom(kind, adapter, session)`, the `PlatformLinkAdapter` interface (an exception thrown in `send` drops that link; elsewhere it is ignored) and `platformIdentity`.
- **Fakes for tests:**
  - `turnnet_iroh::platform::fake::FakeRoom` (Rust) has faults: delay with jitter (order kept), random chunking, duplicated whole frames, cut links, partitions, device death.
  - `dev.turnnet.testing.MemoryRoom` (Kotlin) supplies the same links through the FFI, with cut links, partitions, device death and a throwing `send`.

**Deviations and findings**

- **A same-room runtime still binds an Iroh endpoint, on loopback only, which carries no traffic.** That keeps `endpoint_id()` and the rest of the public desktop API unchanged (P-10, additions only). It costs one loopback UDP socket per same-room runtime.
- **The transport identity is exchanged in a 21-byte preamble on every new link, in Rust,** rather than by each adapter. Every adapter gets the same check for free, and an adapter's only job is to move bytes. The identity is still not a proof (P-7).
- **A race fixed in the hub before it showed up on a device:** an adapter may deliver the remote's preamble before it reports an outbound link open. The hub now keeps those early bytes. The Kotlin `MemoryRoom` can produce that order.
- **No new dependency:** the Rust fake uses a small inline xorshift generator rather than adding `rand_chacha` to `turnnet-iroh`.
- **Platform links get 20 s to open, not the 5 s of an Iroh dial** (`PlatformLinks::connect_timeout`, `connectTimeoutMs` in Kotlin). Nearby connections over Bluetooth often take seconds. The core still redials on its own schedule.
- **"Loss" in the fault set means lost links (cuts, partitions, death), not lost bytes.** Nearby's and Wi-Fi Aware's links are reliable, ordered streams; a lossy link is not a fault they have.

**Tested**

- Rust, `iroh/tests/same_room.rs` (12 tests, fake platform transport), all pass:
  - play at every count 2–8, one link per pair, every path direct;
  - delay (5 ms + up to 25 ms jitter), chunking and 25 % duplicated frames, at 2, 4 and 8 over five seeds; the core saw and dropped the copies (`DuplicateMessage`);
  - invites name a 16-byte Nearby route and survive encoding; profile mismatches in both directions;
  - joining by discovery through the adapter at 2 and 4;
  - host death with hidden state (`PublicPrivatePolicy`, two backups) at 3, 4 and 8: a backup becomes host and the next move builds on every hand;
  - cut links that come back at 2, 4 and 8, nobody removed;
  - a member cut off by a partition while the others play, then healed: it catches up;
  - a member restarting from its blob with a new platform identity at 2, 4 and 8;
  - 1 MiB states on platform streams with chunking;
  - a join to a dead host fails (`Unreachable`/`Timeout`) with a reported dial failure, and the runtime is free again.
- Unit tests: platform routes round-trip; bad kind, identity length, address data and oversized hints are refused; the preamble layout.
- Kotlin/JVM, `SameRoomTest` (8 tests, `MemoryRoom` across the FFI), all pass:
  - play at 2, 4 and 8;
  - host death at 3, 4 and 8;
  - cut links that come back;
  - a restart from the blob with a new identity;
  - joining by discovery;
  - an adapter whose `send` throws: that link drops (`LinkOverflow`), the process lives, the link and the pending move come back.
- The Iroh suites ran unchanged and passed. `cargo fmt --all --check` and `cargo clippy --workspace --all-targets -- -D warnings`: pass. `cargo test --workspace`: 416 passed; with `unredacted-debug`: 413 passed.

## M25 as built (2026-12-22)

**The spike could not be run** (no phones). The tooling is written so the owner can run it first: `device-tests/nearby-spike.sh` with the sample app's raw-Nearby spike mode (no TurnNet). Every phone connects to every other over `P2P_CLUSTER` and sends numbered BYTES payloads. Each phone reports:

- `MAX_BYTES_DATA_SIZE`;
- each connection's setup time;
- the most connections it held at once;
- payloads received, and out-of-order ones;
- refused connections.

Until it runs, the mesh-size limit of plan §6 stays open. Same-room games larger than what the phones measure are not to be trusted.

**What exists**

- **The Nearby adapter** (`dev.turnnet.sameroom.NearbyLinks`, in `turnnet-kotlin`, plain Kotlin) over a small `NearbyApi` interface; the wire format is protocol.md §6.5. It does:
  - advertising while in a session, with the host flag while hosting;
  - discovery while the app discovers or a link needs an identity not seen yet; only hosts are reported;
  - connections accepted automatically (Q-8);
  - **one Nearby connection per pair, carrying TurnNet's links as channels**;
  - **sequence numbers**, so bytes go on in order whatever order Nearby delivers them in;
  - frames split to fit `MAX_BYTES_DATA_SIZE`, read at run time;
  - state frames as STREAM payloads, matched to a header message by payload id;
  - a queue limit (8 MiB) that makes `send` say "full";
  - idle connections dropped 10 s after their last channel closes.
- **`GmsNearbyApi`** (`turnnet-android`): `NearbyApi` over Play services' `ConnectionsClient`, strategy `P2P_CLUSTER`. **`TurnNetNearby`** gives the service id (derived from `app_id`), the Play services check and the adapter.
- **`SameRoom`** (`turnnet-android`): which transport can run here and why not, in words. Wi-Fi Aware followed in M27.
- **Permissions:** `TurnNetPermissions.requiredForSameRoom(kind, sdk)`:
  - Nearby: Bluetooth scan/advertise/connect and nearby Wi-Fi from API 33, fine location before 33, coarse location before 29;
  - Wi-Fi Aware: nearby Wi-Fi from API 33, fine location before.
  - Corrected on 2026-12-29: see "Same-room permissions as built" at the end.
  
  The library's manifest does not declare them, so a LAN-only game does not ask for Bluetooth or location; the sample app declares them.
- **The fake Nearby network** (`dev.turnnet.testing.FakeNearby`) follows Nearby as the adapter relies on it: endpoint ids, endpoint info, one connection per pair, accept on both sides, a BYTES limit, stream ids known to both sides, `onDisconnected` only on the side that did not hang up. Faults: reordering, a connection cap, dropped connections, death.
- **Sample app:** `tn_room=nearby` plays the counter game over Nearby; `tn_role=discover` joins with no invite; `tn_role=spike` runs the spike. `CounterPeer.discover()` was added, as `turnnet-peer discover`.
- **Device scripts:** `nearby-spike.sh`; `sameroom.sh` for same-room games on the attached phones only (play, discover, host death, transfer, reconnect, restart, 1 MiB, no router).
- `play-services-nearby` 19.5.1 (approved in Q-3).

**Deviations and findings**

- **Channels over one connection (protocol.md §6.5):** P-8 did not foresee that Nearby holds one connection per pair while TurnNet may open two links between the same devices (a probe then a join; two members dialing each other). The adapter multiplexes; the core is unchanged.
- **Sequence numbers always**, rather than only if the phones show reordering (P-8), because the cost is 4 bytes per payload.
- **The adapter's logic lives in the plain-JVM `turnnet-kotlin` module**, behind `NearbyApi`, so whole TurnNet games run through the real adapter code in JVM tests. Only `GmsNearbyApi` needs Android.

**Tested (JVM, the real adapter on the fake Nearby):**

- the adapter alone: two links as two channels on one connection; 5 000 bytes in 64-byte payloads with reordering, arriving whole and in order; replies; six state streams with header and payload in either order; a close; a dropped connection failing every link at both ends; only hosts reported; an idle connection dropped; a dial to an identity nobody advertises stays unopened until TurnNet gives up; a connection cap refusing the dial;
- whole games: play at 2, 4 and 8 with 1 KiB payloads and 20 % reordering, one Nearby connection per pair; 1 MiB states as STREAM payloads.

**Not tested in M25:** `GmsNearbyApi` on a phone; the spike; Nearby over Bluetooth only; real `MAX_BYTES_DATA_SIZE` and connection limits; phones without Play services.

## M26 as built (2026-12-22)

**What exists:** tests of host migration and reconnects over the Nearby adapter, and the adapter fixes they led to. No Rust change.

**Bugs found and fixed in the Nearby adapter**

- **A Nearby endpoint id does not last.** A device that advertises again gets a new one. Before the fix, the adapter kept dialing a stale id for an identity it knew. Now a failed dial and a dropped connection forget the endpoint, so the next dial to that identity discovers it afresh.
- **A connection that Nearby never finished could block every later dial to that device.** When TurnNet gives up on such a dial (its connect timeout closes the link), the adapter now drops the half-open connection.
- **A connection that comes up after the adapter gave up on it is hung up.** Otherwise Nearby holds a connection the adapter does not know, and refuses every later request as "already connected".

**Finding in the core (not changed; proposed to the owner):** a host that leaves right after the session forms may find **no eligible successor**, and the session then ends for everyone (`NO_ELIGIBLE_HOST`). This is the same on Local LAN. The host learns that a member can take over only from that member's heartbeats, and before the first one it assumes "not host-capable". The join handshake already carries the member's `Capabilities`; using it at admission would close the gap. That is a core behaviour change, so it is left for the owner to decide (P-10, PROC-001). The tests wait one heartbeat round before the host leaves.

**Fake-network corrections** (test tooling, not the adapter): the reorder fault no longer holds a payload forever when no other payload follows, and endpoint ids change only when a device advertises again after a stop, as on Nearby.

**Tested (JVM, the real adapter on the fake Nearby, 2 KiB payloads, 15 % reordering, fast timers):**

- host death at 3, 4 and 8: one new host, the dead one removed, nothing lost, play goes on;
- intentional host transfer (the host leaves) at 2, 4 and 8: `HostChanged` to the next member, nothing lost, play goes on;
- a member's Nearby connections dropped at 2, 4 and 8: every connection comes back, one per pair, nobody removed;
- a member off the air, dropped, and back with a new endpoint id: the others find it again by identity, and every device ends connected to the new id;
- a member's process death and restart from its blob with a new endpoint id and a new identity, at 2, 4 and 8;
- a radio that holds fewer connections than the game needs (cap 2, 4 players): the join past the limit fails cleanly (`Unreachable`/`Timeout`) instead of hanging.

**Not tested in M26:** all of it on phones (`sameroom.sh host-death transfer reconnect restart no-router`); Nearby over Bluetooth only; the real reconnect times.

## M27 as built (2026-12-22)

**What exists**

- **The Wi-Fi Aware adapter** (`dev.turnnet.sameroom.AwareLinks`, plain Kotlin) over a small `AwareApi` interface; the wire format is protocol.md §6.5.
  - It publishes while in a session (with the host flag while hosting) and subscribes while discovering or while a link needs an identity not seen yet.
  - It sends a connect request with a fresh passphrase over discovery. Then a PSK data path (the dialer initiates, the remote responds) and a TCP socket on it.
  - **One data path per pair** carries every link as a channel, with length-prefixed frames.
  - When both sides dial at once, the smaller identity's dial wins.
  - A socket that cannot take a write drops its connection, so a reconnect can start.
- **`AndroidAwareApi`** (`turnnet-android`): `AwareApi` over `WifiAwareManager`. Publish/subscribe and discovery messages, then a data path through `ConnectivityManager.requestNetwork` with a `WifiAwareNetworkSpecifier`: the responder listens on a server socket whose port goes in the specifier, and the initiator reads the peer's IPv6 address and port from `WifiAwareNetworkInfo` and connects.
- **`TurnNetWifiAware`**: feature detection (`FEATURE_WIFI_AWARE`, `isAvailable`, permissions, free data paths from Android 12) as an `Unavailable` reason; the service name; the adapter.
- **The fallback rule** (`dev.turnnet.sameroom.Fallback`, plain Kotlin, ROOM-003, MODE-005): Nearby first. Wi-Fi Aware when Nearby is unsupported, off, blocked by permissions or failed at session start. Otherwise `Choice.None` with a reason for each (ROOM-005). `SameRoom.choose(context, nearbyFailed)` applies it on a device, and `SameRoom.why` gives the reason in words.
- **The fake Wi-Fi Aware network** (`dev.turnnet.testing.FakeAware`): discovery, messages, data paths that pair by passphrase, sockets with random chunking. Faults: a cap on data paths, broken paths, death.
- Sample app: `tn_room=aware`. `sameroom.sh` with `TN_ROOM=aware`.

**Deviations and findings**

- **Wi-Fi Aware needs Android 10 (API 29) here**, though the library's `minSdk` is 26. The network specifier and the peer's address API that the data path uses start at 29. On older phones Aware reports `UNSUPPORTED` with that reason (ROOM-005); Nearby still works there.
- **Aware pairing** (Spec §50.2) is not used: each link uses a fresh random passphrase, sent in the connect request. That request goes over Aware's discovery messages, which are not encrypted, so the passphrase protects against devices outside the game, not against a nearby listener. The link carries TurnNet frames whose integrity and admission rest on TurnNet itself (P-7). Pairing could replace this later on phones that support it.
- **Bugs found and fixed while testing:** simultaneous dials set up two data paths, and each side then closed a different one, over and over (fixed by the tie-break); a broken socket was not noticed by its own side's adapter (fixed by dropping a connection whose socket refuses a write). The fake had to report a broken data path at both ends, as a phone does.
- **A crash in the Kotlin facade, found on the emulator (there since M20):** closing a `Session` while its snapshot watcher was between two reads let the watcher call into the already-freed native session. On Android that uncaught exception kills the app; on the JVM it was only printed. The watcher now stops quietly on close, and `close()` is idempotent.

**Tested (JVM, the real adapter on the fake Aware):**

- play at 2, 4 and 8, one data path per pair;
- 1 MiB states;
- joining by discovery;
- every data path of a member broken: all come back, the mesh is whole and play goes on;
- host death at 3, 4 and 8;
- a member restarting from its blob;
- a data-path cap of 1: a join past it fails cleanly (`Unreachable`/`Timeout`);
- the fallback rule for every combination of reasons.

- **Emulator** (API 37, no Wi-Fi Aware hardware), 9 instrumented tests pass:
  - the 8 of M22;
  - `TurnNetWifiAware.status` is `UNSUPPORTED`, `SameRoom.why` names it, and there is no Aware adapter; all at once.
  
  The sample app with `tn_room=aware` logs `FAIL same room unavailable: this device has no Wi-Fi Aware (or runs Android below 10)` at once (ROOM-005). With `tn_room=nearby` it hosts. Logcat shows Play services' Nearby advertising TurnNet's 20-byte endpoint info under the derived service id (with only one emulator, there is nothing to connect to).

**Not tested in M27:** `AndroidAwareApi` on a phone (no phones reachable). Availability detection and the real data-path limits on the owner's phones are in `sameroom.sh` and the README checklist. The emulator has no Wi-Fi Aware.

## M26 checkpoint: the slow suites (2026-12-22)

Run on the M26 commit in a separate worktree. The Rust code is the M24 code: nothing in Rust changed in M25 and M26.

| Suite | Result |
|---|---|
| `iroh/offline-test.sh` | 134 passed, 0 failed (the 14 new same-room and platform tests included) |
| `docker/play.sh` | 16 checks ok |
| `docker/faults.sh` | 19 checks ok |
| `docker/discover.sh` | 54 checks ok |
| `docker/offline.sh` | 72 checks ok, **1 failed**: soak round 9 (see below) |
| `docker/internet.sh` | 23 checks ok |
| Emulator (API 37) | the 8 instrumented tests pass; the sample app on the emulator joins a desktop-hosted LAN game (same hash) |

**The failed soak round** (seed 1797928452: 8 players, mDNS joins, one member changes address):

- **The state was right:** every peer, the one that failed included, ended on the same final head.
- **It did not end cleanly:** that one member ended with `NoSurvivors` instead of `Ended`. It was most likely re-linking after its address change just as the host ended the game, and `SESSION_END` goes only to members linked at that moment.
- **Not reproducible:** the same seed passed 3 of 3 re-runs.
- **Not a Phase 5–6 change:** the Iroh link path behaves as before M24, since the driver's changes only add the platform case.

Recorded as an open end-of-game edge for the owner (Phase 7 hardening): a member that misses `SESSION_END` should still end as `Ended` when the host it follows ends.

## M28 as built (2026-12-22)

**What exists**

- **The docs sync.** The Game Integration Guide §6 is now the real Kotlin and Android API (LAN, Internet, same room; the rules for callbacks and reads). Also updated: the README, the AI Context, the Implementation Spec (as-built note), the Session API (§11: the runtime additions), `platform/README.md` and protocol.md §6.
- **One adapter fix from the acceptance review:** a Wi-Fi Aware data path whose last link has closed is now released after 10 s (`AwareLinks.idleReleaseMs`), as Nearby connections are. Before, a discovery probe left a data path open for good, and phones have few (plan §6). Test: `AwareTest.idleDataPathsAreReleased` (released, and a later dial opens a new one).
- CI: the `kotlin-android` job also runs the Android unit tests and builds the sample app.

### Spec §65 "Same Room" (Android only)

| Item | State | Evidence |
|---|---|---|
| Nearby works without shared Wi-Fi/Internet where supported | ⚠️ built, **not tested on phones** | The adapter's real code plays whole games over a fake Nearby on the JVM (M25, M26). On the emulator, Play services' Nearby advertises TurnNet's endpoint info (M27). The phone check is `sameroom.sh no-router`. |
| `P2P_CLUSTER` is the default | ⚠️ in code, **not shown on a device** | `GmsNearbyApi` advertises and discovers with `Strategy.P2P_CLUSTER` only; no other strategy is offered (ROOM-002). |
| Wi-Fi Aware fallback is feature-detected and graceful | ✅ on the emulator and the JVM; ⚠️ not on an Aware phone | The fallback rule is tested for every reason. On the emulator (no Aware): `UNSUPPORTED`, a clear reason at once, no adapter, the sample app reports it and does not hang. The Aware adapter plays whole games over a fake Aware. |
| Host migration works through the native transport family | ⚠️ JVM and in-process only, **not on phones** | Host death at 3, 4 and 8 and transfer at 2, 4 and 8 over the real Nearby adapter; host death at 3, 4 and 8 over the real Aware adapter; hidden-state migration over the Rust platform seam at 3, 4 and 8. |

### Phases 5–6 Android summary (M20–M28)

**Built**

- **Bindings:** `turnnet-ffi` (UniFFI). The runtime for Kotlin: typed errors, contained callbacks, numbered and redelivered events.
- **Kotlin SDK:** `turnnet-kotlin`, for Android and desktop JVM apps; and `turnnet-android`, the AAR with `arm64-v8a` and `x86_64` and `minSdk` 26. It covers both Iroh profiles and same room.
- **Android integration:** the network callback passed to Iroh; a multicast lock only while mDNS runs; foreground and background to the session; runtime permissions, Android 17's `ACCESS_LOCAL_NETWORK` included.
- **The same-room profile:** one driver over a platform link seam (`Profile::SameRoom`, wire code 3, `PlatformAddress`, a link preamble).
  - the Google Nearby adapter (`P2P_CLUSTER`, links as channels on one connection per pair, sequence numbers, STREAM payloads);
  - the Wi-Fi Aware adapter (Android 10+, one PSK data path per pair);
  - the Nearby-then-Aware fallback with clear reasons.
- **The sample app** with a diagnostics screen; **adb device scripts** for every phone row of §4, with a checklist.

**Tested here**

- Rust: `cargo test --workspace` and `unredacted-debug` (see the commits), including 12 same-room tests over the fake platform transport. The Iroh suites ran unchanged and passed.
- Kotlin/JVM: 80 tests at 2–8 players: LAN, Internet through a local relay, Kotlin↔Rust interop games, migration, hidden-state policies, blobs, limits up to 16 MiB, same room across the FFI, and the real Nearby and Wi-Fi Aware adapters on fake networks.
- Android JVM unit tests: 3. Emulator (API 37): 9 instrumented tests; a desktop-hosted LAN game joined from the emulator; the same-room unavailability path.
- The slow suites at M23 and M26, and again for M28 (below): `offline-test.sh` and the Docker `play`, `faults`, `discover`, `offline` and `internet` suites.

**Not done or not tested (open for the owner)**

1. **Every phone row of §4.** No phone was reachable. The owner's devices (Q-6): Galaxy S26 Ultra, Galaxy S21, a OnePlus phone, Galaxy Tab S8 Ultra. Run `platform/android/device-tests/` in order: `matrix.sh lan`, `matrix.sh internet`, `faults.sh`, `measure.sh`, then `nearby-spike.sh` and `sameroom.sh` (Nearby, then `TN_ROOM=aware`). The README there says what each run must show. The scripts report each device's Android version and Wi-Fi Aware support.
2. **The Nearby mesh limit (plan §6)**: unknown until `nearby-spike.sh` runs. If phones hold fewer than (players − 1) connections, the options (for example host-only links in same room, or `P2P_STAR`) are an architecture decision for the owner.
3. **The core finding of M26:** a host that leaves before its members' first heartbeat finds no eligible successor and ends the session for everyone. **Owner decision (2026-12-22): fix it** by taking `host_capable` from the join or reconnect `Capabilities` (Decisions HM-020). **Done** in the finalization below.
4. **Windows and macOS:** the new CI jobs run when the PR opens; nothing has run on the owner's Windows machine or Mac.
5. **Android 17's local-network permission on a phone** (the emulator did not block LAN play without it).
6. **An end-of-game edge seen once in the M26 soak:** a member that misses `SESSION_END` while re-linking ends as `NoSurvivors`, with the right final state, rather than `Ended`. It did not come back in 3 re-runs of the seed. **Owner decision (2026-12-22): accepted as a documented limitation** (Decisions HM-021); the Docker offline soak may still flag it rarely.
7. **iOS** (Swift facade, iOS Iroh, Android↔iOS same room) comes next per ROAD-005, and needs the owner's Mac and iPhone. Then **Phase 7** (hardening; the wire and hash freeze, Phase 4 Q-5, is still open).

### M28 checkpoint: the slow suites

Run on the M28 commit in a separate worktree; stopped early at the owner's request (2026-12-22) to finish the session.

| Suite | Result |
|---|---|
| `iroh/offline-test.sh` | 134 passed, 0 failed |
| `docker/play.sh` | 16 checks ok |
| `docker/faults.sh` | 19 checks ok |
| `docker/discover.sh` | 54 checks ok |
| `docker/offline.sh`, `docker/internet.sh` | **not run at M28** (stopped); both ran at M26 on the same Rust code |
| Emulator (API 37) | 9 instrumented tests and 3 Android unit tests pass |

## Finalization as built (2026-12-22)

**HM-020 is implemented.** No wire change; `turnnet-core` only.

- A link keeps the `host_capable` its `HELLO` `Capabilities` carried (a `JOIN_REQUEST`'s own `Capabilities` override it for a join). When the link is bound to a member, that value becomes the member's `host_capable`. Heartbeats still update it afterwards.
- **Deviation (internal, no question needed):** HM-020 names the host admitting a join or accepting a reconnect. The code does this on every bound link, mesh links between members included. So a member that later becomes host also knows the others' `host_capable` before their heartbeats. Only the leaving host reads this value (`HOST_TRANSFER`), so nothing else changes.
- The JVM tests of M26 still wait one heartbeat before the host leaves. They pass either way and were left as they are.

**Tested** (`sim/tests/migration.rs`, 4 seeds each, invariant checker on every step):

- `host_leave_right_after_join_hands_over_to_the_newcomer` at 2, 4 and 8. Only the last joiner can host, and its heartbeats to the host are dropped. The host leaves right after the join; the newcomer takes over at term 2; nobody ends; play goes on.
- `host_leave_right_after_reconnect_hands_over` at 2, 4 and 8. The only member that can host is in the background, so it reports "not capable". It loses its links and comes back to the foreground, with its heartbeats to the host dropped. The host leaves as soon as the link is back, and the member takes over.
- `host_leave_right_after_a_non_capable_join_ends_the_session` at 2, 4 and 8: a newcomer whose join says it cannot host is not chosen (`NoEligibleHost`).
- `host_leave_skips_a_member_that_went_to_background` at 2, 4 and 8: heartbeats still override the join's value.
- Without the core change, the first two tests fail and the other two pass.

**Checks on the final code**

| Check | Result |
|---|---|
| `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings` | pass |
| `cargo test --workspace` | 420 passed, 0 failed, 8 ignored |
| `cargo test --workspace --features turnnet-core/unredacted-debug` | 417 passed, 0 failed, 8 ignored |
| Kotlin/JVM (`:turnnet-kotlin:test`) | 80 passed |
| `iroh/offline-test.sh` | 134 passed |
| `docker/play.sh`, `faults.sh`, `discover.sh` | 16, 19 and 54 checks ok |
| `docker/offline.sh` (with the soak) | 73 checks ok, 0 failed |
| `docker/internet.sh` | 23 checks ok |
| Emulator (API 37) | 9 instrumented tests and 3 Android unit tests pass |

This also covers the two suites skipped at the M28 checkpoint (`offline`, `internet`).

**Still open:** items 1, 2 and 4–7 of the Phases 5–6 summary (every phone row, the Nearby mesh limit, Windows and macOS runs, Android 17's permission on a phone, HM-021 as accepted, iOS and Phase 7).

**CI on the PR (first run of the Phase 5–6 jobs):** `rust-desktop` on Windows and macOS passed. Two fixes followed:

- **A race in `turnnet-iroh` (since M20):** the driver reported "stopped" before closing its command channel. So a `command()` sent right after `is_stopped()` turned true could return `Ok` and be lost unread, instead of failing with `SessionClosed`. The driver now closes the channel first. Found by `control.rs::split_handle_commands_and_events` on the CI runner. Pinned to one CPU here, that test failed 40 of 40 runs before the fix and 0 of 40 after.
- **The `kotlin-android` job's setup:** `android-actions/setup-android@v3` installs `tools platform-tools` by default, and current cmdline-tools have no `tools` package. It now installs `platform-tools` only.

## Same-room permissions as built (2026-12-29)

Found by the Ludo game with Google's real Nearby on two emulators; fixed with the owner's go-ahead. No Rust or wire change, and no new API: `TurnNetPermissions.requiredForSameRoom` returns more permissions than before.

**Gaps fixed**

- **`neverForLocation`:** the sample app's manifest declared `BLUETOOTH_SCAN` and `NEARBY_WIFI_DEVICES` without `android:usesPermissionFlags="neverForLocation"`. On Android 13 and 17, Google then refused to search or advertise with `MISSING_PERMISSION_ACCESS_COARSE_LOCATION`. TurnNet's adapter does not see that refusal, so the game just found nobody.
- **Coarse location:** Android 12 (API 31 and 32) ignores a request for the fine location without the coarse one, so both are asked for. Google's list has both for Nearby on API 29 and 30 too. The sample declares the coarse one up to API 32.
- **`ACCESS_LOCAL_NETWORK`** is now also asked for in the same room from Android 17. Google requires it for Nearby over Wi-Fi. For Wi-Fi Aware it is a precaution: Android's documentation guards all local traffic and names no exception for it. It is in the same permission group as the others, so the player gets no extra question.

**For games that already play in the same room:** copy these manifest lines again. An app that still declares `ACCESS_COARSE_LOCATION` only up to API 28 now reports `PERMISSIONS` for Nearby on Android 10 to 12.

**Tested**

| Check | Before | After |
|---|---|---|
| `nearby-spike.sh`, emulators with Android 13 and 17 | 0 connections, Google's refusal in the system log | connected, 200 of 200 messages each way, in order |
| `sameroom.sh play discover restart transfer`, the same two | not run | 4 passed |
| Permission questions of the sample app, answered by hand | not run | one question on each; everything granted |
| `RulesTest` (3 new tests; one checks the sample's manifest against the permission list for API 26 to 37) | the 3 new ones fail | 6 passed |
| Instrumented tests, Android 13 and 17 | | 9 passed on each |

`cargo fmt`, `clippy`, `cargo test --workspace` (420 passed, and 417 with `unredacted-debug`) and `:turnnet-kotlin:test` (80 passed) also pass.

**Not tested:** Android 10 to 12 (no emulator for them here; that part follows Google's and Android's documentation), Wi-Fi Aware, and real phones.
