# Keep JNI entry points and native bridges
-keepclassmembers class * {
    native <methods>;
}
-keepattributes Signature,InnerClasses,EnclosingMethod,Exceptions

-keep class com.n3k0.voicechanger.N3k0PlatformBridge { *; }
-keep class com.n3k0.voicechanger.N3k0MainActivity { *; }
-keep class com.n3k0.voicechanger.bridge.** { *; }
-keep class com.n3k0.voicechanger.adb.** { *; }

# Keep GameActivity / android-activity JNI bindings
-keep class com.google.androidgamesdk.** { *; }
-keep class androidx.core.view.** { *; }

# Keep Shizuku & HiddenApiBypass & Conscrypt reflection entry points
-keep class rikka.shizuku.** { *; }
-keep class org.lsposed.hiddenapibypass.** { *; }
-keep class org.conscrypt.** { *; }
-dontwarn org.conscrypt.**
-dontwarn javax.annotation.**
-dontwarn sun.misc.Unsafe
