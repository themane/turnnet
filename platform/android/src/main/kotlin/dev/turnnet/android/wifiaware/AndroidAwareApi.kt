package dev.turnnet.android.wifiaware

import android.annotation.SuppressLint
import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.net.wifi.aware.AttachCallback
import android.net.wifi.aware.DiscoverySession
import android.net.wifi.aware.DiscoverySessionCallback
import android.net.wifi.aware.PeerHandle
import android.net.wifi.aware.PublishConfig
import android.net.wifi.aware.PublishDiscoverySession
import android.net.wifi.aware.SubscribeConfig
import android.net.wifi.aware.SubscribeDiscoverySession
import android.net.wifi.aware.WifiAwareManager
import android.net.wifi.aware.WifiAwareNetworkInfo
import android.net.wifi.aware.WifiAwareNetworkSpecifier
import android.net.wifi.aware.WifiAwareSession
import android.os.Handler
import android.os.HandlerThread
import androidx.annotation.RequiresApi
import dev.turnnet.sameroom.AwareApi
import dev.turnnet.sameroom.AwareListener
import dev.turnnet.sameroom.AwarePeer
import dev.turnnet.sameroom.AwareSocket
import java.net.ServerSocket
import java.net.Socket
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger

/**
 * [AwareApi] over Android's Wi-Fi Aware (plan P-9, Spec §50.2): publish and
 * subscribe for discovery, discovery messages for connection requests, and
 * a PSK-protected data path per peer with a TCP socket on it. Android 10
 * (API 29) or newer: the network specifier and the peer's address come from
 * API 29. Not tested on a phone yet (M27: no phones were reachable); the
 * adapter logic above it is tested on the JVM with a fake.
 */
@RequiresApi(29)
@SuppressLint("MissingPermission") // the app asks first: TurnNetPermissions.missingForSameRoom
class AndroidAwareApi(context: Context, private val serviceName: String) : AwareApi {
    private val manager = context.getSystemService(WifiAwareManager::class.java)
    private val connectivity = context.getSystemService(ConnectivityManager::class.java)
    private val handler = Handler(HandlerThread("turnnet-aware").apply { start() }.looper)
    private val io = Executors.newCachedThreadPool { r -> Thread(r, "turnnet-aware-io").apply { isDaemon = true } }
    private val messageIds = AtomicInteger()
    @Volatile private var listener: AwareListener? = null
    private var session: WifiAwareSession? = null
    private var attaching = false
    private val waiting = mutableListOf<(WifiAwareSession) -> Unit>()
    private var publishSession: PublishDiscoverySession? = null
    private var subscribeSession: SubscribeDiscoverySession? = null
    private var publishInfo: ByteArray? = null
    private val callbacks = mutableListOf<ConnectivityManager.NetworkCallback>()

    /** A peer handle, with the discovery session it belongs to. */
    private class Peer(val handle: PeerHandle, val published: Boolean) : AwarePeer {
        override fun equals(other: Any?) = other is Peer && other.handle == handle && other.published == published
        override fun hashCode() = handle.hashCode() * 31 + if (published) 1 else 0
    }

    override val maxMessageBytes: Int get() = manager.characteristics?.maxServiceSpecificInfoLength ?: 255

    override fun setListener(listener: AwareListener) {
        this.listener = listener
    }

    private fun withSession(f: (WifiAwareSession) -> Unit) = handler.post {
        session?.let { return@post f(it) }
        waiting += f
        if (attaching) return@post
        attaching = true
        manager.attach(object : AttachCallback() {
            override fun onAttached(s: WifiAwareSession) {
                attaching = false
                session = s
                waiting.toList().forEach { it(s) }
                waiting.clear()
            }

            override fun onAttachFailed() {
                attaching = false
                waiting.clear()
            }
        }, handler)
    }

    private val publishCallback = object : DiscoverySessionCallback() {
        override fun onPublishStarted(s: PublishDiscoverySession) {
            publishSession = s
        }

        override fun onMessageReceived(peer: PeerHandle, message: ByteArray) {
            listener?.onMessage(Peer(peer, published = true), message)
        }
    }

    private val subscribeCallback = object : DiscoverySessionCallback() {
        override fun onSubscribeStarted(s: SubscribeDiscoverySession) {
            subscribeSession = s
        }

        override fun onServiceDiscovered(peer: PeerHandle, info: ByteArray, filter: List<ByteArray>) {
            listener?.onDiscovered(Peer(peer, published = false), info)
        }

        override fun onServiceLost(peer: PeerHandle, reason: Int) {
            listener?.onLost(Peer(peer, published = false))
        }

        override fun onMessageReceived(peer: PeerHandle, message: ByteArray) {
            listener?.onMessage(Peer(peer, published = false), message)
        }
    }

    override fun publish(info: ByteArray) = withSession { s ->
        publishInfo = info
        val config = PublishConfig.Builder().setServiceName(serviceName).setServiceSpecificInfo(info).build()
        publishSession?.updatePublish(config) ?: s.publish(config, publishCallback, handler)
    }.let { }

    override fun stopPublish() = handler.post {
        publishSession?.close()
        publishSession = null
        publishInfo = null
    }.let { }

    override fun subscribe() = withSession { s ->
        if (subscribeSession == null) {
            s.subscribe(SubscribeConfig.Builder().setServiceName(serviceName).build(), subscribeCallback, handler)
        }
    }.let { }

    override fun stopSubscribe() = handler.post {
        subscribeSession?.close()
        subscribeSession = null
    }.let { }

    private fun discoveryOf(peer: Peer): DiscoverySession? = if (peer.published) publishSession else subscribeSession

