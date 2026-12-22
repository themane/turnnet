package dev.turnnet.android.wifiaware

import android.content.Context
import android.content.pm.PackageManager
import android.net.wifi.aware.WifiAwareManager
import android.os.Build
import dev.turnnet.android.TurnNetPermissions
import dev.turnnet.ffi.SameRoomKind
import dev.turnnet.sameroom.AwareLinks
import dev.turnnet.sameroom.Unavailable
import java.security.MessageDigest

/** Same room over Wi-Fi Aware (plan P-9): feature detection and the adapter (ROOM-004, ROOM-005). */
object TurnNetWifiAware {
    /** Wi-Fi Aware needs Android 10 (API 29) here: the data-path API TurnNet uses starts there. */
    const val MIN_SDK = 29

    /** `null` when Wi-Fi Aware can run now, else why not. */
    fun status(context: Context): Unavailable? {
        if (Build.VERSION.SDK_INT < MIN_SDK || !context.packageManager.hasSystemFeature(PackageManager.FEATURE_WIFI_AWARE)) {
            return Unavailable.UNSUPPORTED
        }
        val m = context.getSystemService(WifiAwareManager::class.java) ?: return Unavailable.UNSUPPORTED
        if (!m.isAvailable) return Unavailable.TURNED_OFF
        if (TurnNetPermissions.missingForSameRoom(context, SameRoomKind.WIFI_AWARE).isNotEmpty()) return Unavailable.PERMISSIONS
        if (Build.VERSION.SDK_INT >= 31 && (m.availableAwareResources?.availableDataPathsCount ?: 1) < 1) return Unavailable.NO_RESOURCES
        return null
    }

    /** Data paths free now (Android 12+), or `null` when the OS does not say. */
    fun freeDataPaths(context: Context): Int? =
        if (Build.VERSION.SDK_INT >= 31) context.getSystemService(WifiAwareManager::class.java)?.availableAwareResources?.availableDataPathsCount else null

    /** The Aware service name of a game, from its app id (as Nearby's service id). */
    fun serviceName(appId: ByteArray): String {
        val h = MessageDigest.getInstance("SHA-256").digest(appId)
        return "turnnet-" + h.take(12).joinToString("") { "%02x".format(it) }
    }

    /** The link adapter for `startSameRoom(SameRoomKind.WIFI_AWARE, ...)`, or `null` when [status] says no. */
    fun links(context: Context, appId: ByteArray): AwareLinks? {
        if (status(context) != null || Build.VERSION.SDK_INT < MIN_SDK) return null
        return AwareLinks(AndroidAwareApi(context.applicationContext, serviceName(appId)))
    }
}
