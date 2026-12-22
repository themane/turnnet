package dev.turnnet

import dev.turnnet.ffi.*
import dev.turnnet.sameroom.LinkSink
import dev.turnnet.sameroom.NearbyLinks
import dev.turnnet.testing.FakeNearby
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.atomic.AtomicLong
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue
import kotlinx.coroutines.runBlocking

/**
 * M25 (plan P-8): the Nearby adapter's real code (`NearbyLinks`) on a fake
 * Nearby network. First the adapter alone (channels, chunking, ordering,
 * streams, drops), then whole TurnNet games through it.
 */
class NearbyTest {
    /** Records what the adapter reports. */
    private class Rec : LinkSink {
        val opened = CopyOnWriteArrayList<ULong>()
        val failed = CopyOnWriteArrayList<ULong>()
        val incomingLinks = CopyOnWriteArrayList<ULong>()
        val bytes = java.util.concurrent.ConcurrentHashMap<ULong, java.io.ByteArrayOutputStream>()
        val streams = CopyOnWriteArrayList<Triple<ULong, String, Int>>()
        val closed = CopyOnWriteArrayList<Pair<ULong, Boolean>>()
        val found = CopyOnWriteArrayList<String>()
        private val next = AtomicLong(1000)
        override fun linkOpened(link: ULong) { opened += link }
        override fun connectFailed(link: ULong) { failed += link }
        override fun incoming(): ULong = next.getAndIncrement().toULong().also { incomingLinks += it }
        override fun received(link: ULong, bytes: ByteArray) {
            synchronized(this) { this.bytes.getOrPut(link) { java.io.ByteArrayOutputStream() }.write(bytes) }
        }
        override fun streamReceived(link: ULong, transferId: ByteArray, bytes: ByteArray) {
            streams += Triple(link, transferId.joinToString("") { "%02x".format(it) }, bytes.size)
        }
        override fun linkClosed(link: ULong, failed: Boolean) { closed += link to failed }
        override fun endpointFound(identity: ByteArray, address: ByteArray) { found += identity.joinToString("") { "%02x".format(it) } }
        override fun endpointLost(identity: ByteArray, address: ByteArray) {}
        override fun localAddressChanged() {}
        fun got(link: ULong): ByteArray = synchronized(this) { bytes[link]?.toByteArray() ?: ByteArray(0) }
    }

    private fun until(what: String, ms: Long = 10_000, f: () -> Boolean) {
        val end = System.currentTimeMillis() + ms
        while (!f()) {
            check(System.currentTimeMillis() < end) { "timed out: $what" }
            Thread.sleep(10)
        }
    }

    private val idA = ByteArray(16) { 1 }
    private val idB = ByteArray(16) { 2 }
    private fun present(inSession: Boolean = true, host: Boolean = false, discover: Boolean = false) =
        PlatformPresence(host, discover, inSession)

    @Test
    fun channelsChunkingOrderAndStreams() {
        val net = FakeNearby(seed = 3, maxBytes = 64).apply { reorder = 0.3 }
        val a = NearbyLinks(net.device(), idleDisconnectMs = 200)
        val b = NearbyLinks(net.device(), idleDisconnectMs = 200)
        val ra = Rec()
        val rb = Rec()
        a.startWith(idA, ra)
        b.startWith(idB, rb)
        b.presence(present())
        a.presence(present())
        // A dials B by identity before it has discovered it: discovery runs, then the link opens.
        a.connect(1u, idB, ByteArray(0))
        until("link 1 open") { 1uL in ra.opened && rb.incomingLinks.isNotEmpty() }
        // A second link between the same two devices: a channel on the same connection.
        a.connect(2u, idB, ByteArray(0))
        until("link 2 open") { 2uL in ra.opened && rb.incomingLinks.size == 2 }
        assertEquals(1, net.connections(), "one Nearby connection per pair")
        // 5000 bytes in 64-byte payloads, some swapped in flight: they arrive whole and in order.
        val data = ByteArray(5000) { (it % 251).toByte() }
        assertTrue(a.send(1u, data))
        assertTrue(a.send(2u, byteArrayOf(42)))
        val l1 = rb.incomingLinks[0]
        val l2 = rb.incomingLinks[1]
        until("all bytes") { rb.got(l1).size == data.size && rb.got(l2).size == 1 }
        assertTrue(rb.got(l1).contentEquals(data))
        // Back the other way, on B's end of link 1.
        assertTrue(b.send(l1, "pong".toByteArray()))
        until("reply") { ra.got(1u).contentEquals("pong".toByteArray()) }
        // State streams, whichever arrives first, header or payload.
        repeat(6) { i -> assertTrue(a.sendStream(1u, ByteArray(16) { i.toByte() }, ByteArray(10_000 + i))) }
        until("streams") { rb.streams.size == 6 }
        assertTrue(rb.streams.all { it.first == l1 })
        assertEquals((0 until 6).map { 10_000 + it }.toSet(), rb.streams.map { it.third }.toSet())
        // Close link 2: B hears a normal close; link 1 still works.
        a.close(2u)
        until("close seen") { rb.closed.contains(l2 to false) }
        assertTrue(a.send(1u, byteArrayOf(7)))
        // The connection drops: every link on it fails at both ends.
        net.drop(0, 1)
        until("drop seen") { ra.closed.contains(1uL to true) && rb.closed.contains(l1 to true) }
        assertTrue(!a.send(1u, byteArrayOf(1)), "a dropped link refuses bytes")
        a.stop(); b.stop()
    }