    override fun sendMessage(peer: AwarePeer, bytes: ByteArray) {
        handler.post { discoveryOf(peer as Peer)?.sendMessage(peer.handle, messageIds.incrementAndGet(), bytes) }
    }

    private fun request(spec: WifiAwareNetworkSpecifier, cb: ConnectivityManager.NetworkCallback) {
        val req = NetworkRequest.Builder()
            .addTransportType(NetworkCapabilities.TRANSPORT_WIFI_AWARE)
            .setNetworkSpecifier(spec)
            .build()
        synchronized(callbacks) { callbacks += cb }
        connectivity.requestNetwork(req, cb, DATA_PATH_TIMEOUT_MS)
    }

    private fun release(cb: ConnectivityManager.NetworkCallback) {
        synchronized(callbacks) { callbacks -= cb }
        runCatching { connectivity.unregisterNetworkCallback(cb) }
    }

    override fun respond(peer: AwarePeer, passphrase: String, up: (AwareSocket) -> Unit, failed: () -> Unit) {
        handler.post {
            val p = peer as Peer
            val ds = discoveryOf(p) ?: return@post failed()
            val server = ServerSocket(0).apply { soTimeout = DATA_PATH_TIMEOUT_MS }
            val done = AtomicBoolean()
            lateinit var cb: ConnectivityManager.NetworkCallback
            cb = object : ConnectivityManager.NetworkCallback() {
                override fun onAvailable(network: Network) {
                    io.execute {
                        val s = runCatching { server.accept() }.getOrNull()
                        runCatching { server.close() }
                        if (s == null) {
                            if (done.compareAndSet(false, true)) { release(cb); failed() }
                        } else if (done.compareAndSet(false, true)) {
                            up(SocketLink(s, io) { release(cb) })
                        }
                    }
                }

                override fun onUnavailable() {
                    runCatching { server.close() }
                    if (done.compareAndSet(false, true)) { release(cb); failed() }
                }
            }
            val spec = WifiAwareNetworkSpecifier.Builder(ds, p.handle)
                .setPskPassphrase(passphrase)
                .setPort(server.localPort)
                .build()
            request(spec, cb)
        }
    }

    override fun initiate(peer: AwarePeer, passphrase: String, up: (AwareSocket) -> Unit, failed: () -> Unit) {
        handler.post {
            val p = peer as Peer
            val ds = discoveryOf(p) ?: return@post failed()
            val done = AtomicBoolean()
            lateinit var cb: ConnectivityManager.NetworkCallback
            cb = object : ConnectivityManager.NetworkCallback() {
                override fun onCapabilitiesChanged(network: Network, caps: NetworkCapabilities) {
                    val info = caps.transportInfo as? WifiAwareNetworkInfo ?: return
                    val addr = info.peerIpv6Addr ?: return
                    if (info.port <= 0 || done.get()) return
                    io.execute {
                        val s = runCatching { network.socketFactory.createSocket(addr, info.port) }.getOrNull()
                        if (s == null) {
                            if (done.compareAndSet(false, true)) { release(cb); failed() }
                        } else if (done.compareAndSet(false, true)) {
                            up(SocketLink(s, io) { release(cb) })
                        } else {
                            runCatching { s.close() }
                        }
                    }
                }

                override fun onUnavailable() {
                    if (done.compareAndSet(false, true)) { release(cb); failed() }
                }
            }
            request(WifiAwareNetworkSpecifier.Builder(ds, p.handle).setPskPassphrase(passphrase).build(), cb)
        }
    }

    override fun stopAll() {
        handler.post {
            publishSession?.close(); publishSession = null
            subscribeSession?.close(); subscribeSession = null
            session?.close(); session = null
        }
        synchronized(callbacks) { callbacks.toList() }.forEach { release(it) }
    }

    private companion object {
        /** How long a data path or its socket may take to come up. */
        const val DATA_PATH_TIMEOUT_MS = 15_000
    }
}

/** An [AwareSocket] over a TCP socket on an Aware data path. */
internal class SocketLink(private val s: Socket, private val io: java.util.concurrent.ExecutorService, private val onEnd: () -> Unit) : AwareSocket {
    private val writer = Executors.newSingleThreadExecutor { r -> Thread(r, "turnnet-aware-write").apply { isDaemon = true } }
    private val closed = AtomicBoolean()
    @Volatile private var bytes: ((ByteArray) -> Unit)? = null
    @Volatile private var ended: ((Boolean) -> Unit)? = null

    override fun write(bytes: ByteArray): Boolean {
        if (closed.get()) return false
        writer.execute { runCatching { s.getOutputStream().write(bytes) }.onFailure { end(true) } }
        return true
    }

    override fun close() = end(false)

    private fun end(failed: Boolean) {
        if (!closed.compareAndSet(false, true)) return
        writer.execute {
            runCatching { s.getOutputStream().flush() }
            runCatching { s.close() }
        }
        writer.shutdown()
        onEnd()
        ended?.invoke(failed)
    }

    override fun onBytes(f: (ByteArray) -> Unit) {
        bytes = f
        io.execute {
            val buf = ByteArray(64 * 1024)
            val input = runCatching { s.getInputStream() }.getOrNull() ?: return@execute end(true)
            while (!closed.get()) {
                val n = runCatching { input.read(buf) }.getOrDefault(-1)
                if (n < 0) return@execute end(n == -1 && !closed.get())
                if (n > 0) f(buf.copyOf(n))
            }
        }
    }

    override fun onClosed(f: (failed: Boolean) -> Unit) {
        ended = f
    }
}
