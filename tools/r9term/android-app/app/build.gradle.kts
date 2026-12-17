import org.gradle.api.tasks.Exec
import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("org.jetbrains.kotlin.plugin.compose")
}

val r9termRoot = rootProject.projectDir.parentFile
val buildNative = providers.gradleProperty("r9term.buildNative").orNull == "true"

android {
    namespace = "io.r9.term"
    compileSdk = 34
    buildToolsVersion = "34.0.0"
    ndkVersion = "26.1.10909125"
    ndkPath = System.getenv("ANDROID_NDK_HOME")

    defaultConfig {
        applicationId = "io.r9.term"
        minSdk = 26
        targetSdk = 34
        versionCode = providers.gradleProperty("r9term.versionCode").orNull?.toInt() ?: 1
        versionName = providers.gradleProperty("r9term.versionName").orNull ?: "0.1.0"
        ndk {
            abiFilters += listOf("arm64-v8a", "x86_64")
        }
    }

    buildFeatures {
        compose = true
        buildConfig = true
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    if (buildNative) {
        sourceSets["main"].jniLibs.setSrcDirs(emptyList<String>())
        for (variant in listOf("debug", "release")) {
            sourceSets[variant].jniLibs.srcDir(layout.buildDirectory.dir("native/$variant"))
        }
    }

    packaging {
        jniLibs {
            useLegacyPackaging = false
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            proguardFiles(
                getDefaultProguardFile("proguard-android-optimize.txt"),
                "proguard-rules.pro",
            )
        }
    }
}

for (variant in listOf("Debug", "Release")) {
    val output = layout.buildDirectory.dir("native/${variant.lowercase()}")
    val nativeBuild = tasks.register<Exec>("cargoNdk$variant") {
        group = "r9term"
        workingDir = r9termRoot
        commandLine("cargo", "ndk", "-t", "arm64-v8a", "-t", "x86_64",
            "-o", output.get().asFile.absolutePath, "build", "--locked", "-p", "r9term-android-ffi")
        if (variant == "Release") args("--release")
    }
    if (buildNative) {
        tasks.matching { it.name == "pre${variant}Build" }.configureEach { dependsOn(nativeBuild) }
    }
}

kotlin {
    compilerOptions {
        jvmTarget.set(JvmTarget.JVM_17)
    }
}

dependencies {
    val composeBom = platform("androidx.compose:compose-bom:2024.10.01")
    implementation(composeBom)
    androidTestImplementation(composeBom)

    implementation("androidx.core:core-ktx:1.13.1")
    implementation("androidx.activity:activity-compose:1.9.3")
    implementation("androidx.lifecycle:lifecycle-runtime-ktx:2.8.7")
    implementation("androidx.lifecycle:lifecycle-service:2.8.7")
    implementation("androidx.compose.ui:ui")
    implementation("androidx.compose.ui:ui-tooling-preview")
    implementation("androidx.compose.foundation:foundation")
    implementation("androidx.compose.material3:material3")
    debugImplementation("androidx.compose.ui:ui-tooling")

    implementation("androidx.documentfile:documentfile:1.0.1")
    implementation("androidx.camera:camera-core:1.3.4")
    implementation("androidx.camera:camera-camera2:1.3.4")
    implementation("androidx.camera:camera-lifecycle:1.3.4")
    implementation("androidx.camera:camera-view:1.3.4")
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-android:1.9.0")

    testImplementation("junit:junit:4.13.2")
}
