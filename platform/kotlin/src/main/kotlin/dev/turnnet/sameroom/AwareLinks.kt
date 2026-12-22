package dev.turnnet.sameroom

import dev.turnnet.PlatformLinkAdapter
import dev.turnnet.ffi.PlatformEvents
import dev.turnnet.ffi.PlatformPresence
import java.nio.ByteBuffer
import java.security.SecureRandom

/**
 * The Wi-Fi Aware link adapter (plan P-9; Decisions ROOM-003, ROOM-004):
 * direct peer-to-peer, not LAN. Used when Nearby is unsupported,
 * unavailable, blocked or fails (choose it with `SameRoom` on Android).
 *
 * - Publishes its identity while in a session (host flag while hosting);
 *   subscribes while the app discovers or a link must be opened to an
 *   identity not seen yet. Only hosts are reported to TurnNet.
 * - A link to a device: the dialer sends a connect request with a fresh
 *   passphrase over discovery; the remote answers as data-path responder,
 *   the dialer as initiator (Spec §50.2), then a TCP socket on that path.
 *   One data path per pair of devices (phones have few) carries every
 *   TurnNet link between them as a channel, framed as on Nearby
 *   (protocol.md §6.5) with a length prefix.
 */
class AwareLinks(
    private val api: AwareApi,
    private val maxQueuedBytes: Long = 8L * 1024 * 1024,
    /** A data path with no link left is released after this long (phones have few). */
    private val idleReleaseMs: Long = 10_000,
) : PlatformLinkAdapter, AwareListener {
    private data class Key(val channel: Long, val openedByMe: Boolean)
    private data class Ref(val conn: Conn, val key: Key)

    private inner class Conn(val identity: ByteArray) {
        val id: String get() = hex(identity)
        var socket: AwareSocket? = null
        val channels = HashMap<Key, ULong>()
        val pending = mutableListOf<ULong>()
        var closed = false
        var idle: java.util.concurrent.ScheduledFuture<*>? = null
        // The frame being read: its 4-byte length, then its body.
        val head = ByteArray(4)
        var headFill = 0
        var body: ByteArray? = null
        var bodyFill = 0
    }

    private val lock = Any()
    private val random = SecureRandom()
    private var identity: ByteArray? = null
    private var sink: LinkSink? = null
    private var presence = PlatformPresence(false, false, false)
    private var published: ByteArray? = null
    private var subscribed = false
    /** Discovered peers by identity (hex), and what they advertised. */
    private val peers = HashMap<String, Pair<AwarePeer, NearbyWire.Info>>()
    private val reported = HashSet<String>()
    private val conns = HashMap<String, Conn>()
    private val links = HashMap<ULong, Ref>()
    private val waiting = HashMap<String, MutableList<ULong>>()
    private val timers = java.util.concurrent.Executors.newSingleThreadScheduledExecutor { r ->
        Thread(r, "turnnet-aware-idle").apply { isDaemon = true }
    }

    init {
        api.setListener(this)
    }

    override fun start(identity: ByteArray, events: PlatformEvents) = startWith(identity, EventsSink(events))

    fun startWith(identity: ByteArray, sink: LinkSink) = synchronized(lock) {
        this.identity = identity
        this.sink = sink
    }

    override fun presence(presence: PlatformPresence) {
        synchronized(lock) {
            this.presence = presence
            val id = identity ?: return
            val want = if (presence.advertiseSession || presence.inSession) NearbyWire.info(id, presence.advertiseSession) else null
            val same = (want == null && published == null) || (want != null && published?.contentEquals(want) == true)
            if (!same) {
                if (want != null) api.publish(want) else api.stopPublish()
                published = want
            }
            if (!presence.discover) reported.clear()
            updateSubscribe()
            if (presence.discover) for ((id2, p) in peers) reportHost(id2, p.second)
        }
    }

    override fun connect(link: ULong, identity: ByteArray, address: ByteArray) {
        synchronized(lock) {
            val id = hex(identity)
            val c = conns[id]
            if (c != null) {
                if (c.socket != null) openChannel(c, link) else c.pending += link
                return
            }
            val p = peers[id]
            if (p == null) {
                waiting.getOrPut(id) { mutableListOf() } += link
                updateSubscribe()
                return
            }
            dial(id, identity, p.first, link)
        }
    }

    override fun send(link: ULong, bytes: ByteArray): Boolean = synchronized(lock) {
        val ref = links[link] ?: return false
        written(ref.conn, NearbyWire.DATA, ref.key, bytes)
    }

    override fun sendStream(link: ULong, transferId: ByteArray, bytes: ByteArray): Boolean = synchronized(lock) {
        val ref = links[link] ?: return false
        written(ref.conn, NearbyWire.STREAM, ref.key, transferId + bytes)
    }

    /** A frame on the connection's socket; a socket that cannot take it is broken: drop it. */
    private fun written(c: Conn, type: Byte, key: Key, body: ByteArray): Boolean {
        val s = c.socket ?: return false
        if (frame(s, type, key, body)) return true
        s.close()
        drop(c.id, c, true)
        return false
    }

    override fun close(link: ULong) {
        synchronized(lock) {
            for (l in waiting.values) l.remove(link)
            waiting.values.removeAll { it.isEmpty() }
            conns.values.forEach { it.pending.remove(link) }
            val ref = links.remove(link) ?: return
            ref.conn.channels.remove(ref.key)
            ref.conn.socket?.let { frame(it, NearbyWire.CLOSE, ref.key, ByteArray(0)) }
            idleCheck(ref.conn)
        }
    }

    /** Releases a data path once no link has used it for [idleReleaseMs]. */
    private fun idleCheck(c: Conn) {
        if (c.channels.isNotEmpty() || c.pending.isNotEmpty() || c.socket == null) return
        c.idle?.cancel(false)
        c.idle = runCatching {
            timers.schedule({
                synchronized(lock) {
                    if (conns[c.id] === c && c.channels.isEmpty() && c.pending.isEmpty()) {
                        c.socket?.close()
                        drop(c.id, c, false)
                    }
                }
            }, idleReleaseMs, java.util.concurrent.TimeUnit.MILLISECONDS)
        }.getOrNull()
    }

    override fun stop() {
        synchronized(lock) {
            api.stopAll()
            for (c in conns.values) c.socket?.close()
            conns.clear()
            timers.shutdownNow()
            links.clear()
            waiting.clear()
            peers.clear()
            published = null
            subscribed = false
            sink = null
        }
    }

    // ------------------------------------------------------------ Aware's side

    override fun onDiscovered(peer: AwarePeer, info: ByteArray) {
        synchronized(lock) {
            val i = NearbyWire.parseInfo(info) ?: return
            if (identity?.contentEquals(i.identity) == true) return
            val id = hex(i.identity)
            peers[id] = peer to i
            waiting.remove(id)?.forEach { dial(id, i.identity, peer, it) }
            updateSubscribe()
            if (presence.discover) reportHost(id, i)
        }
    }

    override fun onLost(peer: AwarePeer) {
        synchronized(lock) {
            val e = peers.entries.firstOrNull { it.value.first == peer } ?: return
            peers.remove(e.key)
            if (reported.remove(e.key)) sink?.endpointLost(e.value.second.identity, ByteArray(0))
        }
    }

    /** A connect request: `"TNAQ"`, the dialer's identity (16), then its passphrase. */
    override fun onMessage(peer: AwarePeer, bytes: ByteArray) {
        synchronized(lock) {
            if (bytes.size < 4 + 16 + 8 || !bytes.copyOfRange(0, 4).contentEquals(REQUEST)) return
            val theirs = bytes.copyOfRange(4, 20)
            val pass = String(bytes, 20, bytes.size - 20, Charsets.UTF_8)
            val id = hex(theirs)
            if (sink == null || conns[id]?.socket != null) return
            val mine = conns[id]
            // Both sides dialing at once: one data path, not two. The dial of
            // the smaller identity wins; the other side answers it instead
            // (its own request then fails unseen).
            if (mine != null && mine.pending.isNotEmpty() && hex(identity ?: return) < id) return
            val c = conns.getOrPut(id) { Conn(theirs) }
            api.respond(peer, pass, up = { s -> up(id, c, s) }, failed = { failed(id, c) })
        }
    }

    // ------------------------------------------------------------ inside

    private fun dial(id: String, identity: ByteArray, peer: AwarePeer, link: ULong) {
        val c = conns.getOrPut(id) { Conn(identity) }
        c.pending += link
        if (c.pending.size > 1) return // already dialing
        val me = this.identity ?: return
        val pass = ByteArray(12).also(random::nextBytes).joinToString("") { "%02x".format(it) }
        api.sendMessage(peer, REQUEST + me + pass.toByteArray(Charsets.UTF_8))
        api.initiate(peer, pass, up = { s -> up(id, c, s) }, failed = { failed(id, c) })
    }

    private fun up(id: String, c: Conn, s: AwareSocket) = synchronized(lock) {
        if (conns[id] !== c || c.socket != null) {
            s.close()
            return
        }
        c.socket = s
        s.onBytes { b -> synchronized(lock) { read(c, b) } }
        s.onClosed { failed -> synchronized(lock) { drop(id, c, failed) } }
        val waiters = c.pending.toList()
        c.pending.clear()
        waiters.forEach { openChannel(c, it) }
    }

    private fun failed(id: String, c: Conn) = synchronized(lock) {
        if (conns[id] !== c || c.socket != null) return
        conns.remove(id)
        peers.remove(id) // stale handle: discover it again next time
        c.pending.forEach { sink?.connectFailed(it) }
        c.pending.clear()
    }

    private fun drop(id: String, c: Conn, failed: Boolean) {
        if (c.closed) return
        c.closed = true
        if (conns[id] === c) conns.remove(id)
        for (link in c.channels.values) {
            links.remove(link)
            sink?.linkClosed(link, failed)
        }
        c.channels.clear()
    }

    private fun openChannel(c: Conn, link: ULong) {
        c.idle?.cancel(false)
        val key = Key(link.toLong(), openedByMe = true)
        c.channels[key] = link
        links[link] = Ref(c, key)
        sink?.linkOpened(link)
        written(c, NearbyWire.OPEN, key, ByteArray(0))
    }

    /** `[len u32][message]`, the message as on Nearby (sequence 0: TCP keeps order). */
    private fun frame(s: AwareSocket, type: Byte, key: Key, body: ByteArray): Boolean {
        val m = NearbyWire.encode(0, type, key.openedByMe, key.channel, body)
        return s.write(ByteBuffer.allocate(4 + m.size).putInt(m.size).put(m).array())
    }

    /** Reads `[len u32][message]` frames as bytes arrive, without copying what came before. */
    private fun read(c: Conn, bytes: ByteArray) {
        var off = 0
        while (off < bytes.size) {
            val body = c.body
            if (body == null) {
                val n = minOf(4 - c.headFill, bytes.size - off)
                System.arraycopy(bytes, off, c.head, c.headFill, n)
                c.headFill += n
                off += n
                if (c.headFill < 4) return
                val len = ByteBuffer.wrap(c.head).int
                if (len < NearbyWire.HEADER || len > MAX_MESSAGE) {
                    c.socket?.close()
                    return
                }
                c.body = ByteArray(len)
                c.bodyFill = 0
                c.headFill = 0
            } else {
                val n = minOf(body.size - c.bodyFill, bytes.size - off)
                System.arraycopy(bytes, off, body, c.bodyFill, n)
                c.bodyFill += n
                off += n
                if (c.bodyFill == body.size) {
                    c.body = null
                    NearbyWire.decode(body)?.let { handle(c, it) }
                }
            }
        }
    }

    private fun handle(c: Conn, m: NearbyWire.Msg) {
        val key = Key(m.channel, openedByMe = !m.senderOpened)
        when (m.type) {
            NearbyWire.OPEN -> {
                if (!m.senderOpened || key in c.channels) return
                val link = sink?.incoming() ?: return
                c.channels[key] = link
                links[link] = Ref(c, key)
                c.idle?.cancel(false)
            }
            NearbyWire.DATA -> c.channels[key]?.let { sink?.received(it, m.body) }
            NearbyWire.CLOSE -> {
                val link = c.channels.remove(key) ?: return
                links.remove(link)
                sink?.linkClosed(link, false)
                idleCheck(c)
            }
            NearbyWire.STREAM -> {
                if (m.body.size < 16) return
                c.channels[key]?.let { sink?.streamReceived(it, m.body.copyOfRange(0, 16), m.body.copyOfRange(16, m.body.size)) }
            }
        }
    }

    private fun reportHost(id: String, info: NearbyWire.Info) {
        if (!info.hosting || id in reported) return
        reported += id
        sink?.endpointFound(info.identity, ByteArray(0))
    }

    private fun updateSubscribe() {
        val want = presence.discover || waiting.isNotEmpty()
        if (want && !subscribed) api.subscribe()
        if (!want && subscribed) api.stopSubscribe()
        subscribed = want
    }

    val openLinks: Int get() = synchronized(lock) { links.size }
    val dataPaths: Int get() = synchronized(lock) { conns.values.count { it.socket != null } }

    private companion object {
        val REQUEST = byteArrayOf('T'.code.toByte(), 'N'.code.toByte(), 'A'.code.toByte(), 'Q'.code.toByte())
        /** A whole 16 MiB state frame plus headers. */
        const val MAX_MESSAGE = 17 * 1024 * 1024
    }
}
