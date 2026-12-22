package dev.turnnet.sameroom

import dev.turnnet.ffi.PlatformEvents

/**
 * Where a same-room adapter reports: the runtime's `PlatformEvents`, behind
 * an interface so the adapters' logic is testable without the native library.
 */
interface LinkSink {
    fun linkOpened(link: ULong)
    fun connectFailed(link: ULong)
    fun incoming(): ULong
    fun received(link: ULong, bytes: ByteArray)
    fun streamReceived(link: ULong, transferId: ByteArray, bytes: ByteArray)
    fun linkClosed(link: ULong, failed: Boolean)
    fun endpointFound(identity: ByteArray, address: ByteArray)
    fun endpointLost(identity: ByteArray, address: ByteArray)
    fun localAddressChanged()
}

/** The runtime's events as a [LinkSink]. */
class EventsSink(private val e: PlatformEvents) : LinkSink {
    override fun linkOpened(link: ULong) = e.linkOpened(link)
    override fun connectFailed(link: ULong) = e.connectFailed(link)
    override fun incoming(): ULong = e.incoming()
    override fun received(link: ULong, bytes: ByteArray) = e.received(link, bytes)
    override fun streamReceived(link: ULong, transferId: ByteArray, bytes: ByteArray) = e.streamReceived(link, transferId, bytes)
    override fun linkClosed(link: ULong, failed: Boolean) = e.linkClosed(link, failed)
    override fun endpointFound(identity: ByteArray, address: ByteArray) = e.endpointFound(identity, address)
    override fun endpointLost(identity: ByteArray, address: ByteArray) = e.endpointLost(identity, address)
    override fun localAddressChanged() = e.localAddressChanged()
}

internal fun hex(b: ByteArray): String = b.joinToString("") { "%02x".format(it) }
