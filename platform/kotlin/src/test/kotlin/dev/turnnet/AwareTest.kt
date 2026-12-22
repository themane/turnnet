package dev.turnnet

import dev.turnnet.ffi.*
import dev.turnnet.sameroom.AwareLinks
import dev.turnnet.sameroom.Choice
import dev.turnnet.sameroom.Fallback
import dev.turnnet.sameroom.Unavailable
import dev.turnnet.testing.FakeAware
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNotNull
import kotlin.test.assertTrue
import kotlinx.coroutines.runBlocking

/**
 * M27 (plan P-9; Decisions ROOM-003 to ROOM-005): the Wi-Fi Aware adapter's
 * real code (`AwareLinks`) on a fake Aware network, and the fallback rule.
 */
class AwareTest {
    class AwarePeer(val idx: Int, val links: AwareLinks, val rt: TurnNetRuntime, val s: Session, val game: CounterGame)

    private suspend fun runtime(net: FakeAware, fast: Boolean): Triple<Int, AwareLinks, TurnNetRuntime> {
        val dev = net.device()
        val links = AwareLinks(dev)
        val s = if (fast) fastSettings(PlayProfile.SAME_ROOM) else TurnNet.defaultSessionSettings(PlayProfile.SAME_ROOM)
        return Triple(dev.index, links, TurnNetRuntime.startSameRoom(SameRoomKind.WIFI_AWARE, links, s))
    }

    private suspend fun game(net: FakeAware, n: Int, fast: Boolean = false, pad: Int = 0): List<AwarePeer> {
        val (hi, hl, hrt) = runtime(net, fast)
        val hg = CounterGame(pad)
        val hs = hrt.createSession(createOptions(n), hg)
        val invite = hs.invite()
        val peers = mutableListOf(AwarePeer(hi, hl, hrt, hs, hg))
        repeat(n - 1) {
            val (i, l, rt) = runtime(net, fast)
            val g = CounterGame(pad)
            val s = rt.joinInvite(clientOptions(), invite, g)
            s.expect("SessionJoined", 60_000) {
                when (it) {
                    is SessionEvent.SessionJoined -> Unit
                    is SessionEvent.JoinRejected -> error("rejected ${it.reason}")
                    else -> null
                }
            }
            peers += AwarePeer(i, l, rt, s, g)
        }
        for (p in peers) p.s.awaitSnapshot(60_000) { meshComplete(it, n) }
        return peers
    }

    private fun List<AwarePeer>.peers() = map { Peer(it.rt, it.s, it.game) }

    private suspend fun turns(peers: List<AwarePeer>, from: Long, moves: Int): Long {
        var total = from
        for (i in 0 until moves) {
            total += 1
            act(peers.peers()[i % peers.size], 1, peers.peers(), total, 60_000)
        }
        return total
    }

    private suspend fun awaitPaths(net: FakeAware, want: Int) {
        val end = System.currentTimeMillis() + 60_000
        while (net.dataPaths() != want) {
            check(System.currentTimeMillis() < end) { "data paths stayed at ${net.dataPaths()}, want $want" }
            kotlinx.coroutines.delay(20)
        }
    }

    private fun play(n: Int) = runBlocking {
        val net = FakeAware(seed = 90L + n)
        val peers = game(net, n)
        assertEquals(n * (n - 1) / 2, net.dataPaths(), "one data path per pair")
        turns(peers, 0, 2 * n)
        assertEquals(1, peers.map { it.s.snapshot().info!!.commitHash }.toSet().size)
        shutdown(peers.peers())
    }

    @Test fun playsAt2() = play(2)
    @Test fun playsAt4() = play(4)
    @Test fun playsAt8() = play(8)

    @Test
    fun oneMebibyteStates() = runBlocking {
        val peers = game(FakeAware(seed = 95), 3, pad = 1024 * 1024 - 8)
        turns(peers, 0, 3)
        for (p in peers) assertEquals(1024 * 1024, p.s.snapshot().headState!!.publicState.size)
        shutdown(peers.peers())
    }

