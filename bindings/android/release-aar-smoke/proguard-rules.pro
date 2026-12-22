# Keep the app-owned instrumentation entry point. Native API calls are direct
# Rust FFI calls now; this consumer no longer needs reverse-JNI callback keep rules.
-keep class com.beixiaoguo.core.releaseaar.smoke.ReleaseAarSmokeApplication {
    public <init>();
    public void onCreate();
}

# AndroidJUnitRunner resolves Kotlin runtime classes inside the minified target.
-keep class kotlin.jvm.internal.** { *; }
-keep interface kotlin.jvm.functions.** { *; }
-keep class kotlin.** { *; }
-keep interface kotlin.** { *; }
