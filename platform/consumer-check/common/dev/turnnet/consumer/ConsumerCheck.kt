package dev.turnnet.consumer

import dev.turnnet.GameAdapter
import dev.turnnet.Next
import dev.turnnet.Session
import dev.turnnet.TurnNet
import dev.turnnet.TurnNetRuntime
import dev.turnnet.ffi.ActionResult
import dev.turnnet.ffi.ClientOptions
import dev.turnnet.ffi.CreateOptions
import dev.turnnet.ffi.JoinPolicy
import dev.turnnet.ffi.SessionEvent
import dev.turnnet.ffi.Snapshot
import dev.turnnet.ffi.StateRepresentation
import java.nio.ByteBuffer

/** A counter: the state is a big-endian u64, each action adds its first byte; 0 is refused. */
class Counter : GameAdapter {
    override fun validateAndApply(actor: String, action: ByteArray, state: ByteArray): ActionResult {
        if (action.isEmpty() || action[0].toInt() == 0) return ActionResult.Rejected(7u)
        return ActionResult.Accepted(encode(decode(state) + action[0]))
    }

    override fun onStateCommitted(visible: StateRepresentation, stateVersion: ULong, commitIndex: ULong) {}

    companion object {
        fun encode(v: Long): ByteArray = ByteBuffer.allocate(8).putLong(v).array()
        fun decode(s: ByteArray): Long = if (s.size < 8) 0 else ByteBuffer.wrap(s, 0, 8).long
    }
}

/**
 * Plays one short Local LAN game between two runtimes in this process, over
 * loopback: host, invite, join, an accepted and a rejected action, a
 * recovery blob. Everything crosses the FFI, including the Kotlin game
 * adapter called from Rust, so a stripped or missing class fails it.
 */
object ConsumerCheck {
    private val app = "turnnet.consumer.check".toByteArray()
    private const val WAIT_MS = 30_000L

    suspend fun run(log: (String) -> Unit) {
        log("TurnNet ${TurnNet.version()}")
        val settings = TurnNet.localLan(bind = "127.0.0.1:0")
        val hostRt = TurnNetRuntime.start(settings)
        val joinRt = TurnNetRuntime.start(settings)
        try {
            val host = hostRt.createSession(
                CreateOptions(2u, Counter.encode(0), JoinPolicy.OPEN, app, "host".toByteArray()),
                Counter(),
            )
            host.createInvite()
            val invite = host.expect("InviteCreated") { (it as? SessionEvent.InviteCreated)?.invite }
            val member = joinRt.joinInvite(ClientOptions(app, "member".toByteArray()), invite, Counter())
            member.expect("SessionJoined") {
                when (it) {
                    is SessionEvent.SessionJoined -> Unit
                    is SessionEvent.JoinRejected -> error("join rejected: ${it.reason}")
                    else -> null
                }
            }
            log("joined")
            member.submitAction(byteArrayOf(0))
            member.expect("ActionRejected") { it as? SessionEvent.ActionRejected }
            member.submitAction(byteArrayOf(5))
            for (s in listOf(host, member)) s.awaitSnapshot(WAIT_MS) { counter(it) == 5L }
            log("both see counter 5")
            check(member.exportRecoveryBlob() != null) { "no recovery blob" }
            member.close()
            host.close()
        } finally {
            joinRt.shutdown()
            hostRt.shutdown()
        }
    }

    private fun counter(s: Snapshot): Long = s.headState?.let { Counter.decode(it.publicState) } ?: -1

    private suspend fun <T> Session.expect(what: String, f: (SessionEvent) -> T?): T {
        val deadline = System.currentTimeMillis() + WAIT_MS
        while (true) {
            when (val n = nextEvent(maxOf(1, deadline - System.currentTimeMillis()))) {
                is Next.Item -> f(n.value)?.let { return it }
                Next.TimedOut -> error("timed out waiting for $what (state ${snapshot().state})")
                Next.Stopped -> error("session stopped while waiting for $what")
            }
        }
    }
}
