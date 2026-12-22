package dev.turnnet

import dev.turnnet.ffi.*
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlinx.coroutines.async
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout

/** M21: every facade call and its failure paths, on Local LAN in one JVM. */
class SessionApiTest {
    private suspend fun Session.rejected(): JoinRejectReason =
        expect("JoinRejected") {
            when (it) {
                is SessionEvent.JoinRejected -> it.reason
                is SessionEvent.SessionJoined -> error("joined, expected a refusal")
                else -> null
            }
        }

    private suspend fun tryJoin(invite: ByteArray, opts: ClientOptions = clientOptions()): Pair<TurnNetRuntime, Session> {
        val rt = TurnNetRuntime.start(lan(fastSettings()))
        return rt to rt.joinInvite(opts, invite, CounterGame())
    }

    @Test
    fun invitesAndJoinRefusals() = runBlocking {
        val rt = TurnNetRuntime.start(lan(fastSettings()))
        val host = rt.createSession(
            CreateOptions(3u, CounterGame.encode(0), JoinPolicy.REQUIRE_CAPABILITY, APP, "host".toByteArray()),
            CounterGame(),
        )
        // An invite that admits one player.
        val one = host.invite(InviteSettings(null, 1u))
        val info = TurnNet.decodeInvite(one)
        assertEquals(PlayProfile.LOCAL_LAN, info.playProfile)
        assertTrue(info.hostDisplayMetadata.contentEquals("host".toByteArray()))
        assertEquals(host.snapshot().info!!.sessionId, info.sessionId)
        // Another app is refused.
        val (r0, s0) = tryJoin(one, ClientOptions("other.app".toByteArray(), ByteArray(0)))
        assertEquals(JoinRejectReason.APP_MISMATCH, s0.rejected())
        s0.close(); r0.shutdown()
        // A revoked invite is refused.
        val revoked = host.invite()
        host.revokeInvite(TurnNet.decodeInvite(revoked).inviteId)
        val (r1, s1) = tryJoin(revoked)
        assertEquals(JoinRejectReason.CAPABILITY_INVALID, s1.rejected())
        s1.close(); r1.shutdown()
        // Not joinable, then joinable again.
        host.setJoinable(false)
        host.awaitSnapshot { it.info?.joinable == false }
        val (r2, s2) = tryJoin(one)
        assertEquals(JoinRejectReason.NOT_JOINABLE, s2.rejected())
        s2.close(); r2.shutdown()
        host.setJoinable(true)
        host.awaitSnapshot { it.info?.joinable == true }
        // The one-use invite admits one player, then it is used up.
        val p = join(lan(fastSettings()), one)
        host.awaitSnapshot { it.info?.activePlayers == 2u }
        val (r3, s3) = tryJoin(one)
        assertEquals(JoinRejectReason.CAPABILITY_INVALID, s3.rejected())
        s3.close(); r3.shutdown()
        // A third player fills the session; a fourth is refused.
        val third = join(lan(fastSettings()), host.invite())
        host.awaitSnapshot { it.info?.activePlayers == 3u }
        val (r4, s4) = tryJoin(host.invite())
        assertEquals(JoinRejectReason.SESSION_FULL, s4.rejected())
        s4.close(); r4.shutdown()
        // Only the host may create invites: a member's command is refused, as a diagnostic.
        p.s.createInvite()
        val d = withTimeout(WAIT_MS) {
            p.s.diagnostics.first { it is Diagnostic.Core && it.name == "CommandRejected" }
        } as Diagnostic.Core
        assertTrue(d.detail.contains("NotHost"), d.detail)
        shutdown(listOf(Peer(rt, host, CounterGame()), p, third))
    }

