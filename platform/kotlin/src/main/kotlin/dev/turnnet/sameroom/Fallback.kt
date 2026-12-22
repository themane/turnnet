package dev.turnnet.sameroom

import dev.turnnet.ffi.SameRoomKind

/** Why a same-room transport cannot run on this device (ROOM-005: a clear reason, never a hang). */
enum class Unavailable {
    /** The phone has no such hardware or OS support (no Play services; no `FEATURE_WIFI_AWARE`). */
    UNSUPPORTED,
    /** Supported, but off now (Wi-Fi off for Aware; Play services out of date). */
    TURNED_OFF,
    /** Runtime permissions not granted. */
    PERMISSIONS,
    /** Wi-Fi Aware: no data path free (the phone holds a few, other apps may use them). */
    NO_RESOURCES,
}

/** The transport chosen, or why none can run. */
sealed interface Choice {
    data class Use(val kind: SameRoomKind) : Choice
    data class None(val nearby: Unavailable, val aware: Unavailable) : Choice
}

/**
 * Decisions ROOM-001, ROOM-003, MODE-005: Nearby first; Wi-Fi Aware when
 * Nearby is unsupported, unavailable, blocked by permissions, or failed at
 * session start ([nearbyFailed]). Chosen once, explicitly; transports are
 * never raced.
 */
object Fallback {
    fun choose(nearby: Unavailable?, aware: Unavailable?, nearbyFailed: Boolean = false): Choice = when {
        nearby == null && !nearbyFailed -> Choice.Use(SameRoomKind.NEARBY)
        aware == null -> Choice.Use(SameRoomKind.WIFI_AWARE)
        else -> Choice.None(nearby ?: Unavailable.TURNED_OFF, aware)
    }
}
