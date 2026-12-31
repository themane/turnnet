package dev.turnnet

import dev.turnnet.ffi.*
import java.nio.ByteBuffer
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNotEquals
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout

/**
 * M21: host migration, a hidden-state policy written in Kotlin, recovery and
 * resume blobs, at 2, 4 and 8 (fast timers, real QUIC on loopback).
 */
class MigrationTest {
    private suspend fun turns(peers: List<Peer>, from: Long, moves: Int): Long {
        var total = from
        for (i in 0 until moves) {
            total += 1
            act(peers[i % peers.size], 1, peers, total)
        }
        return total
    }

    private suspend fun hostDeath(n: Int) {
        val settings = lan(fastSettings())
        val peers = session(settings, n).toMutableList()
        var total = turns(peers, 0, n)
        val old = peers.removeAt(0)
        val oldId = old.s.snapshot().myPeerId!!
        old.s.abort()
        old.rt.shutdown()
        for (p in peers) {
            p.s.expect("HostChanged") { e -> (e as? SessionEvent.HostChanged)?.takeIf { it.host != oldId } }
        }
        val newHost = peers[0].s.snapshot().host!!
        for (p in peers) p.s.awaitSnapshot { it.host == newHost }
        assertNotEquals(oldId, newHost)
        val hostPeer = peers.first { it.s.snapshot().myPeerId == newHost }
        hostPeer.s.removePeer(oldId)
        for (p in peers) p.s.awaitSnapshot { it.info?.activePlayers == (n - 1).toUInt() }
        assertEquals(n.toLong(), counterOf(peers[0].s.snapshot()), "nothing lost")
        total = turns(peers, total, n - 1)
        assertEquals((2 * n - 1).toLong(), total)
        shutdown(peers)
    }

    @Test fun hostDeathMigrates3() = runBlocking { hostDeath(3) }
    @Test fun hostDeathMigrates4() = runBlocking { hostDeath(4) }
    @Test fun hostDeathMigrates8() = runBlocking { hostDeath(8) }

    /** Two players: the survivor is Interrupted; the host restarts from its blob and both carry on. */
    @Test
    fun twoPlayersHostRestartsFromItsBlob() = runBlocking {
        val settings = lan(fastSettings())
        val peers = session(settings, 2).toMutableList()
        turns(peers, 0, 2)
        val old = peers.removeAt(0)
        val blob = assertNotNull(old.s.exportRecoveryBlob())
        val oldEndpoint = old.rt.endpointId
        old.s.abort(); old.s.close(); old.rt.shutdown()
        peers[0].s.awaitSnapshot { it.state == SessionState.INTERRUPTED }
        val rt = TurnNetRuntime.start(settings)
        assertNotEquals(oldEndpoint, rt.endpointId)
        val game = CounterGame()
        val back = listOf(Peer(rt, rt.restore(blob, game), game), peers[0])
        for (p in back) {
            p.s.awaitSnapshot { meshComplete(it, 2) && it.state in setOf(SessionState.CONNECTED_HOST, SessionState.CONNECTED_CLIENT) }
        }
        assertEquals(2L, counterOf(back[0].s.snapshot()))
        turns(back, 2, 4)
        shutdown(back)
    }

    private suspend fun clientRestart(n: Int) {
        val settings = lan(fastSettings())
        val peers = session(settings, n).toMutableList()
        var total = turns(peers, 0, n)
        val old = peers.removeAt(peers.size - 1)
        val me = old.s.snapshot().myPeerId
        val blob = assertNotNull(old.s.exportRecoveryBlob())
        old.s.abort(); old.s.close(); old.rt.shutdown()
        total = turns(peers, total, 2 * (n - 1))
        val rt = TurnNetRuntime.start(settings)
        val game = CounterGame()
        val s = rt.restore(blob, game)
        assertEquals(me, s.snapshot().myPeerId, "same player after restart")
        s.expect("ConnectionRestored") { it as? SessionEvent.ConnectionRestored }
        peers += Peer(rt, s, game)
        for (p in peers) p.s.awaitSnapshot { counterOf(it) == total && meshComplete(it, n) }
        turns(peers, total, n)
        for (p in peers) assertEquals(n.toUInt(), p.s.snapshot().info!!.activePlayers)
        shutdown(peers)
    }

