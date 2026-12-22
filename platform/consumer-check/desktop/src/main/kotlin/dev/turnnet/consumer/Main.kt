package dev.turnnet.consumer

import kotlinx.coroutines.runBlocking
import kotlin.system.exitProcess

fun main() {
    val ok = runCatching { runBlocking { ConsumerCheck.run { println("  $it") } } }
    ok.exceptionOrNull()?.let {
        println("TURNNET_CONSUMER FAIL desktop: $it")
        exitProcess(1)
    }
    println("TURNNET_CONSUMER OK desktop")
}
