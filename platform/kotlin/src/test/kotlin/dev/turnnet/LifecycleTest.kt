package dev.turnnet

import dev.turnnet.ffi.*
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlinx.coroutines.runBlocking

/**
 * M22 (plan P-5, Decisions REL-007): what the Android lifecycle bridge
 * reports, seen from the session. A device in the background is not
 * host-capable: when the host dies, a foreground member is elected even if
 * the backgrounded one would have been next. Back in the foreground it plays on.
 */
class LifecycleTest {
    private fun backgroundedMemberIsNotElected(n: Int) = runBlocking {
        val peers = session(lan(fastSettings()), n).toMutableList()
        act(peers[1], 1, peers, 1)
        // Join order 1 is the usual successor; send it to the background.
        peers[1].s.setLifecycle(Lifecycle.BACKGROUND)
        // Its next status reaches the host with the next heartbeat.
        kotlinx.coroutines.delay(1_000)
        val old = peers.removeAt(0)
        val oldId = old.s.snapshot().myPeerId!!
        old.s.abort(); old.s.close(); old.rt.shutdown()
        for (p in peers) p.s.expect("HostChanged") { e -> (e as? SessionEvent.HostChanged)?.takeIf { it.host != oldId } }
        val newHost = peers[0].s.snapshot().host
        assertEquals(peers[1].s.snapshot().myPeerId, newHost, "join order 2, the foreground member, is the new host")
        peers[0].s.setLifecycle(Lifecycle.FOREGROUND)
        peers[1].s.removePeer(oldId)
        for (p in peers) p.s.awaitSnapshot { it.info?.activePlayers == (n - 1).toUInt() }
        act(peers[0], 1, peers, 2)
        shutdown(peers)
    }

    @Test fun backgroundedMemberIsNotElected3() = backgroundedMemberIsNotElected(3)
    @Test fun backgroundedMemberIsNotElected4() = backgroundedMemberIsNotElected(4)
    @Test fun backgroundedMemberIsNotElected8() = backgroundedMemberIsNotElected(8)
}
