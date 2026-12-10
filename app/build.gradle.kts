plugins {
 id("com.android.application") version "8.9.2"
 id("org.jetbrains.kotlin.android") version "2.1.20"
 id("org.jetbrains.kotlin.plugin.compose") version "2.1.20"
}
android {
 namespace = "com.therikky.lane.nativeapp"
 compileSdk = 36
 defaultConfig { applicationId = "com.therikky.lane.nativeapp"; minSdk = 26; targetSdk = 35; versionCode = 10816; versionName = "1.8.17-native-alpha" }
 buildFeatures { compose = true }
 compileOptions { sourceCompatibility = JavaVersion.VERSION_17; targetCompatibility = JavaVersion.VERSION_17 }
 kotlinOptions { jvmTarget = "17" }
 signingConfigs {
   create("persistent") {
     storeFile = file(System.getenv("LANE_KEYSTORE") ?: "missing.jks")
     storePassword = System.getenv("LANE_STORE_PASSWORD")
     keyAlias = System.getenv("LANE_KEY_ALIAS")
     keyPassword = System.getenv("LANE_KEY_PASSWORD")
   }
 }
 buildTypes { release { signingConfig = signingConfigs.getByName("persistent") } }
}
dependencies {
 implementation("androidx.activity:activity-compose:1.10.1")
 implementation("androidx.compose.material3:material3:1.4.0")
 implementation("androidx.media3:media3-exoplayer:1.6.1")
 implementation("androidx.media3:media3-session:1.6.1")
}