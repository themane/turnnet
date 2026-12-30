package dev.turnnet.sample

import android.app.Activity
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Intent
import android.graphics.Typeface
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.view.ViewGroup.LayoutParams.MATCH_PARENT
import android.view.ViewGroup.LayoutParams.WRAP_CONTENT
import android.view.WindowManager
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import dev.turnnet.android.TurnNetPermissions
import dev.turnnet.ffi.PlayProfile
import dev.turnnet.ffi.SameRoomKind

/**
 * The sample's one screen: buttons to host, join and restore, and a
 * diagnostics view (Spec §62.1) refreshed twice a second. Started by adb
 * with extras (`tn_role`, `tn_players`, `tn_moves`, `tn_invite`, `tn_relays`,
 * `tn_move_delay`, `tn_remove_after`, `tn_pad`, `tn_port`, `tn_room` = `nearby`|`aware`), it runs
 * that game at once; `tn_role` = `discover` joins with no invite, `spike` runs the Nearby spike.
 */
class MainActivity : Activity() {
    private val ui = Handler(Looper.getMainLooper())
    private lateinit var status: TextView
    private lateinit var log: TextView
    private lateinit var invite: EditText
    private lateinit var relays: EditText
    private lateinit var players: EditText

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        val root = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL; setPadding(24, 24, 24, 24) }
        fun row(vararg v: android.view.View) = LinearLayout(this).apply { v.forEach { addView(it) } }.also { root.addView(it) }
        fun button(label: String, f: () -> Unit) = Button(this).apply { text = label; setOnClickListener { f() } }
        players = EditText(this).apply { hint = "players"; setText("2"); minEms = 3 }
        relays = EditText(this).apply { hint = "relay URLs (Internet), comma-separated; n0 = public dev relays"; minEms = 12 }
        invite = EditText(this).apply { hint = "invite hex"; minEms = 12; maxLines = 2 }
        row(players, relays)
        row(button("Host") { start("host") }, button("Join") { start("join") }, button("Restore") { start("restore") })
        row(invite, button("Copy invite") { copyInvite() }, button("Stop") { SampleController.stop() })
        // By hand on every phone at about the same time; no computer needed.
        row(button("Nearby spike (2 min)") { startSpike() }, button("Copy log") { copyLog() })
        status = TextView(this).apply { typeface = Typeface.MONOSPACE; textSize = 11f }
        log = TextView(this).apply { typeface = Typeface.MONOSPACE; textSize = 10f }
        root.addView(status)
        root.addView(ScrollView(this).apply { addView(log) }, LinearLayout.LayoutParams(MATCH_PARENT, 0, 1f))
        setContentView(root, android.view.ViewGroup.LayoutParams(MATCH_PARENT, WRAP_CONTENT))
        askPermissions()
        handle(intent)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        handle(intent)
    }

    private fun handle(i: Intent?) {
        val role = i?.getStringExtra("tn_role") ?: return
        if (role == "leave") {
            SampleController.leave()
            return
        }
        if (role == "spike") {
            NearbySpike.start(this, i.getIntExtra("tn_spike_secs", 60))
            return
        }
        SampleController.start(
            this,
            RunSpec(
                role = role,
                players = i.getIntExtra("tn_players", 2),
                moves = i.getLongExtra("tn_moves", 10),
                invite = i.getStringExtra("tn_invite"),
                relays = i.getStringExtra("tn_relays")?.split(',')?.map { it.trim() }?.filter { it.isNotEmpty() } ?: emptyList(),
                moveDelayMs = i.getLongExtra("tn_move_delay", 0),
                removeAfterMs = i.getLongExtra("tn_remove_after", 20_000),
                pad = i.getIntExtra("tn_pad", 0),
                bindPort = i.getIntExtra("tn_port", 0),
                timeoutMs = i.getLongExtra("tn_timeout", 300_000),
                room = i.getStringExtra("tn_room"),
            ),
        )
    }

    private fun start(role: String) = SampleController.start(
        this,
        RunSpec(
            role = role,
            players = players.text.toString().toIntOrNull() ?: 2,
            moves = 20,
            invite = invite.text.toString().trim().ifEmpty { null },
            relays = relays.text.toString().split(',').map { it.trim() }.filter { it.isNotEmpty() },
            moveDelayMs = 1_000,
        ),
    )

    private fun copyInvite() {
        val hex = SampleController.recent().lastOrNull { it.startsWith("INVITE ") }?.removePrefix("INVITE ") ?: return
        getSystemService(ClipboardManager::class.java).setPrimaryClip(ClipData.newPlainText("TurnNet invite", hex))
    }

    private fun copyLog() = getSystemService(ClipboardManager::class.java)
        .setPrimaryClip(ClipData.newPlainText("TurnNet log", SampleController.recent().joinToString("\n")))

    /** Asks for whatever is missing; returns false if nothing was. */
    private fun askPermissions(requestCode: Int = 1): Boolean {
        val missing = (PlayProfile.entries.flatMap { TurnNetPermissions.missing(this, it) } +
            SameRoomKind.entries.flatMap { TurnNetPermissions.missingForSameRoom(this, it) }).distinct()
        if (missing.isNotEmpty()) requestPermissions(missing.toTypedArray(), requestCode)
        return missing.isNotEmpty()
    }

    /** The spike starts once the permission questions are answered, not before. */
    private fun startSpike() {
        if (!askPermissions(SPIKE_PERMISSIONS)) NearbySpike.start(this, 120)
    }

    override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<out String>, grantResults: IntArray) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        // Refused permissions are reported by the spike itself (SPIKE_BLOCKED).
        if (requestCode == SPIKE_PERMISSIONS) NearbySpike.start(this, 120)
    }

    private val refresh = object : Runnable {
        override fun run() {
            status.text = Diagnostics.describe(this@MainActivity)
            log.text = SampleController.recent().takeLast(80).joinToString("\n")
            ui.postDelayed(this, 500)
        }
    }

    override fun onResume() {
        super.onResume()
        ui.post(refresh)
    }

    override fun onPause() {
        ui.removeCallbacks(refresh)
        super.onPause()
    }

    private companion object {
        const val SPIKE_PERMISSIONS = 2
    }
}
