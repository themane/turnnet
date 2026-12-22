package dev.turnnet

import dev.turnnet.ffi.*

import java.nio.ByteBuffer
import kotlinx.coroutines.withTimeout

const val WAIT_MS = 30_000L
val APP = "turnnet.kotlin.test".toByteArray()

/** A counter: the state is a big-endian u64, each action adds its first byte. Action 0 is refused with code 7. */
class CounterGame(private val pad: Int = 0) : GameAdapter {
    @Volatile var committed: Long = -1
    @Volatile var commits = 0

    override fun validateAndApply(actor: String, action: ByteArray, state: ByteArray): ActionResult {
        if (action.isEmpty() || action[0].toInt() == 0) return ActionResult.Rejected(7u)
        return ActionResult.Accepted(encode(decode(state) + action[0], pad))
    }

    override fun onStateCommitted(visible: StateRepresentation, stateVersion: ULong, commitIndex: ULong) {
        committed = decode(visible.publicState)
        commits++
    }

    companion object {
        fun encode(v: Long, pad: Int = 0): ByteArray =
            ByteBuffer.allocate(8 + pad).putLong(v).array()

        fun decode(state: ByteArray): Long =
            if (state.size < 8) 0 else ByteBuffer.wrap(state, 0, 8).long
    }
}

fun counterOf(s: Snapshot): Long = s.headState?.let { CounterGame.decode(it.publicState) } ?: -1

fun fastSettings(profile: PlayProfile = PlayProfile.LOCAL_LAN): SessionSettings =
    TurnNet.defaultSessionSettings(profile).copy(
        heartbeatIntervalMs = 300u,
        redialIntervalMs = 300u,
        peerSuspectAfterMs = 1_000u,
        hostElectionAfterMs = 1_500u,
        electionRoundTimeoutMs = 1_000u,
        joinTimeoutMs = 2_000u,
        maxJoinRetries = 1u,
        probeTimeoutMs = 1_000u,
        actionResponseTimeoutMs = 2_000u,
    )

fun lan(session: SessionSettings? = null) = TurnNet.localLan(bind = "127.0.0.1:0", session = session)

fun createOptions(maxPlayers: Int, state: ByteArray = CounterGame.encode(0)) =
    CreateOptions(maxPlayers.toUInt(), state, JoinPolicy.OPEN, APP, ByteArray(0))

fun clientOptions(meta: ByteArray = ByteArray(0)) = ClientOptions(APP, meta)

class Peer(val rt: TurnNetRuntime, val s: Session, val game: CounterGame)

/** Waits for the first event [f] accepts, skipping others. */
suspend fun <T> Session.expect(what: String, timeoutMs: Long = WAIT_MS, f: (SessionEvent) -> T?): T {
    val deadline = System.currentTimeMillis() + timeoutMs
    val skipped = ArrayDeque<SessionEvent>()
    fun seen() = skipped.filter { it !is SessionEvent.StateCommitted }.joinToString()
    while (true) {
        when (val n = nextEvent(maxOf(1, deadline - System.currentTimeMillis()))) {
            is Next.Item -> {
                f(n.value)?.let { return it }
                skipped.addLast(n.value)
                if (skipped.size > 40) skipped.removeFirst()
            }
            Next.TimedOut -> error("timed out waiting for $what (state ${snapshot().state}; skipped: ${seen()})")
            Next.Stopped -> error("session stopped while waiting for $what (skipped: ${seen()})")
        }
    }
}

suspend fun Session.invite(settings: InviteSettings = InviteSettings(null, null)): ByteArray {
    createInvite(settings)
    return expect("InviteCreated") { (it as? SessionEvent.InviteCreated)?.invite }
}

suspend fun host(settings: RuntimeSettings, maxPlayers: Int, game: CounterGame = CounterGame()): Pair<Peer, ByteArray> {
    val rt = TurnNetRuntime.start(settings)
    val s = rt.createSession(createOptions(maxPlayers), game)
    check(s.state == SessionState.HOSTING) { "host state ${s.state}" }
    return Peer(rt, s, game) to s.invite()
}

suspend fun join(settings: RuntimeSettings, invite: ByteArray, game: CounterGame = CounterGame()): Peer {
    val rt = TurnNetRuntime.start(settings)
    val s = rt.joinInvite(clientOptions(), invite, game)
    s.expect("SessionJoined") {
        when (it) {
            is SessionEvent.SessionJoined -> Unit
            is SessionEvent.JoinRejected -> error("join rejected: ${it.reason}")
            else -> null
        }
    }
    return Peer(rt, s, game)
}

fun meshComplete(s: Snapshot, n: Int): Boolean =
    s.info?.activePlayers == n.toUInt() &&
        s.peers.filter { it.status == MemberStatus.ACTIVE && it.peerId != s.myPeerId }
            .all { it.connectivity == PeerConnectivity.CONNECTED }

suspend fun session(settings: RuntimeSettings, n: Int): List<Peer> {
    val (h, invite) = host(settings, n)
    val peers = mutableListOf(h)
    repeat(n - 1) { peers += join(settings, invite) }
    for (p in peers) p.s.awaitSnapshot { meshComplete(it, n) }
    return peers
}

/** [p] acts with [add]; waits until the action commits and every one of [peers] holds [expected]. */
suspend fun act(p: Peer, add: Byte, peers: List<Peer>, expected: Long, timeoutMs: Long = WAIT_MS) {
    p.s.submitAction(byteArrayOf(add))
    p.s.expect("ActionCommitted", timeoutMs) {
        when (it) {
            is SessionEvent.ActionCommitted -> Unit
            is SessionEvent.ActionRejected -> error("action rejected: ${it.reason}")
            else -> null
        }
    }
    for (q in peers) q.s.awaitSnapshot(timeoutMs) { counterOf(it) == expected }
}

suspend fun shutdown(peers: List<Peer>) {
    for (p in peers) {
        p.s.close()
        p.rt.shutdown()
        p.rt.close()
    }
}
