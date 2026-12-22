package dev.turnnet

import dev.turnnet.testing.CounterPeer
import java.util.Collections
import java.util.concurrent.TimeUnit
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeout

/**
 * M22 (plan P-10): Kotlin and Rust desktop peers in one game. The Kotlin
 * `CounterPeer` (what the Android sample app runs) and `turnnet-peer`
 * processes play the same counter game, on Local LAN over loopback, with
 * either side hosting. Every player must end on the same head.
 */
class InteropTest {
    private val bin = System.getProperty("turnnet.testPeer") ?: error("turnnet.testPeer not set (run through Gradle)")

    private class RustPeer(val p: Process, val lines: MutableList<String>) {
        fun done(): String? = lines.firstOrNull { it.startsWith("DONE") }
    }

    private fun rust(vararg args: String): RustPeer {
        val p = ProcessBuilder(listOf(bin) + args + listOf("--bind", "127.0.0.1:0", "--timeout", "90"))
            .redirectErrorStream(true).start()
        val lines = Collections.synchronizedList(mutableListOf<String>())
        Thread {
            p.inputStream.bufferedReader().useLines { seq -> seq.forEach { lines += it } }
        }.apply { isDaemon = true }.start()
        return RustPeer(p, lines)
    }

    private fun RustPeer.waitExit(): Int {
        check(p.waitFor(120, TimeUnit.SECONDS)) { "turnnet-peer did not exit: $lines" }
        return p.exitValue()
    }

    private fun doneHash(line: String?) = line?.substringAfter("hash=")

    /** Kotlin hosts; Rust peers join. */
    private fun kotlinHosts(n: Int) = runBlocking {
        val rt = TurnNetRuntime.start(lan())
        val out = Collections.synchronizedList(mutableListOf<String>())
        val invite = CompletableDeferred<String>()
        val moves = 2L * n
        val host = async(Dispatchers.Default) {
            CounterPeer(rt, { l -> out += l; if (l.startsWith("INVITE ")) invite.complete(l.removePrefix("INVITE ")) }, moves = moves)
                .host(n)
        }
        val hex = withTimeout(30_000) { invite.await() }
        val rusts = List(n - 1) { rust("join", "--invite", hex, "--moves", "$moves") }
        assertEquals("Ended", withTimeout(120_000) { host.await() }, "kotlin host: $out")
        val codes = withContext(Dispatchers.IO) { rusts.map { it.waitExit() } }
        assertEquals(List(n - 1) { 0 }, codes, rusts.joinToString { it.lines.toString() })
        val hostDone = out.first { it.startsWith("DONE") }
        assertTrue(hostDone.startsWith("DONE counter=$moves"), hostDone)
        for (r in rusts) assertEquals(doneHash(hostDone), doneHash(r.done()), "same head: ${r.lines}")
        rt.shutdown(); rt.close()
    }

    /** A Rust peer hosts; Kotlin peers join (as phones join a desktop host). */
    private fun rustHosts(n: Int) = runBlocking {
        val moves = 2L * n
        val host = rust("host", "--players", "$n", "--moves", "$moves")
        val hex = withTimeout(30_000) {
            var line: String? = null
            while (line == null) {
                line = host.lines.toList().firstOrNull { it.startsWith("INVITE ") }
                check(line != null || host.p.isAlive) { "turnnet-peer host exited: ${host.lines}" }
                if (line == null) delay(50)
            }
            line.removePrefix("INVITE ")
        }
        val outs = List(n - 1) { Collections.synchronizedList(mutableListOf<String>()) }
        val rts = List(n - 1) { TurnNetRuntime.start(lan()) }
        val joins = rts.mapIndexed { i, rt ->
            async(Dispatchers.Default) { CounterPeer(rt, { outs[i] += it }, moves = moves).join(hex) }
        }
        val reasons = withTimeout(120_000) { joins.awaitAll() }
        assertEquals(List(n - 1) { "Ended" }, reasons, outs.toString())
        assertEquals(0, withContext(Dispatchers.IO) { host.waitExit() }, host.lines.toString())
        val hostHash = doneHash(host.done())
        for (o in outs) assertEquals(hostHash, doneHash(o.first { it.startsWith("DONE") }), o.toString())
        rts.forEach { it.shutdown(); it.close() }
    }

    @Test fun kotlinHostsTwo() = kotlinHosts(2)
    @Test fun kotlinHostsFour() = kotlinHosts(4)
    @Test fun kotlinHostsEight() = kotlinHosts(8)
    @Test fun rustHostsTwo() = rustHosts(2)
    @Test fun rustHostsFour() = rustHosts(4)
    @Test fun rustHostsEight() = rustHosts(8)
}
