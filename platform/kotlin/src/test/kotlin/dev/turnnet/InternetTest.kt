package dev.turnnet

import dev.turnnet.ffi.*
import java.io.File
import java.net.InetSocketAddress
import java.net.ServerSocket
import java.net.Socket
import kotlin.test.AfterTest
import kotlin.test.BeforeTest
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue
import kotlinx.coroutines.runBlocking

/**
 * M21: the Internet profile from Kotlin, through a local relay: the official
 * `iroh-relay` server of the locked Iroh version over plain HTTP, started as
 * a process (Gradle installs it; Decisions TEST-012).
 */
class InternetTest {
    private lateinit var relay: Process
    private lateinit var url: String

    @BeforeTest
    fun startRelay() {
        val bin = System.getProperty("turnnet.testRelay") ?: error("turnnet.testRelay not set (run through Gradle)")
        val port = ServerSocket(0).use { it.localPort }
        val dir = File(System.getProperty("java.io.tmpdir"), "tn-relay-$port").apply { mkdirs() }
        val cfg = File(dir, "relay.toml")
        cfg.writeText(
            """
            enable_relay = true
            http_bind_addr = "127.0.0.1:$port"
            enable_quic_addr_discovery = false
            enable_metrics = false
            """.trimIndent(),
        )
        relay = ProcessBuilder(bin, "--config-path", cfg.path)
            .redirectErrorStream(true)
            .redirectOutput(File(dir, "log"))
            .start()
        url = "http://127.0.0.1:$port"
        val deadline = System.currentTimeMillis() + 20_000
        while (true) {
            val up = runCatching { Socket().use { it.connect(InetSocketAddress("127.0.0.1", port), 200) } }.isSuccess
            if (up) break
            check(relay.isAlive) { "relay exited: " + File(dir, "log").readText() }
            check(System.currentTimeMillis() < deadline) { "relay did not start" }
            Thread.sleep(100)
        }
    }

    @AfterTest
    fun stopRelay() {
        relay.destroy()
        relay.waitFor()
    }

    private fun settings(bind: String = "127.0.0.1:0") = TurnNet.internet(
        Relays.Custom(listOf(url)),
        bind = bind,
        session = TurnNet.defaultSessionSettings(PlayProfile.INTERNET),
    )

    private fun play(n: Int, hostBind: String = "127.0.0.1:0", memberBind: String = "127.0.0.1:0") = runBlocking {
        val (h, invite) = host(settings(hostBind), n)
        assertEquals(PlayProfile.INTERNET, TurnNet.decodeInvite(invite).playProfile)
        val peers = listOf(h) + List(n - 1) { join(settings(memberBind), invite) }
        for (p in peers) p.s.awaitSnapshot { meshComplete(it, n) }
        var total = 0L
        for ((i, p) in peers.withIndex()) {
            total += i + 1
            act(p, (i + 1).toByte(), peers, total)
        }
        peers to total
    }

    @Test fun twoPlayers() = runBlocking { shutdown(play(2).first) }
    @Test fun fourPlayers() = runBlocking { shutdown(play(4).first) }
    @Test fun eightPlayers() = runBlocking { shutdown(play(8).first) }

    /** Host on IPv4, members on IPv6: no direct path between them, so host links are relayed. */
    @Test
    fun relayedAndDirectPaths() = runBlocking {
        val (peers, _) = play(3, hostBind = "127.0.0.1:0", memberBind = "[::1]:0")
        val host = peers[0].s.snapshot()
        val member = peers[1].s.awaitSnapshot { s -> s.paths.size == 2 && s.paths.all { it.path != PathKind.NO_PATH } }
        assertTrue(host.paths.all { it.path == PathKind.RELAYED }, "host paths ${host.paths}")
        val hostId = host.myPeerId
        assertEquals(PathKind.RELAYED, member.paths.first { it.peerId == hostId }.path)
        assertEquals(PathKind.DIRECT, member.paths.first { it.peerId != hostId }.path)
        shutdown(peers)
    }
}
