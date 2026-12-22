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
| Q-6 | **Partly:** the owner has Android phones and tablets, an iPhone and a Mac. How many Android devices, which models and Android versions, and which support Wi-Fi Aware: still needed before M22. Tablets count as same-room devices. | TEST-015 |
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
