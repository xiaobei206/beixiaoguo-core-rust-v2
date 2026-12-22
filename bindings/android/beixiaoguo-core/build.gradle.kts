plugins {
    id("com.android.library")
    id("org.jetbrains.kotlin.android")
}

android {
    namespace = "com.beixiaoguo.core"
    compileSdk = 35

    defaultConfig {
        // Rust native libraries are linked against Android API 24; keep the
        // published AAR minimum aligned with that ELF/API contract.
        minSdk = 24
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
        // The native core is cross-compiled only for these two tested ABI targets.
        // Without this filter AGP also configures armeabi-v7a and asks CMake to link
        // a Rust library that the package script intentionally does not build.
        ndk {
            abiFilters += setOf("arm64-v8a", "x86_64")
        }
        consumerProguardFiles("consumer-rules.pro")
        externalNativeBuild {
            cmake {
                cppFlags += "-std=c11"
            }
        }
    }

    sourceSets {
        getByName("main").jniLibs.srcDir("../../../build/native/android")
    }

    externalNativeBuild {
        cmake {
            path = file("src/main/cpp/CMakeLists.txt")
            version = "3.22.1"
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    kotlinOptions {
        jvmTarget = "17"
    }

    packaging {
        jniLibs {
            useLegacyPackaging = false
        }
    }
}

dependencies {
    // The smoke suite exercises the packaged JNI bridge on a real Android test
    // runner; do not rely on the removed/optional android.test.* platform APIs.
    androidTestImplementation("androidx.test:runner:1.6.2")
    androidTestImplementation("androidx.test.ext:junit:1.2.1")
}
