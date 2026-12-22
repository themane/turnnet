// The TurnNet Kotlin facade (Phase 5–6 plan P-2). Games use the classes of
// this package (`TurnNetRuntime`, `Session`, `GameAdapter`,
// `ReplicationPolicy`, `TurnNet`) with the records, enums and errors that
// UniFFI generates in `dev.turnnet.ffi` (`SessionEvent`, `Snapshot`,
// `TurnNetException`...). The `Native*` objects there are internal: use
// the facade instead.
package dev.turnnet

import dev.turnnet.ffi.ActionResult
import dev.turnnet.ffi.CallbackException
import dev.turnnet.ffi.ClientOptions
import dev.turnnet.ffi.CommitContext
import dev.turnnet.ffi.CreateOptions
import dev.turnnet.ffi.Diagnostic
import dev.turnnet.ffi.GameCallbacks
import dev.turnnet.ffi.InviteInfo
import dev.turnnet.ffi.InviteSettings
import dev.turnnet.ffi.Lifecycle
import dev.turnnet.ffi.NativeRuntime
import dev.turnnet.ffi.NativeSession
import dev.turnnet.ffi.NetworkProfile
import dev.turnnet.ffi.PeerRepresentation
import dev.turnnet.ffi.PlatformAdapter
import dev.turnnet.ffi.PlatformEvents
import dev.turnnet.ffi.PlatformPresence
import dev.turnnet.ffi.PlayProfile
import dev.turnnet.ffi.Relays
import dev.turnnet.ffi.RepresentationKind
import dev.turnnet.ffi.ResumedGame
import dev.turnnet.ffi.RuntimeSettings
import dev.turnnet.ffi.SameRoomKind
import dev.turnnet.ffi.NextItem
import dev.turnnet.ffi.SequencedItem
import dev.turnnet.ffi.SessionEvent
import dev.turnnet.ffi.SessionSettings
import dev.turnnet.ffi.SessionState
import dev.turnnet.ffi.Snapshot
import dev.turnnet.ffi.StateRepresentation
import dev.turnnet.ffi.TurnNetException
import java.util.concurrent.atomic.AtomicLong
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeout

/**
 * The game's rules (Rust `GameAdapter`). TurnNet calls it on its own thread,
 * inside a session step: keep it quick, never block, never call TurnNet from
 * it. An exception is contained: the action is rejected with
 * `ActionRejectReason.GameRules(0)` and a `Diagnostic.CallbackFailed` follows.
 */
interface GameAdapter {
    /** Host only. A pure function of its inputs; `actor` is the acting peer's id. */
    fun validateAndApply(actor: String, action: ByteArray, state: ByteArray): ActionResult

    /** Every device, after each commit becomes the head. */
    fun onStateCommitted(visible: StateRepresentation, stateVersion: ULong, commitIndex: ULong) {}
}

/**
 * A state replication policy for hidden information (Spec §22–24). Every
 * member of a session must use the same [policyId] and [kind]. `null` where
 * a policy is asked for means trusted full replication (everyone sees the
 * whole state and may become host). Same threading rules as [GameAdapter];
 * an exception fails the commit (or counts as "cannot") and is reported.
 */
abstract class ReplicationPolicy(val policyId: UInt, val kind: RepresentationKind) {
    abstract fun buildRepresentation(peer: String, auth: ByteArray, ctx: CommitContext): PeerRepresentation
    abstract fun migrationCapable(peer: String, ctx: CommitContext): Boolean
    /** The authoritative state rebuilt from [rep], or `null` if it is not enough. */
    abstract fun reconstruct(rep: StateRepresentation, ctx: CommitContext): ByteArray?
}

private fun contained(e: Throwable): CallbackException =
    CallbackException.Failed("${e::class.java.simpleName}: ${e.message ?: ""}")

private inline fun <T> guard(f: () -> T): T =
    try {
        f()
    } catch (e: Throwable) {
        throw contained(e)
    }

internal class GameBridge(private val game: GameAdapter) : GameCallbacks {
    override fun validateAndApply(actor: String, action: ByteArray, state: ByteArray): ActionResult =
        guard { game.validateAndApply(actor, action, state) }

    override fun onStateCommitted(visible: StateRepresentation, stateVersion: ULong, commitIndex: ULong) =
        guard { game.onStateCommitted(visible, stateVersion, commitIndex) }
}

