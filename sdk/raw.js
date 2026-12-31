// The Rust build's own interface, loaded once per page. Not exported.
import init, * as wasm from "./wasm/turnnet_web.js";
import { TurnNetError } from "./error.js";
let loading;
/** Downloads and starts the WebAssembly part; later calls reuse it. */
export function load() {
    loading ??= init().then(() => wasm, (e) => {
        loading = undefined; // The next call tries the download again.
        throw e;
    });
    return loading;
}
/** Errors from Rust carry a `code`; anything else is passed on as it is. */
export function typed(e) {
    const code = e instanceof Error && e.name === "TurnNetError" && "code" in e ? e.code : undefined;
    return code === undefined ? e : new TurnNetError(code, e.message);
}
export async function call(f) {
    try {
        return await f();
    }
    catch (e) {
        throw typed(e);
    }
}
