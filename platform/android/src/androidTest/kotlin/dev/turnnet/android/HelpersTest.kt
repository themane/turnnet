package dev.turnnet.android

import androidx.lifecycle.Lifecycle as AndroidLifecycle
import androidx.lifecycle.LifecycleOwner
import androidx.lifecycle.LifecycleRegistry
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import dev.turnnet.GameAdapter
import dev.turnnet.Next
import dev.turnnet.TurnNet
import dev.turnnet.TurnNetRuntime
import dev.turnnet.ffi.ActionResult
import dev.turnnet.ffi.ClientOptions
import dev.turnnet.ffi.CreateOptions
import dev.turnnet.ffi.JoinPolicy
import dev.turnnet.ffi.Lifecycle
import dev.turnnet.ffi.PlayProfile
import dev.turnnet.ffi.SessionEvent
import java.io.FileInputStream
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertTrue
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Test
import org.junit.runner.RunWith

/** M22: the Android helpers on a device or emulator (plan P-4, P-5). */
@RunWith(AndroidJUnit4::class)
class HelpersTest {
    private val ctx = InstrumentationRegistry.getInstrumentation().targetContext
    private val app = "turnnet.android.test".toByteArray()

    private object Accept : GameAdapter {
        override fun validateAndApply(actor: String, action: ByteArray, state: ByteArray) = ActionResult.Accepted(action)
    }

    private fun shell(cmd: String): String {
        val fd = InstrumentationRegistry.getInstrumentation().uiAutomation.executeShellCommand(cmd)
        return FileInputStream(fd.fileDescriptor).bufferedReader().use { it.readText() }.also { fd.close() }
    }

    private class Owner : LifecycleOwner {
        val registry = LifecycleRegistry.createUnsafe(this)
        override val lifecycle: AndroidLifecycle get() = registry
    }

    @Test
    fun lifecycleBridgeReportsForegroundAndBackground() = runBlocking {
        val rt = TurnNetRuntime.start(TurnNet.localLan(bind = "127.0.0.1:0"))
        val s = rt.createSession(CreateOptions(2u, ByteArray(0), JoinPolicy.OPEN, app, ByteArray(0)), Accept)
        val seen = mutableListOf<Lifecycle>()
        val owner = Owner().apply { registry.currentState = AndroidLifecycle.State.CREATED }
        val bridge = LifecycleBridge { seen += it; s.setLifecycle(it) }.also { it.attach(owner) }
        owner.registry.currentState = AndroidLifecycle.State.RESUMED
        owner.registry.currentState = AndroidLifecycle.State.CREATED
        owner.registry.currentState = AndroidLifecycle.State.STARTED
        assertEquals(listOf(Lifecycle.BACKGROUND, Lifecycle.FOREGROUND, Lifecycle.BACKGROUND, Lifecycle.FOREGROUND), seen)
        bridge.close()
        owner.registry.currentState = AndroidLifecycle.State.CREATED
        assertEquals(4, seen.size, "no reports after close")
        // A closed session is not an error for the bridge.
        s.abort()
        val late = LifecycleBridge(s::setLifecycle).also { it.attach(owner) }
        assertEquals(Lifecycle.BACKGROUND, late.reported)
        late.close(); s.close(); rt.shutdown(); rt.close()
    }

    @Test
    fun multicastLockOnlyOnTheLanHost() = runBlocking {
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
        val hostRt = TurnNetRuntime.start(TurnNet.localLan(bind = "127.0.0.1:0"))
        val host = hostRt.createSession(CreateOptions(2u, ByteArray(0), JoinPolicy.OPEN, app, ByteArray(0)), Accept)
        val keep = TurnNetAndroid.keepMulticast(ctx, hostRt, host, scope)
        withTimeout(10_000) { while (!keep.isHeld) delay(20) }
        host.createInvite()
        var invite: ByteArray? = null
        while (invite == null) invite = ((host.nextEvent(10_000) as Next.Item).value as? SessionEvent.InviteCreated)?.invite
        val memberRt = TurnNetRuntime.start(TurnNet.localLan(bind = "127.0.0.1:0"))
        val member = memberRt.joinInvite(ClientOptions(app, ByteArray(0)), invite, Accept)
        val keepMember = TurnNetAndroid.keepMulticast(ctx, memberRt, member, scope)
        member.awaitSnapshot { it.info != null }
        delay(200)
        assertFalse(keepMember.isHeld, "a member does not advertise")
        assertTrue(keep.isHeld)
        keep.close()
        assertFalse(keep.isHeld, "released on close")
        keepMember.close()
        listOf(host, member).forEach { it.close() }
        listOf(hostRt, memberRt).forEach { it.shutdown(); it.close() }
        scope.cancel()
    }

    @Test
    fun networkWatcherCallsNetworkChanged() = runBlocking {
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
        val rt = TurnNetRuntime.start(TurnNet.localLan())
        val w = TurnNetAndroid.watchNetwork(ctx, rt, scope)
        // Registering reports the current network once.
        withTimeout(10_000) { while (w.changes < 1) delay(50) }
        val before = w.changes
        shell("svc wifi disable")
        shell("svc data disable")
        try {
            withTimeout(30_000) { while (w.changes <= before) delay(100) }
        } finally {
            shell("svc wifi enable")
            shell("svc data enable")
        }
        withTimeout(60_000) { while (w.transport == "none") delay(200) }
        w.close()
        rt.shutdown(); rt.close(); scope.cancel()
    }

    @Test
    fun localNetworkPermissionIsAskedForOnAndroid17() {
        val missing = TurnNetPermissions.missing(ctx, PlayProfile.LOCAL_LAN)
        if (android.os.Build.VERSION.SDK_INT >= 37) {
            val granted = ctx.checkSelfPermission(TurnNetPermissions.ACCESS_LOCAL_NETWORK) == 0
            assertEquals(!granted, TurnNetPermissions.ACCESS_LOCAL_NETWORK in missing)
        } else {
            assertTrue(missing.isEmpty())
        }
    }

    /** ROOM-005: a device without Wi-Fi Aware (the emulator) gets a clear reason at once, never a hang. */
    @Test
    fun sameRoomUnavailabilityIsReportedQuickly() {
        val t0 = System.currentTimeMillis()
        val aware = dev.turnnet.android.wifiaware.TurnNetWifiAware.status(ctx)
        val why = SameRoom.why(ctx, dev.turnnet.ffi.SameRoomKind.WIFI_AWARE)
        val choice = SameRoom.choose(ctx)
        assertTrue(System.currentTimeMillis() - t0 < 2_000, "answered at once")
        if (!ctx.packageManager.hasSystemFeature(android.content.pm.PackageManager.FEATURE_WIFI_AWARE)) {
            assertEquals(dev.turnnet.sameroom.Unavailable.UNSUPPORTED, aware)
            assertTrue(why!!.contains("Wi-Fi Aware"), why)
            assertEquals(null, SameRoom.adapter(ctx, dev.turnnet.ffi.SameRoomKind.WIFI_AWARE, app))
        }
        // Either Nearby is usable here, or the choice names a reason for both.
        assertTrue(choice is dev.turnnet.sameroom.Choice.Use || choice is dev.turnnet.sameroom.Choice.None, "$choice")
    }
}