    @Test
    fun actionsAndTheirRefusals() = runBlocking {
        val settings = fastSettings().copy(maxActionPayload = 16u)
        val peers = session(lan(settings), 2)
        val m = peers[1].s
        suspend fun reason(): ActionRejectReason = m.expect("ActionRejected") {
            when (it) {
                is SessionEvent.ActionRejected -> it.reason
                is SessionEvent.ActionCommitted -> error("committed, expected a refusal")
                else -> null
            }
        }
        m.submitAction(byteArrayOf(0))
        assertEquals(ActionRejectReason.GameRules(7u), reason())
        m.submitAction(ByteArray(17) { 1 })
        assertEquals(ActionRejectReason.PayloadTooLarge, reason())
        // Our own action id is used, and reported back.
        val id = "0123456789abcdef0123456789abcdef"
        m.submitAction(byteArrayOf(5), id)
        assertEquals(id, m.expect("ActionSubmitted") { (it as? SessionEvent.ActionSubmitted)?.actionId })
        assertEquals(id, m.expect("ActionCommitted") { (it as? SessionEvent.ActionCommitted)?.actionId })
        assertFailsWith<TurnNetException.InvalidId> { m.submitAction(byteArrayOf(1), "nope") }
        assertFailsWith<TurnNetException.InvalidId> { peers[0].s.removePeer("12") }
        for (p in peers) p.s.awaitSnapshot { counterOf(it) == 5L }
        shutdown(peers)
    }

    /** A state above `maxStatePayload` from the adapter is refused (code 0); 1 MiB passes. */
    @Test
    fun oneMebibyteStates() = runBlocking {
        val mib = 1024 * 1024
        val (h, invite) = host(lan(fastSettings()), 2, CounterGame(pad = mib - 8))
        val m = join(lan(fastSettings()), invite, CounterGame(pad = mib - 8))
        h.s.awaitSnapshot { meshComplete(it, 2) }
        m.s.submitAction(byteArrayOf(3))
        m.s.expect("ActionCommitted") { it as? SessionEvent.ActionCommitted }
        for (p in listOf(h, m)) {
            val s = p.s.awaitSnapshot { counterOf(it) == 3L }
            assertEquals(mib, s.headState!!.publicState.size)
        }
        shutdown(listOf(h, m))
        // One byte over the limit.
        val (h2, inv2) = host(lan(fastSettings()), 2, CounterGame(pad = mib - 7))
        val m2 = join(lan(fastSettings()), inv2)
        m2.s.submitAction(byteArrayOf(3))
        assertEquals(
            ActionRejectReason.GameRules(0u),
            m2.s.expect("ActionRejected") { (it as? SessionEvent.ActionRejected)?.reason },
        )
        val d = withTimeout(WAIT_MS) { h2.s.diagnostics.first { it is Diagnostic.Core && it.name == "GameStateTooLarge" } }
        assertNotNull(d)
        shutdown(listOf(h2, m2))
    }

    /** The 16 MiB hard cap (SCOPE-010): a 16 MiB state reaches every member over Kotlin. */
    @Test
    fun sixteenMebibyteStates() = runBlocking {
        val cap = 16 * 1024 * 1024
        val settings = fastSettings().copy(
            maxStatePayload = cap.toULong(),
            maxFrameBytes = (cap + 64 * 1024).toULong(),
            actionResponseTimeoutMs = 30_000u,
        )
        val (h, invite) = host(lan(settings), 3, CounterGame(pad = cap - 8))
        val peers = listOf(h, join(lan(settings), invite, CounterGame(pad = cap - 8)),
            join(lan(settings), invite, CounterGame(pad = cap - 8)))
        for (p in peers) p.s.awaitSnapshot(60_000) { meshComplete(it, 3) }
        peers[2].s.submitAction(byteArrayOf(9))
        peers[2].s.expect("ActionCommitted", 60_000) { it as? SessionEvent.ActionCommitted }
        for (p in peers) {
            val s = p.s.awaitSnapshot(60_000) { counterOf(it) == 9L }
            assertEquals(cap, s.headState!!.publicState.size)
        }
        // Options above the cap are refused before anything starts.
        val rt = TurnNetRuntime.start(lan(settings))
        assertFailsWith<TurnNetException.InvalidOptions> {
            rt.createSession(createOptions(2, ByteArray(cap + 1)), CounterGame())
        }
        rt.shutdown()
        shutdown(peers)
    }

