// The Rust build's own interface, loaded once per page. Not exported.
import init, * as wasm from "./wasm/turnnet_web.js";
import { TurnNetError } from "./error.js";
import type { ErrorCode } from "./names.js";
import type { Peer, PeerPath, SessionInfo, SessionState } from "./types.js";

/** What `Session.snapshot` sends as JSON; the state comes beside it. */
export interface SnapshotJson {
  readonly state: SessionState;
  readonly host: string | null;
  readonly myPeerId: string | null;
  readonly info: SessionInfo | null;
  readonly peers: readonly Peer[];
  readonly paths: readonly PeerPath[];
}

let loading: Promise<typeof wasm> | undefined;

/** Downloads and starts the WebAssembly part; later calls reuse it. */
export function load(): Promise<typeof wasm> {
  loading ??= init().then(
    () => wasm,
    (e: unknown) => {
      loading = undefined; // The next call tries the download again.
      throw e;
    },
  );
  return loading;
}

/** Errors from Rust carry a `code`; anything else is passed on as it is. */
export function typed(e: unknown): unknown {
  const code = e instanceof Error && e.name === "TurnNetError" && "code" in e ? e.code : undefined;
  return code === undefined ? e : new TurnNetError(code as ErrorCode, (e as Error).message);
}

export async function call<T>(f: () => Promise<T>): Promise<T> {
  try {
    return await f();
  } catch (e) {
    throw typed(e);
  }
}
