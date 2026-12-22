// turnnet-kotlin: the Kotlin facade over the Rust runtime (plan P-1, P-2).
// Plain JVM, no Android dependency: desktop JVM apps use it as it is
// (Decisions PLAT-001); turnnet-android adds the Android parts.
import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
    kotlin("jvm")
    `java-library`
    `maven-publish`
}

group = "dev.turnnet"
version = providers.gradleProperty("turnnetVersion").get()

val repoRoot: File = rootDir.parentFile
val generatedDir = layout.buildDirectory.dir("generated/uniffi")
val osName: String = System.getProperty("os.name").lowercase()
val libFile = when {
    osName.contains("windows") -> "turnnet_ffi.dll"
    osName.contains("mac") -> "libturnnet_ffi.dylib"
    else -> "libturnnet_ffi.so"
}
// Debug native library for the tests, release one for the jar
// (`-PnativeProfile=release`). A publish always takes the release one.
val publishRun = gradle.startParameter.taskNames.any { it.contains("publish", ignoreCase = true) }
val nativeProfile: String = providers.gradleProperty("nativeProfile")
    .getOrElse(if (publishRun) "release" else "debug")
val nativeDir = File(repoRoot, "target/$nativeProfile")
val cargo: String = providers.environmentVariable("CARGO").getOrElse("cargo")

val cargoBuild = tasks.register<Exec>("cargoBuild") {
    description = "Builds the turnnet-ffi native library for this machine."
    workingDir = repoRoot
    val args = mutableListOf(cargo, "build", "-p", "turnnet-ffi", "--lib")
    if (nativeProfile == "release") args += "--release"
    commandLine(args)
    inputs.files(fileTree(repoRoot) {
        include("core/src/**", "core/proto/**", "iroh/src/**", "bindings/ffi/src/**")
        include("Cargo.toml", "Cargo.lock", "*/Cargo.toml", "bindings/ffi/Cargo.toml")
        include("bindings/ffi/uniffi.toml")
    })
    outputs.file(File(nativeDir, libFile))
}

val generateBindings = tasks.register<Exec>("generateBindings") {
    description = "Generates the Kotlin bindings from the built library (UniFFI)."
    dependsOn(cargoBuild)
    workingDir = repoRoot
    val out = generatedDir.get().asFile
    inputs.file(File(nativeDir, libFile))
    outputs.dir(out)
    doFirst { delete(out) }
    commandLine(
        cargo, "run", "-q", "-p", "turnnet-ffi", "--features", "bindgen", "--bin", "uniffi-bindgen",
        "--", "generate", "--library", File(nativeDir, libFile).path,
        "--language", "kotlin", "--out-dir", out.path, "--no-format",
    )
}

kotlin {
    compilerOptions { jvmTarget.set(JvmTarget.JVM_17) }
    sourceSets["main"].kotlin.srcDir(generatedDir)
}

java {
    sourceCompatibility = JavaVersion.VERSION_17
    targetCompatibility = JavaVersion.VERSION_17
    withSourcesJar()
}

// `./gradlew publishToMavenLocal` (platform/README.md): dev.turnnet:turnnet-kotlin.
// The jar carries the native library of the machine that published it only.
publishing {
    publications {
        create<MavenPublication>("maven") {
            artifactId = "turnnet-kotlin"
            from(components["java"])
            pom {
                name.set("turnnet-kotlin")
                description.set("TurnNet Kotlin/JVM SDK: sessions for turn-based games of 2-8 players.")
                licenses {
                    license { name.set("MIT OR Apache-2.0") }
                }
            }
        }
    }
}

tasks.named("compileKotlin") { dependsOn(generateBindings) }
tasks.named("sourcesJar") { dependsOn(generateBindings) }

// The host's native library goes into the jar where JNA looks for it
// (`<os>-<arch>/`), so a desktop JVM app needs nothing else on this system.
val jnaPrefix: String = run {
    val arch = System.getProperty("os.arch").lowercase().let {
        when (it) {
            "amd64", "x86_64" -> "x86-64"
            "aarch64", "arm64" -> "aarch64"
            else -> it
        }
    }
    val os = when {
        osName.contains("windows") -> "win32"
        osName.contains("mac") -> "darwin"
        else -> "linux"
    }
    "$os-$arch"
}
tasks.named<ProcessResources>("processResources") {
    dependsOn(cargoBuild)
    from(File(nativeDir, libFile)) { into(jnaPrefix) }
}

dependencies {
    api("net.java.dev.jna:jna:5.17.0")
    api("org.jetbrains.kotlinx:kotlinx-coroutines-core:1.10.2")
    testImplementation(kotlin("test"))
    testImplementation("org.jetbrains.kotlinx:kotlinx-coroutines-test:1.10.2")
}

// The official relay server of the locked Iroh version, for the Internet
// tests (as the Docker suites build it; Decisions TEST-012).
val relayRoot = File(repoRoot, "target/iroh-relay")
val relayBin = File(relayRoot, "bin/" + if (osName.contains("windows")) "iroh-relay.exe" else "iroh-relay")
val installTestRelay = tasks.register<Exec>("installTestRelay") {
    description = "Installs iroh-relay 1.7.0 into target/iroh-relay for the Internet tests."
    workingDir = repoRoot
    onlyIf { !relayBin.exists() }
    commandLine(cargo, "install", "-q", "iroh-relay", "--version", "1.7.0", "--features", "server",
        "--locked", "--root", relayRoot.path)
    outputs.file(relayBin)
}

// The Rust test peer, for the Kotlin <-> Rust interop tests (plan P-10).
val peerBin = File(repoRoot, "target/debug/" + if (osName.contains("windows")) "turnnet-peer.exe" else "turnnet-peer")
val buildTestPeer = tasks.register<Exec>("buildTestPeer") {
    description = "Builds turnnet-peer for the interop tests."
    workingDir = repoRoot
    commandLine(cargo, "build", "-q", "-p", "turnnet-peer")
    outputs.file(peerBin)
    outputs.upToDateWhen { false }
}

tasks.test {
    dependsOn(installTestRelay, buildTestPeer)
    systemProperty("turnnet.testPeer", peerBin.path)
    systemProperty("turnnet.testRelay", relayBin.path)
    useJUnitPlatform()
    // Several runtimes per test, real QUIC on loopback: run test classes one
    // after another, and show what failed.
    maxParallelForks = 1
    systemProperty("jna.library.path", nativeDir.path)
    testLogging {
        events("passed", "failed", "skipped")
        exceptionFormat = org.gradle.api.tasks.testing.logging.TestExceptionFormat.FULL
        showStandardStreams = providers.gradleProperty("showOutput").isPresent
    }
}