internal class PolicyBridge(private val p: ReplicationPolicy) : dev.turnnet.ffi.ReplicationPolicy {
    override fun policyId(): UInt = p.policyId
    override fun representationKind(): RepresentationKind = p.kind
    override fun buildRepresentation(peer: String, auth: ByteArray, ctx: CommitContext) =
        guard { p.buildRepresentation(peer, auth, ctx) }
    override fun migrationCapable(peer: String, ctx: CommitContext) = guard { p.migrationCapable(peer, ctx) }
    override fun reconstruct(rep: StateRepresentation, ctx: CommitContext) = guard { p.reconstruct(rep, ctx) }
}

private fun ReplicationPolicy?.bridge(): dev.turnnet.ffi.ReplicationPolicy? = this?.let { PolicyBridge(it) }

/**
 * A same-room link adapter (plan P-6): supplies the links of a
 * `SAME_ROOM` runtime over a platform transport (Nearby, Wi-Fi Aware). The
 * Rust driver runs the session; the adapter only moves bytes in order.
 * TurnNet calls it on its own threads: return quickly (queue the work).
 * An exception is contained: in [send] it drops that link, elsewhere it is
 * ignored. Report through the [PlatformEvents] given to [start].
 */
interface PlatformLinkAdapter {
    /** Once: this runtime's 16-byte identity (advertise it) and where to report. */
    fun start(identity: ByteArray, events: PlatformEvents)

    /** This device's dialing hints for others (at most 256 bytes). */
    fun localAddress(): ByteArray = ByteArray(0)

    /** What to advertise and scan for now. */
    fun presence(presence: PlatformPresence)

    /** Open link [link] to the device advertising [identity]; report `linkOpened` or `connectFailed`. */
    fun connect(link: ULong, identity: ByteArray, address: ByteArray)

    /** Send bytes in order; `false` when the link is gone or its queue is full. */
    fun send(link: ULong, bytes: ByteArray): Boolean

    /** Send one whole state frame on its own stream; delivered as `streamReceived`. */
    fun sendStream(link: ULong, transferId: ByteArray, bytes: ByteArray): Boolean

    /** Close after what was sent went out. */
    fun close(link: ULong)

    /** The runtime shut down. */
    fun stop()
}

internal class AdapterBridge(private val a: PlatformLinkAdapter) : PlatformAdapter {
    override fun start(identity: ByteArray, events: PlatformEvents) = guard { a.start(identity, events) }
    override fun localAddress(): ByteArray = guard { a.localAddress() }
    override fun presence(presence: PlatformPresence) = guard { a.presence(presence) }
    override fun connect(link: ULong, identity: ByteArray, address: ByteArray) = guard { a.connect(link, identity, address) }
    override fun send(link: ULong, bytes: ByteArray): Boolean = guard { a.send(link, bytes) }
    override fun sendStream(link: ULong, transferId: ByteArray, bytes: ByteArray): Boolean =
        guard { a.sendStream(link, transferId, bytes) }
    override fun close(link: ULong) = guard { a.close(link) }
    override fun stop() = guard { a.stop() }
}

/** What a wait for the next event or diagnostic gave. */
sealed interface Next<out T> {
    data class Item<T>(val value: T) : Next<T>

    /** Nothing came within the timeout; the session goes on. */
    data object TimedOut : Next<Nothing>

    /** The session has stopped and every item was read. */
    data object Stopped : Next<Nothing>
}

/** Library-wide helpers. */
object TurnNet {
    /** 2 and 8: the player counts TurnNet supports. */
    val MIN_PLAYERS: UInt get() = dev.turnnet.ffi.playerLimits()[0]
    val MAX_PLAYERS: UInt get() = dev.turnnet.ffi.playerLimits()[1]

    /** The native library's version. */
    fun version(): String = dev.turnnet.ffi.turnnetVersion()

    /** The default timers and limits of a play profile. */
    fun defaultSessionSettings(profile: PlayProfile): SessionSettings =
        dev.turnnet.ffi.defaultSessionSettings(profile)

    /** What an invite says, without its secret. Throws [TurnNetException.InvalidInvite]. */
    fun decodeInvite(invite: ByteArray): InviteInfo = dev.turnnet.ffi.decodeInvite(invite)

    /** Decodes a host's resume blob (RES-001); pass `createOptions` to `createSession`. */
    fun decodeResumeBlob(
        blob: ByteArray,
        policy: ReplicationPolicy? = null,
        displayMetadata: ByteArray = ByteArray(0),
    ): ResumedGame = dev.turnnet.ffi.decodeResumeBlob(blob, policy.bridge(), displayMetadata)

    /** Settings for a Local LAN runtime. */
    fun localLan(bind: String? = null, session: SessionSettings? = null) =
        RuntimeSettings(NetworkProfile.LocalLan, bind, session)

