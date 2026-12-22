package dev.turnnet

import dev.turnnet.ffi.*
import dev.turnnet.testing.MemoryRoom
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNotEquals
import kotlin.test.assertNotNull
import kotlin.test.assertTrue
import kotlinx.coroutines.runBlocking

/**
 * M24 (plan P-6): the same-room profile across the FFI, with links supplied
 * by a Kotlin adapter (`MemoryRoom`, standing in for Nearby). The Rust
 * driver runs the sessions; Kotlin only moves bytes.
 */
class SameRoomTest {
    private class RoomPeer(val dev: MemoryRoom.Device, val rt: TurnNetRuntime, val s: Session, val game: CounterGame)

    private fun settings(fast: Boolean) = if (fast) {
        fastSettings(PlayProfile.SAME_ROOM)
    } else {
        TurnNet.defaultSessionSettings(PlayProfile.SAME_ROOM)
    }

    private suspend fun start(room: MemoryRoom, fast: Boolean): Pair<MemoryRoom.Device, TurnNetRuntime> {
        val dev = room.device()
        return dev to TurnNetRuntime.startSameRoom(SameRoomKind.NEARBY, dev, settings(fast))
    }

    private suspend fun game(room: MemoryRoom, n: Int, fast: Boolean = false): List<RoomPeer> {
        val (hd, hrt) = start(room, fast)
        assertEquals(PlayProfile.SAME_ROOM, hrt.playProfile)
        assertEquals(32, hrt.platformIdentity!!.length)
        val hg = CounterGame()
        val hs = hrt.createSession(createOptions(n), hg)
        val invite = hs.invite()
        assertEquals(PlayProfile.SAME_ROOM, TurnNet.decodeInvite(invite).playProfile)
        val peers = mutableListOf(RoomPeer(hd, hrt, hs, hg))
        repeat(n - 1) {
            val (d, rt) = start(room, fast)
            val g = CounterGame()
            val s = rt.joinInvite(clientOptions(), invite, g)
            s.expect("SessionJoined") {
                when (it) {
                    is SessionEvent.SessionJoined -> Unit
                    is SessionEvent.JoinRejected -> error("rejected ${it.reason}")
                    else -> null
                }
            }
            peers += RoomPeer(d, rt, s, g)
        }
        for (p in peers) p.s.awaitSnapshot { meshComplete(it, n) }
        assertEquals(n * (n - 1) / 2, room.openLinks())
        return peers
    }

    private fun List<RoomPeer>.asPeers() = map { Peer(it.rt, it.s, it.game) }

    private suspend fun turns(peers: List<RoomPeer>, from: Long, moves: Int): Long {
        var total = from
        for (i in 0 until moves) {
            total += 1
            act(peers.asPeers()[i % peers.size], 1, peers.asPeers(), total)
        }
        return total
    }

    private suspend fun end(peers: List<RoomPeer>) = shutdown(peers.asPeers())

    private fun play(n: Int) = runBlocking {
        val room = MemoryRoom()
        val peers = game(room, n)
        turns(peers, 0, 2 * n)
        assertEquals(1, peers.map { it.s.snapshot().info!!.commitHash }.toSet().size)
        for (p in peers) assertTrue(p.s.snapshot().paths.all { it.path == PathKind.DIRECT })
        end(peers)
    }

    @Test fun twoPlayers() = play(2)
    @Test fun fourPlayers() = play(4)
    @Test fun eightPlayers() = play(8)

    @Test
    fun hostDeathMigrates() = runBlocking {
        for (n in listOf(3, 4, 8)) {
            val room = MemoryRoom()
            val peers = game(room, n, fast = true).toMutableList()
            var total = turns(peers, 0, n)
            val old = peers.removeAt(0)
            val oldId = old.s.snapshot().myPeerId!!
            room.kill(old.dev.index)
            old.s.abort(); old.s.close(); old.rt.shutdown()
            for (p in peers) p.s.expect("HostChanged") { e -> (e as? SessionEvent.HostChanged)?.takeIf { it.host != oldId } }
            val newHost = peers[0].s.snapshot().host!!
            peers.first { it.s.snapshot().myPeerId == newHost }.s.removePeer(oldId)
            for (p in peers) p.s.awaitSnapshot { it.info?.activePlayers == (n - 1).toUInt() }
            total = turns(peers, total, n - 1)
            assertEquals((2 * n - 1).toLong(), total)
            end(peers)
        }
    }

