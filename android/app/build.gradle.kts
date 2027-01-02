import java.io.File
import java.util.Properties

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("org.jetbrains.kotlin.plugin.compose")
}

// 签名配置从 local.properties / 环境变量读取，keystore 不入库。
// local.properties 示例：
//   lanzone.keystore.path=E:/keystores/lanzone-release.jks
//   lanzone.keystore.password=xxx
//   lanzone.key.alias=lanzone
//   lanzone.key.password=xxx
val localProps = Properties().apply {
    val f = rootProject.file("local.properties")
    if (f.exists()) f.inputStream().use { load(it) }
}
val ksPath = System.getenv("LANZONE_KEYSTORE_PATH")
    ?: localProps.getProperty("lanzone.keystore.path")
val ksPass = System.getenv("LANZONE_KEYSTORE_PASSWORD")
    ?: localProps.getProperty("lanzone.keystore.password")
val keyAliasName = System.getenv("LANZONE_KEY_ALIAS")
    ?: localProps.getProperty("lanzone.key.alias") ?: "lanzone"
val keyPass = System.getenv("LANZONE_KEY_PASSWORD")
    ?: localProps.getProperty("lanzone.key.password") ?: ksPass
val hasReleaseSigning = ksPath != null && ksPass != null &&
    File(ksPath).let { it.isAbsolute && it.exists() }

android {
    namespace = "com.lanzone.app"
    compileSdk = 35

    defaultConfig {
        applicationId = "com.lanzone.app"
        minSdk = 26
        targetSdk = 35
        versionCode = 7
        versionName = "0.6.1"
    }

    signingConfigs {
        if (hasReleaseSigning) {
            create("release") {
                storeFile = File(ksPath)
                storePassword = ksPass
                keyAlias = keyAliasName
                keyPassword = keyPass
            }
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            if (hasReleaseSigning) {
                signingConfig = signingConfigs.getByName("release")
            }
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    kotlinOptions {
        jvmTarget = "17"
    }

    buildFeatures {
        compose = true
    }

    sourceSets {
        getByName("main") {
            jniLibs.srcDirs("src/main/jniLibs")
        }
    }

    packaging {
        jniLibs {
            useLegacyPackaging = false
        }
    }
}

dependencies {
    val composeBom = platform("androidx.compose:compose-bom:2024.10.00")
    implementation(composeBom)
    implementation("androidx.compose.ui:ui")
    implementation("androidx.compose.ui:ui-tooling-preview")
    implementation("androidx.compose.material3:material3")
    implementation("androidx.activity:activity-compose:1.9.3")
    implementation("androidx.core:core-ktx:1.15.0")
    implementation("androidx.documentfile:documentfile:1.0.1")
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-android:1.9.0")
    implementation("net.java.dev.jna:jna:5.17.0@aar")
}
