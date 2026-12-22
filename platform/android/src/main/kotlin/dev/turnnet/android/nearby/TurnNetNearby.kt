package dev.turnnet.android.nearby

import android.content.Context
import com.google.android.gms.common.ConnectionResult
import com.google.android.gms.common.GoogleApiAvailability
import dev.turnnet.sameroom.NearbyLinks
import java.security.MessageDigest

/** Same room over Google Nearby (plan P-8): availability and the adapter. */
object TurnNetNearby {
    /** Nearby needs Google Play services on the device (plan §6). */
    fun isAvailable(context: Context): Boolean =
        GoogleApiAvailability.getInstance().isGooglePlayServicesAvailable(context) == ConnectionResult.SUCCESS

    /**
     * The Nearby service id of a game: derived from its app id, so devices
     * of other games (and other versions with another app id) never see it.
     */
    fun serviceId(appId: ByteArray): String {
        val h = MessageDigest.getInstance("SHA-256").digest(appId)
        return "turnnet-" + h.take(12).joinToString("") { "%02x".format(it) }
    }

    /**
     * The link adapter for `TurnNetRuntime.startSameRoom(SameRoomKind.NEARBY, ...)`,
     * or `null` when Nearby is not available here (then try Wi-Fi Aware, ROOM-003).
     * Ask for [dev.turnnet.android.TurnNetPermissions.missingForSameRoom] first.
     */
    fun links(context: Context, appId: ByteArray): NearbyLinks? {
        if (!isAvailable(context)) return null
        return NearbyLinks(GmsNearbyApi(context, serviceId(appId)))
    }
}
