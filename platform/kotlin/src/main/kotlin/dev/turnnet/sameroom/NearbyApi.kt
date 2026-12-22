// The part of Google Nearby Connections the same-room adapter uses (plan
// P-8). turnnet-android implements it over Play services'
// ConnectionsClient with Strategy.P2P_CLUSTER; the tests use a fake network.
// Plain Kotlin, so the adapter's logic runs and is tested on the JVM.
package dev.turnnet.sameroom

/** Nearby Connections, as the adapter needs it. Every call returns at once. */
interface NearbyApi {
    /** Largest BYTES payload (Nearby's `MAX_BYTES_DATA_SIZE`, read at run time). */
    val maxBytesPayload: Int

    fun setListener(listener: NearbyListener)

    /** Advertises with this endpoint info (replaces an earlier advertisement). */
    fun startAdvertising(endpointInfo: ByteArray)
    fun stopAdvertising()

    fun startDiscovery()
    fun stopDiscovery()

    /** Asks [endpointId] for a connection; both sides then get `onConnectionInitiated`. */
    fun requestConnection(endpointInfo: ByteArray, endpointId: String)

    /** Accepts a connection after `onConnectionInitiated` (plan Q-8: always). */
    fun acceptConnection(endpointId: String)

    /** Sends a BYTES payload; [done] tells whether it went out. */
    fun sendBytes(endpointId: String, bytes: ByteArray, done: (Boolean) -> Unit)

    /**
     * Sends [data] as one STREAM payload. [beforeSend] gets the payload's id
     * (the same on both sides) before it goes, so a header naming it can be
     * sent first; [done] tells whether it went out.
     */
    fun sendStream(endpointId: String, data: ByteArray, beforeSend: (Long) -> Unit, done: (Boolean) -> Unit)

    fun disconnect(endpointId: String)

    /** Stops advertising, discovery and every connection. */
    fun stopAll()
}

/** What Nearby reports. Called on Nearby's thread. */
interface NearbyListener {
    fun onEndpointFound(endpointId: String, endpointInfo: ByteArray)
    fun onEndpointLost(endpointId: String)

    /** A connection is being set up, either way; [endpointInfo] is the other side's. */
    fun onConnectionInitiated(endpointId: String, endpointInfo: ByteArray, incoming: Boolean)
    fun onConnectionResult(endpointId: String, connected: Boolean)
    fun onDisconnected(endpointId: String)
    fun onBytes(endpointId: String, bytes: ByteArray)

    /** A whole STREAM payload, read to its end. */
    fun onStream(endpointId: String, payloadId: Long, data: ByteArray)
}
