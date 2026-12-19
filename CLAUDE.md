# CLAUDE.md — working rules for this repository

Read this before any change. These rules come from the project owner. If a spec in `docs/` disagrees with this file on **scope or process**, this file wins, and you raise the conflict with the owner instead of resolving it yourself. On architecture and protocol detail, the precedence in the docs still applies: Decisions > Implementation Spec > Phase 1 Plan.

## 1. Who reviews what

- The owner does **not read the generated code**. Tests and docs are the only review. A change counts as done only when tests prove it.
- So every behavior change needs tests in the same change (PROC-002), and the summary to the owner must say in plain words what was tested, what was not, and any deviation from the plan.
- Never mark a milestone or a feature done on code inspection alone.

## 2. Scope: keep it small

TurnNet is **only the networking/session layer** for **turn-based games with 2–8 players**.

In scope: sessions, join/leave, moving opaque action/state bytes, exactly-once actions, state replication, reconnect, host migration, and the transports named in the Decisions file.

Out of scope, always in the game code and never in TurnNet:
- game rules, turn order, scoring, win conditions, randomness logic;
- rendering, UI, animation, sound, assets, engine integration;
- lobbies, matchmaking, accounts, chat, voice, spectators.

Reference games: card games, Ludo, tic-tac-toe, and games very similar to them (small state, a few moves a minute, one player acts at a time). When a design choice comes up:
- Optimize for those games. Prefer simpler code and faster, more reliable network handling over generality.
- Do **not** add features for real-time, high-graphics, quiz/trivia or party games, or for high action rates (Decisions SCOPE-008).
- No turn timers, simultaneous-move rounds or other time-based game features in TurnNet; games build those themselves (SCOPE-009).
- 2–8 players exactly. Never assume 4. Do not design for more than 8.

### Fixed owner decisions (do not remove, narrow or question)

These were decided by the owner at the start and are required (SCOPE-010):
- **Three play profiles:** same-room phone to phone (Nearby, Wi-Fi Aware fallback), same Wi-Fi/LAN (Iroh, no Internet), and Internet (Iroh, relay fallback).
- **Host migration** when the host drops, including split-brain fencing and hidden-state (hidden-card) recovery.
- **State payload limits:** 1 MiB default, 16 MiB hard cap.

## 3. Ask before deciding (PROC-001)

Ask the owner (with options and a recommendation) **before implementing** whenever a choice:
- adds, removes, or narrows a feature, a genre, a transport, or a platform;
- changes the public API, the wire protocol, or an architecture decision in `docs/`;
- trades simplicity against generality, or speed against features;
- adds a dependency, or new infrastructure (CI jobs, containers, services);
- deviates from the milestone plan in `docs/Phase1_Implementation_Plan.md`.

Record each answer in the docs (the Plan's clarification tables, or the Decisions file) in the same change. Purely internal choices with an obvious answer do not need a question; list them in the summary instead.

## 4. Testing standard

- **Deterministic simulation first** (`turnnet-sim`): every feature is tested at 2, 4 and 8 players (all of 2–8 where cheap), over several seeds, with faults (loss, duplication, latency, partitions, node death) where relevant. Run the invariant checker.
- Test the failure paths, not only the happy path: rejects, limits, stale or duplicate messages, disconnects.
- Before reporting done, run all of these and say they pass:
  ```bash
  cargo fmt --all --check
  cargo clippy --workspace --all-targets -- -D warnings
  cargo test --workspace
  cargo test --workspace --features turnnet-core/unredacted-debug
  ```
- **Docker simulations (TEST-006):** when Phase 1 is complete (after M8), and before any Phase 2 transport work, remind the owner and propose Docker multi-process tests: one container per peer (2, 4 and 8) on a Docker network, `tc netem` for latency, loss and partitions, and container kill/restart for host death and reconnect. Docker is **not installed** on the dev machine yet. Do not set it up without the owner's approval.
- If a test cannot be run here (devices, Nearby, Wi-Fi Aware), say so explicitly.

## 5. Docs and process

- All docs are Markdown. Architecture changes update Decisions, Implementation Spec and AI Context together (DOC-003/DOC-004).
- Each milestone ends with an "as built: deviations" section in the Phase 1 Plan.
- Work on a branch per milestone; commit only when asked.
- Requires stable Rust (edition 2024) and `protoc`.
