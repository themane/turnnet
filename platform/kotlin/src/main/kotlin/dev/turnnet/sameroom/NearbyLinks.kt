package dev.turnnet.sameroom

import dev.turnnet.PlatformLinkAdapter
import dev.turnnet.ffi.PlatformEvents
import dev.turnnet.ffi.PlatformPresence
import java.util.TreeMap
import java.util.concurrent.Executors
import java.util.concurrent.ScheduledFuture
import java.util.concurrent.TimeUnit

/**
 * The Google Nearby link adapter (plan P-8), over a [NearbyApi]. Supplies
 * the links of a same-room runtime:
 *
 * - **Advertising:** the device advertises its identity while it is in a
 *   session (so members can link to it, reconnect and find a new host), and
 *   flags itself as a host while it hosts. The info carries nothing about
 *   the session (INV-006).
 * - **Discovery:** while the app looks for sessions, and while a link must
 *   be opened to an identity not seen yet. Only hosts are reported to TurnNet.
 * - **Connections:** accepted automatically (plan Q-8); TurnNet's join rules
 *   and reconnect secrets decide who is admitted. One Nearby connection per
 *   pair of devices carries every TurnNet link between them as a channel
 *   (protocol.md §6.5), with sequence numbers so bytes go on in order, and
 *   frames split to fit [NearbyApi.maxBytesPayload]. State frames go as
 *   STREAM payloads.
 * - A connection with no channel left is dropped after [idleDisconnectMs].
 */