    @Test
    fun onlyHostsAreReportedAndIdleConnectionsGo() {
        val net = FakeNearby(seed = 4)
        val a = NearbyLinks(net.device(), idleDisconnectMs = 100)
        val h = NearbyLinks(net.device(), idleDisconnectMs = 100)
        val m = NearbyLinks(net.device(), idleDisconnectMs = 100)
        val ra = Rec()
        h.startWith(idB, Rec())
        m.startWith(ByteArray(16) { 3 }, Rec())
        a.startWith(idA, ra)
        h.presence(present(host = true))
        m.presence(present())
        a.presence(present(inSession = false, discover = true))
        until("host found") { ra.found.size == 1 }
        Thread.sleep(200)
        assertEquals(listOf(idB.joinToString("") { "%02x".format(it) }), ra.found.toList(), "members are not reported")
        // A probe link, then closed: the idle connection goes after a while.
        a.connect(9u, idB, ByteArray(0))
        until("probe open") { 9uL in ra.opened }
        a.close(9u)
        until("idle connection dropped") { net.connections() == 0 }
        // A dial to an identity nobody advertises: nothing opens; the runtime's timer gives up.
        a.connect(10u, ByteArray(16) { 9 }, ByteArray(0))
        Thread.sleep(200)
        assertTrue(10uL !in ra.opened)
        a.close(10u)
        a.stop(); h.stop(); m.stop()
    }

    /** Nearby never answers a connection request: when TurnNet gives up, a later dial starts afresh. */
    @Test
    fun aConnectionThatNeverCompletesDoesNotBlockLaterDials() {
        val net = FakeNearby(seed = 6)
        val ra = Rec()
        val rb = Rec()
        val a = NearbyLinks(net.device())
        val bDev = net.device()
        val b = NearbyLinks(bDev)
        a.startWith(idA, ra)
        b.startWith(idB, rb)
        b.presence(present())
        a.presence(present())
        // B is found but does not answer: stop its listener for a moment.
        bDev.setListener(object : dev.turnnet.sameroom.NearbyListener {
            override fun onEndpointFound(endpointId: String, endpointInfo: ByteArray) {}
            override fun onEndpointLost(endpointId: String) {}
            override fun onConnectionInitiated(endpointId: String, endpointInfo: ByteArray, incoming: Boolean) {}
            override fun onConnectionResult(endpointId: String, connected: Boolean) {}
            override fun onDisconnected(endpointId: String) {}
            override fun onBytes(endpointId: String, bytes: ByteArray) {}
            override fun onStream(endpointId: String, payloadId: Long, data: ByteArray) {}
        })
        a.connect(1u, idB, ByteArray(0))
        Thread.sleep(300)
        assertTrue(1uL !in ra.opened)
        a.close(1u) // TurnNet's connect timeout
        bDev.setListener(b)
        a.connect(2u, idB, ByteArray(0))
        until("the second dial opens") { 2uL in ra.opened }
        a.stop(); b.stop()
    }

