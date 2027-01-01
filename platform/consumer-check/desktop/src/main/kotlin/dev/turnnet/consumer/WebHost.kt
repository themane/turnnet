package dev.turnnet.consumer

import dev.turnnet.GameAdapter
import dev.turnnet.Next
import dev.turnnet.Session
import dev.turnnet.TurnNet
import dev.turnnet.TurnNetRuntime
import dev.turnnet.ffi.ActionRejectReason
import dev.turnnet.ffi.ActionResult
import dev.turnnet.ffi.ClientOptions
import dev.turnnet.ffi.CreateOptions
import dev.turnnet.ffi.InviteSettings
import dev.turnnet.ffi.JoinPolicy
import dev.turnnet.ffi.MemberStatus
import dev.turnnet.ffi.PeerConnectivity
import dev.turnnet.ffi.Relays
import dev.turnnet.ffi.SessionEvent
import dev.turnnet.ffi.Snapshot
import java.util.Base64
import kotlinx.coroutines.delay

// The Integration Guide, §17, shows these two functions as they are here;
// `bindings/web/consumer-check/guide.spec.mjs` compares them.

/** The link for browser players. A browser keeps what follows the `#` to itself. */
fun webLink(page: String, invite: ByteArray): String =
    page + "#" + Base64.getUrlEncoder().withoutPadding().encodeToString(invite)

suspend fun hostForBrowsers(runtime: TurnNetRuntime, players: Int, state: ByteArray, game: GameAdapter): Session {
    val session = runtime.createSession(
        CreateOptions(
            maxPlayers = players.toUInt(),
            initialGameState = state,
            joinPolicy = JoinPolicy.REQUIRE_CAPABILITY, // nobody without the link
            appId = "example.counter.1".toByteArray(),
            displayMetadata = "Ana".toByteArray(),
        ),
        game,
    )
    // Arrives as SessionEvent.InviteCreated, once this device has reached a relay.
    session.createInvite(InviteSettings(ttlMs = 3_600_000u, maxUses = null)) // for one hour
    return session
}

/** The counter, which ends at [moves]: a page does not know that and may try one more. */
private class CountTo(private val moves: Long, private val rules: Counter = Counter()) : GameAdapter by rules {
    override fun validateAndApply(actor: String, action: ByteArray, state: ByteArray): ActionResult =
        if (Counter.decode(state) >= moves) ActionResult.Rejected(8u) else rules.validateAndApply(actor, action, state)
}

/**
 * An app player for the web package's own check
 * (`bindings/web/consumer-check`, with `TN_KOTLIN=1`): hosts, or joins as a second app
 * player, and plays the counter in turn until `moves` are made.
 */
object WebHost {
    suspend fun host(relay: String, players: Int, moves: Long, page: String) {
        val runtime = TurnNetRuntime.start(TurnNet.internet(Relays.Custom(listOf(relay))))
        play(hostForBrowsers(runtime, players, Counter.encode(0), CountTo(moves)), players, moves, page)
    }

    suspend fun join(relay: String, players: Int, moves: Long, link: String) {
        val runtime = TurnNetRuntime.start(TurnNet.internet(Relays.Custom(listOf(relay))))
        val invite = Base64.getUrlDecoder().decode(link.substringAfter('#'))
        val me = ClientOptions("example.counter.1".toByteArray(), "Bo".toByteArray())
        play(runtime.joinInvite(me, invite, CountTo(moves)), players, moves, "")
    }

    private suspend fun play(session: Session, players: Int, moves: Long, page: String) {
        println("VERSION ${TurnNet.version()}")
        var waiting = false
        var over = false
        while (true) {
            when (val n = session.nextEvent(200)) {
                Next.Stopped -> return
                Next.TimedOut -> {}
                is Next.Item -> when (val e = n.value) {
                    is SessionEvent.InviteCreated -> println("LINK ${webLink(page, e.invite)}")
                    is SessionEvent.JoinRejected -> error("join rejected: ${e.reason}")
                    is SessionEvent.ActionCommitted -> waiting = false
                    is SessionEvent.ActionRejected -> {
                        check(e.reason !is ActionRejectReason.GameRules) { "refused: ${e.reason}" }
                        waiting = false
                    }
                    is SessionEvent.HostChanged -> println("HOST ${e.host == session.snapshot().myPeerId}")
                    is SessionEvent.SessionEnded -> {
                        over = true
                        println("ENDED ${e.reason} at ${count(session.snapshot())}")
                    }
                    else -> {}
                }
            }
            if (over) continue // Only the last events are left to read.
            val s = session.snapshot()
            val active = s.peers.filter { it.status == MemberStatus.ACTIVE }.sortedBy { it.joinOrder }
            // The game's own rule: an app player who is gone is dropped at once.
            val gone = active.firstOrNull { it.connectivity == PeerConnectivity.UNREACHABLE }
            val hosting = active.any { it.isHost && it.peerId == s.myPeerId }
            if (hosting && gone != null && count(s) > 0) session.removePeer(gone.peerId)
            if (hosting && count(s) >= moves) {
                delay(1_000) // Everyone sees the last move first.
                session.end()
                over = true
                continue
            }
            val started = count(s) > 0 || active.size == players
            if (!started || waiting || count(s) >= moves) continue
            if (active[(count(s) % active.size).toInt()].peerId == s.myPeerId) {
                waiting = true
                session.submitAction(byteArrayOf(1))
            }
        }
    }

    private fun count(s: Snapshot): Long = s.headState?.let { Counter.decode(it.publicState) } ?: 0
}