class NearbyLinks(
    private val api: NearbyApi,
    /** Bytes sent but not yet out, per connection, before `send` says "full". */
    private val maxQueuedBytes: Long = 8L * 1024 * 1024,
    private val idleDisconnectMs: Long = 10_000,
    /** Debugging: a line per adapter step (`null`: off). */
    private val trace: ((String) -> Unit)? = null,
) : PlatformLinkAdapter, NearbyListener {
    private data class Key(val channel: Long, val openedByMe: Boolean)
    private data class Ref(val ep: String, val key: Key)

    private class Conn(var identity: ByteArray?) {
        var connected = false
        var outSeq = 0
        var inSeq = 0
        val early = TreeMap<Int, NearbyWire.Msg>()
        var queued = 0L
        val channels = HashMap<Key, ULong>()
        /** Links waiting for this connection to come up. */
        val pending = mutableListOf<ULong>()
        var idle: ScheduledFuture<*>? = null
        /** STREAM headers waiting for their payload, and payloads waiting for their header. */
        val streamHeaders = HashMap<Long, Pair<Key, ByteArray>>()
        val earlyStreams = HashMap<Long, ByteArray>()
    }

    private val lock = Any()
    private var identity: ByteArray? = null
    private var sink: LinkSink? = null
    private var presence = PlatformPresence(false, false, false)
    private var advertising: ByteArray? = null
    private var discovering = false
    private val found = HashMap<String, NearbyWire.Info>()
    private val reported = HashSet<String>()
    private val conns = HashMap<String, Conn>()
    private val links = HashMap<ULong, Ref>()
    /** Links to identities not discovered yet, by identity (hex). */
    private val waiting = HashMap<String, MutableList<ULong>>()
    private val timers = Executors.newSingleThreadScheduledExecutor { r -> Thread(r, "turnnet-nearby").apply { isDaemon = true } }

    init {
        api.setListener(this)
    }

    // ------------------------------------------------------------ TurnNet's side

    override fun start(identity: ByteArray, events: PlatformEvents) = startWith(identity, EventsSink(events))

    /** [start] with any [LinkSink] (tests). */
    fun startWith(identity: ByteArray, sink: LinkSink) = synchronized(lock) {
        this.identity = identity
        this.sink = sink
    }

    override fun presence(presence: PlatformPresence) = synchronized(lock) {
        this.presence = presence
        val id = identity ?: return
        val want = if (presence.advertiseSession || presence.inSession) NearbyWire.info(id, presence.advertiseSession) else null
        if (!want.contentEqualsOrNull(advertising)) {
            if (advertising != null) api.stopAdvertising()
            if (want != null) api.startAdvertising(want)
            advertising = want
        }
        if (!presence.discover) reported.clear()
        updateDiscovery()
        if (presence.discover) for ((ep, info) in found) reportHost(ep, info)
    }

    override fun connect(link: ULong, identity: ByteArray, address: ByteArray) = synchronized(lock) {
        val id = hex(identity)
        trace?.invoke("connect $link to ${id.take(8)} conns=${conns.keys} found=${found.mapValues { hex(it.value.identity).take(8) }}")
        // An existing connection to that device: a new channel on it.
        conns.entries.firstOrNull { it.value.identity?.let(::hex) == id }?.let { (ep, c) ->
            if (c.connected) openChannel(ep, c, link) else c.pending += link
            return
        }
        val ep = found.entries.firstOrNull { hex(it.value.identity) == id }?.key
        if (ep != null) {
            dial(ep, identity, link)
        } else {
            waiting.getOrPut(id) { mutableListOf() } += link
            updateDiscovery()
        }
    }

    override fun send(link: ULong, bytes: ByteArray): Boolean = synchronized(lock) {
        val ref = links[link] ?: return false
        val c = conns[ref.ep]?.takeIf { it.connected } ?: return false
        if (c.queued + bytes.size > maxQueuedBytes) return false
        val room = (api.maxBytesPayload - NearbyWire.HEADER).coerceAtLeast(1)
        var off = 0
        do {
            val end = minOf(bytes.size, off + room)
            msg(ref.ep, c, NearbyWire.DATA, ref.key, bytes.copyOfRange(off, end))
            off = end
        } while (off < bytes.size)
        true
    }

    override fun sendStream(link: ULong, transferId: ByteArray, bytes: ByteArray): Boolean = synchronized(lock) {
        val ref = links[link] ?: return false
        val c = conns[ref.ep]?.takeIf { it.connected } ?: return false
        if (c.queued + bytes.size > maxQueuedBytes) return false
        c.queued += bytes.size
        api.sendStream(
            ref.ep, bytes,
            beforeSend = { pid -> synchronized(lock) { msg(ref.ep, c, NearbyWire.STREAM, ref.key, NearbyWire.streamBody(transferId, pid)) } },
            done = { ok -> sent(ref.ep, c, bytes.size, ok) },
        )
        true
    }

    override fun close(link: ULong) = synchronized(lock) {
        trace?.invoke("close $link")
        for (l in waiting.values) l.remove(link)
        waiting.values.removeAll { it.isEmpty() }
        // A dial TurnNet gave up on: a connection Nearby never finished
        // setting up must not hold later dials to that device.
        for ((ep, c) in conns.entries.toList()) {
            if (c.pending.remove(link) && !c.connected && c.pending.isEmpty() && c.channels.isEmpty()) {
                conns.remove(ep)
                found.remove(ep)
                api.disconnect(ep)
            }
        }
        val ref = links.remove(link) ?: return
        val c = conns[ref.ep] ?: return
        c.channels.remove(ref.key)
        if (c.connected) msg(ref.ep, c, NearbyWire.CLOSE, ref.key)
        idleCheck(ref.ep, c)
    }

    override fun stop() = synchronized(lock) {
        api.stopAll()
        conns.clear()
        links.clear()
        waiting.clear()
        found.clear()
        advertising = null
        discovering = false
        sink = null
        timers.shutdownNow()
        Unit
    }

    // ------------------------------------------------------------ Nearby's side

    override fun onEndpointFound(endpointId: String, endpointInfo: ByteArray) = synchronized(lock) {
        val info = NearbyWire.parseInfo(endpointInfo) ?: return
        trace?.invoke("found $endpointId ${hex(info.identity).take(8)} waiting=${waiting.keys.map { it.take(8) }}")
        if (identity?.contentEquals(info.identity) == true) return
        found[endpointId] = info
        waiting.remove(hex(info.identity))?.forEach { dial(endpointId, info.identity, it) }
        updateDiscovery()
        if (presence.discover) reportHost(endpointId, info)
    }

    override fun onEndpointLost(endpointId: String) = synchronized(lock) {
        val info = found.remove(endpointId) ?: return
        if (reported.remove(endpointId)) sink?.endpointLost(info.identity, ByteArray(0))
    }

    override fun onConnectionInitiated(endpointId: String, endpointInfo: ByteArray, incoming: Boolean) = synchronized(lock) {
        trace?.invoke("initiated $endpointId incoming=$incoming")
        // Only other TurnNet devices; their membership is TurnNet's to decide (Q-8).
        val info = NearbyWire.parseInfo(endpointInfo) ?: return
        val c = conns.getOrPut(endpointId) { Conn(info.identity) }
        c.identity = info.identity
        api.acceptConnection(endpointId)
    }

    override fun onConnectionResult(endpointId: String, connected: Boolean) = synchronized(lock) {
        trace?.invoke("result $endpointId $connected known=${endpointId in conns}")
        val c = conns[endpointId] ?: run {
            // A connection this side gave up on came up anyway: hang it up,
            // so Nearby does not keep a connection the adapter does not know
            // (it would refuse every later request as already connected).
            if (connected) api.disconnect(endpointId)
            return
        }
        if (c.connected) return // a second result (both sides dialed at once)
        if (!connected) {
            conns.remove(endpointId)
            // Nearby endpoint ids do not last (a device that advertises again
            // gets a new one): forget this one, so the next dial to that
            // identity discovers it afresh.
            found.remove(endpointId)
            c.pending.forEach { sink?.connectFailed(it) }
            return
        }
        c.connected = true
        val waiters = c.pending.toList()
        c.pending.clear()
        waiters.forEach { openChannel(endpointId, c, it) }
        idleCheck(endpointId, c)
    }

    override fun onDisconnected(endpointId: String) = synchronized(lock) { dropConn(endpointId) }

    override fun onBytes(endpointId: String, bytes: ByteArray) = synchronized(lock) {
        val c = conns[endpointId]?.takeIf { it.connected } ?: return
        val m = NearbyWire.decode(bytes) ?: return
        when {
            m.seq == c.inSeq -> {
                handle(endpointId, c, m)
                c.inSeq++
                while (true) {
                    val next = c.early.remove(c.inSeq) ?: break
                    handle(endpointId, c, next)
                    c.inSeq++
                }
            }
            m.seq > c.inSeq -> {
                c.early[m.seq] = m
                // A gap that never fills: the connection is broken.
                if (c.early.size > MAX_EARLY) {
                    api.disconnect(endpointId)
                    dropConn(endpointId)
                }
            }
            else -> {} // a repeat
        }
    }

    override fun onStream(endpointId: String, payloadId: Long, data: ByteArray) = synchronized(lock) {
        val c = conns[endpointId] ?: return
        val h = c.streamHeaders.remove(payloadId)
        if (h == null) {
            if (c.earlyStreams.size < MAX_EARLY_STREAMS) c.earlyStreams[payloadId] = data
            return
        }
        val link = c.channels[h.first] ?: return
        sink?.streamReceived(link, h.second, data)
        Unit
    }

    // ------------------------------------------------------------ inside

    private fun handle(ep: String, c: Conn, m: NearbyWire.Msg) {
        val key = Key(m.channel, openedByMe = !m.senderOpened)
        when (m.type) {
            NearbyWire.OPEN -> {
                if (!m.senderOpened || key in c.channels) return
                val s = sink ?: return
                val link = s.incoming()
                c.channels[key] = link
                links[link] = Ref(ep, key)
                c.idle?.cancel(false)
            }
            NearbyWire.DATA -> {
                val link = c.channels[key] ?: return
                sink?.received(link, m.body)
            }
            NearbyWire.CLOSE -> {
                val link = c.channels.remove(key) ?: return
                links.remove(link)
                sink?.linkClosed(link, false)
                idleCheck(ep, c)
            }
            NearbyWire.STREAM -> {
                val (tid, pid) = NearbyWire.parseStreamBody(m.body) ?: return
                val early = c.earlyStreams.remove(pid)
                if (early != null) {
                    c.channels[key]?.let { sink?.streamReceived(it, tid, early) }
                } else {
                    c.streamHeaders[pid] = key to tid
                }
            }
        }
    }

    private fun dial(ep: String, identity: ByteArray, link: ULong) {
        val existing = conns[ep]
        if (existing != null) {
            if (existing.connected) openChannel(ep, existing, link) else existing.pending += link
            return
        }
        val c = Conn(identity)
        c.pending += link
        conns[ep] = c
        val me = this.identity ?: return
        api.requestConnection(NearbyWire.info(me, presence.advertiseSession), ep)
    }

    private fun openChannel(ep: String, c: Conn, link: ULong) {
        val key = Key(link.toLong(), openedByMe = true)
        c.channels[key] = link
        links[link] = Ref(ep, key)
        c.idle?.cancel(false)
        msg(ep, c, NearbyWire.OPEN, key)
        sink?.linkOpened(link)
    }

    private fun msg(ep: String, c: Conn, type: Byte, key: Key, body: ByteArray = ByteArray(0)) {
        val payload = NearbyWire.encode(c.outSeq++, type, key.openedByMe, key.channel, body)
        c.queued += payload.size
        api.sendBytes(ep, payload) { ok -> sent(ep, c, payload.size, ok) }
    }

    private fun sent(ep: String, c: Conn, size: Int, ok: Boolean) = synchronized(lock) {
        c.queued -= size
        // A payload that did not go out leaves a gap: the connection is broken.
        if (!ok && conns[ep] === c) {
            api.disconnect(ep)
            dropConn(ep)
        }
    }

    private fun dropConn(ep: String) {
        val c = conns.remove(ep) ?: return
        found.remove(ep)
        c.idle?.cancel(false)
        for (link in c.channels.values) {
            links.remove(link)
            sink?.linkClosed(link, true)
        }
        c.pending.forEach { sink?.connectFailed(it) }
    }

    private fun idleCheck(ep: String, c: Conn) {
        if (c.channels.isNotEmpty() || c.pending.isNotEmpty() || !c.connected) return
        c.idle?.cancel(false)
        c.idle = runCatching {
            timers.schedule({
                synchronized(lock) {
                    if (conns[ep] === c && c.channels.isEmpty() && c.pending.isEmpty()) {
                        api.disconnect(ep)
                        conns.remove(ep)
                    }
                }
            }, idleDisconnectMs, TimeUnit.MILLISECONDS)
        }.getOrNull()
    }

    private fun reportHost(ep: String, info: NearbyWire.Info) {
        if (!info.hosting || ep in reported) return
        reported += ep
        sink?.endpointFound(info.identity, ByteArray(0))
    }

    private fun updateDiscovery() {
        val want = presence.discover || waiting.isNotEmpty()
        if (want && !discovering) api.startDiscovery()
        if (!want && discovering) api.stopDiscovery()
        discovering = want
    }

    private fun ByteArray?.contentEqualsOrNull(other: ByteArray?): Boolean =
        if (this == null || other == null) this == null && other == null else contentEquals(other)

    /** For diagnostics and tests: open Nearby connections and TurnNet links. */
    val connections: Int get() = synchronized(lock) { conns.count { it.value.connected } }
    val openLinks: Int get() = synchronized(lock) { links.size }

    private companion object {
        /** Out-of-order payloads held per connection before it counts as broken. */
        const val MAX_EARLY = 4096
        const val MAX_EARLY_STREAMS = 4
    }
}
