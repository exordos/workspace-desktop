//! Запускает генератор Kotlin той же версии UniFFI, что и библиотека Android.

/// Передаёт аргументы сборки командному интерфейсу UniFFI.
fn main() {
    uniffi::uniffi_bindgen_main();
}
