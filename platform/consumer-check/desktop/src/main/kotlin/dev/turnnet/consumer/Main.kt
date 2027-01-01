package dev.turnnet.consumer

import kotlinx.coroutines.runBlocking
import kotlin.system.exitProcess

/** No arguments: the packaging check. `host` or `join`: an app player for browser players. */
fun main(args: Array<String>) {
    if (args.isNotEmpty()) {
        val (role, relay, players, moves, page) = args
        runBlocking {
            when (role) {
                "host" -> WebHost.host(relay, players.toInt(), moves.toLong(), page)
                "join" -> WebHost.join(relay, players.toInt(), moves.toLong(), page)
                else -> error("host or join, not $role")
            }
        }
        exitProcess(0)
    }
    val ok = runCatching { runBlocking { ConsumerCheck.run { println("  $it") } } }
    ok.exceptionOrNull()?.let {
        println("TURNNET_CONSUMER FAIL desktop: $it")
        exitProcess(1)
    }
    println("TURNNET_CONSUMER OK desktop")
}