    @Test
    fun connectionCapFailsTheDial() {
        val net = FakeNearby(seed = 5).apply { maxConnections = 1 }
        val ids = List(3) { i -> ByteArray(16) { (10 + i).toByte() } }
        val recs = List(3) { Rec() }
        val ls = List(3) { i -> NearbyLinks(net.device()).also { it.startWith(ids[i], recs[i]); it.presence(present()) } }
        ls[0].connect(1u, ids[1], ByteArray(0))
        until("first link") { 1uL in recs[0].opened }
        ls[2].connect(1u, ids[1], ByteArray(0))
        until("second refused") { 1uL in recs[2].failed }
        ls.forEach { it.stop() }
    }

    // ------------------------------------------------------------ whole games

    class NearbyPeer(val idx: Int, val links: NearbyLinks, val rt: TurnNetRuntime, val s: Session, val game: CounterGame)

    companion object {
        suspend fun nearbyRuntime(net: FakeNearby, fast: Boolean, trace: ((String) -> Unit)? = null): Triple<Int, NearbyLinks, TurnNetRuntime> {
            val dev = net.device()
            val links = NearbyLinks(dev, idleDisconnectMs = 2_000, trace = trace)
            val s = if (fast) fastSettings(PlayProfile.SAME_ROOM) else TurnNet.defaultSessionSettings(PlayProfile.SAME_ROOM)
            return Triple(dev.index, links, TurnNetRuntime.startSameRoom(SameRoomKind.NEARBY, links, s))
        }

        suspend fun nearbyGame(net: FakeNearby, n: Int, fast: Boolean = false, pad: Int = 0): List<NearbyPeer> {
            val (hi, hl, hrt) = nearbyRuntime(net, fast)
            val hg = CounterGame(pad)
            val hs = hrt.createSession(createOptions(n), hg)
            val invite = hs.invite()
            val peers = mutableListOf(NearbyPeer(hi, hl, hrt, hs, hg))
            repeat(n - 1) {
                val (i, l, rt) = nearbyRuntime(net, fast)
                val g = CounterGame(pad)
                val s = rt.joinInvite(clientOptions(), invite, g)
                s.expect("SessionJoined", 60_000) {
                    when (it) {
                        is SessionEvent.SessionJoined -> Unit
                        is SessionEvent.JoinRejected -> error("rejected ${it.reason}")
                        else -> null
                    }
                }
                peers += NearbyPeer(i, l, rt, s, g)
            }
            for (p in peers) p.s.awaitSnapshot(60_000) { meshComplete(it, n) }
            return peers
        }

        fun List<NearbyPeer>.peers() = map { Peer(it.rt, it.s, it.game) }

        suspend fun nearbyTurns(peers: List<NearbyPeer>, from: Long, moves: Int): Long {
            var total = from
            for (i in 0 until moves) {
                total += 1
                act(peers.peers()[i % peers.size], 1, peers.peers(), total, 60_000)
            }
            return total
        }
    }

    private fun play(n: Int, seed: Long) = runBlocking {
        val net = FakeNearby(seed = seed, maxBytes = 1024).apply { reorder = 0.2 }
        val peers = nearbyGame(net, n)
        assertEquals(n * (n - 1) / 2, net.connections(), "a full mesh, one Nearby connection per pair")
        nearbyTurns(peers, 0, 2 * n)
        assertEquals(1, peers.map { it.s.snapshot().info!!.commitHash }.toSet().size)
        shutdown(peers.peers())
    }

    @Test fun playsAt2() = play(2, 21)
    @Test fun playsAt4() = play(4, 22)
    @Test fun playsAt8() = play(8, 23)

    @Test
    fun oneMebibyteStatesAsStreams() = runBlocking {
        val net = FakeNearby(seed = 24, maxBytes = 32 * 1024).apply { reorder = 0.2 }
        val peers = nearbyGame(net, 3, pad = 1024 * 1024 - 8)
        nearbyTurns(peers, 0, 3)
        for (p in peers) assertEquals(1024 * 1024, p.s.snapshot().headState!!.publicState.size)
        shutdown(peers.peers())
    }
}
