package dev.turnnet.android.nearby

import android.content.Context
import com.google.android.gms.nearby.Nearby
import com.google.android.gms.nearby.connection.AdvertisingOptions
import com.google.android.gms.nearby.connection.ConnectionInfo
import com.google.android.gms.nearby.connection.ConnectionLifecycleCallback
import com.google.android.gms.nearby.connection.ConnectionResolution
import com.google.android.gms.nearby.connection.ConnectionsClient
import com.google.android.gms.nearby.connection.DiscoveredEndpointInfo
import com.google.android.gms.nearby.connection.DiscoveryOptions
import com.google.android.gms.nearby.connection.EndpointDiscoveryCallback
import com.google.android.gms.nearby.connection.Payload
import com.google.android.gms.nearby.connection.PayloadCallback
import com.google.android.gms.nearby.connection.PayloadTransferUpdate
import com.google.android.gms.nearby.connection.Strategy
import dev.turnnet.sameroom.NearbyApi
import dev.turnnet.sameroom.NearbyListener
import java.io.ByteArrayInputStream
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.Executors

/**
 * [NearbyApi] over Google Play services' Nearby Connections, strategy
 * `P2P_CLUSTER` (Decisions ROOM-002, plan P-8). Not tested on a phone yet
 * (M25: no phones were reachable); the adapter logic above it is tested on
 * the JVM with a fake.
 */
class GmsNearbyApi(context: Context, private val serviceId: String) : NearbyApi {
    private val client: ConnectionsClient = Nearby.getConnectionsClient(context.applicationContext)
    private val strategy = Strategy.P2P_CLUSTER
    @Volatile private var listener: NearbyListener? = null
    private val outgoing = ConcurrentHashMap<Long, (Boolean) -> Unit>()
    private val readers = Executors.newCachedThreadPool { r -> Thread(r, "turnnet-nearby-stream").apply { isDaemon = true } }

    override val maxBytesPayload: Int = ConnectionsClient.MAX_BYTES_DATA_SIZE

    private val lifecycle = object : ConnectionLifecycleCallback() {
        override fun onConnectionInitiated(endpointId: String, info: ConnectionInfo) {
            listener?.onConnectionInitiated(endpointId, info.endpointInfo, info.isIncomingConnection)
        }

        override fun onConnectionResult(endpointId: String, result: ConnectionResolution) {
            listener?.onConnectionResult(endpointId, result.status.isSuccess)
        }

        override fun onDisconnected(endpointId: String) {
            listener?.onDisconnected(endpointId)
        }
    }

    private val payloads = object : PayloadCallback() {
        override fun onPayloadReceived(endpointId: String, payload: Payload) {
            when (payload.type) {
                Payload.Type.BYTES -> payload.asBytes()?.let { listener?.onBytes(endpointId, it) }
                Payload.Type.STREAM -> {
                    val input = payload.asStream()?.asInputStream() ?: return
                    // A stream is read on its own thread to its end (one state frame).
                    readers.execute {
                        val data = runCatching { input.use { it.readBytes() } }.getOrNull() ?: return@execute
                        listener?.onStream(endpointId, payload.id, data)
                    }
                }
                else -> {}
            }
        }

        override fun onPayloadTransferUpdate(endpointId: String, update: PayloadTransferUpdate) {
            when (update.status) {
                PayloadTransferUpdate.Status.SUCCESS -> outgoing.remove(update.payloadId)?.invoke(true)
                PayloadTransferUpdate.Status.FAILURE, PayloadTransferUpdate.Status.CANCELED ->
                    outgoing.remove(update.payloadId)?.invoke(false)
                else -> {}
            }
        }
    }

    private val discovery = object : EndpointDiscoveryCallback() {
        override fun onEndpointFound(endpointId: String, info: DiscoveredEndpointInfo) {
            if (info.serviceId == serviceId) listener?.onEndpointFound(endpointId, info.endpointInfo)
        }

        override fun onEndpointLost(endpointId: String) {
            listener?.onEndpointLost(endpointId)
        }
    }

    override fun setListener(listener: NearbyListener) {
        this.listener = listener
    }

    override fun startAdvertising(endpointInfo: ByteArray) {
        client.startAdvertising(endpointInfo, serviceId, lifecycle, AdvertisingOptions.Builder().setStrategy(strategy).build())
    }

    override fun stopAdvertising() = client.stopAdvertising()

    override fun startDiscovery() {
        client.startDiscovery(serviceId, discovery, DiscoveryOptions.Builder().setStrategy(strategy).build())
    }

    override fun stopDiscovery() = client.stopDiscovery()

    override fun requestConnection(endpointInfo: ByteArray, endpointId: String) {
        client.requestConnection(endpointInfo, endpointId, lifecycle)
            .addOnFailureListener { listener?.onConnectionResult(endpointId, false) }
    }

    override fun acceptConnection(endpointId: String) {
        client.acceptConnection(endpointId, payloads)
    }

    override fun sendBytes(endpointId: String, bytes: ByteArray, done: (Boolean) -> Unit) {
        val p = Payload.fromBytes(bytes)
        outgoing[p.id] = done
        client.sendPayload(endpointId, p).addOnFailureListener { outgoing.remove(p.id)?.invoke(false) }
    }

    override fun sendStream(endpointId: String, data: ByteArray, beforeSend: (Long) -> Unit, done: (Boolean) -> Unit) {
        val p = Payload.fromStream(ByteArrayInputStream(data))
        outgoing[p.id] = done
        beforeSend(p.id)
        client.sendPayload(endpointId, p).addOnFailureListener { outgoing.remove(p.id)?.invoke(false) }
    }

    override fun disconnect(endpointId: String) = client.disconnectFromEndpoint(endpointId)

    override fun stopAll() {
        client.stopAllEndpoints()
        outgoing.clear()
    }
}
