// Plugins declared once here, so the Android modules compile Kotlin with the
// same Kotlin version as turnnet-kotlin.
plugins {
    kotlin("jvm") apply false
    id("com.android.library") apply false
    id("com.android.application") apply false
}
