plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

android {
    namespace = "com.beixiaoguo.core.releaseaar.smoke"
    compileSdk = 35
    testBuildType = "debug"

    defaultConfig {
        applicationId = "com.beixiaoguo.core.releaseaar.smoke"
        // The consumer must meet the minimum declared by the API-24 native AAR.
        minSdk = 24
        targetSdk = 35
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
    }

    buildTypes {
        getByName("release") {
            isMinifyEnabled = true
            // This is a CI-only consumer application, not a distributable product.
            // CI installs this minified Release target directly and pairs it with an
            // unminified Debug instrumentation APK. Sign the CI-only target with AGP's
            // ephemeral debug key; the library AAR remains unsigned and unchanged.
            signingConfig = signingConfigs.getByName("debug")
            proguardFiles(
                getDefaultProguardFile("proguard-android-optimize.txt"),
                "proguard-rules.pro"
            )
            // The release consumer app stays minified; its instrumentation APK is deliberately
            // built as Debug so AndroidX Test's own runtime is not separately R8-shrunk.
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    kotlinOptions {
        jvmTarget = "17"
    }
}

dependencies {
    // This is the exact Release AAR produced by build-aar.sh in the same workflow job.
    implementation(files("../beixiaoguo-core/build/outputs/aar/beixiaoguo-core-release.aar"))
    // The consuming application itself is Kotlin: keep its runtime in the target APK.
    // androidTestImplementation alone only packages stdlib in the separate test APK.
    implementation("org.jetbrains.kotlin:kotlin-stdlib:2.0.21")
    androidTestImplementation("androidx.test:runner:1.6.2")
    androidTestImplementation("androidx.test.ext:junit:1.2.1")
    // AndroidX Test's runner is executed from the separate Debug instrumentation APK.
    // Include Kotlin runtime explicitly; only the Release consumer target APK is minified.
    androidTestImplementation("org.jetbrains.kotlin:kotlin-stdlib:2.0.21")
    // AndroidX Test references these runtime-visible annotation types during the minified test APK pass.
    // Pin the Apache-2.0 annotation artifact instead of suppressing R8 missing-class diagnostics.
    androidTestImplementation("com.google.errorprone:error_prone_annotations:2.53.0")
}
