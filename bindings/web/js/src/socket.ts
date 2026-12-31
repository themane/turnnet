/** While the browser says it is offline, only one real attempt in this time. */
const OFFLINE_RETRY_MS = 90_000;

let last = -Infinity;

/**
 * Opens the WebSockets of the WebAssembly part; `build.sh` puts this call
 * into the generated code.
 *
 * Firefox makes a page wait before it may connect again to a server it could
 * not reach: 1.5 times longer after each failure, up to a minute, and a
 * success or about a minute without a failure ends that. Iroh retries all
 * the time while the player is offline, so coming back took 40 s. Offline
 * attempts therefore fail here, unseen by the browser. One now and then goes
 * through, because a browser can be wrong about being offline.
 */
export function openSocket(url: string, protocols?: string | string[]): WebSocket {
  if (!navigator.onLine) {
    const now = performance.now();
    if (now - last < OFFLINE_RETRY_MS) throw new DOMException("the browser is offline", "NetworkError");
    last = now;
  }
  return new WebSocket(url, protocols);
}
