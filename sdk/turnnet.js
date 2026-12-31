import { call, load } from "./raw.js";
import { TurnNetError } from "./error.js";
import { Seat } from "./seat.js";
import { Session } from "./session.js";
/** When to look, after the network or the page is back, whether the relay is too. */
const RELAY_CHECKS_MS = [1_000, 4_000, 8_000];
const visible = () => document.visibilityState === "visible";
/**
 * TurnNet in this page. It joins `INTERNET` games and never hosts. One game
 * at a time; `shutdown` it when done.
 *
 * It follows the page by itself: coming back into view, being restored from
 * the back/forward cache and going online all reconnect at once.
 */
export class TurnNet {
    #raw;
    #begin;
    #policy;
    /** The latest call to `#wake`; an older one stops when it sees another. */
    #waking;
    #session;
    /** Calls into Rust still running; `shutdown` must come after them. */
    #running = new Set();
    #closing;
    #listening = new AbortController();
    constructor(raw, begin) {
        this.#raw = raw;
        this.#begin = begin;
        const { signal } = this.#listening;
        const shown = () => {
            this.#session?.setVisible(visible());
            if (visible())
                void this.#wake();
        };
        const network = () => {
            void this.#run(() => this.#raw.networkChanged()).catch(() => { });
            this.#session?.setVisible(visible());
            void this.#wake();
        };
        if (typeof document !== "undefined") {
            document.addEventListener("visibilitychange", shown, { signal });
            document.addEventListener("resume", shown, { signal });
            addEventListener("pageshow", (e) => void (e.persisted && shown()), { signal });
            addEventListener("online", network, { signal });
            // Not in every browser: Wi-Fi to mobile data without going offline.
            const { connection } = navigator;
            connection?.addEventListener("change", network, { signal });
        }
    }
    /**
     * Starts TurnNet. Throws `BadRelayConfig`, `InvalidOptions`, and
     * `NotInBrowser` for what only an app can do.
     */
    static start(options) {
        const { relays, maxStateBytes, maxActionBytes, profile, bind, relayRootCerts } = options;
        return call(async () => {
            const { Runtime } = await load();
            const urls = relays === "IrohPublic" ? ["n0"] : relays.filter((r) => r !== "n0");
            const begin = () => Runtime.start(urls, maxStateBytes, maxActionBytes, profile, bind, relayRootCerts);
            return new TurnNet(await begin(), begin);
        });
    }
    /** The TurnNet version of this build. */
    static async version() {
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
    joinInvite({ appId, invite, policy, displayMetadata }) {
        return this.#run(async () => this.#adopt(await this.#raw.joinInvite(appId, displayMetadata ?? new Uint8Array(), invite, policy?.id, policy?.kind === "PublicPrivate"), Seat.for(appId), policy));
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
    restore({ appId, policy }) {
        return this.#run(async () => {
            const seat = Seat.for(appId);
            const blob = await seat.take();
            if (!blob)
                return null;
            try {
                return this.#adopt(await this.#raw.restore(blob, policy?.id, policy?.kind === "PublicPrivate"), seat, policy);
            }
            catch (e) {
                if (e instanceof Error && "code" in e && e.code === "RestoreFailed")
                    seat.forget();
                seat.release();
                throw e;
            }
        });
    }
    /** Drops the seat this tab saved for a game, so that `restore` finds none. */
    static forgetSeat(appId) {
        Seat.forget(appId);
    }
    #adopt(raw, seat, policy) {
        this.#policy = policy;
        const session = (this.#session = new Session(raw, seat));
        // A page may join while it is hidden already.
        if (typeof document !== "undefined" && !visible())
            session.setVisible(false);
        return session;
    }
    /**
     * The page or its network is back. While it was away Iroh waited longer
     * and longer between attempts to reach the relay, up to about 30 s, and it
     * goes on waiting now. So if the relay is still not there after a moment,
     * the session moves to a new connection.
     */
    async #wake() {
        const me = (this.#waking = {});
        for (const ms of RELAY_CHECKS_MS) {
            await new Promise((r) => setTimeout(r, ms));
            if (this.#waking !== me || this.#closing || !navigator.onLine || this.#raw.relayConnected())
                return;
            await this.#run(() => this.#renew()).catch(() => { });
        }
    }
    async #renew() {
        const session = this.#session, policy = this.#policy;
        if (!session)
            return;
        const old = this.#raw;
        const next = await this.#begin();
        const moved = await session
            .renew((seat) => next.restore(seat, policy?.id, policy?.kind === "PublicPrivate"))
            .catch(() => false);
        if (moved) {
            this.#raw = next;
            if (typeof document !== "undefined" && !visible())
                session.setVisible(false);
        }
        // Without waiting: an unreachable relay makes this slow.
        void (moved ? old : next).shutdown().catch(() => { });
    }
    #run(f) {
        if (this.#closing)
            return Promise.reject(new TurnNetError("ShutDown", "TurnNet is shut down"));
        const p = call(f);
        const done = p.then(() => { }, () => { }).then(() => void this.#running.delete(done));
        this.#running.add(done);
        return p;
    }
    /**
     * Whether this page has reached a relay. While it stays `false`, the
     * player is offline: show "connecting", then "offline".
     */
    get relayReady() {
        return !this.#closing && this.#raw.relayReady();
    }
    /**
     * Stops TurnNet in this page. A session still running stops without
     * leaving: the others see this player drop out. Calling it again is fine.
     */
    shutdown() {
        this.#closing ??= (async () => {
            this.#listening.abort();
            await Promise.all(this.#running);
            await this.#raw.shutdown();
            await this.#session?.stopped;
        })();
        return this.#closing;
    }
}
