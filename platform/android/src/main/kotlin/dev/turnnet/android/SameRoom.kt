package dev.turnnet.android

import android.content.Context
import com.google.android.gms.common.ConnectionResult
import com.google.android.gms.common.GoogleApiAvailability
import dev.turnnet.PlatformLinkAdapter
import dev.turnnet.android.nearby.TurnNetNearby
import dev.turnnet.android.wifiaware.TurnNetWifiAware
import dev.turnnet.ffi.SameRoomKind
import dev.turnnet.sameroom.Choice
import dev.turnnet.sameroom.Fallback
import dev.turnnet.sameroom.Unavailable

/**
 * Picks the same-room transport (Decisions ROOM-001, ROOM-003, MODE-005):
 * Nearby first; Wi-Fi Aware when Nearby is unsupported, unavailable,
 * blocked by permissions, or failed at session start. Chosen explicitly,
 * never raced. When neither can run, a clear reason for each (ROOM-005).
 */
object SameRoom {
    fun nearbyStatus(context: Context): Unavailable? {
        when (GoogleApiAvailability.getInstance().isGooglePlayServicesAvailable(context)) {
            ConnectionResult.SUCCESS -> {}
            ConnectionResult.SERVICE_MISSING, ConnectionResult.SERVICE_INVALID -> return Unavailable.UNSUPPORTED
            else -> return Unavailable.TURNED_OFF // disabled, updating, out of date
        }
        if (TurnNetPermissions.missingForSameRoom(context, SameRoomKind.NEARBY).isNotEmpty()) return Unavailable.PERMISSIONS
        return null
    }

    fun status(context: Context, kind: SameRoomKind): Unavailable? = when (kind) {
        SameRoomKind.NEARBY -> nearbyStatus(context)
        SameRoomKind.WIFI_AWARE -> TurnNetWifiAware.status(context)
    }

    /**
     * The transport to use. Pass [nearbyFailed] after a Nearby session failed
     * to start, to fall back to Wi-Fi Aware.
     */
    fun choose(context: Context, nearbyFailed: Boolean = false): Choice =
        Fallback.choose(nearbyStatus(context), TurnNetWifiAware.status(context), nearbyFailed)

    /** The adapter for [kind] here, or `null` when it cannot run (see [why]). */
    fun adapter(context: Context, kind: SameRoomKind, appId: ByteArray): PlatformLinkAdapter? {
        if (status(context, kind) != null) return null
        return when (kind) {
            SameRoomKind.NEARBY -> TurnNetNearby.links(context, appId)
            SameRoomKind.WIFI_AWARE -> TurnNetWifiAware.links(context, appId)
        }
    }

    /** Why [kind] cannot run here, in words, or `null` when it can. */
    fun why(context: Context, kind: SameRoomKind): String? = status(context, kind)?.let { u ->
        when (u) {
            Unavailable.UNSUPPORTED -> if (kind == SameRoomKind.NEARBY) "Google Play services is not on this device" else
                "this device has no Wi-Fi Aware (or runs Android below 10)"
            Unavailable.TURNED_OFF -> if (kind == SameRoomKind.NEARBY) "Google Play services is disabled or out of date" else
                "Wi-Fi Aware is off (turn Wi-Fi on; location may be needed on some phones)"
            Unavailable.PERMISSIONS -> "permissions missing: " +
                TurnNetPermissions.missingForSameRoom(context, kind).joinToString { it.substringAfterLast('.') }
            Unavailable.NO_RESOURCES -> "no Wi-Fi Aware data path is free on this device"
        }
    }
}
