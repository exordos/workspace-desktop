pluginManagement {
    repositories {
        google()
        mavenCentral()
        gradlePluginPortal()
    }
}

dependencyResolutionManagement {
    repositoriesMode.set(RepositoriesMode.FAIL_ON_PROJECT_REPOS)
    repositories {
        google()
        mavenCentral()
        exclusiveContent {
            forRepository {
                maven {
                    name = "LiveKitAudioSwitch"
                    url = uri("https://jitpack.io")
                }
            }
            filter {
                includeVersion("com.github.davidliu", "audioswitch", "039a35aefab7747c557242fa216c9ea11743b604")
            }
        }
        exclusiveContent {
            forRepository {
                maven {
                    name = "RustlsAndroid"
                    url = uri("https://raw.githubusercontent.com/rustls/rustls-platform-verifier/maven-archive/android-release-support/maven/")
                }
            }
            filter {
                includeModule("org.rustls", "rustls-platform-verifier")
            }
        }
    }
}

rootProject.name = "Workspace"
include(":app")
