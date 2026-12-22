package dev.turnnet.android

import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import dev.turnnet.ffi.PlayProfile

/**
 * Runtime permissions TurnNet needs (plan P-4). Install-time permissions
 * (`INTERNET`, `ACCESS_NETWORK_STATE`, `CHANGE_WIFI_MULTICAST_STATE`) come
 * with the library's manifest. The app asks for the runtime ones with its
 * own UI before it starts a session.
 */
object TurnNetPermissions {
    /** `android.permission.ACCESS_LOCAL_NETWORK`: a runtime permission from Android 17 (API 37). */
    const val ACCESS_LOCAL_NETWORK = "android.permission.ACCESS_LOCAL_NETWORK"
    const val LOCAL_NETWORK_SDK = 37

    /**
     * What [profile] needs on [sdk]. Local LAN talks to devices on the local
     * network, which Android 17 guards. The Internet profile works without
     * it, through relays, but direct paths to players on the same network
     * need it, so it is asked for too.
     */
    fun required(profile: PlayProfile, sdk: Int = Build.VERSION.SDK_INT): List<String> = when (profile) {
        PlayProfile.LOCAL_LAN, PlayProfile.INTERNET ->
            if (sdk >= LOCAL_NETWORK_SDK) listOf(ACCESS_LOCAL_NETWORK) else emptyList()
        // Same room: the transport's own permissions (M25).
        PlayProfile.SAME_ROOM -> emptyList()
    }

    /** The ones of [required] not granted yet. */
    fun missing(context: Context, profile: PlayProfile): List<String> =
        required(profile).filter { context.checkSelfPermission(it) != PackageManager.PERMISSION_GRANTED }
}
