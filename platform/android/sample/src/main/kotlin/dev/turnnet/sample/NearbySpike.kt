package dev.turnnet.sample

import android.content.Context
import dev.turnnet.android.nearby.GmsNearbyApi
import dev.turnnet.android.nearby.TurnNetNearby
import dev.turnnet.sameroom.NearbyListener
import java.nio.ByteBuffer
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicInteger
import kotlin.random.Random

/**
 * The M25 Nearby spike (plan §6, P-8), run on phones before trusting the
 * full mesh: every phone advertises and discovers under a spike service id,
 * connects to every phone it finds (P2P_CLUSTER, connections accepted
 * automatically), then sends numbered BYTES payloads to each and checks
 * the order they arrive in. Reports, as log lines:
 *
 *   SPIKE_START max_bytes=<MAX_BYTES_DATA_SIZE>
 *   SPIKE_CONNECTED peers=<n> setup_ms=<ms>      each new connection
 *   SPIKE_FAILED endpoint=<id>                    a refused or failed connection
 *   SPIKE_DONE connections=<n> max=<most at once> received=<k> out_of_order=<o> failed=<f>
 */
object NearbySpike {
    private const val PAYLOADS = 200

    fun start(ctx: Context, secs: Int) {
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
            Thread.sleep(secs * 1000L)
            SampleController.log(
                "SPIKE_DONE connections=${connected.size} max=$most received=${received.get()} " +
                    "out_of_order=${outOfOrder.get()} failed=${failed.get()} expected_per_peer=$PAYLOADS",
            )
            api.stopAll()
            api.stopDiscovery()
        }.start()
    }
}