    @Test
    fun joinsByDiscovery() = runBlocking {
        val net = FakeAware(seed = 96)
        val (hi, hl, hrt) = runtime(net, false)
        val hs = hrt.createSession(createOptions(2), CounterGame())
        val (i, l, rt) = runtime(net, false)
        val s = rt.idleSession(clientOptions(), CounterGame())
        s.startDiscovery(APP)
        val found = s.expect("SessionDiscovered") { (it as? SessionEvent.SessionDiscovered)?.session }
        s.joinDiscovered(found.sessionId)
        s.expect("SessionJoined") { it as? SessionEvent.SessionJoined }
        val peers = listOf(AwarePeer(hi, hl, hrt, hs, CounterGame()), AwarePeer(i, l, rt, s, CounterGame()))
        for (p in peers) p.s.awaitSnapshot { meshComplete(it, 2) }
        shutdown(peers.peers())
    }

    @Test
    fun droppedDataPathsComeBack() = runBlocking {
        val net = FakeAware(seed = 97)
        val peers = game(net, 4, fast = true)
        val total = turns(peers, 0, 4)
        net.dropPaths(peers.last().idx)
        awaitPaths(net, 6)
        for (p in peers) p.s.awaitSnapshot(60_000) { meshComplete(it, 4) }
        turns(peers, total, 4)
        shutdown(peers.peers())
    }

    @Test
    fun hostDeathMigrates() = runBlocking {
        for (n in listOf(3, 4, 8)) {
            val net = FakeAware(seed = 100L + n)
            val peers = game(net, n, fast = true).toMutableList()
            var total = turns(peers, 0, n)
            val old = peers.removeAt(0)
            val oldId = old.s.snapshot().myPeerId!!
            net.kill(old.idx)
            old.s.abort(); old.s.close(); old.rt.shutdown()
            for (p in peers) p.s.expect("HostChanged", 60_000) { e -> (e as? SessionEvent.HostChanged)?.takeIf { it.host != oldId } }
            val newHost = peers[0].s.snapshot().host!!
            peers.first { it.s.snapshot().myPeerId == newHost }.s.removePeer(oldId)
            for (p in peers) p.s.awaitSnapshot(60_000) { it.info?.activePlayers == (n - 1).toUInt() }
            total = turns(peers, total, n - 1)
            shutdown(peers.peers())
        }
    }

    @Test
    fun memberRestartsFromItsBlob() = runBlocking {
        val net = FakeAware(seed = 110)
        val peers = game(net, 4, fast = true).toMutableList()
        var total = turns(peers, 0, 4)
        val old = peers.removeAt(3)
        val blob = assertNotNull(old.s.exportRecoveryBlob())
        net.kill(old.idx)
        old.s.abort(); old.s.close(); old.rt.shutdown()
        total = turns(peers, total, 3)
        val (i, l, rt) = runtime(net, fast = true)
        val g = CounterGame()
        val s = rt.restore(blob, g)
        s.expect("ConnectionRestored", 60_000) { it as? SessionEvent.ConnectionRestored }
        peers += AwarePeer(i, l, rt, s, g)
        for (p in peers) p.s.awaitSnapshot(60_000) { counterOf(it) == total && meshComplete(it, 4) }
        turns(peers, total, 4)
        shutdown(peers.peers())
    }

    /** Phones hold few data paths (plan §6): past the cap, the join fails cleanly. */
    @Test
    fun aDataPathCapFailsTheJoinCleanly() = runBlocking {
        val net = FakeAware(seed = 120).apply { maxDataPaths = 1 }
        val (_, _, hrt) = runtime(net, fast = true)
        val hs = hrt.createSession(createOptions(3), CounterGame())
        val invite = hs.invite()
        val (_, _, rt1) = runtime(net, fast = true)
        val s1 = rt1.joinInvite(clientOptions(), invite, CounterGame())
        s1.expect("SessionJoined", 60_000) { it as? SessionEvent.SessionJoined }
        val (_, _, rt2) = runtime(net, fast = true)
        val s2 = rt2.joinInvite(clientOptions(), invite, CounterGame())
        val reason = s2.expect("JoinRejected", 60_000) {
            when (it) {
                is SessionEvent.JoinRejected -> it.reason
                is SessionEvent.SessionJoined -> error("joined past the data-path cap")
                else -> null
            }
        }
        assertTrue(reason == JoinRejectReason.UNREACHABLE || reason == JoinRejectReason.TIMEOUT, "$reason")
        shutdown(listOf(Peer(hrt, hs, CounterGame()), Peer(rt1, s1, CounterGame()), Peer(rt2, s2, CounterGame())))
    }

