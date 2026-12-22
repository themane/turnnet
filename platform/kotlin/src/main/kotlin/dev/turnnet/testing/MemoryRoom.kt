// Test tooling, not for games: an in-memory "room" of same-room devices,
// each a PlatformLinkAdapter, linked as Nearby would link phones (plan P-6).
// Used by the JVM tests of the platform seam across the FFI, and by the
// sample app's loopback self-test.
package dev.turnnet.testing

import dev.turnnet.PlatformLinkAdapter
import dev.turnnet.ffi.PlatformEvents
import dev.turnnet.ffi.PlatformPresence
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit

/**
 * Devices that can reach each other. Links are reliable and ordered (one
 * delivery thread per receiving device keeps the order). Faults: [cut]
 * drops a device's links, [partition] keeps groups apart, [kill] is a
 * device's death.
 */
class MemoryRoom {
    private val devices = mutableListOf<Device>()
    private val cut = mutableSetOf<Pair<Int, Int>>()

    /** A new device; its index is the order of creation. */
    @Synchronized
    fun device(): Device = Device(this, devices.size).also { devices += it }

    @Synchronized
    fun partition(a: Collection<Int>, b: Collection<Int>) {
        for (x in a) for (y in b) cut += minOf(x, y) to maxOf(x, y)
        for (d in devices) d.dropLinksIf { other -> blocked(d.index, other.index) }
    }

    @Synchronized
    fun heal() {
        cut.clear()
        devices.forEach { it.seen.clear() }
        rediscover()
    }

    /** Drops every link of device [i]; both ends see them fail. */
    fun cut(i: Int) = devices[i].dropLinksIf { true }

    /** Device [i] dies: its links fail at the other ends, it stops advertising. */
    fun kill(i: Int) {
        val d = synchronized(this) { devices[i] }
        d.alive = false
        d.dropLinksIf { true }
        d.events = null
    }

    /** Open links, counted once per pair. */
    @Synchronized
    fun openLinks(): Int = devices.sumOf { it.links.size } / 2

    private fun blocked(a: Int, b: Int) = minOf(a, b) to maxOf(a, b) in cut

    @Synchronized
    internal fun reachable(a: Device, b: Device) =
        a !== b && a.alive && b.alive && !blocked(a.index, b.index)

    @Synchronized
    internal fun rediscover() {
        for (a in devices) {
            if (!a.alive || !a.presence.discover) continue
            for (b in devices) {
                if (!reachable(a, b) || !b.advertises() || b.index in a.seen) continue
                val ev = a.events ?: continue
                a.seen += b.index
                a.post { ev.endpointFound(b.identity!!, ByteArray(0)) }
            }
        }
    }

    @Synchronized
    internal fun find(identity: ByteArray): Device? =
        devices.firstOrNull { it.identity?.contentEquals(identity) == true && it.advertises() }

    /** One device: the adapter of one runtime. */
    class Device internal constructor(private val room: MemoryRoom, val index: Int) : PlatformLinkAdapter {
        @Volatile internal var identity: ByteArray? = null
        @Volatile internal var events: PlatformEvents? = null
        @Volatile internal var presence = PlatformPresence(false, false, false)
        @Volatile internal var alive = true
        internal val seen = ConcurrentHashMap.newKeySet<Int>()
        /** My link number -> the other end (device, its link number). */
        internal val links = ConcurrentHashMap<ULong, Pair<Device, ULong>>()
        private val inbox = Executors.newSingleThreadExecutor { r -> Thread(r, "memory-room-$index").apply { isDaemon = true } }

        /** Throw from [send] after this many sends (to test containment); -1: never. */
        @Volatile var failSendAfter = -1

        internal fun advertises() = alive && identity != null && (presence.advertiseSession || presence.inSession)

        internal fun post(f: () -> Unit) {
            if (!inbox.isShutdown) runCatching { inbox.execute { runCatching(f) } }
        }

        internal fun dropLinksIf(f: (Device) -> Boolean) {
            for ((mine, far) in links.entries.toList()) {
                val (other, theirs) = far
                if (!f(other)) continue
                links.remove(mine)
                other.links.remove(theirs)
                events?.let { ev -> post { ev.linkClosed(mine, true) } }
                other.events?.let { ev -> other.post { ev.linkClosed(theirs, true) } }
            }
        }

        override fun start(identity: ByteArray, events: PlatformEvents) {
            this.identity = identity
            this.events = events
        }

        override fun presence(presence: PlatformPresence) {
            if (!presence.discover) seen.clear()
            this.presence = presence
            room.rediscover()
        }

        override fun connect(link: ULong, identity: ByteArray, address: ByteArray) {
            val me = events ?: return
            val target = room.find(identity)
            val their = target?.events
            if (target == null || their == null || !room.reachable(this, target)) {
                post { me.connectFailed(link) }
                return
            }
            val theirLink = their.incoming()
            links[link] = target to theirLink
            target.links[theirLink] = this to link
            post { me.linkOpened(link) }
        }

        override fun send(link: ULong, bytes: ByteArray): Boolean {
            if (failSendAfter == 0) throw IllegalStateException("adapter broke")
            if (failSendAfter > 0) failSendAfter--
            val (other, theirs) = links[link] ?: return false
            val ev = other.events ?: return false
            other.post { ev.received(theirs, bytes) }
            return true
        }

        override fun sendStream(link: ULong, transferId: ByteArray, bytes: ByteArray): Boolean {
            val (other, theirs) = links[link] ?: return false
            val ev = other.events ?: return false
            other.post { ev.streamReceived(theirs, transferId, bytes) }
            return true
        }

        override fun close(link: ULong) {
            val (other, theirs) = links.remove(link) ?: return
            other.links.remove(theirs)
            other.events?.let { ev -> other.post { ev.linkClosed(theirs, false) } }
        }

        override fun stop() {
            room.kill(index)
            inbox.shutdown()
            inbox.awaitTermination(1, TimeUnit.SECONDS)
        }
    }
}