    @Test fun clientRestartFromBlob2() = runBlocking { clientRestart(2) }
    @Test fun clientRestartFromBlob4() = runBlocking { clientRestart(4) }
    @Test fun clientRestartFromBlob8() = runBlocking { clientRestart(8) }

    /** RES-001: the host's resume blob starts a new session at the same state. */
    @Test
    fun resumeBlobContinuesTheGame() = runBlocking {
        val peers = session(lan(fastSettings()), 3)
        turns(peers, 0, 3)
        assertNull(peers[1].s.exportResumeBlob(), "only the host has one")
        val blob = assertNotNull(peers[0].s.exportResumeBlob())
        val g = TurnNet.decodeResumeBlob(blob, null, "new host".toByteArray())
        assertEquals(3, g.seats.size)
        assertEquals(peers[0].s.snapshot().info!!.sessionId, g.previousSessionId)
        assertEquals(3u, g.createOptions.maxPlayers)
        shutdown(peers)
        val rt = TurnNetRuntime.start(lan())
        val s = rt.createSession(g.createOptions, CounterGame())
        assertEquals(3L, counterOf(s.snapshot()))
        assertNotEquals(g.previousSessionId, s.snapshot().info!!.sessionId)
        s.close(); rt.shutdown(); rt.close()
        // A blob under another policy, or garbage, is refused.
        runCatching { TurnNet.decodeResumeBlob(blob, HiddenCards()) }.let {
            assertTrue(it.exceptionOrNull() is TurnNetException.InvalidResumeBlob)
        }
        runCatching { TurnNet.decodeResumeBlob(byteArrayOf(1)) }.let {
            assertTrue(it.exceptionOrNull() is TurnNetException.InvalidResumeBlob)
        }
    }

    // ---------------------------------------------------------------- hidden state

    /**
     * A hidden-card game: the authoritative state is a public counter (8
     * bytes) and a secret "deck" value (8 bytes). Everyone sees the counter;
     * the deck goes, as recovery material, only to the first [heirs] members
     * after the host (by join order), who are the only ones that may become host.
     */
    class HiddenCards(private val heirs: Int = 2, private val failOn: Long = -1) :
        ReplicationPolicy(42u, RepresentationKind.PUBLIC_PRIVATE) {
        private fun eligible(peer: String, ctx: CommitContext): Boolean {
            val i = ctx.activePeers.indexOf(peer)
            return i in 1..heirs || (i == 0 && ctx.activePeers.size == 1)
        }

        override fun buildRepresentation(peer: String, auth: ByteArray, ctx: CommitContext): PeerRepresentation {
            if (counter(auth) == failOn) error("policy broke")
            return PeerRepresentation(auth.copyOf(8), null, if (eligible(peer, ctx)) auth.copyOf() else null)
        }

        override fun migrationCapable(peer: String, ctx: CommitContext) = eligible(peer, ctx)

        override fun reconstruct(rep: StateRepresentation, ctx: CommitContext): ByteArray? = rep.recoveryMaterial

        companion object {
            fun state(counter: Long, deck: Long): ByteArray = ByteBuffer.allocate(16).putLong(counter).putLong(deck).array()
            fun counter(s: ByteArray) = ByteBuffer.wrap(s, 0, 8).long
            fun deck(s: ByteArray) = ByteBuffer.wrap(s, 8, 8).long
        }
    }

    /** Adds the action's first byte to the counter and keeps the deck; remembers the last deck it saw. */
    class CardGame : GameAdapter {
        @Volatile var lastDeck = -1L
        override fun validateAndApply(actor: String, action: ByteArray, state: ByteArray): ActionResult {
            lastDeck = HiddenCards.deck(state)
            return ActionResult.Accepted(HiddenCards.state(HiddenCards.counter(state) + action[0], lastDeck))
        }
    }