    @Test
    fun leaveRemoveAndEnd() = runBlocking {
        val peers = session(lan(fastSettings()), 4)
        val host = peers[0].s
        val leaver = peers[3]
        val leaverId = leaver.s.snapshot().myPeerId!!
        leaver.s.leave()
        assertEquals(SessionEndReason.LEFT, leaver.s.expect("SessionEnded") { (it as? SessionEvent.SessionEnded)?.reason })
        assertEquals(
            LeaveReason.VOLUNTARY,
            host.expect("PeerLeft") { e -> (e as? SessionEvent.PeerLeft)?.takeIf { it.peerId == leaverId }?.reason },
        )
        val removed = peers[2]
        val removedId = removed.s.snapshot().myPeerId!!
        host.removePeer(removedId)
        assertEquals(SessionEndReason.REMOVED, removed.s.expect("SessionEnded") { (it as? SessionEvent.SessionEnded)?.reason })
        // Only the host may remove or end.
        peers[1].s.end()
        withTimeout(WAIT_MS) { peers[1].s.diagnostics.first { it is Diagnostic.Core && it.name == "CommandRejected" } }
        host.end()
        for (p in listOf(peers[0], peers[1])) {
            assertEquals(SessionEndReason.ENDED, p.s.expect("SessionEnded") { (it as? SessionEvent.SessionEnded)?.reason })
            p.s.awaitStopped()
            assertTrue(p.s.isStopped)
            assertFailsWith<TurnNetException.SessionClosed> { p.s.submitAction(byteArrayOf(1)) }
            assertNull(p.s.nextEvent(), "events end after the session stops")
        }
        shutdown(peers)
    }

    @Test
    fun runtimeRefusals() = runBlocking {
        assertFailsWith<TurnNetException.BadBindAddress> { TurnNetRuntime.start(TurnNet.localLan(bind = "nowhere")) }
        assertFailsWith<TurnNetException.BadRelayConfig> {
            TurnNetRuntime.start(TurnNet.internet(Relays.Custom(listOf("ftp://relay.example")), bind = "127.0.0.1:0"))
        }
        assertFailsWith<TurnNetException.BadRelayConfig> {
            TurnNetRuntime.start(TurnNet.internet(Relays.Custom(List(9) { "https://r$it.example" }), bind = "127.0.0.1:0"))
        }
        assertFailsWith<TurnNetException.InvalidInvite> { TurnNet.decodeInvite(byteArrayOf(1, 2, 3)) }
        val rt = TurnNetRuntime.start(lan())
        assertEquals(PlayProfile.LOCAL_LAN, rt.playProfile)
        assertTrue(rt.endpointId.isNotEmpty())
        assertFailsWith<TurnNetException.InvalidInvite> { rt.joinInvite(clientOptions(), ByteArray(0), CounterGame()) }
        for (bad in listOf(0, 1, 9)) {
            assertFailsWith<TurnNetException.InvalidOptions> { rt.createSession(createOptions(bad), CounterGame()) }
        }
        assertFailsWith<TurnNetException.InvalidOptions> {
            rt.createSession(CreateOptions(2u, ByteArray(0), JoinPolicy.OPEN, ByteArray(0), ByteArray(0)), CounterGame())
        }
        assertFailsWith<TurnNetException.InvalidOptions> {
            rt.idleSession(ClientOptions(APP, ByteArray(257)), CounterGame())
        }
        val s = rt.createSession(createOptions(2), CounterGame())
        assertTrue(rt.hasSession())
        assertFailsWith<TurnNetException.Busy> { rt.idleSession(clientOptions(), CounterGame()) }
        val invite = s.invite()
        // A LAN invite in an Internet runtime: refused, nothing dialed.
        val net = TurnNetRuntime.start(TurnNet.internet(Relays.Custom(listOf("http://127.0.0.1:9")), bind = "127.0.0.1:0"))
        assertEquals(PlayProfile.INTERNET, net.playProfile)
        assertFailsWith<TurnNetException.ProfileMismatch> { net.joinInvite(clientOptions(), invite, CounterGame()) }
        assertFalse(net.hasSession())
        assertFailsWith<TurnNetException.RestoreFailed> { net.restore(byteArrayOf(9), CounterGame()) }
        assertFalse(net.hasSession(), "a failed restore frees the runtime")
        net.shutdown()
        assertFailsWith<TurnNetException.Busy> { rt.restore(byteArrayOf(9), CounterGame()) }
        s.abort()
        assertTrue(s.isStopped)
        rt.shutdown()
        rt.shutdown()
        assertFailsWith<TurnNetException.ShutDown> { rt.createSession(createOptions(2), CounterGame()) }
        s.close(); rt.close(); net.close()
    }

