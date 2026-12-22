// An Android app on the published turnnet-android, built as a game would ship
// it: a release build with R8 shrinking on (the library's consumer rules
// must keep JNA and the bindings alive).
import java.util.Properties

plugins {
    id("com.android.application")
}

// The version platform/ publishes (its gradle.properties), so it is set once.
val turnnetVersion: String = Properties().run {
    rootDir.parentFile.resolve("gradle.properties").reader().use { load(it) }
    getProperty("turnnetVersion")
}

android {
    namespace = "dev.turnnet.consumer"
    compileSdk = 37
    defaultConfig {
        applicationId = "dev.turnnet.consumer"
        minSdk = 26
        targetSdk = 37
        versionCode = 1
        versionName = "1"
    }
    buildTypes {
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"))
            // Signed with the debug key so the check can install it.
            signingConfig = signingConfigs.getByName("debug")
        }
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    sourceSets["main"].kotlin.directories.add(file("../common").path)
    packaging {
        // turnnet-kotlin's jar carries a desktop library for JNA; a game app
        // drops it (platform/README.md, "Use it in a game").
        resources.excludes += listOf("linux-*/**", "darwin-*/**", "win32-*/**")
    }
}

dependencies {
    implementation("dev.turnnet:turnnet-android:$turnnetVersion")
}
