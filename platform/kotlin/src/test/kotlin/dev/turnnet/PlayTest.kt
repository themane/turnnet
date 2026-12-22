package dev.turnnet

import dev.turnnet.ffi.*

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue
import kotlinx.coroutines.runBlocking

/** M20 exit check: Kotlin on the desktop JVM creates and joins a Local LAN game at 2–8 runtimes and plays. */
class PlayTest {
    private fun play(n: Int) = runBlocking {
        val peers = session(lan(), n)
        // Every player acts once, in turn; each action adds its player number.
        var expected = 0L
        for ((i, p) in peers.withIndex()) {
            val add = (i + 1).toByte()
            p.s.submitAction(byteArrayOf(add))
            p.s.expect("ActionCommitted") {
                when (it) {
                    is SessionEvent.ActionCommitted -> Unit
                    is SessionEvent.ActionRejected -> error("rejected: ${it.reason}")
                    else -> null
                }
            }
            expected += add
            for (q in peers) q.s.awaitSnapshot { counterOf(it) == expected }
        }
        for (p in peers) {
            assertEquals(expected, p.game.committed, "onStateCommitted saw the last state")
            val s = p.s.snapshot()
            assertEquals(n.toUInt(), s.info!!.activePlayers)
            assertEquals(1, s.peers.count { it.isHost })
        }
        // Every device agrees on the head.
        val heads = peers.map { it.s.snapshot().info!!.commitHash }.toSet()
        assertEquals(1, heads.size)
        shutdown(peers)
    }

    @Test fun twoPlayers() = play(2)
    @Test fun threePlayers() = play(3)
    @Test fun fourPlayers() = play(4)
    @Test fun fivePlayers() = play(5)
    @Test fun sixPlayers() = play(6)
    @Test fun sevenPlayers() = play(7)
    @Test fun eightPlayers() = play(8)

    @Test
    fun versionAndLimits() {
        assertTrue(TurnNet.version().isNotEmpty())
        assertEquals(2u, TurnNet.MIN_PLAYERS)
        assertEquals(8u, TurnNet.MAX_PLAYERS)
    }
}
