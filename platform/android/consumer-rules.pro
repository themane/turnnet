# R8/ProGuard rules that turnnet-android ships to the apps using it
# (consumerProguardFiles). They matter when an app's release build has
# isMinifyEnabled = true; checked by platform/consumer-check.

# JNA: its classes are looked up by name from its native code, and it reads
# Library interfaces, Structure fields and Callback methods by reflection.
-dontwarn java.awt.**
-keep class com.sun.jna.** { *; }
-keep class * implements com.sun.jna.** { *; }
-keep class * extends com.sun.jna.** { *; }

# The UniFFI bindings (generated): the native method names, the RustBuffer
# structures and the callback interfaces must keep their names and fields.
-keep class dev.turnnet.ffi.** { *; }
-keep interface dev.turnnet.ffi.** { *; }
