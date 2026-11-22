plugins {
    alias(libs.plugins.android.application)
    // AGP 9 has built-in Kotlin; the Compose compiler plugin at the Kotlin pin raises it to 2.4.21.
    alias(libs.plugins.kotlin.compose)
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
    }

    buildFeatures {
        compose = true
    }
}

dependencies {
    implementation(platform(libs.androidx.compose.bom))
    implementation(libs.androidx.compose.ui)
    implementation(libs.androidx.compose.material3)
    implementation(libs.androidx.activity.compose)
}
