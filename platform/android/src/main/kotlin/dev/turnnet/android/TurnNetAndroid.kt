package dev.turnnet.android

import dev.turnnet.TurnNet

/** Android entry points of TurnNet. M22 adds the network and lifecycle helpers. */
object TurnNetAndroid {
    /** The native library's version; loading it proves the ABI's library is in the APK. */
    fun nativeVersion(): String = TurnNet.version()
}
