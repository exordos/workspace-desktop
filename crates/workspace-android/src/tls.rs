//! Подключает системную проверку сертификатов Android через JNI при запуске приложения.

use jni::{
    EnvUnowned, jni_mangle,
    objects::{JClass, JObject},
    sys::jboolean,
};
use rustls_platform_verifier::BuilderVerifierExt;
use workspace_core::workspace_direct::install_android_tls;

#[cfg(debug_assertions)]
use workspace_core::workspace_direct::{CertificateFailure, install_android_tls_diagnostics};

/// Принимает контекст приложения и включает системную проверку для сетевых клиентов Core.
#[jni_mangle("com.exordos.workspace.android.WorkspaceTls")]
pub fn initialize<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    context: JObject<'local>,
) -> jboolean {
    env.with_env(|env| -> jni::errors::Result<jboolean> {
        rustls_platform_verifier::android::init_with_env(env, context)?;
        let config = rustls::ClientConfig::builder_with_provider(
            rustls::crypto::ring::default_provider().into(),
        )
        .with_safe_default_protocol_versions()
        .and_then(BuilderVerifierExt::with_platform_verifier);
        let Ok(config) = config else {
            return Ok(false.into());
        };

        let mut config = config.with_no_client_auth();
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        #[cfg(debug_assertions)]
        install_android_tls_diagnostics(report_certificate_failure);
        install_android_tls(config);
        Ok(true.into())
    })
    .resolve::<jni::errors::LogErrorAndDefault>()
}

/// Записывает фиксированный код ошибки TLS в Android Logcat без сетевых данных.
#[cfg(debug_assertions)]
fn report_certificate_failure(failure: CertificateFailure) {
    use std::ffi::{c_char, c_int};

    #[link(name = "log")]
    unsafe extern "C" {
        /// Записывает статические строки с категорией в системный журнал Android.
        fn __android_log_write(priority: c_int, tag: *const c_char, text: *const c_char) -> c_int;
    }

    let message = match failure {
        CertificateFailure::UnknownIssuer => {
            c"workspace_tls event=certificate_rejected reason=unknown_issuer"
        }
        CertificateFailure::HostnameMismatch => {
            c"workspace_tls event=certificate_rejected reason=hostname_mismatch"
        }
        CertificateFailure::InvalidCertificate => {
            c"workspace_tls event=certificate_rejected reason=invalid_certificate"
        }
    };
    // Указатели относятся к статическим строкам с нулём в конце. Android копирует их при вызове.
    unsafe { __android_log_write(5, c"WorkspaceTls".as_ptr(), message.as_ptr()) };
}
