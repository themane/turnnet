package dev.turnnet.android

import dev.turnnet.ffi.PlayProfile
import dev.turnnet.ffi.SameRoomKind
import dev.turnnet.ffi.SessionState
import dev.turnnet.ffi.Snapshot
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertTrue
import org.junit.Test

/** JVM unit tests of the Android helpers' rules (no device needed). */
class RulesTest {
    private fun snap(state: SessionState, host: String?, me: String?) =
        Snapshot(state, null, emptyList(), host, me, null, emptyList())

    @Test
    fun multicastOnlyWhileDiscoveringOrHostingOnTheLan() {
        val lan = PlayProfile.LOCAL_LAN
        assertTrue(MulticastLockKeeper.needsMulticast(lan, snap(SessionState.DISCOVERING, null, null)))
        assertTrue(MulticastLockKeeper.needsMulticast(lan, snap(SessionState.HOSTING, "a", "a")))
        assertTrue(MulticastLockKeeper.needsMulticast(lan, snap(SessionState.CONNECTED_HOST, "a", "a")))
        // A host that became host by migration advertises too.
        assertTrue(MulticastLockKeeper.needsMulticast(lan, snap(SessionState.HOST_SUSPECTED, "a", "a")))
        assertFalse(MulticastLockKeeper.needsMulticast(lan, snap(SessionState.CONNECTED_CLIENT, "a", "b")))
        assertFalse(MulticastLockKeeper.needsMulticast(lan, snap(SessionState.JOINING, null, null)))
        assertFalse(MulticastLockKeeper.needsMulticast(lan, snap(SessionState.IDLE, null, null)))
        assertFalse(MulticastLockKeeper.needsMulticast(lan, snap(SessionState.ENDED, "a", "a")))
        assertFalse(MulticastLockKeeper.needsMulticast(lan, snap(SessionState.LEAVING, "a", "a")))
        // Never on the Internet profile (no mDNS there).
        assertFalse(MulticastLockKeeper.needsMulticast(PlayProfile.INTERNET, snap(SessionState.DISCOVERING, null, null)))
        assertFalse(MulticastLockKeeper.needsMulticast(PlayProfile.INTERNET, snap(SessionState.HOSTING, "a", "a")))
    }

    @Test
    fun localNetworkPermissionFromAndroid17() {
        for (p in listOf(PlayProfile.LOCAL_LAN, PlayProfile.INTERNET)) {
            assertEquals(emptyList(), TurnNetPermissions.required(p, 36))
            assertEquals(listOf(TurnNetPermissions.ACCESS_LOCAL_NETWORK), TurnNetPermissions.required(p, 37))
        }
        assertEquals(emptyList(), TurnNetPermissions.required(PlayProfile.LOCAL_LAN, 26))
        assertEquals(emptyList(), TurnNetPermissions.required(PlayProfile.SAME_ROOM, 37))
    }

    @Test
    fun sameRoomPermissionsByVersion() {
        val n = SameRoomKind.NEARBY
        assertEquals(listOf(TurnNetPermissions.ACCESS_COARSE_LOCATION), TurnNetPermissions.requiredForSameRoom(n, 26))
        assertEquals(listOf(TurnNetPermissions.ACCESS_FINE_LOCATION), TurnNetPermissions.requiredForSameRoom(n, 29))
        assertTrue(TurnNetPermissions.BLUETOOTH_SCAN in TurnNetPermissions.requiredForSameRoom(n, 31))
        assertTrue(TurnNetPermissions.ACCESS_FINE_LOCATION in TurnNetPermissions.requiredForSameRoom(n, 32))
        val t = TurnNetPermissions.requiredForSameRoom(n, 33)
        assertTrue(TurnNetPermissions.NEARBY_WIFI_DEVICES in t && TurnNetPermissions.ACCESS_FINE_LOCATION !in t)
        assertEquals(listOf(TurnNetPermissions.ACCESS_FINE_LOCATION), TurnNetPermissions.requiredForSameRoom(SameRoomKind.WIFI_AWARE, 26))
        assertEquals(listOf(TurnNetPermissions.NEARBY_WIFI_DEVICES), TurnNetPermissions.requiredForSameRoom(SameRoomKind.WIFI_AWARE, 37))
    }
}
