package dev.turnnet.android

import android.content.Context
import dev.turnnet.PlatformLinkAdapter
import dev.turnnet.android.nearby.TurnNetNearby
import dev.turnnet.ffi.SameRoomKind

/**
 * Picks the same-room transport (Decisions ROOM-001, ROOM-003, MODE-005):
 * Nearby first; Wi-Fi Aware when Nearby is unsupported, unavailable or
 * blocked by permissions (M27). The profile is chosen explicitly, never raced.
 */
object SameRoom {
    /** The adapter for [kind] on this device, or `null` when it cannot run here (see [why]). */
    fun adapter(context: Context, kind: SameRoomKind, appId: ByteArray): PlatformLinkAdapter? {
        if (why(context, kind) != null) return null
        return when (kind) {
            SameRoomKind.NEARBY -> TurnNetNearby.links(context, appId)
            SameRoomKind.WIFI_AWARE -> null
        }
    }

    /** Why [kind] cannot run here, or `null` when it can. A clear reason, never a hang (ROOM-005). */
    fun why(context: Context, kind: SameRoomKind): String? = when (kind) {
        SameRoomKind.NEARBY -> when {
            !TurnNetNearby.isAvailable(context) -> "Google Play services is not available"
            TurnNetPermissions.missingForSameRoom(context, kind).isNotEmpty() ->
                "permissions missing: " + TurnNetPermissions.missingForSameRoom(context, kind).joinToString { it.substringAfterLast('.') }
            else -> null
        }
        SameRoomKind.WIFI_AWARE -> "the Wi-Fi Aware adapter comes in M27"
    }
}