    /** Settings for an Internet runtime with the app's relays (no default, NET-009). */
    fun internet(
        relays: Relays,
        bind: String? = null,
        session: SessionSettings? = null,
        inviteReadyTimeoutMs: ULong = 30_000u,
        relayRootCerts: List<ByteArray> = emptyList(),
    ) = RuntimeSettings(NetworkProfile.Internet(relays, inviteReadyTimeoutMs, relayRootCerts), bind, session)
}

/**
 * One TurnNet networking runtime: one endpoint, at most one session at a
 * time. Start it with [start]; [shutdown] (or [close]) when done.
 */
class TurnNetRuntime private constructor(private val native: NativeRuntime) : AutoCloseable {
    companion object {
        /** Binds the endpoint. Throws [TurnNetException] (bad bind address, relay list). */
        suspend fun start(settings: RuntimeSettings): TurnNetRuntime =
            TurnNetRuntime(dev.turnnet.ffi.startRuntime(settings))

        /**
         * A same-room runtime (`PlayProfile.SAME_ROOM`) whose links [adapter]
         * supplies (plan P-6). [session]: `null` for the profile's defaults.
         * [connectTimeoutMs]: how long a link may take to open (`null`: 20 s).
         */
        suspend fun startSameRoom(
            kind: SameRoomKind,
            adapter: PlatformLinkAdapter,
            session: SessionSettings? = null,
            connectTimeoutMs: Long? = null,
        ): TurnNetRuntime = TurnNetRuntime(
            dev.turnnet.ffi.startSameRoomRuntime(kind, AdapterBridge(adapter), session, connectTimeoutMs?.toULong()),
        )
    }

    /** This runtime's transport identity; not a peer id. */
    val endpointId: String get() = native.endpointId()
    val playProfile: PlayProfile get() = native.playProfile()

    /** Same room: the identity the adapter advertises (hex); `null` otherwise. */
    val platformIdentity: String? get() = native.platformIdentity()

    suspend fun hasSession(): Boolean = native.hasSession()

    /** Hosts a new session. */
    suspend fun createSession(
        options: CreateOptions,
        game: GameAdapter,
        policy: ReplicationPolicy? = null,
    ): Session = Session(native.createSession(options, GameBridge(game), policy.bridge()))

    /** Joins by an encoded invite; the outcome arrives as `SessionJoined` or `JoinRejected`. */
    suspend fun joinInvite(
        options: ClientOptions,
        invite: ByteArray,
        game: GameAdapter,
        policy: ReplicationPolicy? = null,
    ): Session = Session(native.joinInvite(options, invite, GameBridge(game), policy.bridge()))

    /** An idle session for discovery and [Session.joinDiscovered]. */
    suspend fun idleSession(
        options: ClientOptions,
        game: GameAdapter,
        policy: ReplicationPolicy? = null,
    ): Session = Session(native.idleSession(options, GameBridge(game), policy.bridge()))

    /** Restores a session from a recovery blob after a restart. */
    suspend fun restore(blob: ByteArray, game: GameAdapter, policy: ReplicationPolicy? = null): Session =
        Session(native.restore(blob, GameBridge(game), policy.bridge()))

    /**
     * Tells TurnNet the device's network may have changed (plan P-4). On
     * Android, `TurnNetAndroid.watchNetwork` calls it for you. Harmless when
     * nothing changed.
     */
    suspend fun networkChanged() = native.networkChanged()

    /** Closes every connection and the endpoint; running sessions stop. */
    suspend fun shutdown() = native.shutdown()

    /** Frees the native runtime. Call [shutdown] first for a clean stop. */
    override fun close() = native.close()
}

/**
 * A running session. Commands return at once and their results arrive as
 * [events]. [close] it when done: closing without [leave] stops it like a
 * process death. A running session is not garbage-collected on its own.
 */
class Session internal constructor(private val native: NativeSession) : AutoCloseable {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
    private val snap = MutableStateFlow(native.snapshot())

    private val closed = java.util.concurrent.atomic.AtomicBoolean(false)

    init {
        // Follows the native snapshots until the session stops or is closed.
        // After close() the native object is gone: the loop must stop quietly
        // (an uncaught exception here would kill an Android app).
        scope.launch {
            try {
                while (isActive && !closed.get()) {
                    val s = native.nextSnapshot() ?: break
                    snap.value = s
                }
                if (!closed.get()) snap.value = native.snapshot()
            } catch (e: kotlinx.coroutines.CancellationException) {
                throw e
            } catch (_: IllegalStateException) {
                // closed while reading
            }
        }
    }

