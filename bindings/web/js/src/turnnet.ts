import { call, load } from "./raw.js";
import { TurnNetError } from "./error.js";
import { Seat } from "./seat.js";
import { Session } from "./session.js";
import type { RepresentationKind } from "./types.js";
import type { Runtime, Session as RawSession } from "./wasm/turnnet_web.js";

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

/** The same `appId` and `policy` as for `joinInvite`. */
export type RestoreOptions = Pick<JoinOptions, "appId" | "policy">;

/** What only an app can do. A page that asks for it is told so. */
interface NotInBrowser {
  readonly profile?: string;
  readonly bind?: string;
  readonly relayRootCerts?: Uint8Array[];
}

/** When to look, after the network or the page is back, whether the relay is too. */
const RELAY_CHECKS_MS = [1_000, 4_000, 8_000];

const visible = (): boolean => document.visibilityState === "visible";

/**
 * TurnNet in this page. It joins `INTERNET` games and never hosts. One game
 * at a time; `shutdown` it when done.
 *
 * It follows the page by itself: coming back into view, being restored from
 * the back/forward cache and going online all reconnect at once.
 */
export class TurnNet {
  #raw: Runtime;
  readonly #begin: () => Promise<Runtime>;
  #policy: JoinOptions["policy"];
  /** The latest call to `#wake`; an older one stops when it sees another. */
  #waking: object | undefined;
  #session: Session | undefined;
  /** Calls into Rust still running; `shutdown` must come after them. */
  readonly #running = new Set<Promise<unknown>>();
  #closing: Promise<void> | undefined;
  readonly #listening = new AbortController();

  private constructor(raw: Runtime, begin: () => Promise<Runtime>) {
    this.#raw = raw;
    this.#begin = begin;
    const { signal } = this.#listening;
    const shown = (): void => {
      this.#session?.setVisible(visible());
      if (visible()) void this.#wake();
    };
    const network = (): void => {
      void this.#run(() => this.#raw.networkChanged()).catch(() => {});
      this.#session?.setVisible(visible());
      void this.#wake();
    };
    if (typeof document !== "undefined") {
      document.addEventListener("visibilitychange", shown, { signal });
      document.addEventListener("resume", shown, { signal });
      addEventListener("pageshow", (e) => void (e.persisted && shown()), { signal });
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
      const begin = (): Promise<Runtime> => Runtime.start(urls, maxStateBytes, maxActionBytes, profile, bind, relayRootCerts);
      return new TurnNet(await begin(), begin);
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
   *
   * The player's seat is then kept in the tab's session storage until the
   * game ends or the tab closes; see `restore`. Scripts on the page can read
   * it, so do not load ones you do not trust.
   */
  joinInvite({ appId, invite, policy, displayMetadata }: JoinOptions): Promise<Session> {
    return this.#run(async () =>
      this.#adopt(
        await this.#raw.joinInvite(appId, displayMetadata ?? new Uint8Array(), invite, policy?.id, policy?.kind === "PublicPrivate"),
        Seat.for(appId),
        policy,
      ),
    );
  }

  /**
   * Comes back to the game this tab was in, after a reload or after contact
   * was lost for too long. Call it before `joinInvite`; `null` means that
   * the tab has no saved seat.
   *
   * The session starts `Reconnecting`, with the last state this tab had.
   * `ConnectionRestored` follows, or `SessionEnded`. A move that was under
   * way is sent again and counts once: look at the state before repeating it.
   *
   * Throws `SeatInUse` (another tab, such as a duplicate of this one, plays
   * with the seat), `RestoreFailed` (damaged, or saved under another policy;
   * it is then forgotten), `Busy` or `ShutDown`.
   */
  restore({ appId, policy }: RestoreOptions): Promise<Session | null> {
    return this.#run(async () => {
      const seat = Seat.for(appId);
      const blob = await seat.take();
      if (!blob) return null;
      try {
        return this.#adopt(await this.#raw.restore(blob, policy?.id, policy?.kind === "PublicPrivate"), seat, policy);
      } catch (e) {
        if (e instanceof Error && "code" in e && e.code === "RestoreFailed") seat.forget();
        seat.release();
        throw e;
      }
    });
  }

  /** Drops the seat this tab saved for a game, so that `restore` finds none. */
  static forgetSeat(appId: Uint8Array): void {
    Seat.forget(appId);
  }

  #adopt(raw: RawSession, seat: Seat, policy: JoinOptions["policy"]): Session {
    this.#policy = policy;
    const session = (this.#session = new Session(raw, seat));
    // A page may join while it is hidden already.
    if (typeof document !== "undefined" && !visible()) session.setVisible(false);
    return session;
  }

  /**
   * The page or its network is back. While it was away Iroh waited longer
   * and longer between attempts to reach the relay, up to about 30 s, and it
   * goes on waiting now. So if the relay is still not there after a moment,
   * the session moves to a new connection.
   */
  async #wake(): Promise<void> {
    const me = (this.#waking = {});
    for (const ms of RELAY_CHECKS_MS) {
      await new Promise((r) => setTimeout(r, ms));
      if (this.#waking !== me || this.#closing || !navigator.onLine || this.#raw.relayConnected()) return;
      await this.#run(() => this.#renew()).catch(() => {});
    }
  }

  async #renew(): Promise<void> {
    const session = this.#session, policy = this.#policy;
    if (!session) return;
    const old = this.#raw;
    const next = await this.#begin();
    const moved = await session
      .renew((seat) => next.restore(seat, policy?.id, policy?.kind === "PublicPrivate"))
      .catch(() => false);
    if (moved) {
      this.#raw = next;
      if (typeof document !== "undefined" && !visible()) session.setVisible(false);
    }
    // Without waiting: an unreachable relay makes this slow.
    void (moved ? old : next).shutdown().catch(() => {});
  }

  #run<T>(f: () => Promise<T>): Promise<T> {
    if (this.#closing) return Promise.reject(new TurnNetError("ShutDown", "TurnNet is shut down"));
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
