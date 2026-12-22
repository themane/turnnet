// Test tooling, not for games: the Kotlin twin of the Rust `turnnet-peer`
// test program (peer/src/main.rs). It plays the same counter game under the
// same app id, turn rules and output lines, so phones (the sample app),
// desktop JVM processes and desktop `turnnet-peer` processes can play one
// game together in the device tests (Phase 5–6 plan §4, P-10).
package dev.turnnet.testing

import dev.turnnet.GameAdapter
import dev.turnnet.Next
import dev.turnnet.Session
import dev.turnnet.TurnNetRuntime
import dev.turnnet.ffi.ActionRejectReason
import dev.turnnet.ffi.ActionResult
import dev.turnnet.ffi.ClientOptions
import dev.turnnet.ffi.CreateOptions
import dev.turnnet.ffi.Diagnostic
import dev.turnnet.ffi.JoinPolicy
import dev.turnnet.ffi.MemberStatus
import dev.turnnet.ffi.PathKind
import dev.turnnet.ffi.PeerConnectivity
import dev.turnnet.ffi.PeerView
import dev.turnnet.ffi.SessionEvent
import dev.turnnet.ffi.Snapshot
import java.nio.ByteBuffer

/** `turnnet-peer`'s app id. */
val COUNTER_APP: ByteArray = "turnnet.peer.counter".toByteArray()

/**
 * The counter game of `turnnet_sim::Rules::Counter` (and `PaddedCounter`):
 * an 8-byte big-endian value, then the last mover's 16-byte peer id. The
 * one-byte action `[n]`, `n > 0`, adds `n`; anything else is refused with code 2.
 */
class CounterRules(private val pad: Int = 0) : GameAdapter {
    override fun validateAndApply(actor: String, action: ByteArray, state: ByteArray): ActionResult {
        if (action.size != 1 || action[0].toInt() and 0xff == 0) return ActionResult.Rejected(BAD_MOVE)
        val value = value(state) + (action[0].toInt() and 0xff)
        val out = ByteBuffer.allocate(maxOf(24, pad)).putLong(value).put(hexToBytes(actor))
        if (pad > 24) {
            val fill = (java.lang.Long.remainderUnsigned(value, 251)).toByte()
            while (out.hasRemaining()) out.put(fill)
        }
        return ActionResult.Accepted(out.array())
    }

    companion object {
        /** `turnnet_sim::reason::BAD_MOVE`. */
        const val BAD_MOVE: UInt = 2u

        fun value(state: ByteArray): Long = if (state.size < 8) 0 else ByteBuffer.wrap(state, 0, 8).long

        fun hexToBytes(h: String): ByteArray = ByteArray(h.length / 2) { i -> h.substring(2 * i, 2 * i + 2).toInt(16).toByte() }
        fun bytesToHex(b: ByteArray): String = b.joinToString("") { "%02x".format(it) }
    }
}

/**
 * One counter player, as `turnnet-peer host|join|restore` (the same rules:
 * active members move in join order, one move each; when the counter reaches
 * [moves] the current host waits for every member's ack, prints `DONE` and
 * ends the session; the host removes a member out of touch for [removeAfterMs]).
 * Every milestone is reported through [say] as `turnnet-peer` prints it.
 */
