plugins {
    id("com.android.library") version "8.9.1"
    id("org.jetbrains.kotlin.android") version "2.2.21"
}

android {
    namespace = "tve.engine.android"
    compileSdk = 35

    defaultConfig {
        minSdk = 21
        consumerProguardFiles("consumer-rules.pro")
        ndk { abiFilters += listOf("arm64-v8a", "armeabi-v7a") }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    sourceSets.named("main") {
        java.setSrcDirs(listOf("kotlin"))
        jniLibs.setSrcDirs(listOf("jniLibs"))
        assets.setSrcDirs(listOf(layout.buildDirectory.dir("generated/licenseAssets")))
    }
}

kotlin {
    compilerOptions { jvmTarget.set(org.jetbrains.kotlin.gradle.dsl.JvmTarget.JVM_17) }
}

dependencies {
    implementation("net.java.dev.jna:jna:5.17.0@aar")
}

val stageLicenseAssets by tasks.registering(Sync::class) {
    from("FFmpeg-LGPL-2.1-LICENSE.txt", "FFmpeg-SOURCE.md")
    from("../LICENSE", "../THIRD-PARTY-NOTICES.txt")
    from("../Licenses") { into("Licenses") }
    into(layout.buildDirectory.dir("generated/licenseAssets/TVEngine"))
}

tasks.named("preBuild") {
    dependsOn(stageLicenseAssets)
}
