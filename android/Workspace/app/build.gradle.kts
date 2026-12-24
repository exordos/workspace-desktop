import org.gradle.process.ExecOperations
import org.gradle.work.DisableCachingByDefault
import javax.inject.Inject

plugins {
    id("com.android.application") version "9.0.1"
    id("org.jetbrains.kotlin.plugin.compose") version "2.3.10"
}

val minimumAndroidApi = 30
val supportedAbis = listOf("x86_64", "arm64-v8a")

android {
    namespace = "com.exordos.workspace.android"
    compileSdk {
        version = release(36) {
            minorApiLevel = 1
        }
    }
    buildToolsVersion = "36.0.0"
    ndkVersion = "30.0.16248370"

    defaultConfig {
        applicationId = "com.exordos.workspace.android"
        minSdk = minimumAndroidApi
        targetSdk = 36
        versionCode = 1
        versionName = "0.1.0"
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"

        ndk {
            abiFilters.addAll(supportedAbis)
        }
    }

    buildTypes {
        debug {
            applicationIdSuffix = ".debug"
        }
    }

    buildFeatures {
        compose = true
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}

@DisableCachingByDefault(because = "Cargo manages its own incremental build outputs")
abstract class GenerateWorkspaceBindings @Inject constructor(
    private val execOperations: ExecOperations,
) : DefaultTask() {
    @get:Internal
    abstract val repositoryDirectory: DirectoryProperty

    @get:Internal
    abstract val ndkDirectory: DirectoryProperty

    @get:Input
    abstract val minimumApi: Property<Int>

    @get:Input
    abstract val androidAbis: ListProperty<String>

    @get:Input
    abstract val releaseBuild: Property<Boolean>

    @get:OutputDirectory
    abstract val kotlinDirectory: DirectoryProperty

    @get:OutputDirectory
    abstract val jniDirectory: DirectoryProperty

    init {
        // Cargo учитывает исходники, настройки среды и зависимости из общего workspace.
        outputs.upToDateWhen { false }
    }

    @TaskAction
    fun generate() {
        val repository = repositoryDirectory.get().asFile
        val jni = jniDirectory.get().asFile
        val kotlin = kotlinDirectory.get().asFile
        val abis = androidAbis.get()

        execOperations.exec {
            workingDir(repository)
            environment("ANDROID_NDK_HOME", ndkDirectory.get().asFile)
            val arguments = mutableListOf("cargo", "ndk", "--platform", minimumApi.get().toString())
            abis.forEach { abi -> arguments.addAll(listOf("--target", abi)) }
            arguments.addAll(listOf("--output-dir", jni.absolutePath, "build", "--locked", "-p", "workspace-android", "--lib"))
            if (releaseBuild.get()) {
                arguments.add("--release")
            }
            commandLine(arguments)
        }

        // Обе ABI собраны из одного crate. Метаданных первой достаточно для генерации Kotlin.
        execOperations.exec {
            workingDir(repository)
            commandLine(
                "cargo", "run", "--locked", "-p", "workspace-android",
                "--features", "bindgen", "--bin", "workspace-android-bindgen", "--",
                "generate", "--library", jni.resolve("${abis.first()}/libworkspace_android.so").absolutePath,
                "--language", "kotlin", "--out-dir", kotlin.absolutePath, "--no-format",
            )
        }
    }
}

androidComponents {
    onVariants { variant ->
        val variantTitle = variant.name.replaceFirstChar { it.uppercaseChar() }
        val generateBindings = tasks.register<GenerateWorkspaceBindings>("generate${variantTitle}WorkspaceBindings") {
            repositoryDirectory.set(rootProject.layout.projectDirectory.dir("../.."))
            ndkDirectory.set(sdkComponents.ndkDirectory)
            minimumApi.set(minimumAndroidApi)
            androidAbis.set(supportedAbis)
            releaseBuild.set(variant.buildType == "release")
            kotlinDirectory.set(layout.buildDirectory.dir("generated/workspaceRust/${variant.name}/kotlin"))
            jniDirectory.set(layout.buildDirectory.dir("generated/workspaceRust/${variant.name}/jniLibs"))
        }
        checkNotNull(variant.sources.kotlin).addGeneratedSourceDirectory(
            generateBindings,
            GenerateWorkspaceBindings::kotlinDirectory,
        )
        checkNotNull(variant.sources.jniLibs).addGeneratedSourceDirectory(
            generateBindings,
            GenerateWorkspaceBindings::jniDirectory,
        )
    }
}

// Kotlin-обвязка использует версию Android-библиотеки из Rust lockfile.
val rustlsAndroidVersion = providers.fileContents(rootProject.layout.projectDirectory.file("../../Cargo.lock")).asText.map { lockfile ->
    checkNotNull(Regex("""(?m)^name = "rustls-platform-verifier-android"\r?\nversion = "([^"]+)"$""")
        .find(lockfile)?.groupValues?.get(1)) {
        "Cargo.lock does not contain rustls-platform-verifier-android"
    }
}

dependencies {
    val composeBom = platform("androidx.compose:compose-bom:2025.07.00")
    implementation(composeBom)
    implementation("androidx.activity:activity-compose:1.9.3")
    implementation("androidx.compose.material3:material3:1.4.0")
    implementation("io.livekit:livekit-android:2.32.0")
    implementation("net.java.dev.jna:jna:5.18.1@aar")
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-android:1.10.2")
    implementation("org.rustls:rustls-platform-verifier:${rustlsAndroidVersion.get()}")
    debugImplementation("androidx.compose.ui:ui-test-manifest")

    androidTestImplementation(composeBom)
    androidTestImplementation("androidx.compose.ui:ui-test-junit4")
    // Эта версия использует публичный API ввода на Android 17.
    androidTestImplementation("androidx.test.espresso:espresso-core:3.7.0")
    androidTestImplementation("androidx.test.ext:junit:1.3.0")
    androidTestImplementation("androidx.test:runner:1.7.0")
}
