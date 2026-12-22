package dev.turnnet.android

import androidx.test.ext.junit.runners.AndroidJUnit4
import dev.turnnet.GameAdapter
import dev.turnnet.Next
import dev.turnnet.TurnNet
import dev.turnnet.TurnNetRuntime
import dev.turnnet.Session
import dev.turnnet.ffi.ActionResult
import dev.turnnet.ffi.ClientOptions
import dev.turnnet.ffi.CreateOptions
import dev.turnnet.ffi.JoinPolicy
import dev.turnnet.ffi.MemberStatus
import dev.turnnet.ffi.PeerConnectivity
import dev.turnnet.ffi.SessionEvent
import dev.turnnet.ffi.Snapshot
import dev.turnnet.ffi.StateRepresentation
import java.nio.ByteBuffer
import kotlin.test.assertEquals
import kotlinx.coroutines.runBlocking
import org.junit.Test
import org.junit.runner.RunWith

/**
 * M20 exit check on the emulator: several runtimes in one app process host,
 * join over loopback and play, at 2, 4 and 8 (the same as the JVM PlayTest).
 */
@RunWith(AndroidJUnit4::class)
class EmulatorPlayTest {
    private val app = "turnnet.android.test".toByteArray()

    private class Counter : GameAdapter {
        override fun validateAndApply(actor: String, action: ByteArray, state: ByteArray): ActionResult =
            ActionResult.Accepted(enc(dec(state) + action[0]))
    }

    private suspend fun <T> Session.expect(f: (SessionEvent) -> T?): T {
        while (true) {
            when (val n = nextEvent(30_000)) {
                is Next.Item -> f(n.value)?.let { return it }
                else -> error("no event: $n")
            }
        }
    }

    private fun mesh(s: Snapshot, n: Int) = s.info?.activePlayers == n.toUInt() &&
        s.peers.filter { it.status == MemberStatus.ACTIVE && it.peerId != s.myPeerId }
            .all { it.connectivity == PeerConnectivity.CONNECTED }

    private fun play(n: Int) = runBlocking {
        val settings = TurnNet.localLan(bind = "127.0.0.1:0")
        val rts = List(n) { TurnNetRuntime.start(settings) }
        val host = rts[0].createSession(CreateOptions(n.toUInt(), enc(0), JoinPolicy.OPEN, app, ByteArray(0)), Counter())
        host.createInvite()
        val invite = host.expect { (it as? SessionEvent.InviteCreated)?.invite }
        val sessions = listOf(host) + rts.drop(1).map { rt ->
            rt.joinInvite(ClientOptions(app, ByteArray(0)), invite, Counter()).also { s ->
                s.expect { if (it is SessionEvent.SessionJoined) Unit else null }
            }
        }
        for (s in sessions) s.awaitSnapshot { mesh(it, n) }
        var total = 0L
        for ((i, s) in sessions.withIndex()) {
            s.submitAction(byteArrayOf((i + 1).toByte()))
            total += i + 1
            for (q in sessions) q.awaitSnapshot { st -> st.headState?.let { dec(it.publicState) } == total }
        }
        assertEquals(1, sessions.map { it.snapshot().info!!.commitHash }.toSet().size)
        sessions.forEach { it.close() }
        rts.forEach { it.shutdown(); it.close() }
    }

    @Test fun nativeLibraryLoads() = assertEquals(TurnNet.version(), TurnNetAndroid.nativeVersion())
    @Test fun twoPlayers() = play(2)
    @Test fun fourPlayers() = play(4)
    @Test fun eightPlayers() = play(8)

    private companion object {
        fun enc(v: Long): ByteArray = ByteBuffer.allocate(8).putLong(v).array()
        fun dec(b: ByteArray): Long = if (b.size < 8) 0 else ByteBuffer.wrap(b).long
    }
}
