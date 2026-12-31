import { typed } from "./raw.js";
/** Diagnostics kept while nobody listens. */
const KEPT_DIAGNOSTICS = 200;
/** After these, what brings the player back has changed. */
const SAVE_AFTER = new Set([
    "SessionJoined",
    "StateCommitted",
    "ActionSubmitted",
    "ActionRejected",
    "HostChanged",
    "PeerRouteChanged",
    "ConnectionRestored",
]);
/**
 * Calls every handler. What a handler throws is reported to the page like
 * any uncaught error, and changes nothing here.
 */
class Listeners {
    keep;
    #all = new Set();
    /** What came before the first handler; `undefined` once there was one. */
    #early;
    constructor(keep) {
        this.keep = keep;
        this.#early = keep > 0 ? [] : undefined;
    }
    add(handler) {
        const own = { handler, waiting: this.#early };
        this.#early = undefined;
        this.#all.add(own);
        // Later than this call, so that the caller has its return value first.
        // What arrives until then waits its turn.
        if (own.waiting) {
            queueMicrotask(() => {
                for (let v; own.waiting?.length;) {
                    v = own.waiting.shift();
                    this.#call(own, v);
                }
                own.waiting = undefined;
            });
        }
        return () => void this.#all.delete(own);
    }
    send(value) {
        if (this.#early) {
            this.#early.push(value);
            if (this.#early.length > this.keep)
                this.#early.shift();
        }
        for (const l of [...this.#all]) {
            if (l.waiting)
                l.waiting.push(value);
            else
                this.#call(l, value);
        }
    }
    #call(l, value) {
        if (!this.#all.has(l))
            return; // Unsubscribed meanwhile.
        try {
            l.handler(value);
        }
        catch (e) {
            reportError(e);
        }
    }
}
/**
 * One game this page has joined, or is joining. Commands return at once;
 * what became of them arrives as events.
 */
export class Session {
    #raw;
    /** Moves made while the connection is being replaced. */
    #held;
    #seat;
    #events = new Listeners(Infinity);
    #diagnostics = new Listeners(KEPT_DIAGNOSTICS);
    #snapshots = new Listeners(0);
    #snapshot;
    #json = "";
    #stateId;
    /** Settles once the session has stopped and its last event was handed out. */
    stopped;
    /** @internal Use `TurnNet.joinInvite` or `TurnNet.restore`. */
    constructor(raw, seat) {
        this.#raw = raw;
        this.#seat = seat;
        this.#snapshot = this.#read();
        this.stopped = this.#follow().finally(() => seat.release());
    }
    /** The session now. Already up to date when an event is handed out. */
    get snapshot() {
        return this.#snapshot;
    }
    /**
     * Whether a reload of this tab can bring the player back
     * (`TurnNet.restore`). A diagnostic `SeatNotSaved` says why not.
     */
    get seatSaved() {
        return this.#seat.saved;
    }
    /** Every later snapshot. Returns a function that unsubscribes. */
    onSnapshot(handler) {
        return this.#snapshots.add(handler);
    }
    /**
     * Every event, in order. The first handler also gets the events that came
     * before it. Returns a function that unsubscribes.
     */
    onEvent(handler) {
        return this.#events.add(handler);
    }
    /** Diagnostics for developers, as `onEvent`; the last 200 are kept for the first handler. */
    onDiagnostic(handler) {
        return this.#diagnostics.add(handler);
    }
    /**
     * Sends a move to the host. `ActionSubmitted`, then exactly one of
     * `ActionCommitted` and `ActionRejected`, follow. With an `actionId` of
     * your own (32 hex characters), sending the same move again counts once.
     */
    submitAction(payload, actionId) {
        const send = () => this.#raw.submitAction(payload, actionId);
        if (this.#held)
            this.#held.push(send);
        else
            this.#do(send);
    }
    /** Leaves the game for good. `SessionEnded` follows. */
    leave() {
        const send = () => this.#raw.leave();
        if (this.#held)
            this.#held.push(send);
        else
            this.#do(send);
        this.#seat.forget();
    }
    /** @internal The page came into view or went out of it. */
    setVisible(visible) {
        try {
            this.#raw.setVisible(visible);
        }
        catch {
            // The session has stopped; nothing to tell.
        }
    }
    /**
     * @internal Goes on over a new connection, as after a reload but with this
     * same object: the old one cannot be saved in good time. `restore` starts
     * a session from the seat. Nothing changes if that fails.
     */
    async renew(restore) {
        if (this.#held)
            return false;
        this.#held = [];
        try {
            const seat = await this.#raw.exportSeat();
            if (!seat)
                return false; // Not joined yet, or over.
            const next = await restore(seat);
            const old = this.#raw;
            this.#refresh();
            if (this.#snapshot.state === "Ended")
                return false; // It ran out of time just now.
            this.#raw = next;
            await old.stop();
            return true;
        }
        finally {
            const held = this.#held;
            this.#held = undefined;
            for (const send of held) {
                try {
                    send();
                }
                catch {
                    // The session has stopped; its last event said so.
                }
            }
        }
    }
    #do(f) {
        try {
            f();
        }
        catch (e) {
            throw typed(e);
        }
    }
    /** The snapshot now, if it is not the one we have. */
    #read() {
        const [json, id, kind, publicState, privateState] = this.#raw.snapshot(this.#stateId);
        let gameState = this.#snapshot?.gameState ?? null;
        if (id !== undefined && kind && publicState) {
            this.#stateId = id;
            gameState = { kind, publicState, ...(privateState && { privateState }) };
        }
        else if (json === this.#json) {
            return undefined;
        }
        this.#json = json;
        return { ...JSON.parse(json), gameState };
    }
    #refresh() {
        const s = this.#read();
        if (!s)
            return;
        this.#snapshot = s;
        this.#snapshots.send(s);
    }
    /** Saves the seat, or forgets it once the player is out for good. */
    #keep(e) {
        if (e.type === "SessionEnded") {
            // Out of reach is not out of the game: from the seat the player can
            // try again.
            if (e.reason === "Left" || e.reason === "Removed" || e.reason === "Ended")
                this.#seat.forget();
            return;
        }
        const { info, myPeerId } = this.#snapshot;
        if (!info || !myPeerId || !SAVE_AFTER.has(e.type))
            return;
        void this.#seat.save(`${info.sessionId}.${myPeerId}`, () => this.#raw.exportSeat(), (problem) => this.#diagnostics.send({ type: "SeatNotSaved", problem }));
    }
    /** Hands out what happens until the session has stopped, on every connection it has. */
    async #follow() {
        for (let raw; raw !== this.#raw;) {
            raw = this.#raw;
            await this.#followOne(raw);
        }
    }
    async #followOne(raw) {
        this.#refresh();
        await Promise.all([
            (async () => {
                for (let e; (e = await raw.nextEvent()) !== undefined;) {
                    this.#refresh();
                    const event = JSON.parse(e);
                    // Not the end: the game goes on over the new connection.
                    if (event.type === "SessionEnded" && raw !== this.#raw)
                        continue;
                    this.#keep(event);
                    this.#events.send(event);
                }
            })(),
            (async () => {
                for (let d; (d = await raw.nextDiagnostic()) !== undefined;) {
                    this.#diagnostics.send(JSON.parse(d));
                }
            })(),
            (async () => {
                while (await raw.snapshotChanged())
                    this.#refresh();
            })(),
        ]);
    }
}
