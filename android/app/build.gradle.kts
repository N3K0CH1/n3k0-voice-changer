import java.io.File

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

// Single Full APK variant: defaults to arm64-v8a (Samsung Galaxy S25 Ultra / modern Android).
// Local emulator testing may pass -Pn3k0Abi=x86_64.
val requestedAbi: String = (project.findProperty("n3k0Abi") as String?)?.trim()
    ?.takeIf { it.isNotEmpty() } ?: "arm64-v8a"

val rustTargetTriple: String = when (requestedAbi) {
    "arm64-v8a" -> "aarch64-linux-android"
    "x86_64" -> "x86_64-linux-android"
    else -> throw GradleException("Unsupported n3k0Abi=$requestedAbi (expected arm64-v8a or x86_64)")
}

val rustDebugBuild: Boolean = (project.findProperty("n3k0RustDebug") as String?)
    ?.equals("true", ignoreCase = true) == true

val rustJniDir = layout.buildDirectory.dir("generated/rustJniLibs")
val generatedModelsDir = layout.buildDirectory.dir("generated/n3k0Assets")
val repoRootDir = rootProject.projectDir.parentFile

android {
    namespace = "com.n3k0.voicechanger"
    compileSdk = 35
    ndkVersion = "30.0.16248370"

    defaultConfig {
        applicationId = "com.n3k0.voicechanger"
        minSdk = 29
        targetSdk = 35
        versionCode = 60108
        versionName = "6.1.8"

        ndk {
            abiFilters.clear()
            abiFilters.add(requestedAbi)
        }

        externalNativeBuild {
            cmake {
                arguments(
                    "-DANDROID_STL=none",
                    "-DANDROID_SUPPORT_FLEXIBLE_PAGE_SIZES=ON",
                    "-DN3K0_REPO_ROOT=${repoRootDir.absolutePath}"
                )
            }
        }
    }

    signingConfigs {
        val ksPath = System.getenv("N3K0_KEYSTORE_PATH")
        if (!ksPath.isNullOrBlank() && File(ksPath).isFile) {
            create("release") {
                storeFile = File(ksPath)
                storePassword = System.getenv("N3K0_KEYSTORE_PASSWORD") ?: ""
                keyAlias = System.getenv("N3K0_KEY_ALIAS") ?: "n3k0"
                keyPassword = System.getenv("N3K0_KEY_PASSWORD") ?: ""
            }
        }
    }

    buildTypes {
        getByName("debug") {
            isDebuggable = true
            isMinifyEnabled = false
        }
        getByName("release") {
            isDebuggable = false
            isMinifyEnabled = true
            isShrinkResources = false
            proguardFiles(
                getDefaultProguardFile("proguard-android-optimize.txt"),
                "proguard-rules.pro"
            )
            val relSign = signingConfigs.findByName("release")
            if (relSign == null && System.getenv("N3K0_REQUIRE_RELEASE_SIGNING") == "1") {
                throw GradleException("N3K0_REQUIRE_RELEASE_SIGNING=1 requires a valid N3K0_KEYSTORE_PATH")
            }
            signingConfig = relSign ?: signingConfigs.getByName("debug")
        }
    }

    externalNativeBuild {
        cmake {
            path = file("src/main/cpp/CMakeLists.txt")
            version = "3.31.6"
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
        aidl = true
        buildConfig = true
    }

    sourceSets {
        getByName("main") {
            jniLibs.srcDirs(rustJniDir)
            assets.srcDirs(generatedModelsDir)
        }
    }

    androidResources {
        noCompress += "onnx"
    }

    packaging {
        jniLibs {
            // Required so UID 2000 app_process can dlopen libn3k0_bridge.so & libonnxruntime.so
            // directly from applicationInfo.nativeLibraryDir (all .so binaries remain 16 KB aligned).
            useLegacyPackaging = true
        }
        resources {
            excludes += setOf(
                "META-INF/LICENSE*",
                "META-INF/NOTICE*",
                "META-INF/*.kotlin_module"
            )
        }
    }

    testOptions {
        unitTests.isReturnDefaultValues = true
    }
}

val copyBundledModels by tasks.registering(Copy::class) {
    from(File(repoRootDir, "assets/models")) {
        include("flashsr.onnx", "gtcrn_simple.onnx", "swiftf0.onnx")
    }
    into(generatedModelsDir.map { it.dir("models") })
}

val buildRustAndroid by tasks.registering(Exec::class) {
    group = "build"
    description = "Compile Rust Slint 1.19 + C11 DSP libn3k0_android.so ($rustTargetTriple)"

    val rustCrateDir = File(rootProject.projectDir, "rust")
    val profile = if (rustDebugBuild) "debug" else "release"
    val outSo = File(rustCrateDir, "target/$rustTargetTriple/$profile/libn3k0_android.so")
    val dstDir = rustJniDir.get().dir(requestedAbi).asFile

    inputs.property("abi", requestedAbi)
    inputs.property("profile", profile)
    inputs.files(fileTree(File(rustCrateDir, "src")))
    inputs.file(File(rustCrateDir, "Cargo.toml"))
    inputs.file(File(rustCrateDir, "Cargo.lock"))
    inputs.file(File(rustCrateDir, "build.rs"))
    inputs.files(fileTree(File(repoRootDir, "rust/src")))
    inputs.files(fileTree(File(repoRootDir, "crates")))
    inputs.files(fileTree(File(repoRootDir, "ui")))
    inputs.files(fileTree(File(repoRootDir, "src")))
    inputs.files(fileTree(File(repoRootDir, "third_party")))
    inputs.file(File(repoRootDir, "tokens.toml"))
    inputs.file(File(repoRootDir, "scripts/tokens_codegen.rs"))
    inputs.file(File(repoRootDir, "scripts/c_sources.env"))
    outputs.file(File(dstDir, "libn3k0_android.so"))

    workingDir = rustCrateDir

    doFirst {
        val ndkDir = android.ndkDirectory
        val osName = System.getProperty("os.name").lowercase()
        val hostTag = when {
            osName.contains("mac") || osName.contains("darwin") -> "darwin-x86_64"
            osName.contains("win") -> "windows-x86_64"
            else -> "linux-x86_64"
        }
        val llvmBin = File(ndkDir, "toolchains/llvm/prebuilt/$hostTag/bin")
        val exeSuffix = if (hostTag.startsWith("windows")) ".cmd" else ""
        val binSuffix = if (hostTag.startsWith("windows")) ".exe" else ""
        val clangPrefix = when (requestedAbi) {
            "arm64-v8a" -> "aarch64-linux-android29"
            "x86_64" -> "x86_64-linux-android29"
            else -> error("Unsupported ABI $requestedAbi")
        }
        val targetEnvSuffix = rustTargetTriple.replace('-', '_')
        val targetEnvUpper = rustTargetTriple.replace('-', '_').uppercase()
        val ccPath = File(llvmBin, "$clangPrefix-clang$exeSuffix").absolutePath
        val cxxPath = File(llvmBin, "$clangPrefix-clang++$exeSuffix").absolutePath
        val arPath = File(llvmBin, "llvm-ar$binSuffix").absolutePath

        environment("CC_$targetEnvSuffix", ccPath)
        environment("CXX_$targetEnvSuffix", cxxPath)
        environment("AR_$targetEnvSuffix", arPath)
        environment("CARGO_TARGET_${targetEnvUpper}_LINKER", ccPath)

        val cargoArgs = mutableListOf("cargo", "build", "--locked", "--target", rustTargetTriple)
        if (!rustDebugBuild) {
            cargoArgs.add("--release")
        }
        commandLine(cargoArgs)
    }

    doLast {
        if (!outSo.isFile) {
            throw GradleException("Expected Rust library missing at ${outSo.absolutePath}")
        }
        dstDir.mkdirs()
        outSo.copyTo(File(dstDir, "libn3k0_android.so"), overwrite = true)
    }
}

tasks.named("preBuild") {
    dependsOn(copyBundledModels, buildRustAndroid)
}

dependencies {
    implementation("androidx.games:games-activity:4.4.0")
    implementation("androidx.appcompat:appcompat:1.7.0")
    implementation("androidx.core:core-ktx:1.15.0")
    implementation("androidx.annotation:annotation:1.9.1")

    // Full bundled ONNX Runtime (GTCRN + FlashSR + SwiftF0 + RVC v2 Persona)
    implementation("com.microsoft.onnxruntime:onnxruntime-android:1.22.0")

    // Tier 2 external Shizuku auto-detection & 1-tap UserService binding
    implementation("dev.rikka.shizuku:api:13.1.5")
    implementation("dev.rikka.shizuku:provider:13.1.5")

    // Clean @SystemApi AudioPolicy / AudioMix access inside UID 2000 bridge process
    implementation("org.lsposed.hiddenapibypass:hiddenapibypass:6.1")

    // TLS 1.3 + RSA client auth for zero-PC built-in Wireless Debugging
    implementation("org.conscrypt:conscrypt-android:2.5.3")

    testImplementation("junit:junit:4.13.2")
}
