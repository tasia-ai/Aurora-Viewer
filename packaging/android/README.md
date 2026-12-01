# Android packaging foundation

This is not yet a working Android build. It adapts the NativeActivity manifest
and arm64/API 26 packaging approach in the GPL-3.0 reference extraction
`android_extract/source/packaging/android/`. It deliberately omits telemetry,
permission requests, credential storage, custom signing and the reference's JNI
callbacks: the corresponding Rust implementations are not integrated.

The project expects Android SDK 36, a JDK and Gradle compatible with Android
Gradle Plugin 8.9.3. Generated files, local SDK configuration and native
libraries are ignored. Debug builds use the Android plugin's normal debug
signing; release signing is not configured.

When the native port exists, place its ARM64 `libaurora_viewer.so` under
`app/src/main/jniLibs/arm64-v8a/` and use `gradle :app:assembleDebug` from
this directory. Add any native runtime dependencies the final library needs to
that same directory. The pre-build check rejects a missing or empty library;
it does not validate its ABI, entry point or dependencies.

The current viewer only defines a binary target, not an Android `cdylib`.
Before any APK can run, it needs an Android entry point, Android-enabled winit,
desktop-only dependency and API gating, lifecycle/surface handling, app-private
storage and TLS platform verifier initialization. The TLS verifier may also
require an Android Java dependency and application code. Touch/IME integration,
voice permission handling, and secure platform storage are separate work.
Do not ship or use a package until those pieces and Android device testing are
complete. Cleartext traffic is disabled in this foundation; compatibility with
any grid requiring it remains a product and security decision.