    private suspend fun hiddenStateMigration(n: Int) {
        val settings = lan(fastSettings())
        val deck = 0x5eC12e7L
        val rts = List(n) { TurnNetRuntime.start(settings) }
        val games = List(n) { CardGame() }
        val host = rts[0].createSession(
            CreateOptions(n.toUInt(), HiddenCards.state(0, deck), JoinPolicy.OPEN, APP, ByteArray(0)), games[0], HiddenCards(),
        )
        val invite = host.invite()
        val sessions = mutableListOf(host)
        for (i in 1 until n) {
            val s = rts[i].joinInvite(clientOptions(), invite, games[i], HiddenCards())
            s.expect("SessionJoined") {
                when (it) {
                    is SessionEvent.SessionJoined -> Unit
                    is SessionEvent.JoinRejected -> error("rejected ${it.reason}")
                    else -> null
                }
            }
            sessions += s
        }
        for (s in sessions) s.awaitSnapshot { meshComplete(it, n) }
        sessions[n - 1].submitAction(byteArrayOf(4))
        sessions[n - 1].expect("ActionCommitted") { it as? SessionEvent.ActionCommitted }
        for (s in sessions) s.awaitSnapshot { it.headState?.let { r -> HiddenCards.counter(r.publicState) } == 4L }
        // Members only see the public counter; the heirs (join order 1 and 2) hold the deck.
        for ((i, s) in sessions.withIndex()) {
            val rep = s.snapshot().headState!!
            assertEquals(8, rep.publicState.size, "public part only")
            assertNull(rep.privateState)
            if (i in 1..2) assertEquals(deck, HiddenCards.deck(rep.recoveryMaterial!!), "heir $i holds the deck")
            else if (i > 2) assertNull(rep.recoveryMaterial, "member $i must not see the deck")
        }
        // The host dies. An heir takes over, rebuilds the whole state (deck included) and play goes on.
        val oldId = host.snapshot().myPeerId!!
        host.abort(); host.close(); rts[0].shutdown()
        val survivors = sessions.drop(1)
        if (n == 2) {
            // Nobody left to elect with: the one heir is Interrupted (HM-011).
            survivors[0].awaitSnapshot { it.state == SessionState.INTERRUPTED }
        } else {
            for (s in survivors) s.expect("HostChanged") { e -> (e as? SessionEvent.HostChanged)?.takeIf { it.host != oldId } }
            val newHost = survivors[0].snapshot().host!!
            val idx = survivors.indexOfFirst { it.snapshot().myPeerId == newHost }
            assertTrue(idx in 0..1, "the new host is an heir (join order 1 or 2), got member ${idx + 1}")
            survivors[idx].removePeer(oldId)
            val last = survivors.last()
            last.submitAction(byteArrayOf(3))
            last.expect("ActionCommitted") { it as? SessionEvent.ActionCommitted }
            for (s in survivors) s.awaitSnapshot { it.headState?.let { r -> HiddenCards.counter(r.publicState) } == 7L }
            assertEquals(deck, games[idx + 1].lastDeck, "the new host rebuilt the hidden deck")
        }
        survivors.forEach { it.close() }
        rts.drop(1).forEach { it.shutdown(); it.close() }
    }

    @Test fun hiddenStateMigration2() = runBlocking { hiddenStateMigration(2) }
    @Test fun hiddenStateMigration4() = runBlocking { hiddenStateMigration(4) }
    @Test fun hiddenStateMigration8() = runBlocking { hiddenStateMigration(8) }

    /** The deck goes to the first two members after the host who can host at all. */
    class CapableHeirs : ReplicationPolicy(43u, RepresentationKind.PUBLIC_PRIVATE) {
        private fun heir(peer: String, ctx: CommitContext): Boolean {
            val i = ctx.hostCapablePeers.indexOf(peer)
            return i in 1..2 || (i == 0 && ctx.hostCapablePeers.size == 1)
        }
        override fun buildRepresentation(peer: String, auth: ByteArray, ctx: CommitContext) =
            PeerRepresentation(auth.copyOf(8), null, if (heir(peer, ctx)) auth.copyOf() else null)
        override fun migrationCapable(peer: String, ctx: CommitContext) = heir(peer, ctx)
        override fun reconstruct(rep: StateRepresentation, ctx: CommitContext): ByteArray? = rep.recoveryMaterial
    }