    /** Data paths are scarce: one whose last link closed is released, and a new dial opens a new one. */
    @Test
    fun idleDataPathsAreReleased() {
        val net = FakeAware(seed = 130)
        val idA = ByteArray(16) { 1 }
        val idB = ByteArray(16) { 2 }
        val a = AwareLinks(net.device(), idleReleaseMs = 100)
        val b = AwareLinks(net.device(), idleReleaseMs = 100)
        val opened = java.util.concurrent.CopyOnWriteArrayList<ULong>()
        fun sink(open: MutableList<ULong>) = object : dev.turnnet.sameroom.LinkSink {
            private val n = java.util.concurrent.atomic.AtomicLong(100)
            override fun linkOpened(link: ULong) { open += link }
            override fun connectFailed(link: ULong) {}
            override fun incoming(): ULong = n.getAndIncrement().toULong()
            override fun received(link: ULong, bytes: ByteArray) {}
            override fun streamReceived(link: ULong, transferId: ByteArray, bytes: ByteArray) {}
            override fun linkClosed(link: ULong, failed: Boolean) {}
            override fun endpointFound(identity: ByteArray, address: ByteArray) {}
            override fun endpointLost(identity: ByteArray, address: ByteArray) {}
            override fun localAddressChanged() {}
        }
        a.startWith(idA, sink(opened))
        b.startWith(idB, sink(mutableListOf()))
        b.presence(PlatformPresence(false, false, true))
        a.presence(PlatformPresence(false, false, true))
        a.connect(1u, idB, ByteArray(0))
        val end = System.currentTimeMillis() + 10_000
        while (1uL !in opened) { check(System.currentTimeMillis() < end); Thread.sleep(10) }
        assertEquals(1, net.dataPaths())
        a.close(1u)
        while (net.dataPaths() != 0) { check(System.currentTimeMillis() < end) { "the idle data path stayed" }; Thread.sleep(10) }
        a.connect(2u, idB, ByteArray(0))
        while (2uL !in opened) { check(System.currentTimeMillis() < end); Thread.sleep(10) }
        assertEquals(1, net.dataPaths())
        a.stop(); b.stop()
    }

    @Test
    fun fallbackRule() {
        assertEquals(Choice.Use(SameRoomKind.NEARBY), Fallback.choose(null, null))
        assertEquals(Choice.Use(SameRoomKind.NEARBY), Fallback.choose(null, Unavailable.UNSUPPORTED))
        // Nearby unsupported, off, or blocked: Wi-Fi Aware.
        for (why in Unavailable.entries) assertEquals(Choice.Use(SameRoomKind.WIFI_AWARE), Fallback.choose(why, null))
        // Nearby failed at session start: Wi-Fi Aware.
        assertEquals(Choice.Use(SameRoomKind.WIFI_AWARE), Fallback.choose(null, null, nearbyFailed = true))
        // Neither: a clear reason for each (ROOM-005).
        assertEquals(
            Choice.None(Unavailable.PERMISSIONS, Unavailable.UNSUPPORTED),
            Fallback.choose(Unavailable.PERMISSIONS, Unavailable.UNSUPPORTED),
        )
        assertEquals(Choice.None(Unavailable.TURNED_OFF, Unavailable.NO_RESOURCES), Fallback.choose(null, Unavailable.NO_RESOURCES, true))
    }
}
