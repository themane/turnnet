// Test tooling, not for games: a fake Google Nearby network (plan M25), so
// the Nearby adapter's real code (dev.turnnet.sameroom.NearbyLinks) runs
// whole TurnNet games on the JVM. Follows Nearby Connections as the adapter
// relies on it: endpoint ids, endpoint info, one connection per pair,
// accept on both sides, a BYTES size limit, STREAM payloads with ids known
// to both sides, and onDisconnected only on the side that did not hang up.
package dev.turnnet.testing

import dev.turnnet.sameroom.NearbyApi
import dev.turnnet.sameroom.NearbyListener
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicLong
import kotlin.random.Random

/**
 * A room of fake Nearby devices.
 *
 * Faults: [reorder] swaps neighbouring BYTES payloads now and then (the
 * adapter's sequence numbers must fix it); [maxConnections] caps the
 * connections a device holds (Bluetooth limits); [drop] breaks one
 * connection; [kill] is a device's death; [newEndpointIdOnRestart] gives a
 * device a new endpoint id each time it starts advertising.
 */
class FakeNearby(
    seed: Long = 1,
    /** Nearby's `MAX_BYTES_DATA_SIZE` here; small values force chunking. */
    val maxBytes: Int = 32 * 1024,
) {
    private val rnd = Random(seed)
    private val devices = mutableListOf<Device>()
    private val payloadIds = AtomicLong(1)
    @Volatile var reorder = 0.0
    @Volatile var maxConnections = 8
    @Volatile var newEndpointIdOnRestart = false

    @Synchronized
    fun device(): Device = Device(this, devices.size).also { devices += it }

    @Synchronized
    fun deviceAt(i: Int): Device = devices[i]

    @Synchronized
    internal fun chance(p: Double) = p > 0 && rnd.nextDouble() < p

    @Synchronized
    internal fun byEndpoint(id: String) = devices.firstOrNull { it.endpointId == id && it.alive && !it.offAir }

    @Synchronized
    internal fun all() = devices.toList()

    /** Breaks the connection between two devices; both sides see it drop. */
    fun drop(a: Int, b: Int) {
        val da = devices[a]
        val db = devices[b]
        if (da.peers.remove(db.endpointId) != null) da.post { da.listener?.onDisconnected(db.endpointId) }
        if (db.peers.remove(da.endpointId) != null) db.post { db.listener?.onDisconnected(da.endpointId) }
    }

    /** Device [i] off the air (or back): no connections to or from it, not discovered. */
    fun offline(i: Int, off: Boolean) {
        devices[i].offAir = off
        if (!off) discoverAll()
    }

    /** Drops every connection of device [i]; both sides of each see it drop. */
    fun cut(i: Int) {
        for (other in devices[i].peers.values.toList()) drop(i, other.index)
    }

    /** Device [i] dies: its connections drop at the other ends, it stops advertising. */
    fun kill(i: Int) {
        val d = devices[i]
        d.alive = false
        d.advertising = null
        for (other in d.peers.values.toList()) {
            other.peers.remove(d.endpointId)
            other.post { other.listener?.onDisconnected(d.endpointId) }
        }
        d.peers.clear()
    }

    /** For debugging tests: each device's endpoint id, advertising, discovery and peers. */
    fun describe(): String = all().joinToString("; ") {
        "${it.index}:${it.endpointId} alive=${it.alive} adv=${it.advertising != null} disc=${it.discovering} peers=${it.peers.keys}"
    }

    /** Connections now, counted once per pair. */
    fun connections(): Int = devices.sumOf { it.peers.size } / 2

    internal fun nextPayloadId() = payloadIds.getAndIncrement()

    private val timer = Executors.newSingleThreadScheduledExecutor { r -> Thread(r, "fake-nearby-timer").apply { isDaemon = true } }

    internal fun later(ms: Long, f: () -> Unit) {
        timer.schedule({ runCatching(f) }, ms, java.util.concurrent.TimeUnit.MILLISECONDS)
    }

    internal fun discoverAll() {
        for (d in all()) if (d.discovering) d.rescan()
    }

    /** One fake device's Nearby. */
    class Device internal constructor(private val net: FakeNearby, val index: Int) : NearbyApi {
        @Volatile var endpointId: String = "ep$index-0"
            private set
        private var restarts = 0
        @Volatile internal var listener: NearbyListener? = null
        @Volatile internal var advertising: ByteArray? = null
        @Volatile internal var discovering = false
        @Volatile internal var alive = true
        @Volatile internal var offAir = false
        /** Connected peers by their endpoint id. */
        internal val peers = ConcurrentHashMap<String, Device>()
        /** Connection setup: endpoints this side accepted, and the far side's. */
        private val accepted = ConcurrentHashMap.newKeySet<String>()
        private val seen = ConcurrentHashMap.newKeySet<String>()
        private val inbox = Executors.newSingleThreadExecutor { r -> Thread(r, "fake-nearby-$index").apply { isDaemon = true } }
        /** A BYTES payload held back to be delivered after the next one (reordering). */
        private val held = ConcurrentHashMap<String, Pair<Device, ByteArray>>()

        internal fun post(f: () -> Unit) {
            if (!inbox.isShutdown) runCatching { inbox.execute { runCatching(f) } }
        }

        override val maxBytesPayload: Int get() = net.maxBytes

        override fun setListener(listener: NearbyListener) {
            this.listener = listener
        }

        private var everAdvertised = false

        override fun startAdvertising(endpointInfo: ByteArray) {
            if (!alive) return
            // Advertising again after a stop, with no connection: a new id
            // (never on the first advertisement, which may come while a
            // connection this device asked for is being set up).
            if (net.newEndpointIdOnRestart && everAdvertised && peers.isEmpty() && advertising == null) {
                restarts++
                endpointId = "ep$index-$restarts"
            }
            everAdvertised = true
            advertising = endpointInfo
            net.discoverAll()
        }

        /** The endpoint ids this device is connected to. */
        fun connectedTo(): Set<String> = peers.keys.toSet()

        /** Advertises again as Nearby would after a restart: with a new endpoint id when not connected. */
        fun readvertise() {
            val info = advertising ?: return
            stopAdvertising()
            restarts++
            if (peers.isEmpty()) endpointId = "ep$index-$restarts"
            advertising = info
            net.discoverAll()
        }

        override fun stopAdvertising() {
            advertising = null
            for (d in net.all()) if (d !== this) d.lost(this)
        }

        override fun startDiscovery() {
            discovering = true
            seen.clear()
            rescan()
        }

        override fun stopDiscovery() {
            discovering = false
        }

        internal fun rescan() {
            if (!alive || !discovering) return
            if (offAir) return
            for (d in net.all()) {
                val info = d.advertising ?: continue
                if (d === this || !d.alive || d.offAir) continue
                if (seen.add(d.endpointId)) {
                    val id = d.endpointId
                    post { listener?.onEndpointFound(id, info) }
                }
            }
        }

        private fun lost(d: Device) {
            if (seen.remove(d.endpointId)) {
                val id = d.endpointId
                post { listener?.onEndpointLost(id) }
            }
        }

        override fun requestConnection(endpointInfo: ByteArray, endpointId: String) {
            val target = net.byEndpoint(endpointId)
            val me = this.endpointId
            if (target == null || !alive || offAir || target.peers.size >= net.maxConnections || peers.size >= net.maxConnections ||
                peers.containsKey(endpointId)
            ) {
                post { listener?.onConnectionResult(endpointId, false) }
                return
            }
            val theirInfo = target.advertising ?: endpointInfo
            post { listener?.onConnectionInitiated(endpointId, theirInfo, false) }
            target.post { target.listener?.onConnectionInitiated(me, endpointInfo, true) }
        }

        override fun acceptConnection(endpointId: String) {
            val target = net.byEndpoint(endpointId) ?: run {
                post { listener?.onConnectionResult(endpointId, false) }
                return
            }
            accepted += endpointId
            // Connected once both sides accepted.
            synchronized(net) {
                if (target.accepted.contains(this.endpointId) && !peers.containsKey(endpointId)) {
                    peers[endpointId] = target
                    target.peers[this.endpointId] = this
                    accepted.remove(endpointId)
                    target.accepted.remove(this.endpointId)
                    val me = this.endpointId
                    post { listener?.onConnectionResult(endpointId, true) }
                    target.post { target.listener?.onConnectionResult(me, true) }
                }
            }
        }

        override fun sendBytes(endpointId: String, bytes: ByteArray, done: (Boolean) -> Unit) {
            val target = peers[endpointId]
            if (target == null || bytes.size > net.maxBytes) {
                post { done(false) }
                return
            }
            val me = this.endpointId
            val earlier = held.remove(endpointId)
            if (earlier == null && net.chance(net.reorder)) {
                // Held back to go after the next payload, or on its own
                // shortly if no other payload comes (Nearby never holds one).
                held[endpointId] = target to bytes
                net.later(20) {
                    held.remove(endpointId)?.let { (t, b) -> t.post { t.listener?.onBytes(me, b) } }
                }
            } else {
                target.post { target.listener?.onBytes(me, bytes) }
                if (earlier != null) target.post { target.listener?.onBytes(me, earlier.second) }
            }
            post { done(true) }
        }

        override fun sendStream(endpointId: String, data: ByteArray, beforeSend: (Long) -> Unit, done: (Boolean) -> Unit) {
            val target = peers[endpointId]
            if (target == null) {
                post { done(false) }
                return
            }
            val id = net.nextPayloadId()
            val me = this.endpointId
            val streamFirst = net.chance(net.reorder)
            if (streamFirst) target.post { target.listener?.onStream(me, id, data) }
            beforeSend(id)
            if (!streamFirst) target.post { target.listener?.onStream(me, id, data) }
            post { done(true) }
        }

        override fun disconnect(endpointId: String) {
            // Flush a held payload first, as Nearby sends what it queued.
            held.remove(endpointId)?.let { (t, b) -> val me = this.endpointId; t.post { t.listener?.onBytes(me, b) } }
            val target = peers.remove(endpointId) ?: return
            target.peers.remove(this.endpointId)
            val me = this.endpointId
            target.post { target.listener?.onDisconnected(me) }
        }

        override fun stopAll() {
            stopAdvertising()
            discovering = false
            for (ep in peers.keys.toList()) disconnect(ep)
        }
    }
}
