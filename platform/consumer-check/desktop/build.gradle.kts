// A desktop JVM app on the published turnnet-kotlin.
import java.util.Properties
import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
    kotlin("jvm")
    application
}

// The version platform/ publishes (its gradle.properties), so it is set once.
val turnnetVersion: String = Properties().run {
    rootDir.parentFile.resolve("gradle.properties").reader().use { load(it) }
    getProperty("turnnetVersion")
}

kotlin {
    compilerOptions { jvmTarget.set(JvmTarget.JVM_17) }
    sourceSets["main"].kotlin.srcDir("../common")
}
java {
    sourceCompatibility = JavaVersion.VERSION_17
    targetCompatibility = JavaVersion.VERSION_17
}

dependencies {
    implementation("dev.turnnet:turnnet-kotlin:$turnnetVersion")
}

application {
    mainClass.set("dev.turnnet.consumer.MainKt")
    // JDK 24+ warns when JNA loads a native library without this.
    applicationDefaultJvmArgs = listOf("--enable-native-access=ALL-UNNAMED")
}
