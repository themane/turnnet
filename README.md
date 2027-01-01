# TurnNet (working name)

Engine-agnostic multiplayer networking/session library for casual, low-bandwidth,
turn-based games (2–8 players) on desktop and Android, with iOS later.

> **TurnNet** is a placeholder name.

## Status

- **Phase 1 ✅** ("semantics first"): Rust session core, protocol, and deterministic
  simulation. See [docs/Phase1_Implementation_Plan.md](docs/Phase1_Implementation_Plan.md).
- **Phase 2 ✅** (Iroh core transport, M9–M13): `turnnet-iroh` runs sessions over Iroh
  QUIC on a local network with no Internet and no relay. It covers join by invite, the full
  mesh, host migration, restart from the recovery blob, address changes, large states on
  their own streams, and diagnostics. It is tested in one process and as 2–8 Docker
  containers with network faults.
- **Phase 3 ✅** (Local LAN, M14–M15): discovery on the local network (mDNS under the
  `turnnet-v2` service + the TurnNet session probe), so players find a game without an
  invite. Offline LAN acceptance runs 2–8 Docker containers behind a router with no
  Internet: discovery, play, a member restored from its blob, host death and migration,
  and a seeded fault soak, with no packet leaving the LAN and no relayed path. **Next:**
  Internet play (Phase 4: M16 to M19 are done, awaiting the owner to close
  the phase): the `INTERNET` profile with the game's relays, play through NAT
  routers, relays and IPv6 in Docker, path changes, host death and restarts
  over the Internet, a fault soak, 8-player mesh measurements, and one run
  through n0's public relays. Then Android: the Kotlin SDK, phone tests, and same-room
  play over Nearby and Wi-Fi Aware, in one plan (approved:
  [docs/Phase5_6_Android_Implementation_Plan.md](docs/Phase5_6_Android_Implementation_Plan.md));
  iOS after it. Desktop apps stay supported throughout. **Phases 5–6 for Android
  (M20–M28) are built**: the Kotlin SDK (`platform/kotlin`, also for desktop
  JVM apps), the Android library and sample app (`platform/android`), the
  same-room profile over Google Nearby with Wi-Fi Aware as fallback. All of
  it is tested on the desktop JVM and the Android emulator. **Phone tests are
  pending** (`platform/android/device-tests/README.md`). See
  [docs/Phase2_3_Implementation_Plan.md](docs/Phase2_3_Implementation_Plan.md) and
  [docs/Phase4_Implementation_Plan.md](docs/Phase4_Implementation_Plan.md).

## Using TurnNet in your game

TurnNet is the networking/session layer: you provide game rules as a
`GameAdapter` working on opaque action/state bytes, and TurnNet handles hosting,
joining, exactly-once moves, state replication, host migration, reconnects, and
recovery — with no backend server.

👉 **[Game Integration Guide](docs/Game_Integration_Guide.md)**: concepts, how to
design your game state and rules, the session lifecycle, events, hidden
information, recovery, invites, configuration, testing, and a checklist.

> Phases 1 to 3 (M1 to M15) are complete: the session core, the simulator, and the Iroh
> runtime for the same Wi-Fi/LAN with no Internet, joining by discovery or invite. Internet
> play (Phase 4, M16 to M19) is built and tested in one process and in Docker; closing the
> phase is the owner's call. Today a game can use TurnNet from Rust on a desktop. Not yet:
> phone tests (the Android SDK and same room are built; their device tests are
> pending), iOS.

Players can also join an Internet game from a web page, without the app: the
TypeScript SDK `turnnet-web` ([bindings/web](bindings/web/README.md), guide
§17). It is tested in Chrome and Firefox; phones are pending.

## Building

Requires stable Rust (edition 2024) and `protoc` (protobuf compiler).

```bash
cargo test --workspace
```

The Kotlin SDK and Android library build with Gradle; see
[platform/README.md](platform/README.md). The web SDK has its own build; see
[bindings/web/README.md](bindings/web/README.md).

## Documentation

- [CLAUDE.md](CLAUDE.md) — working rules for coding agents (scope, ask-before-deciding, testing)
- [V2 Decisions](docs/Turn_Based_Multiplayer_Harness_V2_Decisions.md) — canonical architecture decisions
- [V2 Implementation Spec](docs/Turn_Based_Multiplayer_Harness_V2_Implementation_Spec.md)
- [V2 AI Context](docs/Turn_Based_Multiplayer_Harness_V2_AI_Context.md)
- [Phase 1 Implementation Plan](docs/Phase1_Implementation_Plan.md)
- [Wire protocol and hash encodings](docs/protocol.md)
- [Game Integration Guide](docs/Game_Integration_Guide.md)
- [Session API reference](docs/Session_API.md)
- [Docker multi-process harness](docker/README.md)

## License

Licensed under either of MIT or Apache-2.0 at your option.