    /** PRIV-010: the second player can never host, as in a browser; the policy sees that and picks the next two. */
    private suspend fun hiddenStateSkipsJoinOnly(n: Int) {
        val deck = 0x5eC12e7L
        val rts = List(n) { i -> TurnNetRuntime.start(lan(fastSettings().copy(hostCapable = i != 1))) }
        val games = List(n) { CardGame() }
        val host = rts[0].createSession(
            CreateOptions(n.toUInt(), HiddenCards.state(0, deck), JoinPolicy.OPEN, APP, ByteArray(0)), games[0], CapableHeirs(),
        )
        val invite = host.invite()
        val sessions = mutableListOf(host)
        for (i in 1 until n) {
            val s = rts[i].joinInvite(clientOptions(), invite, games[i], CapableHeirs())
            s.expect("SessionJoined") { it as? SessionEvent.SessionJoined }
            sessions += s
        }
        for (s in sessions) s.awaitSnapshot { meshComplete(it, n) }
        sessions[1].submitAction(byteArrayOf(4))
        for (s in sessions) s.awaitSnapshot { it.headState?.let { r -> HiddenCards.counter(r.publicState) } == 4L }
        for ((i, s) in sessions.withIndex().drop(1)) {
            val material = s.snapshot().headState!!.recoveryMaterial
            if (i in 2..3) assertEquals(deck, HiddenCards.deck(material!!), "heir $i holds the deck")
            else assertNull(material, "member $i must not see the deck")
        }
        val oldId = host.snapshot().myPeerId!!
        host.abort(); host.close(); rts[0].shutdown()
        val survivors = sessions.drop(1)
        for (s in survivors) s.expect("HostChanged") { e -> (e as? SessionEvent.HostChanged)?.takeIf { it.host != oldId } }
        val idx = survivors.indexOfFirst { it.snapshot().myPeerId == survivors[0].snapshot().host }
        assertTrue(idx in 1..2, "the new host is an heir, got member ${idx + 1}")
        survivors[0].submitAction(byteArrayOf(3))
        for (s in survivors) s.awaitSnapshot { it.headState?.let { r -> HiddenCards.counter(r.publicState) } == 7L }
        assertEquals(deck, games[idx + 1].lastDeck, "the new host rebuilt the hidden deck")
        survivors.forEach { it.close() }
        rts.drop(1).forEach { it.shutdown(); it.close() }
    }

    @Test fun hiddenStateSkipsJoinOnly4() = runBlocking { hiddenStateSkipsJoinOnly(4) }
    @Test fun hiddenStateSkipsJoinOnly8() = runBlocking { hiddenStateSkipsJoinOnly(8) }

    /** A joiner with another policy is refused; a policy that throws fails the commit, not the process. */
    @Test
    fun policyMismatchAndPolicyFailure() = runBlocking {
        val settings = lan(fastSettings())
        val rt = TurnNetRuntime.start(settings)
        val host = rt.createSession(
            CreateOptions(3u, HiddenCards.state(0, 1), JoinPolicy.OPEN, APP, ByteArray(0)), CardGame(), HiddenCards(failOn = 5),
        )
        val invite = host.invite()
        val other = TurnNetRuntime.start(settings)
        val trusted = other.joinInvite(clientOptions(), invite, CardGame())
        assertEquals(
            JoinRejectReason.POLICY_MISMATCH,
            trusted.expect("JoinRejected") { (it as? SessionEvent.JoinRejected)?.reason },
        )
        trusted.close(); other.shutdown()
        val mrt = TurnNetRuntime.start(settings)
        val m = mrt.joinInvite(clientOptions(), invite, CardGame(), HiddenCards(failOn = 5))
        m.expect("SessionJoined") { it as? SessionEvent.SessionJoined }
        m.submitAction(byteArrayOf(5)) // the policy throws for counter 5
        assertEquals(ActionRejectReason.GameRules(0u), m.expect("rejected") { (it as? SessionEvent.ActionRejected)?.reason })
        val d = withTimeout(WAIT_MS) { host.diagnostics.first { it is Diagnostic.CallbackFailed } } as Diagnostic.CallbackFailed
        assertEquals(CallbackName.BUILD_REPRESENTATION, d.callback)
        assertTrue(d.message.contains("policy broke"))
        // The head did not move; the next action commits.
        assertEquals(0L, HiddenCards.counter(host.snapshot().headState!!.publicState))
        m.submitAction(byteArrayOf(2))
        m.expect("committed") { it as? SessionEvent.ActionCommitted }
        host.awaitSnapshot { it.headState?.let { r -> HiddenCards.counter(r.publicState) } == 2L }
        listOf(host, m).forEach { it.close() }
        listOf(rt, mrt).forEach { it.shutdown(); it.close() }
    }
}
