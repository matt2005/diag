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
        // CI and releases pass GitVersion's version (OPENCARDEV_VERSION) and the commit count
        // (OPENCARDEV_VERSION_CODE, which only rises on a branch); a local build is 0.0.0.
        versionCode = System.getenv("OPENCARDEV_VERSION_CODE")?.takeIf { it.isNotEmpty() }?.toInt() ?: 1
        versionName = System.getenv("OPENCARDEV_VERSION")?.takeIf { it.isNotEmpty() } ?: "0.0.0"
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
    }

    // One key for every build, so a new APK installs over the last without an uninstall. The key
    // comes from the environment (a file outside the repository); without it the build signs with
    // the machine's own debug key, which is different on every fresh machine and CI run.
    val sharedKeystore = System.getenv("OPENCARDEV_KEYSTORE")
    if (!sharedKeystore.isNullOrEmpty()) {
        signingConfigs {
            create("shared") {
                storeFile = file(sharedKeystore)
                storePassword = System.getenv("OPENCARDEV_KEYSTORE_PASSWORD")
                    ?: error("OPENCARDEV_KEYSTORE is set but OPENCARDEV_KEYSTORE_PASSWORD is not")
                keyAlias = System.getenv("OPENCARDEV_KEY_ALIAS")
                    ?: error("OPENCARDEV_KEYSTORE is set but OPENCARDEV_KEY_ALIAS is not")
                keyPassword = System.getenv("OPENCARDEV_KEY_PASSWORD") ?: storePassword
            }
        }
        buildTypes {
            getByName("debug") { signingConfig = signingConfigs.getByName("shared") }
        }
    }

    // The release build is signed with the shared key too (the machine's debug key without one), so
    // it installs like the debug build. It is not minified: UniFFI and JNA find the Rust library by
    // name, and nothing here has been tested with shrinking.
    buildTypes {
        getByName("release") {
            signingConfig = signingConfigs.findByName("shared") ?: signingConfigs.getByName("debug")
        }
    }

    buildFeatures {
        compose = true
    }

    sourceSets {
        // The demo script and DBC in the repository's examples folder are test fixtures, so the
        // unit tests read the same files the desktop and Rust tests read.
        getByName("test") {
            resources.srcDir("../../examples")
        }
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
