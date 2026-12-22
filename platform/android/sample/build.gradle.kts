// The TurnNet sample and test app (Spec §62.1, plan M22): a diagnostics
// screen, and an automation mode for the adb device scripts that plays the
// same counter game as the desktop `turnnet-peer`.
plugins {
    id("com.android.application")
}

android {
    namespace = "dev.turnnet.sample"
    compileSdk = 37
    defaultConfig {
        applicationId = "dev.turnnet.sample"
        minSdk = 26
        targetSdk = 37
        versionCode = 1
        versionName = "0.1.0"
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    packaging {
        resources.excludes += listOf("linux-*/**", "darwin-*/**", "win32-*/**")
    }
}

dependencies {
    implementation(project(":turnnet-android"))
    implementation("androidx.lifecycle:lifecycle-process:2.11.0")
}
