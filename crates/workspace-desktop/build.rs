//! Отслеживает ресурсы и настройки выпуска, подключает системный захват экрана и значок Windows.

/// Передаёт Cargo условия пересборки и подключает ресурсы и библиотеки приложения.
fn main() {
    println!("cargo::rerun-if-changed=locales");
    println!("cargo::rerun-if-env-changed=WORKSPACE_DICTATION_MODEL_URL");
    println!("cargo::rerun-if-env-changed=WORKSPACE_DESKTOP_RELEASE_TAG");

    #[cfg(feature = "livekit-calls")]
    match std::env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("macos") => compile_screen_capture(),
        Ok("linux") => link_linux_screen_capture(),
        _ => {}
    }

    #[cfg(all(windows, feature = "gpui"))]
    embed_windows_icon();
}

/// Подключает библиотеки GLib, которые захват WebRTC использует для портала рабочего стола.
#[cfg(feature = "livekit-calls")]
fn link_linux_screen_capture() {
    for library in ["gio-2.0", "gobject-2.0", "glib-2.0"] {
        println!("cargo::rustc-link-lib={library}");
    }
}

/// Встраивает значок в исполняемый файл Windows, чтобы его могли найти GPUI и проводник.
#[cfg(all(windows, feature = "gpui"))]
fn embed_windows_icon() {
    let resource = "windows/app-icon.rc";
    println!("cargo::rerun-if-changed={resource}");
    println!("cargo::rerun-if-changed=assets/branding/app-icon.ico");
    println!("cargo::rerun-if-changed=assets/branding/app-icon-dark.ico");

    embed_resource::compile_for(resource, ["workspace-desktop"], embed_resource::NONE)
        .manifest_required()
        .expect("не удалось встроить значок Workspace Desktop для Windows");
}

/// Собирает системный выбор окна и экрана для предпросмотра на macOS.
#[cfg(feature = "livekit-calls")]
fn compile_screen_capture() {
    let source = "src/livekit_media/screen/macos.m";
    println!("cargo::rerun-if-changed={source}");
    cc::Build::new()
        .file(source)
        .flag("-fobjc-arc")
        .compile("workspace_screen_capture");
    for framework in ["CoreGraphics", "CoreMedia", "CoreVideo"] {
        println!("cargo::rustc-link-lib=framework={framework}");
    }
    // Приложение запускается и на macOS до появления ScreenCaptureKit.
    println!("cargo::rustc-link-arg=-Wl,-weak_framework,ScreenCaptureKit");
}
