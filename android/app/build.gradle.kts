// SPDX-License-Identifier: GPL-3.0-only
plugins {
    alias(libs.plugins.android.application)
    // AGP 9 has built-in Kotlin; the Compose compiler plugin at the Kotlin pin raises it to 2.4.21.
    alias(libs.plugins.kotlin.compose)
}

// JVM unit tests need a library for the build machine, which the cargo-ndk .so is not.
// This builds the same crate for the host (inside the android image) into the build folder.
val hostCoreDir = layout.buildDirectory.dir("host-core")
val buildHostCore = tasks.register<Exec>("buildHostCore") {
    workingDir = rootProject.projectDir.parentFile
    environment("CARGO_TARGET_DIR", hostCoreDir.get().asFile.absolutePath)
    environment("CARGO_HOME", gradle.gradleUserHomeDir.resolve("cargo-home").absolutePath)
    commandLine("cargo", "build", "--locked", "-p", "opencardev-android")
}

android {
    namespace = "org.opendiag.app"
    compileSdk {
        version = release(37) { minorApiLevel = 1 }
    }
    buildToolsVersion = libs.versions.buildTools.get()

    defaultConfig {
        applicationId = "org.opendiag.app"
        minSdk = libs.versions.minSdk.get().toInt()
        targetSdk = libs.versions.targetSdk.get().toInt()
        versionCode = 1
        versionName = "0.1.0"
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
    }

    buildFeatures {
        compose = true
    }

    testOptions {
        unitTests.all { test ->
            test.dependsOn(buildHostCore)
            // JNA loads the host build of the Rust library, not the Android .so in jniLibs.
            test.systemProperty("jna.library.path", hostCoreDir.get().asFile.resolve("debug").absolutePath)
        }
    }
}

dependencies {
    implementation(platform(libs.androidx.compose.bom))
    implementation(libs.androidx.compose.ui)
    implementation(libs.androidx.compose.material3)
    implementation(libs.androidx.activity.compose)
    // USB CDC serial driver for the adapter (OD-A6); published on JitPack only.
    implementation(libs.usb.serial)
    // UniFFI's Kotlin bindings call native code through JNA; the AAR carries its Android natives.
    implementation("${libs.jna.get().module}:${libs.versions.jna.get()}@aar")
    // The same version as a jar for JVM tests, which need the desktop natives.
    testImplementation(libs.jna)
    testImplementation(libs.junit)
    // Compose UI tests run on an emulator or device (androidTest); the BOM manages the compose versions.
    androidTestImplementation(platform(libs.androidx.compose.bom))
    androidTestImplementation(libs.androidx.compose.ui.test.junit4)
    androidTestImplementation(libs.androidx.test.runner)
    androidTestImplementation(libs.androidx.test.ext.junit)
    debugImplementation(libs.androidx.compose.ui.test.manifest)
}
