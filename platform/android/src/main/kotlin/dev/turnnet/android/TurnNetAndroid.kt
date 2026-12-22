package dev.turnnet.android

import android.content.Context
import androidx.lifecycle.LifecycleOwner
import androidx.lifecycle.ProcessLifecycleOwner
import dev.turnnet.Session
import dev.turnnet.TurnNet
import dev.turnnet.TurnNetRuntime
import kotlinx.coroutines.CoroutineScope

/**
 * Android entry points of TurnNet (plan P-4, P-5). A game typically does:
 *
 * ```
 * val rt = TurnNetRuntime.start(TurnNet.localLan())
 * val net = TurnNetAndroid.watchNetwork(context, rt, scope)      // P-4
 * val session = rt.createSession(...)
 * val support = TurnNetAndroid.support(context, rt, session, scope) // multicast + lifecycle
 * ...
 * support.close(); net.close()
 * ```
 *
 * Ask for [TurnNetPermissions.missing] first.
 */
object TurnNetAndroid {
    /** The native library's version; loading it proves the ABI's library is in the APK. */
    fun nativeVersion(): String = TurnNet.version()

    /** Passes Android network changes to the runtime (IROH-010). Close it before shutting the runtime down. */
    fun watchNetwork(context: Context, runtime: TurnNetRuntime, scope: CoroutineScope): NetworkWatcher =
        NetworkWatcher(context, scope) { runtime.networkChanged() }.also { it.start() }

    /** Holds a Wi-Fi multicast lock only while this session discovers or advertises on the LAN. */
    fun keepMulticast(context: Context, runtime: TurnNetRuntime, session: Session, scope: CoroutineScope): MulticastLockKeeper =
        MulticastLockKeeper(AndroidMulticastLock(context), runtime.playProfile, session.snapshots, scope).also { it.start() }

    /** Reports the app's foreground and background to the session (REL-007). Call on the main thread. */
    fun followLifecycle(session: Session, owner: LifecycleOwner = ProcessLifecycleOwner.get()): LifecycleBridge =
        LifecycleBridge(session::setLifecycle).also { it.attach(owner) }

    /** [keepMulticast] and [followLifecycle] together, for one session. Call on the main thread. */
    fun support(context: Context, runtime: TurnNetRuntime, session: Session, scope: CoroutineScope): SessionSupport =
        SessionSupport(keepMulticast(context, runtime, session, scope), followLifecycle(session))
}

/** The per-session Android helpers; close them with the session. */
class SessionSupport internal constructor(
    val multicast: MulticastLockKeeper,
    val lifecycle: LifecycleBridge,
) : AutoCloseable {
    override fun close() {
        lifecycle.close()
        multicast.close()
    }
}
