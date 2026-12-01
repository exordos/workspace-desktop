//! Сообщает Cargo, какие переводы и настройки выпуска требуют пересборки Desktop.

/// Отслеживает переводы, версию выпуска и заданный в CI адрес модели.
fn main() {
    println!("cargo::rerun-if-changed=locales");
    println!("cargo::rerun-if-env-changed=WORKSPACE_DICTATION_MODEL_URL");
    println!("cargo::rerun-if-env-changed=WORKSPACE_DESKTOP_RELEASE_TAG");
}
