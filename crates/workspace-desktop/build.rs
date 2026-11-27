//! Сообщает Cargo, что изменения переводов или адреса модели требуют пересборки Desktop.

/// Отслеживает переводы и адрес модели, заданный CI при сборке выпуска.
fn main() {
    println!("cargo::rerun-if-changed=locales");
    println!("cargo::rerun-if-env-changed=WORKSPACE_DICTATION_MODEL_URL");
}
