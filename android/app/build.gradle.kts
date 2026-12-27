import java.util.Properties

plugins {
    id("com.android.application")
}

// Firma de release: la crea build-android.sh en android/keystore.properties
// (no se sube al repositorio). Sin ella, el APK de release queda sin firmar.
val keystoreProps = Properties().apply {
    val f = rootProject.file("keystore.properties")
    if (f.exists()) f.inputStream().use { load(it) }
}

android {
    namespace = "dev.phonemic"
    compileSdk = 37

    defaultConfig {
        applicationId = "dev.phonemic"
        minSdk = 26 // AAudio
        targetSdk = 37
        versionCode = 6
        versionName = "0.6.0"
        ndk {
            // Las .so las compila build-android.sh con cargo; Gradle solo las empaqueta.
            abiFilters += listOf("arm64-v8a", "armeabi-v7a", "x86_64")
        }
    }

    signingConfigs {
        if (keystoreProps.isNotEmpty()) {
            create("release") {
                storeFile = rootProject.file(keystoreProps.getProperty("storeFile"))
                storePassword = keystoreProps.getProperty("storePassword")
                keyAlias = keystoreProps.getProperty("keyAlias")
                keyPassword = keystoreProps.getProperty("keyPassword")
            }
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
            signingConfig = signingConfigs.findByName("release")
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    packaging {
        jniLibs.useLegacyPackaging = false
    }
}

dependencies {
    // Lee el QR del PC en el propio celular (Java puro, sin servicios de Google).
    implementation("com.google.zxing:core:3.6.0")
}