class CounterPeer(
    private val rt: TurnNetRuntime,
    private val say: (String) -> Unit,
    private val moves: Long = 10,
    private val moveDelayMs: Long = 0,
    private val removeAfterMs: Long = 20_000,
    private val pad: Int = 0,
    private val timeoutMs: Long = 120_000,
    /** Called with each new recovery blob (on every commit), for a restart test. */
    private val onBlob: (ByteArray) -> Unit = {},
    /** Also say every event (`EV ...`), as `turnnet-peer` does with `TN_PEER_DEBUG=1`. */
    private val debug: Boolean = System.getenv("TN_PEER_DEBUG") == "1",
) {
    /** Hosts a game of [players]; says `INVITE <hex>` and plays. Returns the end reason. */
    suspend fun host(players: Int, name: ByteArray = ByteArray(0)): String {
        val s = rt.createSession(
            CreateOptions(players.toUInt(), "init".toByteArray(), JoinPolicy.OPEN, COUNTER_APP, name),
            CounterRules(pad),
        )
        s.use {
            s.createInvite()
            val invite = waitFor(s) { (it as? SessionEvent.InviteCreated)?.invite }
                ?: return fail(s, "no invite")
            say("INVITE " + CounterRules.bytesToHex(invite))
            return play(s, players, restored = false)
        }
    }

    /** Joins by a hex invite (as `turnnet-peer join --invite HEX`). */
    suspend fun join(inviteHex: String): String {
        val s = rt.joinInvite(ClientOptions(COUNTER_APP, ByteArray(0)), CounterRules.hexToBytes(inviteHex), CounterRules(pad))
        s.use {
            val joined = waitFor(s) {
                when (it) {
                    is SessionEvent.SessionJoined -> true
                    is SessionEvent.JoinRejected -> false
                    else -> null
                }
            }
            if (joined != true) return fail(s, "join failed")
            say("JOINED")
            return play(s, s.snapshot().info?.maxPlayers?.toInt() ?: 0, restored = false)
        }
    }

    /**
     * Joins with no invite (as `turnnet-peer discover`): the first joinable
     * session of the counter app that discovery finds (LAN mDNS, or the
     * same-room adapter's discovery).
     */
    suspend fun discover(): String {
        val s = rt.idleSession(ClientOptions(COUNTER_APP, ByteArray(0)), CounterRules(pad))
        s.use {
            s.startDiscovery(COUNTER_APP)
            val found = waitFor(s) { (it as? SessionEvent.SessionDiscovered)?.session?.takeIf { d -> d.joinable } }
                ?: return fail(s, "nothing discovered")
            say("DISCOVERED players=${found.playerCount}/${found.maxPlayers}")
            s.joinDiscovered(found.sessionId)
            val joined = waitFor(s) {
                when (it) {
                    is SessionEvent.SessionJoined -> true
                    is SessionEvent.JoinRejected -> false
                    else -> null
                }
            }
            if (joined != true) return fail(s, "join failed")
            say("JOINED")
            return play(s, s.snapshot().info?.maxPlayers?.toInt() ?: 0, restored = false)
        }
    }

    /** Restores from a recovery blob (as `turnnet-peer restore`). */
    suspend fun restore(blob: ByteArray): String {
        val s = rt.restore(blob, CounterRules(pad))
        s.use {
            say("RESTORED")
            return play(s, 0, restored = true)
        }
    }

    /** `NO_ELIGIBLE_HOST` → `NoEligibleHost`, as Rust's `Debug` prints it. */
    private fun pascal(name: String) =
        name.lowercase().split('_').joinToString("") { w -> w.replaceFirstChar { it.uppercase() } }

    private fun fail(s: Session, why: String): String {
        say("FAIL $why")
        s.close()
        return "FAIL $why"
    }

    private suspend fun <T> waitFor(s: Session, f: (SessionEvent) -> T?): T? {
        val deadline = System.currentTimeMillis() + timeoutMs
        while (true) {
            val left = deadline - System.currentTimeMillis()
            if (left <= 0) return null
            when (val n = s.nextEvent(left)) {
                is Next.Item -> f(n.value)?.let { return it }
                else -> return null
            }
        }
    }

    private fun active(s: Snapshot): List<PeerView> =
        s.peers.filter { it.status == MemberStatus.ACTIVE }.sortedBy { it.joinOrder }

    private fun others(s: Snapshot) = active(s).filter { it.peerId != s.myPeerId }

    private fun counter(s: Snapshot) = s.headState?.let { CounterRules.value(it.publicState) } ?: 0

    private fun myTurn(s: Snapshot): Boolean {
        val a = active(s)
        if (a.isEmpty()) return false
        return a[java.lang.Long.remainderUnsigned(counter(s), a.size.toLong()).toInt()].peerId == s.myPeerId
    }

    private fun isHost(s: Snapshot) = s.host != null && s.host == s.myPeerId

    private fun meshReady(s: Snapshot, n: Int) =
        s.info?.activePlayers == n.toUInt() && others(s).all { it.connectivity == PeerConnectivity.CONNECTED }

    /** Leave the game gracefully at the next step (a host hands authority on first). */
    @Volatile var leaveRequested = false

    private fun report(s: Snapshot) {
        val i = s.info
        say("DONE counter=${counter(s)} commit=${i?.commitIndex ?: 0} state_version=${i?.stateVersion ?: 0} hash=${i?.commitHash ?: ""}")
    }

    private suspend fun play(s: Session, players: Int, restored: Boolean): String {
        var ready = restored
        var pending = false
        var endSent = false
        val unreachableSince = HashMap<String, Long>()
        var lastHead: Pair<ULong, ULong>? = null
        var turnSince: Pair<Long, Long>? = null
        var linksSaid: Pair<Int, Int>? = null
        val deadline = System.currentTimeMillis() + timeoutMs
        var leaveSent = false
        while (true) {
            if (System.currentTimeMillis() > deadline) return fail(s, "timeout")
            if (leaveRequested && !leaveSent) {
                leaveSent = true
                say("LEAVING")
                s.leave()
            }
            val snap = s.snapshot()
            val direct = snap.paths.count { it.path == PathKind.DIRECT }
            val relayed = snap.paths.count { it.path == PathKind.RELAYED }
            if (linksSaid != direct to relayed) {
                linksSaid = direct to relayed
                say("LINKS direct=$direct relayed=$relayed")
            }
            if (!ready && meshReady(snap, players)) {
                ready = true
                say("READY players=$players")
            }
            val head = snap.info?.let { it.commitIndex to it.term }
            if (head != lastHead) {
                s.exportRecoveryBlob()?.let(onBlob)
                lastHead = head
            }
            val finished = counter(snap) >= moves
            val myTurnNow = ready && !finished && !pending && myTurn(snap)
            val now = System.currentTimeMillis()
            if (myTurnNow && turnSince == null) turnSince = counter(snap) to now
            if (!myTurnNow) turnSince = null
            val thought = turnSince?.let { (c, t) -> c == counter(snap) && now - t >= moveDelayMs } == true
            if (myTurnNow && thought) {
                turnSince = null
                say("MOVE at counter=${counter(snap)} state_version=${snap.info?.stateVersion ?: 0} players=${active(snap).size}")
                s.submitAction(byteArrayOf(1))
                pending = true
            }
            if (isHost(snap)) {
                for (p in others(snap)) {
                    if (p.connectivity != PeerConnectivity.CONNECTED) {
                        val since = unreachableSince.getOrPut(p.peerId) { now }
                        if (now - since >= removeAfterMs) {
                            s.removePeer(p.peerId)
                            unreachableSince.remove(p.peerId)
                            say("REMOVED_PEER")
                        }
                    } else {
                        unreachableSince.remove(p.peerId)
                    }
                }
                if (finished && !endSent) {
                    val idx = snap.info?.commitIndex
                    val allAcked = others(snap).all {
                        it.connectivity == PeerConnectivity.CONNECTED && it.ackedThrough != null && it.ackedThrough == idx
                    }
                    if (allAcked) {
                        report(snap)
                        s.end()
                        endSent = true
                    }
                }
            }
            while (true) {
                val d = (s.nextDiagnostic(0) as? Next.Item)?.value ?: break
                when (d) {
                    is Diagnostic.Core -> if (d.name == "LocalRouteChanged") say("ROUTE_CHANGED")
                    is Diagnostic.PathChanged -> say("PATH_CHANGED from=${d.from} to=${d.to}")
                    is Diagnostic.MdnsUnavailable -> say("MDNS_UNAVAILABLE advertising=${d.advertising}")
                    else -> {}
                }
            }
            val e = when (val n = s.nextEvent(50)) {
                is Next.Item -> n.value
                Next.TimedOut -> continue
                Next.Stopped -> return fail(s, "session stopped without SessionEnded (state ${s.snapshot().state})")
            }
            if (debug) say("EV $e")
            when (e) {
                is SessionEvent.ActionCommitted -> pending = false
                is SessionEvent.ActionRejected -> when (e.reason) {
                    ActionRejectReason.StaleContext, ActionRejectReason.NotAuthority, ActionRejectReason.SessionPaused -> pending = false
                    else -> return fail(s, "move rejected: ${e.reason}")
                }
                is SessionEvent.HostChanged -> say("HOST_CHANGED term=${e.term}")
                is SessionEvent.ConnectionRestored -> say("RECONNECTED")
                is SessionEvent.PeerRouteChanged -> say("PEER_ROUTE_CHANGED generation=${e.routeGeneration}")
                is SessionEvent.AuthorityConflict -> return fail(s, "authority conflict: ${e.kind}")
                is SessionEvent.SessionEnded -> {
                    if (!isHost(s.snapshot())) report(s.snapshot())
                    val reason = pascal(e.reason.name)
                    say("ENDED $reason")
                    return reason
                }
                else -> {}
            }
        }
    }
}