    /** The latest snapshot, updated before each event is handed out. */
    val snapshots: StateFlow<Snapshot> = snap.asStateFlow()

    /** The session as of the driver's last step. */
    fun snapshot(): Snapshot = native.snapshot()

    // The number of the last event and diagnostic this object handed out.
    // Native keeps an item until a later read names it, so a read cancelled
    // on its way across the FFI is delivered again by the next one.
    private val eventsSeen = AtomicLong(0)
    private val diagnosticsSeen = AtomicLong(0)

    /**
     * Every event in order, until the session stops. Collect it from one
     * place only: two collectors would split the events between them.
     */
    val events: Flow<SessionEvent> = flow {
        while (true) emit(nextEvent() ?: break)
    }

    /** Diagnostics, including contained callback failures. One collector. */
    val diagnostics: Flow<Diagnostic> = flow {
        while (true) emit(nextDiagnostic() ?: break)
    }

    /** The next event, or `null` once the session has stopped and every event was read. */
    suspend fun nextEvent(): SessionEvent? = when (val n = nextEvent(null)) {
        is Next.Item -> n.value
        else -> null
    }

    /**
     * The next event within [timeoutMs] (`null`: no limit). Use this rather
     * than wrapping [nextEvent] in `withTimeout`: kotlinx may drop a value
     * that arrives just as its timeout fires, and that event would be lost.
     */
    suspend fun nextEvent(timeoutMs: Long?): Next<SessionEvent> =
        read(native.nextEvent(eventsSeen.get().toULong(), timeoutMs?.toULong()), eventsSeen) {
            (it as SequencedItem.Event).v1
        }

    /** An event if one is waiting, without waiting. */
    suspend fun tryNextEvent(): SessionEvent? = (nextEvent(0) as? Next.Item)?.value

    /** The next diagnostic, or `null` once the session has stopped. */
    suspend fun nextDiagnostic(): Diagnostic? = (nextDiagnostic(null) as? Next.Item)?.value

    /** The next diagnostic within [timeoutMs], as [nextEvent]. */
    suspend fun nextDiagnostic(timeoutMs: Long?): Next<Diagnostic> =
        read(native.nextDiagnostic(diagnosticsSeen.get().toULong(), timeoutMs?.toULong()), diagnosticsSeen) {
            (it as SequencedItem.Diagnostic).v1
        }

    private inline fun <T> read(n: NextItem, seen: AtomicLong, f: (SequencedItem) -> T): Next<T> = when (n) {
        is NextItem.Item -> {
            seen.set(n.value.seq.toLong())
            Next.Item(f(n.value.item))
        }
        NextItem.TimedOut -> Next.TimedOut
        NextItem.Stopped -> Next.Stopped
    }

    /** Waits until a snapshot satisfies [predicate]; throws on timeout. */
    suspend fun awaitSnapshot(timeoutMs: Long = 30_000, predicate: (Snapshot) -> Boolean): Snapshot =
        withTimeout(timeoutMs) { snapshots.first(predicate) }

    val state: SessionState get() = native.snapshot().state
    val isStopped: Boolean get() = native.isStopped()

    fun startDiscovery(appId: ByteArray? = null) = native.startDiscovery(appId)
    fun stopDiscovery() = native.stopDiscovery()
    fun joinDiscovered(sessionId: String) = native.joinDiscovered(sessionId)
    fun setJoinable(joinable: Boolean) = native.setJoinable(joinable)
    fun createInvite(settings: InviteSettings = InviteSettings(null, null)) = native.createInvite(settings)
    fun revokeInvite(inviteId: String) = native.revokeInvite(inviteId)
    fun submitAction(payload: ByteArray, actionId: String? = null) = native.submitAction(payload, actionId)
    fun removePeer(peerId: String) = native.removePeer(peerId)
    fun leave() = native.leave()
    fun end() = native.end()
    fun setLifecycle(lifecycle: Lifecycle) = native.setLifecycle(lifecycle)

    /** The recovery blob to store for a restart (`null` before joining). Store it safely: it holds secrets. */
    suspend fun exportRecoveryBlob(): ByteArray? = native.exportRecoveryBlob()

    /** The host's resume blob (RES-001); `null` unless this device is the host. */
    suspend fun exportResumeBlob(): ByteArray? = native.exportResumeBlob()

    suspend fun awaitStopped() = native.waitStopped()

    /** Stops like a process death (no goodbye) and waits for it. */
    suspend fun abort() = native.abort()

    /** Frees the session (without [leave]: like a process death). Idempotent. */
    override fun close() {
        if (!closed.compareAndSet(false, true)) return
        scope.cancel()
        native.close()
    }
}