    @Test
    fun cutLinksReconnect() = runBlocking {
        val room = MemoryRoom()
        val peers = game(room, 4, fast = true)
        val total = turns(peers, 0, 4)
        room.cut(peers[3].dev.index)
        for (p in peers) p.s.awaitSnapshot { meshComplete(it, 4) }
        turns(peers, total, 4)
        end(peers)
    }

    @Test
    fun memberRestartsFromItsBlobWithANewIdentity() = runBlocking {
        val room = MemoryRoom()
        val peers = game(room, 4, fast = true).toMutableList()
        var total = turns(peers, 0, 4)
        val old = peers.removeAt(3)
        val blob = assertNotNull(old.s.exportRecoveryBlob())
        val oldIdentity = old.rt.platformIdentity
        room.kill(old.dev.index)
        old.s.abort(); old.s.close(); old.rt.shutdown()
        total = turns(peers, total, 3)
        val (d, rt) = start(room, fast = true)
        assertNotEquals(oldIdentity, rt.platformIdentity)
        val g = CounterGame()
        val s = rt.restore(blob, g)
        s.expect("ConnectionRestored") { it as? SessionEvent.ConnectionRestored }
        peers += RoomPeer(d, rt, s, g)
        for (p in peers) p.s.awaitSnapshot { counterOf(it) == total && meshComplete(it, 4) }
        turns(peers, total, 4)
        end(peers)
    }

    @Test
    fun joinsByDiscovery() = runBlocking {
        val room = MemoryRoom()
        val (hd, hrt) = start(room, false)
        val hs = hrt.createSession(createOptions(2), CounterGame())
        val (d, rt) = start(room, false)
        val s = rt.idleSession(clientOptions(), CounterGame())
        s.startDiscovery(APP)
        val found = s.expect("SessionDiscovered") { (it as? SessionEvent.SessionDiscovered)?.session }
        assertEquals(hs.snapshot().info!!.sessionId, found.sessionId)
        s.joinDiscovered(found.sessionId)
        s.expect("SessionJoined") { it as? SessionEvent.SessionJoined }
        val peers = listOf(RoomPeer(hd, hrt, hs, CounterGame()), RoomPeer(d, rt, s, CounterGame()))
        for (p in peers) p.s.awaitSnapshot { meshComplete(it, 2) }
        end(peers)
    }

    /** An adapter whose `send` throws: that link drops, the process lives, the link comes back. */
    @Test
    fun throwingAdapterDropsTheLinkNotTheProcess() = runBlocking {
        val room = MemoryRoom()
        val peers = game(room, 3, fast = true)
        val total = turns(peers, 0, 3)
        peers[2].dev.failSendAfter = 0
        // Its next frame throws in send(): the link is dropped.
        val lost = Diagnostic.LinkOverflow::class
        peers[2].s.submitAction(byteArrayOf(1))
        var sawDrop = false
        repeat(50) {
            when (val d = peers[2].s.nextDiagnostic(100)) {
                is Next.Item -> if (lost.isInstance(d.value)) sawDrop = true
                else -> {}
            }
            if (sawDrop) return@repeat
        }
        assertTrue(sawDrop, "a throwing send counts as a failed send")
        peers[2].dev.failSendAfter = -1
        // The link comes back and the pending move is sent again and commits.
        for (p in peers) p.s.awaitSnapshot { meshComplete(it, 3) && counterOf(it) == total + 1 }
        while (peers[2].s.tryNextEvent() != null) { /* the move's own events */ }
        turns(peers, total + 1, 3)
        end(peers)
    }
}
