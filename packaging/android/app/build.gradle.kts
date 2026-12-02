plugins {
    id("com.android.application")
}

// Keep the JVM component in step with the Android support crate in Cargo.lock.
abstract class RustlsVersion : ValueSource<String, RustlsVersion.Params> {
    interface Params : ValueSourceParameters {
        val lockFile: RegularFileProperty
    }

    override fun obtain(): String {
        val lines = parameters.lockFile.get().asFile.readLines()
        val index = lines.indexOfFirst { it.trim() == "name = \"rustls-platform-verifier-android\"" }
        require(index >= 0) { "rustls-platform-verifier-android missing from Cargo.lock" }
        return lines.getOrNull(index + 1)
            ?.trim()
            ?.removePrefix("version = \"")
            ?.removeSuffix("\"")
            ?.takeIf { it.matches(Regex("[0-9]+\\.[0-9]+\\.[0-9]+")) }
            ?: error("Invalid rustls-platform-verifier-android version in Cargo.lock")
    }
}

val rustlsVersion = providers.of(RustlsVersion::class.java) {
    parameters.lockFile.set(layout.projectDirectory.file("../../../Cargo.lock"))
}

dependencies {
    implementation("org.rustls:rustls-platform-verifier:${rustlsVersion.get()}")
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
    buildTypes {
        release {
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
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
