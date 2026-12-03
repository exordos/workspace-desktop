//! Отслеживает переводы и настройки выпуска и добавляет значок в Windows-приложение.

/// Передаёт Cargo условия пересборки и подключает ресурсы приложения.
fn main() {
    println!("cargo::rerun-if-changed=locales");
    println!("cargo::rerun-if-env-changed=WORKSPACE_DICTATION_MODEL_URL");
    println!("cargo::rerun-if-env-changed=WORKSPACE_DESKTOP_RELEASE_TAG");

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
