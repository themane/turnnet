package dev.turnnet

import dev.turnnet.NearbyTest.Companion.nearbyGame
import dev.turnnet.NearbyTest.Companion.nearbyRuntime
import dev.turnnet.NearbyTest.Companion.nearbyTurns
import dev.turnnet.NearbyTest.Companion.peers
import dev.turnnet.ffi.*
import dev.turnnet.testing.FakeNearby
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNotEquals
import kotlin.test.assertNotNull
import kotlin.test.assertTrue
import kotlinx.coroutines.runBlocking

/**
 * M26 (Spec §64 step 39): host migration and reconnects over the Nearby
 * adapter (fake Nearby, with reordering and small payloads): host death,
 * an intentional host transfer, dropped connections, a restart, endpoint
 * ids that change, and a radio that cannot hold the whole mesh.
 */
class NearbyMigrationTest {
    private fun net(seed: Long) = FakeNearby(seed = seed, maxBytes = 2048).apply { reorder = 0.15 }

    private fun hostDeath(n: Int) = runBlocking {
        val net = net(30L + n)
        val peers = nearbyGame(net, n, fast = true).toMutableList()
        var total = nearbyTurns(peers, 0, n)
        val old = peers.removeAt(0)
        val oldId = old.s.snapshot().myPeerId!!
        net.kill(old.idx)
        old.s.abort(); old.s.close(); old.rt.shutdown()
        for (p in peers) p.s.expect("HostChanged", 60_000) { e -> (e as? SessionEvent.HostChanged)?.takeIf { it.host != oldId } }
        val newHost = peers[0].s.snapshot().host!!
        peers.first { it.s.snapshot().myPeerId == newHost }.s.removePeer(oldId)
        for (p in peers) p.s.awaitSnapshot(60_000) { it.info?.activePlayers == (n - 1).toUInt() }
        total = nearbyTurns(peers, total, n - 1)
        assertEquals((2 * n - 1).toLong(), total)
        shutdown(peers.peers())
    }

    @Test fun hostDeath3() = hostDeath(3)
    @Test fun hostDeath4() = hostDeath(4)
    @Test fun hostDeath8() = hostDeath(8)

    /** The host leaves on purpose: it hands authority to the next member first (plan §7.7). */
    private fun transfer(n: Int) = runBlocking {
        val net = net(40L + n)
        val peers = nearbyGame(net, n, fast = true).toMutableList()
        val total = nearbyTurns(peers, 0, n)
        // The host knows a member can take over only from that member's
        // heartbeats (a core rule, M26 finding): give them one round.
        kotlinx.coroutines.delay(1_000)
        val old = peers.removeAt(0)
        val oldId = old.s.snapshot().myPeerId!!
        old.s.leave()
        assertEquals(SessionEndReason.LEFT, old.s.expect("SessionEnded", 60_000) { (it as? SessionEvent.SessionEnded)?.reason })
        for (p in peers) p.s.expect("HostChanged", 60_000) { e -> (e as? SessionEvent.HostChanged)?.takeIf { it.host != oldId } }
        for (p in peers) p.s.awaitSnapshot(60_000) { it.info?.activePlayers == (n - 1).toUInt() }
        // Nothing lost, and the new host keeps the game going.
        for (p in peers) assertEquals(total, counterOf(p.s.snapshot()))
        if (n > 2) nearbyTurns(peers, total, n - 1)
        old.s.close(); old.rt.shutdown()
        shutdown(peers.peers())
    }

    @Test fun transfer2() = transfer(2)
    @Test fun transfer4() = transfer(4)
    @Test fun transfer8() = transfer(8)

    /** A member's Nearby connections drop (out of range for a moment): it links up again by identity. */
    private fun reconnect(n: Int) = runBlocking {
        val net = net(50L + n)
        val peers = nearbyGame(net, n, fast = true)
        var total = nearbyTurns(peers, 0, n)
        net.cut(peers.last().idx)
        awaitConnections(net, n * (n - 1) / 2)
        for (p in peers) p.s.awaitSnapshot(60_000) { meshComplete(it, n) }
        total = nearbyTurns(peers, total, n)
        for (p in peers) assertEquals(n.toUInt(), p.s.snapshot().info!!.activePlayers)
        assertEquals(n * (n - 1) / 2, net.connections())
        shutdown(peers.peers())
    }

    @Test fun reconnect2() = reconnect(2)
    @Test fun reconnect4() = reconnect(4)
    @Test fun reconnect8() = reconnect(8)

