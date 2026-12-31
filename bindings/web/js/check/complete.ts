// The other half of `samples.ts`: every event and diagnostic the SDK's types
// promise is one the Rust build can send.
import type { Diagnostic, SessionEvent } from "../src/index.js";
import type { diagnostics, events } from "./samples.js";

type Same<A, B> = [Exclude<A, B>, Exclude<B, A>] extends [never, never] ? true : never;

export const allEvents: Same<SessionEvent["type"], (typeof events)[number]["type"]> = true;
export const allDiagnostics: Same<Diagnostic["type"], (typeof diagnostics)[number]["type"]> = true;
