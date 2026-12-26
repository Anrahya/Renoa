# Keep kotlinx.serialization serializers and companion classes used by RCP, Host, and cache records.
-keepattributes *Annotation*, InnerClasses
-dontnote kotlinx.serialization.AnnotationsKt

-keepclassmembers class kotlinx.serialization.json.** {
    *** Companion;
}
-keepclasseswithmembers class kotlinx.serialization.json.** {
    kotlinx.serialization.KSerializer serializer(...);
}
-keep,includedescriptorclasses class live.renoa.**$$serializer { *; }
-keepclassmembers class live.renoa.** {
    *** Companion;
}
-keepclasseswithmembers class live.renoa.** {
    kotlinx.serialization.KSerializer serializer(...);
}

# Silence harmless optional TLS provider references from OkHttp/Conscrypt/BouncyCastle.
-dontwarn org.bouncycastle.**
-dontwarn org.conscrypt.**
-dontwarn org.openjsse.**
-dontwarn java.lang.invoke.StringConcatFactory
