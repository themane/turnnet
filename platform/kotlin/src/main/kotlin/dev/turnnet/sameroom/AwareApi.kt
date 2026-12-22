// The part of Wi-Fi Aware (NAN) the same-room adapter uses (plan P-9).
// turnnet-android implements it over WifiAwareManager and
// ConnectivityManager; the tests use a fake. Plain Kotlin, so the adapter's
// logic runs and is tested on the JVM.
package dev.turnnet.sameroom

/** A discovered Aware peer (Android's `PeerHandle`), valid within its discovery session. */
interface AwarePeer

/** An ordered, reliable byte stream over an Aware data path (a TCP socket on it). */
interface AwareSocket {
    /** Queues bytes; `false` when the socket is closed. */
    fun write(bytes: ByteArray): Boolean
    fun close()

    /** Set once, before any bytes arrive: bytes read, in order, in any chunking. */
    fun onBytes(f: (ByteArray) -> Unit)

    /** Set once: the stream ended (`failed`: broken rather than closed). */
    fun onClosed(f: (failed: Boolean) -> Unit)
}

/** Wi-Fi Aware, as the adapter needs it. Every call returns at once. */
interface AwareApi {
    /** Largest discovery message (Aware allows at least 255 bytes). */
    val maxMessageBytes: Int

    fun setListener(listener: AwareListener)

    /** Publishes the service with this service-specific info (replaces an earlier one). */
    fun publish(info: ByteArray)
    fun stopPublish()
    fun subscribe()
    fun stopSubscribe()

    /** A small message to a peer over discovery (connection requests). */
    fun sendMessage(peer: AwarePeer, bytes: ByteArray)

    /**
     * Responder side of a data path to [peer] with [passphrase]: listens on
     * it and hands over the socket the peer connects with.
     */
    fun respond(peer: AwarePeer, passphrase: String, up: (AwareSocket) -> Unit, failed: () -> Unit)

    /** Initiator side: requests the data path, then connects a socket to the responder. */
    fun initiate(peer: AwarePeer, passphrase: String, up: (AwareSocket) -> Unit, failed: () -> Unit)

    /** Stops publishing, subscribing and every data path. */
    fun stopAll()
}

interface AwareListener {
    fun onDiscovered(peer: AwarePeer, info: ByteArray)
    fun onLost(peer: AwarePeer)
    fun onMessage(peer: AwarePeer, bytes: ByteArray)
}
