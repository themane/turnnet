package dev.turnnet.sameroom

import java.nio.ByteBuffer

/**
 * The bytes the Nearby adapter puts in Nearby (protocol.md §6.5): the
 * endpoint info it advertises, and the BYTES payloads on a connection.
 *
 * Nearby holds one connection per pair of devices, but TurnNet may open
 * more than one link between two devices (a discovery probe then a join;
 * two members dialing each other at once). So the adapter carries TurnNet's
 * links as *channels* on the one connection. A channel is named by the
 * link number of the side that opened it, plus who opened it.
 *
 * Every payload starts with a sequence number, per connection and
 * direction, so the receiver hands bytes on in order whatever order Nearby
 * delivers them in (plan P-8 asked this to be checked; this way it does not
 * matter).
 */
internal object NearbyWire {
    /** `"TN"`, version 1. */
    private val INFO_MAGIC = byteArrayOf('T'.code.toByte(), 'N'.code.toByte(), 1)
    const val INFO_LEN = 3 + 1 + 16

    /** Advertised endpoint info: magic, flags (bit 0: hosts a session), the 16-byte identity. */
    fun info(identity: ByteArray, hosting: Boolean): ByteArray =
        ByteBuffer.allocate(INFO_LEN).put(INFO_MAGIC).put(if (hosting) 1 else 0).put(identity).array()

    data class Info(val identity: ByteArray, val hosting: Boolean)

    /** Another TurnNet device's info, or `null` for anything else. */
    fun parseInfo(b: ByteArray): Info? {
        if (b.size != INFO_LEN || !b.copyOfRange(0, 3).contentEquals(INFO_MAGIC)) return null
        return Info(b.copyOfRange(4, INFO_LEN), b[3].toInt() and 1 == 1)
    }

    const val OPEN: Byte = 1
    const val DATA: Byte = 2
    const val CLOSE: Byte = 3
    const val STREAM: Byte = 4

    /** seq u32, type u8, flags u8 (bit 0: the sender opened the channel), channel u64. */
    const val HEADER = 4 + 1 + 1 + 8

    data class Msg(
        val seq: Int,
        val type: Byte,
        /** The sender opened this channel. */
        val senderOpened: Boolean,
        val channel: Long,
        val body: ByteArray,
    )

    fun encode(seq: Int, type: Byte, senderOpened: Boolean, channel: Long, body: ByteArray = ByteArray(0)): ByteArray =
        ByteBuffer.allocate(HEADER + body.size)
            .putInt(seq).put(type).put(if (senderOpened) 1 else 0).putLong(channel).put(body).array()

    fun decode(b: ByteArray): Msg? {
        if (b.size < HEADER) return null
        val bb = ByteBuffer.wrap(b)
        val seq = bb.int
        val type = bb.get()
        val flags = bb.get().toInt()
        val ch = bb.long
        if (type !in OPEN..STREAM) return null
        return Msg(seq, type, flags and 1 == 1, ch, b.copyOfRange(HEADER, b.size))
    }

    /** STREAM body: the 16-byte transfer id, then the STREAM payload's id. */
    fun streamBody(transferId: ByteArray, payloadId: Long): ByteArray =
        ByteBuffer.allocate(16 + 8).put(transferId).putLong(payloadId).array()

    fun parseStreamBody(b: ByteArray): Pair<ByteArray, Long>? =
        if (b.size != 24) null else b.copyOfRange(0, 16) to ByteBuffer.wrap(b, 16, 8).long
}
