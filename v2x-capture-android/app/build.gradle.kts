plugins { id("com.android.application") }
android {
    namespace = "dev.local.v2xcapture"
    compileSdk = 35
    defaultConfig {
        applicationId = "dev.local.v2xcapture"
        minSdk = 33  // shortcut: API 33+ BLE callbacks only, lower if an older phone needs it
        targetSdk = 35
        versionCode = 1
        versionName = "0.1"
    }
    // JVM unit tests load the host build of the Rust decoder (cv2x-rs/jni: cargo build --release)
    testOptions {
        unitTests.all { it.systemProperty("java.library.path", file("../../cv2x-rs/jni/target/release").absolutePath) }
    }
    compileOptions { sourceCompatibility = JavaVersion.VERSION_17; targetCompatibility = JavaVersion.VERSION_17 }
}
dependencies {
    testImplementation("junit:junit:4.13.2")
    testImplementation("org.json:json:20240303") // real org.json for unit tests (android.jar has stubs)
}
