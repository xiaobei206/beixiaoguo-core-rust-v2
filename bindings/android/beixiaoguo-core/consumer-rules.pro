-keep class com.beixiaoguo.core.NativeBridge { *; }
-keep class com.beixiaoguo.core.BeixiaoguoClient { *; }

-keep class com.beixiaoguo.core.CoreException { *; }

# Kotlin consumers call companion APIs through the generated static Companion
# field even when @JvmStatic bridges are also present. Preserve both the field
# and its singleton class in minified consumer applications.
-keep class com.beixiaoguo.core.BeixiaoguoClient$Companion { *; }
-keepclassmembers class com.beixiaoguo.core.BeixiaoguoClient {
    public static final com.beixiaoguo.core.BeixiaoguoClient$Companion Companion;
}
