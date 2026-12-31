import { type SnapshotJson, typed } from "./raw.js";
import type { Diagnostic, GameState, RepresentationKind, SessionEvent, Snapshot } from "./types.js";
import type { Session as RawSession } from "./wasm/turnnet_web.js";

/** Diagnostics kept while nobody listens. */
const KEPT_DIAGNOSTICS = 200;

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
  readonly #raw: RawSession;
  readonly #events = new Listeners<SessionEvent>(Infinity);
  readonly #diagnostics = new Listeners<Diagnostic>(KEPT_DIAGNOSTICS);
  readonly #snapshots = new Listeners<Snapshot>(0);
  #snapshot!: Snapshot;
  #json = "";
  #stateId: string | undefined;

  /** Settles once the session has stopped and its last event was handed out. */
  readonly stopped: Promise<void>;

  /** @internal Use `TurnNet.joinInvite`. */
  constructor(raw: RawSession) {
    this.#raw = raw;
    this.#snapshot = this.#read() as Snapshot;
    this.stopped = this.#follow();
  }

  /** The session now. Already up to date when an event is handed out. */
  get snapshot(): Snapshot {
    return this.#snapshot;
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
    this.#do(() => this.#raw.submitAction(payload, actionId));
  }

  /** Leaves the game for good. `SessionEnded` follows. */
  leave(): void {
    this.#do(() => this.#raw.leave());
  }

  /** @internal The page came into view or went out of it. */
  setVisible(visible: boolean): void {
    try {
      this.#raw.setVisible(visible);
    } catch {
      // The session has stopped; nothing to tell.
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

  async #follow(): Promise<void> {
    await Promise.all([
      (async () => {
        for (let e; (e = await this.#raw.nextEvent()) !== undefined; ) {
          this.#refresh();
          this.#events.send(JSON.parse(e) as SessionEvent);
        }
      })(),
      (async () => {
        for (let d; (d = await this.#raw.nextDiagnostic()) !== undefined; ) {
          this.#diagnostics.send(JSON.parse(d) as Diagnostic);
        }
      })(),
      (async () => {
        while (await this.#raw.snapshotChanged()) this.#refresh();
      })(),
    ]);
  }
}
