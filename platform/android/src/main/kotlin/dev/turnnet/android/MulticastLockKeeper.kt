package dev.turnnet.android

import android.content.Context
import android.net.wifi.WifiManager
import dev.turnnet.ffi.PlayProfile
import dev.turnnet.ffi.SessionState
import dev.turnnet.ffi.Snapshot
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch

/** The lock itself, behind an interface so the rule is testable on the JVM. */
interface MulticastLock {
    fun acquire()
    fun release()
    val isHeld: Boolean
}

internal class AndroidMulticastLock(context: Context) : MulticastLock {
    private val lock = context.applicationContext.getSystemService(WifiManager::class.java)
        .createMulticastLock("turnnet-mdns").apply { setReferenceCounted(false) }

    override fun acquire() = lock.acquire()
    override fun release() { if (lock.isHeld) lock.release() }
    override val isHeld: Boolean get() = lock.isHeld
}

/**
 * Holds a Wi-Fi multicast lock only while LAN discovery or advertising runs
 * (plan P-4): Android drops mDNS packets without one, and holding it costs
 * battery. TurnNet's mDNS runs on a Local LAN runtime while the session is
 * discovering, and on the host while it hosts (discovery.rs).
 */
class MulticastLockKeeper internal constructor(
    private val lock: MulticastLock,
    private val profile: PlayProfile,
    private val snapshots: StateFlow<Snapshot>,
    private val scope: CoroutineScope,
) : AutoCloseable {
    private var job: Job? = null

    val isHeld: Boolean get() = lock.isHeld

    internal fun start() {
        job = scope.launch {
            snapshots.collect { s -> apply(needsMulticast(profile, s)) }
        }
    }

    @Synchronized
    private fun apply(want: Boolean) {
        if (want && !lock.isHeld) lock.acquire()
        if (!want && lock.isHeld) lock.release()
    }

    override fun close() {
        job?.cancel()
        apply(false)
    }

    companion object {
        private val OVER = setOf(SessionState.ENDED, SessionState.LEAVING)

        /** Whether mDNS runs for this snapshot: discovering, or hosting, on Local LAN. */
        fun needsMulticast(profile: PlayProfile, s: Snapshot): Boolean {
            if (profile != PlayProfile.LOCAL_LAN || s.state in OVER) return false
            if (s.state == SessionState.DISCOVERING) return true
            return s.host != null && s.host == s.myPeerId
        }
    }
}
