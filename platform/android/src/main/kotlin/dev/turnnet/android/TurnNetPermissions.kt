package dev.turnnet.android

import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import dev.turnnet.ffi.PlayProfile
import dev.turnnet.ffi.SameRoomKind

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
        // Same room: see requiredForSameRoom (it depends on the transport).
        PlayProfile.SAME_ROOM -> emptyList()
    }

    /** The ones of [required] not granted yet. */
    fun missing(context: Context, profile: PlayProfile): List<String> =
        required(profile).filter { context.checkSelfPermission(it) != PackageManager.PERMISSION_GRANTED }

    /**
     * Runtime permissions of a same-room transport on [sdk]. The library's
     * manifest does not declare them (a LAN-only game should not ask for
     * Bluetooth or location); an app that plays in the same room declares
     * them, with `ACCESS_WIFI_STATE` and `CHANGE_WIFI_STATE`, and on API ≤ 30
     * `BLUETOOTH` and `BLUETOOTH_ADMIN` (see the sample app's manifest).
     */
    fun requiredForSameRoom(kind: SameRoomKind, sdk: Int = Build.VERSION.SDK_INT): List<String> = when (kind) {
        SameRoomKind.NEARBY -> when {
            sdk >= 33 -> listOf(BLUETOOTH_SCAN, BLUETOOTH_ADVERTISE, BLUETOOTH_CONNECT, NEARBY_WIFI_DEVICES)
            sdk >= 31 -> listOf(BLUETOOTH_SCAN, BLUETOOTH_ADVERTISE, BLUETOOTH_CONNECT, ACCESS_FINE_LOCATION)
            sdk >= 29 -> listOf(ACCESS_FINE_LOCATION)
            else -> listOf(ACCESS_COARSE_LOCATION)
        }
        // Wi-Fi Aware (M27): nearby-Wi-Fi permission from 33, location before.
        SameRoomKind.WIFI_AWARE -> if (sdk >= 33) listOf(NEARBY_WIFI_DEVICES) else listOf(ACCESS_FINE_LOCATION)
    }

    fun missingForSameRoom(context: Context, kind: SameRoomKind): List<String> =
        requiredForSameRoom(kind).filter { context.checkSelfPermission(it) != PackageManager.PERMISSION_GRANTED }

    const val BLUETOOTH_SCAN = "android.permission.BLUETOOTH_SCAN"
    const val BLUETOOTH_ADVERTISE = "android.permission.BLUETOOTH_ADVERTISE"
    const val BLUETOOTH_CONNECT = "android.permission.BLUETOOTH_CONNECT"
    const val NEARBY_WIFI_DEVICES = "android.permission.NEARBY_WIFI_DEVICES"
    const val ACCESS_FINE_LOCATION = "android.permission.ACCESS_FINE_LOCATION"
    const val ACCESS_COARSE_LOCATION = "android.permission.ACCESS_COARSE_LOCATION"
}
