// Test tooling, not for games: a fake Wi-Fi Aware network (plan M27), so the
// Aware adapter's real code (dev.turnnet.sameroom.AwareLinks) runs whole
// TurnNet games on the JVM. Publish/subscribe discovery, small discovery
// messages, data paths set up by a responder and an initiator with the same
// passphrase, and a socket on each path. Faults: a cap on data paths per
// device (phones have few), random chunking of socket reads, dropped data
// paths, device death.
package dev.turnnet.testing

import dev.turnnet.sameroom.AwareApi
import dev.turnnet.sameroom.AwareListener
import dev.turnnet.sameroom.AwarePeer
import dev.turnnet.sameroom.AwareSocket
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import kotlin.random.Random

class FakeAware(seed: Long = 1) {
    private val rnd = Random(seed)
    private val devices = mutableListOf<Device>()
    private val timer = Executors.newSingleThreadScheduledExecutor { r -> Thread(r, "fake-aware-timer").apply { isDaemon = true } }
    /** Data paths one device holds at most (Android: getAvailableDataPathsCount). */
    @Volatile var maxDataPaths = 8
    /** Split socket writes into random chunks. */
    @Volatile var chunking = true

    @Synchronized
    fun device(): Device = Device(this, devices.size).also { devices += it }

    @Synchronized
    internal fun all() = devices.toList()

    @Synchronized
    internal fun cut(n: Int) = if (n <= 1) n else 1 + rnd.nextInt(n)

    internal fun later(ms: Long, f: () -> Unit) {
        timer.schedule({ runCatching(f) }, ms, TimeUnit.MILLISECONDS)
    }

    /** Drops every data path of device [i]; both ends see their sockets fail. */
    fun dropPaths(i: Int) = devices[i].sockets.values.toList().forEach { it.fail() }

    /** Device [i] dies. */
    fun kill(i: Int) {
        val d = devices[i]
        d.alive = false
        d.published = null
        dropPaths(i)
    }

    fun dataPaths(): Int = devices.sumOf { it.sockets.size } / 2

    private class Peer(val device: Int) : AwarePeer

    /** One end of a data path's socket. */
    internal class Sock(val owner: Device, val id: Long) : AwareSocket {
        lateinit var other: Sock
        @Volatile private var onBytes: ((ByteArray) -> Unit)? = null
        @Volatile private var onClosed: ((Boolean) -> Unit)? = null
        @Volatile var open = true
        private val early = mutableListOf<ByteArray>()

        override fun write(bytes: ByteArray): Boolean {
            if (!open || !other.open) return false
            val net = owner.net
            var off = 0
            while (off < bytes.size) {
                val n = if (net.chunking) net.cut(bytes.size - off) else bytes.size - off
                val chunk = bytes.copyOfRange(off, off + n)
                other.owner.post { other.deliver(chunk) }
                off += n
            }
            return true
        }

        @Synchronized
        private fun deliver(b: ByteArray) {
            val f = onBytes
            if (f == null) early += b else f(b)
        }

        override fun close() = end(false)

        /** The data path broke: both ends see their socket fail, as on a phone. */
        internal fun fail() {
            end(true)
            owner.post { onClosed?.invoke(true) }
        }

        private fun end(failed: Boolean) {
            if (!open) return
            open = false
            owner.sockets.remove(id)
            other.owner.post { other.peerClosed(failed) }
        }

        private fun peerClosed(failed: Boolean) {
            if (!open) return
            open = false
            owner.sockets.remove(id)
            onClosed?.invoke(failed)
        }

        @Synchronized
        override fun onBytes(f: (ByteArray) -> Unit) {
            onBytes = f
            early.forEach(f)
            early.clear()
        }

        override fun onClosed(f: (failed: Boolean) -> Unit) {
            onClosed = f
        }
    }

    class Device internal constructor(internal val net: FakeAware, val index: Int) : AwareApi {
        @Volatile internal var listener: AwareListener? = null
        @Volatile internal var published: ByteArray? = null
        @Volatile internal var subscribed = false
        @Volatile internal var alive = true
        internal val sockets = ConcurrentHashMap<Long, Sock>()
        private val seen = ConcurrentHashMap.newKeySet<Int>()
        private val inbox = Executors.newSingleThreadExecutor { r -> Thread(r, "fake-aware-$index").apply { isDaemon = true } }
        /** Data-path requests waiting for the other side: (peer, passphrase) -> callbacks. */
        private val responders = ConcurrentHashMap<Pair<Int, String>, Pair<(AwareSocket) -> Unit, () -> Unit>>()
        private val initiators = ConcurrentHashMap<Pair<Int, String>, Pair<(AwareSocket) -> Unit, () -> Unit>>()

        internal fun post(f: () -> Unit) {
            if (!inbox.isShutdown) runCatching { inbox.execute { runCatching(f) } }
        }

        override val maxMessageBytes: Int = 255

        override fun setListener(listener: AwareListener) {
            this.listener = listener
        }

        override fun publish(info: ByteArray) {
            if (!alive) return
            published = info
            net.all().forEach { it.rescan() }
        }

        override fun stopPublish() {
            published = null
            for (d in net.all()) if (d.seen.remove(index)) d.post { d.listener?.onLost(Peer(index)) }
        }

        override fun subscribe() {
            subscribed = true
            seen.clear()
            rescan()
        }

        override fun stopSubscribe() {
            subscribed = false
        }

        internal fun rescan() {
            if (!alive || !subscribed) return
            for (d in net.all()) {
                val info = d.published ?: continue
                if (d === this || !d.alive || !seen.add(d.index)) continue
                post { listener?.onDiscovered(Peer(d.index), info) }
            }
        }

        override fun sendMessage(peer: AwarePeer, bytes: ByteArray) {
            require(bytes.size <= maxMessageBytes) { "discovery message too long" }
            val d = net.all().getOrNull((peer as Peer).device)?.takeIf { it.alive } ?: return
            d.post { d.listener?.onMessage(Peer(index), bytes) }
        }

        override fun respond(peer: AwarePeer, passphrase: String, up: (AwareSocket) -> Unit, failed: () -> Unit) =
            request(peer as Peer, passphrase, up, failed, responder = true)

        override fun initiate(peer: AwarePeer, passphrase: String, up: (AwareSocket) -> Unit, failed: () -> Unit) =
            request(peer as Peer, passphrase, up, failed, responder = false)

        private fun request(peer: Peer, pass: String, up: (AwareSocket) -> Unit, failed: () -> Unit, responder: Boolean) {
            val other = net.all().getOrNull(peer.device)
            if (other == null || !other.alive || !alive) {
                post(failed)
                return
            }
            synchronized(net) {
                val match = (if (responder) other.initiators else other.responders).remove(index to pass)
                if (match == null) {
                    (if (responder) responders else initiators)[peer.device to pass] = up to failed
                    // A data path the other side never asks for fails after a while.
                    net.later(3_000) {
                        (if (responder) responders else initiators).remove(peer.device to pass)?.let { post(it.second) }
                    }
                    return
                }
                if (sockets.size >= net.maxDataPaths || other.sockets.size >= net.maxDataPaths) {
                    post(failed)
                    other.post(match.second)
                    return
                }
                val id = System.nanoTime()
                val a = Sock(this, id)
                val b = Sock(other, id)
                a.other = b
                b.other = a
                sockets[id] = a
                other.sockets[id] = b
                post { up(a) }
                other.post { match.first(b) }
            }
        }

        override fun stopAll() {
            stopPublish()
            subscribed = false
            sockets.values.toList().forEach { it.close() }
        }
    }
}
