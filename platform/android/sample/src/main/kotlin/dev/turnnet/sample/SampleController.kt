package dev.turnnet.sample

import android.content.Context
import android.util.Log
import dev.turnnet.TurnNet
import dev.turnnet.TurnNetRuntime
import dev.turnnet.android.NetworkWatcher
import dev.turnnet.android.TurnNetAndroid
import dev.turnnet.android.TurnNetPermissions
import dev.turnnet.ffi.PlayProfile
import dev.turnnet.ffi.Relays
import dev.turnnet.ffi.RuntimeSettings
import dev.turnnet.android.SameRoom
import dev.turnnet.ffi.SameRoomKind
import dev.turnnet.testing.COUNTER_APP
import dev.turnnet.testing.CounterPeer
import java.io.File
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch

/**
 * What one run of the sample does: a role (`host`, `join`, `restore`), a
 * profile, and the counter game's settings. The adb device scripts pass
 * these as intent extras (see `platform/android/device-tests/`).
 */
data class RunSpec(
    val role: String,
    val players: Int = 2,
    val moves: Long = 10,
    val invite: String? = null,
    val relays: List<String> = emptyList(),
    val moveDelayMs: Long = 0,
    val removeAfterMs: Long = 20_000,
    val pad: Int = 0,
    val bindPort: Int = 0,
    val timeoutMs: Long = 300_000,
    /** Same room: `nearby` or `aware` (M25, M27); `null` for LAN or Internet. */
    val room: String? = null,
) {
    val profile: PlayProfile get() = when {
        room != null -> PlayProfile.SAME_ROOM
        relays.isEmpty() -> PlayProfile.LOCAL_LAN
        else -> PlayProfile.INTERNET
    }

    fun settings(): RuntimeSettings {
        val bind = if (bindPort > 0) "0.0.0.0:$bindPort" else null
        val session = TurnNet.defaultSessionSettings(profile).let {
            if (pad > 1024 * 1024) it.copy(maxStatePayload = (16 * 1024 * 1024).toULong(), maxFrameBytes = (16 * 1024 * 1024 + 64 * 1024).toULong()) else it
        }
        return if (relays.isEmpty()) TurnNet.localLan(bind, session)
        else TurnNet.internet(if (relays == listOf("n0")) Relays.IrohPublic else Relays.Custom(relays), bind, session)
    }
}

/**
 * Runs the counter player of a [RunSpec] and keeps what the diagnostics
 * screen shows. One per process (the activity survives rotation).
 * Every line `turnnet-peer` would print goes to logcat with tag `TurnNetPeer`.
 */
object SampleController {
    const val TAG = "TurnNetPeer"
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
    private val lines = ArrayDeque<String>()
    private var job: Job? = null

    @Volatile var runtime: TurnNetRuntime? = null
        private set
    @Volatile var watcher: NetworkWatcher? = null
        private set
    @Volatile var spec: RunSpec? = null
        private set
    @Volatile var result: String? = null
        private set

    fun log(line: String) {
        Log.i(TAG, line)
        synchronized(lines) {
            lines.addLast(line)
            while (lines.size > 300) lines.removeFirst()
        }
    }

    fun recent(): List<String> = synchronized(lines) { lines.toList() }

    fun blobFile(ctx: Context) = File(ctx.filesDir, "recovery.blob")

    val running: Boolean get() = job?.isActive == true

    fun start(ctx: Context, s: RunSpec) {
        if (running) {
            log("FAIL busy")
            return
        }
        spec = s
        result = null
        val app = ctx.applicationContext
        val missing = TurnNetPermissions.missing(app, s.profile) +
            (s.room?.let { TurnNetPermissions.missingForSameRoom(app, roomKind(it)) } ?: emptyList())
        if (missing.isNotEmpty()) log("PERMISSIONS_MISSING ${missing.joinToString(",")}")
        job = scope.launch {
            val rt = try {
                if (s.room != null) startRoom(app, s) else TurnNetRuntime.start(s.settings())
            } catch (e: Exception) {
                log("FAIL start: $e")
                return@launch
            } ?: return@launch
            runtime = rt
            val w = TurnNetAndroid.watchNetwork(app, rt, scope)
            watcher = w
            log("STARTED role=${s.role} profile=${s.profile} endpoint=${rt.endpointId.take(8)}")
            val blob = blobFile(app)
            val peer = CounterPeer(
                rt, ::log, moves = s.moves, moveDelayMs = s.moveDelayMs, removeAfterMs = s.removeAfterMs,
                pad = s.pad, timeoutMs = s.timeoutMs,
                onBlob = { b -> runCatching { File(blob.path + ".tmp").apply { writeBytes(b) }.renameTo(blob) } },
            )
            current = peer
            result = try {
                when (s.role) {
                    "host" -> peer.host(s.players)
                    "join" -> peer.join(s.invite ?: error("no invite"))
                    "discover" -> peer.discover()
                    "restore" -> peer.restore(blob.readBytes())
                    else -> error("unknown role ${s.role}")
                }
            } catch (e: Exception) {
                log("FAIL ${e::class.java.simpleName}: ${e.message}")
                "FAIL"
            }
            w.close()
            watcher = null
            rt.shutdown()
            rt.close()
            runtime = null
            log("STOPPED ${result}")
        }
    }

    private fun roomKind(room: String) = if (room == "aware") SameRoomKind.WIFI_AWARE else SameRoomKind.NEARBY

    /** A same-room runtime over Nearby or Wi-Fi Aware, or `null` (logged) when unavailable here. */
    private suspend fun startRoom(ctx: Context, s: RunSpec): TurnNetRuntime? {
        val kind = roomKind(s.room!!)
        val adapter = SameRoom.adapter(ctx, kind, COUNTER_APP)
        if (adapter == null) {
            log("FAIL same room unavailable: ${SameRoom.why(ctx, kind)}")
            return null
        }
        return TurnNetRuntime.startSameRoom(kind, adapter, TurnNet.defaultSessionSettings(PlayProfile.SAME_ROOM))
    }

    @Volatile private var current: CounterPeer? = null

    /** Leaves the running game gracefully (the host hands authority on first). */
    fun leave() {
        current?.leaveRequested = true
    }

    /** Ends this process's game like a crash would (for restart tests use `am force-stop`). */
    fun stop() {
        job?.cancel()
        log("CANCELLED")
    }
}
