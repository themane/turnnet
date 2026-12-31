import { type SnapshotJson, typed } from "./raw.js";
import type { Seat } from "./seat.js";
import type { Diagnostic, GameState, RepresentationKind, SessionEvent, Snapshot } from "./types.js";
import type { Session as RawSession } from "./wasm/turnnet_web.js";

/** Diagnostics kept while nobody listens. */
const KEPT_DIAGNOSTICS = 200;

/** After these, what brings the player back has changed. */
const SAVE_AFTER: ReadonlySet<SessionEvent["type"]> = new Set([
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
class Listeners<T> {
  readonly #all = new Set<Listener<T>>();
  /** What came before the first handler; `undefined` once there was one. */
  #early: T[] | undefined;

  constructor(private readonly keep: number) {
    this.#early = keep > 0 ? [] : undefined;
  }

  add(handler: (value: T) => void): () => void {
    const own: Listener<T> = { handler, waiting: this.#early };
    this.#early = undefined;
    this.#all.add(own);
    // Later than this call, so that the caller has its return value first.
    // What arrives until then waits its turn.
    if (own.waiting) {
      queueMicrotask(() => {
        for (let v; own.waiting?.length; ) {
          v = own.waiting.shift() as T;
          this.#call(own, v);
        }
        own.waiting = undefined;
      });
    }
    return () => void this.#all.delete(own);
  }

  send(value: T): void {
    if (this.#early) {
      this.#early.push(value);
      if (this.#early.length > this.keep) this.#early.shift();
    }
    for (const l of [...this.#all]) {
      if (l.waiting) l.waiting.push(value);
      else this.#call(l, value);
    }
  }

  #call(l: Listener<T>, value: T): void {
    if (!this.#all.has(l)) return; // Unsubscribed meanwhile.
    try {
      l.handler(value);
    } catch (e) {
      reportError(e);
    }
  }
}

interface Listener<T> {
  readonly handler: (value: T) => void;
  /** Values it has yet to get before new ones. */
  waiting: T[] | undefined;
}

/**
 * One game this page has joined, or is joining. Commands return at once;
 * what became of them arrives as events.
 */
export class Session {
  #raw: RawSession;
  /** Moves made while the connection is being replaced. */
  #held: (() => void)[] | undefined;
  readonly #seat: Seat;
  readonly #events = new Listeners<SessionEvent>(Infinity);
  readonly #diagnostics = new Listeners<Diagnostic>(KEPT_DIAGNOSTICS);
  readonly #snapshots = new Listeners<Snapshot>(0);
  #snapshot!: Snapshot;
  #json = "";
  #stateId: string | undefined;

  /** Settles once the session has stopped and its last event was handed out. */
  readonly stopped: Promise<void>;

  /** @internal Use `TurnNet.joinInvite` or `TurnNet.restore`. */
  constructor(raw: RawSession, seat: Seat) {
    this.#raw = raw;
    this.#seat = seat;
    this.#snapshot = this.#read() as Snapshot;
    this.stopped = this.#follow().finally(() => seat.release());
  }

  /** The session now. Already up to date when an event is handed out. */
  get snapshot(): Snapshot {
    return this.#snapshot;
  }

  /**
   * Whether a reload of this tab can bring the player back
   * (`TurnNet.restore`). A diagnostic `SeatNotSaved` says why not.
   */
  get seatSaved(): boolean {
    return this.#seat.saved;
  }

  /** Every later snapshot. Returns a function that unsubscribes. */
  onSnapshot(handler: (snapshot: Snapshot) => void): () => void {
    return this.#snapshots.add(handler);
  }

  /**
   * Every event, in order. The first handler also gets the events that came
   * before it. Returns a function that unsubscribes.
   */
  onEvent(handler: (event: SessionEvent) => void): () => void {
    return this.#events.add(handler);
  }

  /** Diagnostics for developers, as `onEvent`; the last 200 are kept for the first handler. */
  onDiagnostic(handler: (diagnostic: Diagnostic) => void): () => void {
    return this.#diagnostics.add(handler);
  }

  /**
   * Sends a move to the host. `ActionSubmitted`, then exactly one of
   * `ActionCommitted` and `ActionRejected`, follow. With an `actionId` of
   * your own (32 hex characters), sending the same move again counts once.
   */
  submitAction(payload: Uint8Array, actionId?: string): void {
    const send = (): void => this.#raw.submitAction(payload, actionId);
    if (this.#held) this.#held.push(send);
    else this.#do(send);
  }

  /** Leaves the game for good. `SessionEnded` follows. */
  leave(): void {
    const send = (): void => this.#raw.leave();
    if (this.#held) this.#held.push(send);
    else this.#do(send);
    this.#seat.forget();
  }

  /** @internal The page came into view or went out of it. */
  setVisible(visible: boolean): void {
    try {
      this.#raw.setVisible(visible);
    } catch {
      // The session has stopped; nothing to tell.
    }
  }

  /**
   * @internal Goes on over a new connection, as after a reload but with this
   * same object: the old one cannot be saved in good time. `restore` starts
   * a session from the seat. Nothing changes if that fails.
   */
  async renew(restore: (seat: Uint8Array) => Promise<RawSession>): Promise<boolean> {
    if (this.#held) return false;
    this.#held = [];
    try {
      const seat = await this.#raw.exportSeat();
      if (!seat) return false; // Not joined yet, or over.
      const next = await restore(seat);
      const old = this.#raw;
      this.#refresh();
      if (this.#snapshot.state === "Ended") return false; // It ran out of time just now.
      this.#raw = next;
      await old.stop();
      return true;
    } finally {
      const held = this.#held;
      this.#held = undefined;
      for (const send of held) {
        try {
          send();
        } catch {
          // The session has stopped; its last event said so.
        }
      }
    }
  }

  #do(f: () => void): void {
    try {
      f();
    } catch (e) {
      throw typed(e);
    }
  }

  /** The snapshot now, if it is not the one we have. */
  #read(): Snapshot | undefined {
    const [json, id, kind, publicState, privateState] = this.#raw.snapshot(this.#stateId) as [
      string,
      string?,
      RepresentationKind?,
      Uint8Array?,
      Uint8Array?,
    ];
    let gameState: GameState | null = this.#snapshot?.gameState ?? null;
    if (id !== undefined && kind && publicState) {
      this.#stateId = id;
      gameState = { kind, publicState, ...(privateState && { privateState }) };
    } else if (json === this.#json) {
      return undefined;
    }
    this.#json = json;
    return { ...(JSON.parse(json) as SnapshotJson), gameState };
  }

  #refresh(): void {
    const s = this.#read();
    if (!s) return;
    this.#snapshot = s;
    this.#snapshots.send(s);
  }

  /** Saves the seat, or forgets it once the player is out for good. */
  #keep(e: SessionEvent): void {
    if (e.type === "SessionEnded") {
      // Out of reach is not out of the game: from the seat the player can
      // try again.
      if (e.reason === "Left" || e.reason === "Removed" || e.reason === "Ended") this.#seat.forget();
      return;
    }
    const { info, myPeerId } = this.#snapshot;
    if (!info || !myPeerId || !SAVE_AFTER.has(e.type)) return;
    void this.#seat.save(
      `${info.sessionId}.${myPeerId}`,
      () => this.#raw.exportSeat(),
      (problem) => this.#diagnostics.send({ type: "SeatNotSaved", problem }),
    );
  }

  /** Hands out what happens until the session has stopped, on every connection it has. */
  async #follow(): Promise<void> {
    for (let raw; raw !== this.#raw; ) {
      raw = this.#raw;
      await this.#followOne(raw);
    }
  }

  async #followOne(raw: RawSession): Promise<void> {
    this.#refresh();
    await Promise.all([
      (async () => {
        for (let e; (e = await raw.nextEvent()) !== undefined; ) {
          this.#refresh();
          const event = JSON.parse(e) as SessionEvent;
          // Not the end: the game goes on over the new connection.
          if (event.type === "SessionEnded" && raw !== this.#raw) continue;
          this.#keep(event);
          this.#events.send(event);
        }
      })(),
      (async () => {
        for (let d; (d = await raw.nextDiagnostic()) !== undefined; ) {
          this.#diagnostics.send(JSON.parse(d) as Diagnostic);
        }
      })(),
      (async () => {
        while (await raw.snapshotChanged()) this.#refresh();
      })(),
    ]);
  }
}
