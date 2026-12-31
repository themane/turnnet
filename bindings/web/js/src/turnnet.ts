import { call, load } from "./raw.js";
import { TurnNetError } from "./error.js";
import { Session } from "./session.js";
import type { RepresentationKind } from "./types.js";
import type { Runtime } from "./wasm/turnnet_web.js";

export interface StartOptions {
  /**
   * The game's own relays, 1 to 8 URLs, the same for every player; or
   * `"IrohPublic"`, Iroh's free public relays, for development only.
   */
  readonly relays: readonly string[] | "IrohPublic";
  /** Largest game state, 1 MiB by default and at most 16 MiB. The host and every player need the same. */
  readonly maxStateBytes?: number;
  /** Largest move, 65,024 bytes by default and at most (64 KiB less room for the message around it). */
  readonly maxActionBytes?: number;
}

export interface JoinOptions {
  /** The game and its version; another `appId` is refused (1 to 128 bytes). */
  readonly appId: Uint8Array;
  /** The encoded invite; `inviteFromText` reads it from a link. */
  readonly invite: Uint8Array;
  /**
   * The game's replication policy, if it has one of its own (hidden cards):
   * the `policyId` and `kind` its apps use. Without it, everyone sees the
   * whole state.
   */
  readonly policy?: { readonly id: number; readonly kind: RepresentationKind };
  /** What others see of this player (name, avatar…), at most 256 bytes. */
  readonly displayMetadata?: Uint8Array;
}

/** What only an app can do. A page that asks for it is told so. */
interface NotInBrowser {
  readonly profile?: string;
  readonly bind?: string;
  readonly relayRootCerts?: Uint8Array[];
}

/**
 * TurnNet in this page. It joins `INTERNET` games and never hosts. One game
 * at a time; `shutdown` it when done.
 *
 * It follows the page by itself: coming back into view, being restored from
 * the back/forward cache and going online all reconnect at once.
 */
export class TurnNet {
  readonly #raw: Runtime;
  #session: Session | undefined;
  /** Calls into Rust still running; `shutdown` must come after them. */
  readonly #running = new Set<Promise<unknown>>();
  #closing: Promise<void> | undefined;
  readonly #listening = new AbortController();

  private constructor(raw: Runtime) {
    this.#raw = raw;
    const { signal } = this.#listening;
    const visible = (): void => this.#session?.setVisible(document.visibilityState === "visible");
    const network = (): void => {
      if (this.#closing) return;
      void this.#run(() => this.#raw.networkChanged()).catch(() => {});
      visible();
    };
    if (typeof document !== "undefined") {
      document.addEventListener("visibilitychange", visible, { signal });
      document.addEventListener("resume", visible, { signal });
      addEventListener("pageshow", (e) => void (e.persisted && visible()), { signal });
      addEventListener("online", network, { signal });
      // Not in every browser: Wi-Fi to mobile data without going offline.
      const { connection } = navigator as { connection?: EventTarget };
      connection?.addEventListener("change", network, { signal });
    }
  }

  /**
   * Starts TurnNet. Throws `BadRelayConfig`, `InvalidOptions`, and
   * `NotInBrowser` for what only an app can do.
   */
  static start(options: StartOptions): Promise<TurnNet> {
    const { relays, maxStateBytes, maxActionBytes, profile, bind, relayRootCerts } = options as StartOptions & NotInBrowser;
    return call(async () => {
      const { Runtime } = await load();
      const urls = relays === "IrohPublic" ? ["n0"] : relays.filter((r) => r !== "n0");
      return new TurnNet(await Runtime.start(urls, maxStateBytes, maxActionBytes, profile, bind, relayRootCerts));
    });
  }

  /** The TurnNet version of this build. */
  static async version(): Promise<string> {
    return (await load()).turnnetVersion();
  }

  /**
   * Joins a game. The outcome comes as an event: `SessionJoined` or
   * `JoinRejected`. Throws `InvalidInvite`, `InvalidOptions`,
   * `ProfileMismatch` (the invite is for a LAN or same-room game), `Busy`
   * (this page is in a game already) or `ShutDown`.
   */
  joinInvite({ appId, invite, policy, displayMetadata }: JoinOptions): Promise<Session> {
    if (this.#closing) return Promise.reject(new TurnNetError("ShutDown", "TurnNet is shut down"));
    return this.#run(async () => {
      const raw = await this.#raw.joinInvite(appId, displayMetadata ?? new Uint8Array(), invite, policy?.id, policy?.kind === "PublicPrivate");
      const session = (this.#session = new Session(raw));
      // A page may join while it is hidden already.
      if (typeof document !== "undefined" && document.visibilityState === "hidden") session.setVisible(false);
      return session;
    });
  }

  #run<T>(f: () => Promise<T>): Promise<T> {
    const p = call(f);
    const done = p.then(() => {}, () => {}).then(() => void this.#running.delete(done));
    this.#running.add(done);
    return p;
  }

  /**
   * Whether this page has reached a relay. While it stays `false`, the
   * player is offline: show "connecting", then "offline".
   */
  get relayReady(): boolean {
    return !this.#closing && this.#raw.relayReady();
  }

  /**
   * Stops TurnNet in this page. A session still running stops without
   * leaving: the others see this player drop out. Calling it again is fine.
   */
  shutdown(): Promise<void> {
    this.#closing ??= (async () => {
      this.#listening.abort();
      await Promise.all(this.#running);
      await this.#raw.shutdown();
      await this.#session?.stopped;
    })();
    return this.#closing;
  }
}
