package dev.turnnet.sample

import android.content.Context
import android.os.Build
import dev.turnnet.TurnNet
import dev.turnnet.android.TurnNetPermissions
import dev.turnnet.ffi.PlayProfile

/**
 * The diagnostics screen's text (Spec §62.1): runtime, network, session,
 * every peer with its connectivity and path. Ids are shown as 8-character
 * prefixes; no game state, secrets or addresses (Spec §53).
 */
object Diagnostics {
    fun describe(ctx: Context): String = buildString {
        appendLine("TurnNet ${TurnNet.version()}  Android ${Build.VERSION.RELEASE} (API ${Build.VERSION.SDK_INT}) ${Build.MODEL}")
        val spec = SampleController.spec
        val rt = SampleController.runtime
        appendLine("run: ${spec?.role ?: "-"} profile=${spec?.profile ?: "-"} result=${SampleController.result ?: if (SampleController.running) "running" else "-"}")
        val missing = PlayProfile.entries.flatMap { TurnNetPermissions.missing(ctx, it) }.distinct()
        appendLine("permissions missing: ${if (missing.isEmpty()) "none" else missing.joinToString { it.substringAfterLast('.') }}")
        val w = SampleController.watcher
        appendLine("network: ${w?.transport ?: "-"} (changes passed on: ${w?.changes ?: 0})")
        if (rt == null) return@buildString
        appendLine("endpoint: ${rt.endpointId.take(8)}  profile=${rt.playProfile}")
        val lines = SampleController.recent()
        lines.lastOrNull { it.startsWith("LINKS") }?.let { appendLine("paths: $it") }
    }
}
