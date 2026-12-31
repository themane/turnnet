// A player's saved seat (Decisions REC-014): what brings them back into the
// game after a reload. It lies in the tab's session storage, so it is gone
// when the tab closes. A browser lock lets only one tab use it (web plan P-7).
import { TurnNetError } from "./error.js";
/** A reload may start before the browser has let go of the old page's lock. */
const LOCK_WAIT_MS = 3_000;
const key = (appId) => "turnnet.seat." + Array.from(appId, (b) => b.toString(16).padStart(2, "0")).join("");
/** `<session id>.<peer id>.` and then the seat, one character per byte. */
const SAVED = /^([0-9a-f]{32}\.[0-9a-f]{32})\.([\0-\xff]+)$/;
function storage() {
    try {
        return globalThis.sessionStorage;
    }
    catch {
        return undefined; // Blocked by the player's settings.
    }
}
/** Resolves to a function that releases the lock, or `undefined` if it is taken. */
function lock(name) {
    return new Promise((done) => {
        navigator.locks
            .request(`turnnet.seat.${name}`, { signal: AbortSignal.timeout(LOCK_WAIT_MS) }, () => new Promise((release) => done(release)))
            .catch(() => done(undefined));
    });
}
export class Seat {
    key;
    #name;
    #release;
    /** The game is over for this player: nothing is saved any more. */
    #over = false;
    #saving = false;
    #again = false;
    #saved = false;
    #problem;
    constructor(key) {
        this.key = key;
    }
    static for(appId) {
        return new Seat(key(appId));
    }
    static forget(appId) {
        storage()?.removeItem(key(appId));
    }
    /** Whether the storage holds this session's seat. */
    get saved() {
        return this.#saved;
    }
    /**
     * Takes the seat this tab saved; `undefined` if there is none. Throws
     * `SeatInUse` when another tab plays with it.
     */
    async take() {
        const text = storage()?.getItem(this.key);
        if (text == null)
            return undefined;
        const [, name, bytes] = SAVED.exec(text) ?? [];
        if (!name || !bytes) {
            storage()?.removeItem(this.key);
            throw new TurnNetError("RestoreFailed", "the saved seat is damaged");
        }
        if (navigator.locks) {
            this.#release = await lock(name);
            if (!this.#release)
                throw new TurnNetError("SeatInUse", "another tab is playing with this seat");
        }
        this.#name = name;
        this.#saved = true;
        return Uint8Array.from(bytes, (c) => c.charCodeAt(0));
    }
    /**
     * Saves the seat as `read` gives it; calls during a save make one more
     * save after it. `failed` hears of each new problem once.
     */
    async save(name, read, failed) {
        this.#again = true;
        if (this.#saving)
            return;
        this.#saving = true;
        while (this.#again && !this.#over) {
            this.#again = false;
            const problem = await this.#save(name, read);
            if (problem && problem !== this.#problem)
                failed(problem);
            this.#problem = problem;
        }
        this.#saving = false;
    }
    async #save(name, read) {
        const store = storage();
        if (!store)
            return "NoStorage";
        if (this.#name !== name) {
            // Without locks (a page that is not HTTPS) two tabs could fight over it.
            if (!navigator.locks)
                return "NoLock";
            this.#release ??= await lock(name);
            if (!this.#release)
                return "NoLock";
            this.#name = name;
        }
        const seat = await read();
        if (!seat || this.#over)
            return undefined;
        let text = `${name}.`;
        for (let i = 0; i < seat.length; i += 8192)
            text += String.fromCharCode(...seat.subarray(i, i + 8192));
        try {
            store.setItem(this.key, text);
            this.#saved = true;
            return undefined;
        }
        catch {
            // An older save of this game still brings the player back; one of
            // another game does not.
            if (!this.#saved)
                store.removeItem(this.key);
            return "TooLarge";
        }
    }
    /** The player is out of this game for good. */
    forget() {
        this.#over = true;
        this.#saved = false;
        const store = storage();
        // What is there may be another game's: never saved this one, or joined
        // the next one since.
        if (this.#name && store?.getItem(this.key)?.startsWith(this.#name))
            store.removeItem(this.key);
    }
    /** The session has stopped; another tab or a reload may take the seat. */
    release() {
        this.#over = true;
        this.#release?.();
        this.#release = undefined;
    }
}
