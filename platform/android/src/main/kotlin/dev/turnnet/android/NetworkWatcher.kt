package dev.turnnet.android

import android.content.Context
import android.net.ConnectivityManager
import android.net.LinkProperties
import android.net.Network
import android.net.NetworkCapabilities
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/**
 * Watches the default network (plan P-4, Decisions IROH-010): Android does
 * not let native code watch the network, so every change of the default
 * network, its addresses or its capabilities is passed on, debounced by
 * [DEBOUNCE_MS], as one `networkChanged()` call. Iroh then re-reads the
 * interfaces; a new address reaches the session as a route update.
 */
class NetworkWatcher internal constructor(
    context: Context,
    private val scope: CoroutineScope,
    private val onChange: suspend () -> Unit,
) : AutoCloseable {
    private val cm = context.getSystemService(ConnectivityManager::class.java)
    private var pending: Job? = null
    private val count = AtomicInteger()

    /** How many `networkChanged()` calls were made (diagnostics, tests). */
    val changes: Int get() = count.get()

    /** The default network's transport now: `wifi`, `cellular`, `ethernet`, `other` or `none`. */
    @Volatile var transport: String = "none"
        private set

    private val callback = object : ConnectivityManager.NetworkCallback() {
        override fun onAvailable(network: Network) = changed(network)
        override fun onLost(network: Network) {
            transport = "none"
            schedule()
        }
        override fun onLinkPropertiesChanged(network: Network, lp: LinkProperties) = changed(network)
        override fun onCapabilitiesChanged(network: Network, caps: NetworkCapabilities) {
            transport = describe(caps)
            schedule()
        }
    }

    private fun changed(network: Network) {
        cm.getNetworkCapabilities(network)?.let { transport = describe(it) }
        schedule()
    }

    @Synchronized
    private fun schedule() {
        pending?.cancel()
        pending = scope.launch {
            delay(DEBOUNCE_MS)
            count.incrementAndGet()
            runCatching { onChange() }
        }
    }

    internal fun start() = cm.registerDefaultNetworkCallback(callback)

    override fun close() {
        runCatching { cm.unregisterNetworkCallback(callback) }
        pending?.cancel()
    }

    companion object {
        /** Changes arrive in bursts (link, addresses, capabilities); one call covers them. */
        const val DEBOUNCE_MS = 300L

        fun describe(caps: NetworkCapabilities): String = when {
            caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) -> "wifi"
            caps.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) -> "cellular"
            caps.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET) -> "ethernet"
            else -> "other"
        }
    }
}
