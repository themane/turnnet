package dev.turnnet.android

import androidx.lifecycle.DefaultLifecycleObserver
import androidx.lifecycle.Lifecycle as AndroidLifecycle
import androidx.lifecycle.LifecycleOwner
import dev.turnnet.ffi.Lifecycle
import dev.turnnet.ffi.TurnNetException

/**
 * Reports the app process going to the background or foreground to the
 * session (plan P-5, Spec §48, REL-007): in the background the device stops
 * being host-capable; a host keeps its role while its links work. No
 * foreground service and no promise of play in the background.
 */
class LifecycleBridge internal constructor(private val set: (Lifecycle) -> Unit) :
    DefaultLifecycleObserver, AutoCloseable {
    private var owner: LifecycleOwner? = null

    /** The last value reported. */
    @Volatile var reported: Lifecycle? = null
        private set

    internal fun attach(owner: LifecycleOwner) {
        this.owner = owner
        owner.lifecycle.addObserver(this)
        report(if (owner.lifecycle.currentState.isAtLeast(AndroidLifecycle.State.STARTED)) Lifecycle.FOREGROUND else Lifecycle.BACKGROUND)
    }

    override fun onStart(owner: LifecycleOwner) = report(Lifecycle.FOREGROUND)
    override fun onStop(owner: LifecycleOwner) = report(Lifecycle.BACKGROUND)

    private fun report(l: Lifecycle) {
        if (reported == l) return
        reported = l
        try {
            set(l)
        } catch (_: TurnNetException.SessionClosed) {
            // The session ended; nothing to tell.
        }
    }

    /** Stops following. Call on the main thread. */
    override fun close() {
        owner?.lifecycle?.removeObserver(this)
        owner = null
    }
}