    @Test
    fun idleDiscoveryCommands() = runBlocking {
        val rt = TurnNetRuntime.start(lan())
        val s = rt.idleSession(clientOptions(), CounterGame())
        assertEquals(SessionState.IDLE, s.state)
        s.startDiscovery(APP)
        s.awaitSnapshot { it.state == SessionState.DISCOVERING }
        assertFailsWith<TurnNetException.UnknownSession> { s.joinDiscovered("ab".repeat(16)) }
        s.stopDiscovery()
        s.awaitSnapshot { it.state == SessionState.IDLE }
        assertNull(s.exportRecoveryBlob(), "no blob before joining")
        s.close(); rt.shutdown(); rt.close()
    }

    /** Slow and failing callbacks: contained, reported, the session goes on. */
    @Test
    fun callbacksThatThrowOrAreSlow() = runBlocking {
        class Moody : GameAdapter {
            override fun validateAndApply(actor: String, action: ByteArray, state: ByteArray): ActionResult =
                when (action[0].toInt()) {
                    1 -> throw IllegalStateException("bad move")
                    2 -> { Thread.sleep(300); ActionResult.Accepted(CounterGame.encode(CounterGame.decode(state) + 2)) }
                    else -> ActionResult.Accepted(CounterGame.encode(CounterGame.decode(state) + action[0]))
                }
            override fun onStateCommitted(visible: StateRepresentation, stateVersion: ULong, commitIndex: ULong) {
                if (CounterGame.decode(visible.publicState) == 2L) throw RuntimeException("display broke")
            }
        }
        val rt = TurnNetRuntime.start(lan(fastSettings()))
        val h = rt.createSession(createOptions(2), Moody())
        val m = join(lan(fastSettings()), h.invite())
        val diags = async { h.diagnostics.first { it is Diagnostic.CallbackFailed } }
        m.s.submitAction(byteArrayOf(1))
        assertEquals(ActionRejectReason.GameRules(0u), m.s.expect("rejected") { (it as? SessionEvent.ActionRejected)?.reason })
        val d = diags.await() as Diagnostic.CallbackFailed
        assertEquals(CallbackName.VALIDATE_AND_APPLY, d.callback)
        assertEquals("IllegalStateException: bad move", d.message)
        // Slow (300 ms) but fine; then onStateCommitted throws on the host and play goes on.
        m.s.submitAction(byteArrayOf(2))
        m.s.expect("committed") { it as? SessionEvent.ActionCommitted }
        val d2 = withTimeout(WAIT_MS) { h.diagnostics.first { it is Diagnostic.CallbackFailed } } as Diagnostic.CallbackFailed
        assertEquals(CallbackName.ON_STATE_COMMITTED, d2.callback)
        m.s.submitAction(byteArrayOf(3))
        m.s.expect("committed") { it as? SessionEvent.ActionCommitted }
        h.awaitSnapshot { counterOf(it) == 5L }
        delay(10)
        shutdown(listOf(Peer(rt, h, CounterGame()), m))
    }

    private fun assertFalse(b: Boolean, msg: String? = null) = assertTrue(!b, msg)
}
