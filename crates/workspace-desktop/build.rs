//! Отслеживает переводы и настройки выпуска и добавляет значок в Windows-приложение.

/// Передаёт Cargo условия пересборки и подключает ресурсы приложения.
fn main() {
    println!("cargo::rerun-if-changed=locales");
    println!("cargo::rerun-if-env-changed=WORKSPACE_DICTATION_MODEL_URL");
    println!("cargo::rerun-if-env-changed=WORKSPACE_DESKTOP_RELEASE_TAG");

    #[cfg(feature = "livekit-calls")]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        compile_screen_capture();
    }

    #[cfg(all(windows, feature = "gpui"))]
    embed_windows_icon();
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
