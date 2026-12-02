# The verifier is reached from native code, invisible to the Android shrinker.
-keep, includedescriptorclasses class org.rustls.platformverifier.** { *; }
