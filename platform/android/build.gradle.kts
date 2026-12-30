// turnnet-android: the Android library (AAR) on top of turnnet-kotlin
// (plan P-1): native libraries for arm64-v8a and x86_64 (Q-5), and from
// M22 the network, lifecycle and permission helpers; from M25 the
// same-room adapters.
plugins {
    id("com.android.library")
    `maven-publish`
}

group = "dev.turnnet"
version = providers.gradleProperty("turnnetVersion").get()

val repoRoot: File = rootDir.parentFile
val jniOut = layout.buildDirectory.dir("rustJniLibs")
val cargo: String = providers.environmentVariable("CARGO").getOrElse("cargo")
// Release by default (size and speed on phones); `-PnativeProfile=debug` for a quicker build.
val nativeProfile: String = providers.gradleProperty("nativeProfile").getOrElse("release")
val abis = listOf("arm64-v8a", "x86_64")

android {
    namespace = "dev.turnnet.android"
    compileSdk = 37
    // The NDK cargo-ndk builds with; AGP uses it to strip the libraries.
    ndkVersion = "30.0.16248370"
    defaultConfig {
        minSdk = 26
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
        ndk { abiFilters += abis }
        // R8 rules for apps that shrink their release builds: JNA and the
        // UniFFI bindings are reached by reflection and from native code.
        consumerProguardFiles("consumer-rules.pro")
    }
    publishing {
        singleVariant("release") { withSourcesJar() }
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    sourceSets["main"].jniLibs.directories.add(jniOut.get().asFile.path)
    packaging {
        // turnnet-kotlin's jar carries the desktop library for JNA; not on Android.
        resources.excludes += listOf("linux-*/**", "darwin-*/**", "win32-*/**")
    }
}

val cargoNdk = tasks.register<Exec>("cargoNdk") {
    description = "Cross-builds turnnet-ffi for the Android ABIs with cargo-ndk."
    workingDir = repoRoot
    val sdk = androidComponents.sdkComponents.sdkDirectory
    doFirst { environment("ANDROID_HOME", sdk.get().asFile.path) }
    val args = mutableListOf(cargo, "ndk", "--platform", "26")
    abis.forEach { args += listOf("-t", it) }
    args += listOf("build", "-p", "turnnet-ffi", "--lib")
    if (nativeProfile == "release") args += "--release"
    commandLine(args)
    inputs.files(fileTree(repoRoot) {
        include("core/src/**", "core/proto/**", "iroh/src/**", "bindings/ffi/src/**")
        include("Cargo.toml", "Cargo.lock", "*/Cargo.toml", "bindings/ffi/Cargo.toml")
    })
    inputs.property("profile", nativeProfile)
    outputs.files(abis.map { File(repoRoot, "target/${triple(it)}/$nativeProfile/libturnnet_ffi.so") })
}

fun triple(abi: String) = when (abi) {
    "arm64-v8a" -> "aarch64-linux-android"
    "x86_64" -> "x86_64-linux-android"
    else -> error("unsupported ABI $abi")
}

// Only TurnNet's library: cargo-ndk's `-o` would also copy unrelated
// dylibs it finds in the target directory.
val copyJniLibs = tasks.register<Sync>("copyJniLibs") {
    dependsOn(cargoNdk)
    into(jniOut)
    abis.forEach { abi ->
        from(File(repoRoot, "target/${triple(abi)}/$nativeProfile/libturnnet_ffi.so")) { into(abi) }
    }
}

tasks.named("preBuild") { dependsOn(copyJniLibs) }

// RulesTest checks the sample app's manifest: run again when it changes.
tasks.withType<Test>().configureEach { inputs.file("sample/src/main/AndroidManifest.xml") }

// `./gradlew publishToMavenLocal` (platform/README.md): dev.turnnet:turnnet-android.
afterEvaluate {
    publishing {
        publications {
            create<MavenPublication>("release") {
                artifactId = "turnnet-android"
                from(components["release"])
                pom {
                    name.set("turnnet-android")
                    description.set("TurnNet Android SDK: Local LAN, Internet and same-room play for turn-based games of 2-8 players.")
                    licenses {
                        license { name.set("MIT OR Apache-2.0") }
                    }
                }
            }
        }
    }
}

dependencies {
    api(project(":turnnet-kotlin")) {
        // Android needs JNA's AAR (it carries JNA's own native code per ABI).
        exclude(group = "net.java.dev.jna", module = "jna")
    }
    api("net.java.dev.jna:jna:5.17.0@aar")
    implementation("androidx.lifecycle:lifecycle-process:2.11.0")
    // Same room over Google Nearby (plan Q-3, from M25).
    implementation("com.google.android.gms:play-services-nearby:19.5.1")
    implementation("androidx.lifecycle:lifecycle-common:2.11.0")
    testImplementation(kotlin("test"))
    testImplementation("junit:junit:4.13.2")
    androidTestImplementation("androidx.test:runner:1.7.0")
    androidTestImplementation("androidx.test:core:1.7.0")
    androidTestImplementation("androidx.test.ext:junit:1.3.0")
    androidTestImplementation("org.jetbrains.kotlinx:kotlinx-coroutines-test:1.10.2")
    androidTestImplementation(kotlin("test"))
}
