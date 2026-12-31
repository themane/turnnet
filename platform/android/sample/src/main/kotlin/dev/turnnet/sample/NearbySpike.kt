package dev.turnnet.sample

import android.bluetooth.BluetoothManager
import android.content.Context
import android.location.LocationManager
import android.os.Build
import dev.turnnet.android.TurnNetPermissions
import dev.turnnet.android.nearby.GmsNearbyApi
import dev.turnnet.android.nearby.TurnNetNearby
import dev.turnnet.ffi.SameRoomKind
import dev.turnnet.sameroom.NearbyListener
import java.nio.ByteBuffer
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import kotlin.random.Random

/**
 * The M25 Nearby spike (plan §6, P-8), run on phones before trusting the
 * full mesh: every phone advertises and discovers under a spike service id,
 * connects to every phone it finds (P2P_CLUSTER, connections accepted
 * automatically), then sends numbered BYTES payloads to each and checks
 * the order they arrive in. Started by adb (`nearby-spike.sh`) or by hand
 * on every phone with the "Nearby spike" button. Reports, as log lines:
 *
 *   SPIKE_DEVICE <model> android=<release> sdk=<n>
 *   SPIKE_BLOCKED <why>                           it cannot run on this phone now
 *   SPIKE_START max_bytes=<MAX_BYTES_DATA_SIZE>
 *   SPIKE_CONNECTED peers=<n> setup_ms=<ms>      each new connection
 *   SPIKE_FAILED endpoint=<id>                    a refused or failed connection
 *   SPIKE_DONE connections=<n> max=<most at once> received=<k> out_of_order=<o> failed=<f>
 */
object NearbySpike {
    private const val PAYLOADS = 200
    private val running = AtomicBoolean()

    /** Why Nearby cannot work here right now, or null. Nearby itself fails silently. */
    private fun blocked(ctx: Context): String? {
        val missing = TurnNetPermissions.missingForSameRoom(ctx, SameRoomKind.NEARBY)
        if (missing.isNotEmpty()) return "permissions missing: ${missing.joinToString { it.substringAfterLast('.') }}"
        if (ctx.getSystemService(BluetoothManager::class.java)?.adapter?.isEnabled != true) return "Bluetooth is off"
        // Up to Android 12, scans find nothing while location is off.
        if (Build.VERSION.SDK_INT <= 32 &&
            ctx.getSystemService(LocationManager::class.java)?.isLocationEnabled != true
        ) return "location is off (Android 12 and older need it on)"
        return null
    }

    fun start(ctx: Context, secs: Int) {
        SampleController.log("SPIKE_DEVICE ${Build.MANUFACTURER} ${Build.MODEL} android=${Build.VERSION.RELEASE} sdk=${Build.VERSION.SDK_INT}")
        blocked(ctx)?.let { return SampleController.log("SPIKE_BLOCKED $it") }
        if (!running.compareAndSet(false, true)) return SampleController.log("SPIKE_BLOCKED already running")
        try {
            run(ctx, secs)
        } catch (e: RuntimeException) {
            running.set(false)
            SampleController.log("SPIKE_BLOCKED ${e.javaClass.simpleName}: ${e.message}")
        }
    }

    private fun run(ctx: Context, secs: Int) {
        val api = GmsNearbyApi(ctx, "turnnet-spike")
        val me = Random.nextBytes(4)
        val connected = ConcurrentHashMap.newKeySet<String>()
        val started = ConcurrentHashMap<String, Long>()
        val lastSeq = ConcurrentHashMap<String, Int>()
        val outOfOrder = AtomicInteger()
        val received = AtomicInteger()
        val failed = AtomicInteger()
        var most = 0
        SampleController.log("SPIKE_START max_bytes=${api.maxBytesPayload}")
        api.setListener(object : NearbyListener {
            override fun onEndpointFound(endpointId: String, endpointInfo: ByteArray) {
                // The smaller id asks, so two phones do not ask each other at once.
                if (endpointInfo.size == 4 && ByteBuffer.wrap(me).int < ByteBuffer.wrap(endpointInfo).int) {
                    started[endpointId] = System.currentTimeMillis()
                    api.requestConnection(me, endpointId)
                }
            }
            override fun onEndpointLost(endpointId: String) {}
            override fun onConnectionInitiated(endpointId: String, endpointInfo: ByteArray, incoming: Boolean) {
                started.putIfAbsent(endpointId, System.currentTimeMillis())
                api.acceptConnection(endpointId)
            }
            override fun onConnectionResult(endpointId: String, connected0: Boolean) {
                if (!connected0) {
                    failed.incrementAndGet()
                    SampleController.log("SPIKE_FAILED endpoint=$endpointId")
                    return
                }
                connected += endpointId
                most = maxOf(most, connected.size)
                val ms = System.currentTimeMillis() - (started[endpointId] ?: 0)
                SampleController.log("SPIKE_CONNECTED peers=${connected.size} setup_ms=$ms")
                Thread {
                    for (i in 0 until PAYLOADS) {
                        api.sendBytes(endpointId, ByteBuffer.allocate(64).putInt(i).array()) {}
                    }
                }.start()
            }
            override fun onDisconnected(endpointId: String) {
                connected -= endpointId
            }
            override fun onBytes(endpointId: String, bytes: ByteArray) {
                val seq = ByteBuffer.wrap(bytes).int
                val last = lastSeq.put(endpointId, seq) ?: -1
                if (seq != last + 1) outOfOrder.incrementAndGet()
                received.incrementAndGet()
            }
            override fun onStream(endpointId: String, payloadId: Long, data: ByteArray) {}
        })
        api.startAdvertising(me)
        api.startDiscovery()
        Thread {
            try {
                Thread.sleep(secs * 1000L)
                SampleController.log(
                    "SPIKE_DONE connections=${connected.size} max=$most received=${received.get()} " +
                        "out_of_order=${outOfOrder.get()} failed=${failed.get()} expected_per_peer=$PAYLOADS",
                )
                api.stopAdvertising()
                api.stopDiscovery()
                api.stopAll()
            } finally {
                running.set(false)
            }
        }.start()
    }
}
