plugins {
    id("com.android.application")
}

android {
    namespace = "org.tasiaviewer.android"
    compileSdk = 36

    defaultConfig {
        applicationId = "org.tasiaviewer.android"
        minSdk = 26
        targetSdk = 36
        versionCode = 1
        versionName = "0.1.0"
        ndk {
            abiFilters += "arm64-v8a"
        }
    }
}

// Do not produce a deceptively installable APK when the native port is absent.
val verifyNativeLibrary by tasks.registering {
    val library = layout.projectDirectory.file("src/main/jniLibs/arm64-v8a/libaurora_viewer.so")
    doLast {
        check(library.asFile.isFile && library.asFile.length() > 0) {
            "Missing arm64-v8a libaurora_viewer.so; the Android Rust target is not yet integrated."
        }
    }
}
tasks.named("preBuild").configure { dependsOn(verifyNativeLibrary) }
