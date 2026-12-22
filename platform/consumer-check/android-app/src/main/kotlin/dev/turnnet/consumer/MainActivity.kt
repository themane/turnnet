package dev.turnnet.consumer

import android.app.Activity
import android.os.Bundle
import android.util.Log
import android.widget.TextView
import dev.turnnet.TurnNet
import dev.turnnet.TurnNetRuntime
import dev.turnnet.android.SameRoom
import dev.turnnet.android.TurnNetAndroid
import dev.turnnet.android.TurnNetPermissions
import dev.turnnet.ffi.PlayProfile
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch

/** Runs [ConsumerCheck] and the Android helpers; logs `TURNNET_CONSUMER OK` or `FAIL`. */
class MainActivity : Activity() {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val text = TextView(this).also { setContentView(it) }
        fun log(s: String) {
            Log.i(TAG, s)
            runOnUiThread { text.append("$s\n") }
        }
        scope.launch {
            val r = runCatching {
                ConsumerCheck.run(::log)
                // The Android helpers, through the shrunk build too.
                log("missing LAN permissions: ${TurnNetPermissions.missing(this@MainActivity, PlayProfile.LOCAL_LAN)}")
                log("same room: ${SameRoom.choose(this@MainActivity)}")
                val rt = TurnNetRuntime.start(TurnNet.localLan(bind = "127.0.0.1:0"))
                TurnNetAndroid.watchNetwork(this@MainActivity, rt, scope).close()
                rt.shutdown()
            }
            log(r.exceptionOrNull()?.let { "TURNNET_CONSUMER FAIL android: $it" } ?: "TURNNET_CONSUMER OK android")
        }
    }

    override fun onDestroy() {
        scope.cancel()
        super.onDestroy()
    }

    private companion object {
        const val TAG = "TurnNetConsumer"
    }
}