    /** Dropped, and its Nearby endpoint id changed meanwhile: the others find it again by identity. */
    @Test
    fun reconnectAfterTheEndpointIdChanged() = runBlocking {
        val net = net(60)
        val peers = nearbyGame(net, 4, fast = true)
        val total = nearbyTurns(peers, 0, 4)
        val victim = peers.last()
        val dev = netDevice(net, victim.idx)
        val oldEp = dev.endpointId
        // Off the air, dropped, and back with a new endpoint id.
        net.offline(victim.idx, true)
        net.cut(victim.idx)
        dev.readvertise()
        assertNotEquals(oldEp, dev.endpointId, "a new endpoint id")
        kotlinx.coroutines.delay(500)
        net.offline(victim.idx, false)
        // All 6 connections back, the victim's under its new endpoint id
        // (which nobody knew before the cut), then the mesh.
        awaitConnections(net, 6)
        for (p in peers.dropLast(1)) assertTrue(dev.endpointId in net.deviceAt(p.idx).connectedTo(), net.describe())
        for (p in peers) p.s.awaitSnapshot(60_000) { meshComplete(it, 4) }
        nearbyTurns(peers, total, 4)
        shutdown(peers.peers())
    }

    /** Process death and restart: a new Nearby endpoint id and a new TurnNet identity; it reconnects from its blob. */
    @Test
    fun memberRestartsFromItsBlob() = runBlocking {
        for (n in listOf(2, 4, 8)) {
            val net = net(70L + n).apply { newEndpointIdOnRestart = true }
            val peers = nearbyGame(net, n, fast = true).toMutableList()
            var total = nearbyTurns(peers, 0, n)
            val old = peers.removeAt(n - 1)
            val blob = assertNotNull(old.s.exportRecoveryBlob())
            net.kill(old.idx)
            old.s.abort(); old.s.close(); old.rt.shutdown()
            total = nearbyTurns(peers, total, n - 1)
            val (i, l, rt) = nearbyRuntime(net, fast = true)
            val g = CounterGame()
            val s = rt.restore(blob, g)
            s.expect("ConnectionRestored", 60_000) { it as? SessionEvent.ConnectionRestored }
            peers += NearbyTest.NearbyPeer(i, l, rt, s, g)
            for (p in peers) p.s.awaitSnapshot(60_000) { counterOf(it) == total && meshComplete(it, n) }
            nearbyTurns(peers, total, n)
            shutdown(peers.peers())
        }
    }

    /**
     * Plan §6: a radio that holds fewer connections than the mesh needs.
     * With a cap of 2 a 4-player game cannot form: the host cannot take its
     * third member, and that join fails cleanly instead of hanging.
     */
    @Test
    fun aRadioThatCannotHoldTheMeshFailsTheJoinCleanly() = runBlocking {
        val net = net(80).apply { maxConnections = 2 }
        val (hi, hl, hrt) = nearbyRuntime(net, fast = true)
        val hs = hrt.createSession(createOptions(4), CounterGame())
        val invite = hs.invite()
        val joined = mutableListOf<NearbyTest.NearbyPeer>()
        repeat(2) {
            val (i, l, rt) = nearbyRuntime(net, fast = true)
            val g = CounterGame()
            val s = rt.joinInvite(clientOptions(), invite, g)
            s.expect("SessionJoined", 60_000) { it as? SessionEvent.SessionJoined }
            joined += NearbyTest.NearbyPeer(i, l, rt, s, g)
        }
        val (_, _, rt3) = nearbyRuntime(net, fast = true)
        val s3 = rt3.joinInvite(clientOptions(), invite, CounterGame())
        val reason = s3.expect("JoinRejected", 60_000) {
            when (it) {
                is SessionEvent.JoinRejected -> it.reason
                is SessionEvent.SessionJoined -> error("joined past the radio's limit")
                else -> null
            }
        }
        assertTrue(reason == JoinRejectReason.UNREACHABLE || reason == JoinRejectReason.TIMEOUT, "$reason")
        s3.close(); rt3.shutdown()
        shutdown(joined.peers() + Peer(hrt, hs, CounterGame()))
    }

    private fun netDevice(net: FakeNearby, i: Int): FakeNearby.Device = net.deviceAt(i)

    private suspend fun awaitConnections(net: FakeNearby, want: Int) {
        val end = System.currentTimeMillis() + 60_000
        while (net.connections() != want) {
            check(System.currentTimeMillis() < end) { "connections stayed at ${net.connections()}, want $want: ${net.describe()}" }
            kotlinx.coroutines.delay(20)
        }
    }
}
