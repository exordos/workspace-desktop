//! Настраивает HTTPS и WSS к серверу Workspace, включая прямой маршрут на macOS.

use std::time::Duration;

use reqwest::{Certificate, Client, ClientBuilder, Url, redirect::Policy};
use tokio::net::TcpStream;
use tokio_tungstenite::{
    Connector, MaybeTlsStream, WebSocketStream, connect_async_tls_with_config,
    tungstenite::{
        Error, handshake::client::Request, handshake::client::Response, protocol::WebSocketConfig,
    },
};

#[cfg(target_os = "macos")]
use std::{ffi::CString, io, net::SocketAddr, num::NonZeroU32};

#[cfg(target_os = "android")]
static ANDROID_TLS: std::sync::OnceLock<rustls::ClientConfig> = std::sync::OnceLock::new();

/// Принимает настройки системной проверки Android до запуска сетевых клиентов.
#[cfg(target_os = "android")]
pub fn install_android_tls(config: rustls::ClientConfig) {
    ANDROID_TLS.get_or_init(|| config);
}

#[cfg(all(target_os = "android", debug_assertions))]
static ANDROID_TLS_DIAGNOSTICS: std::sync::OnceLock<fn(CertificateFailure)> =
    std::sync::OnceLock::new();

/// Категория отказа проверки TLS без сведений об адресе или сертификате.
#[cfg(all(target_os = "android", debug_assertions))]
pub enum CertificateFailure {
    UnknownIssuer,      // Цепочка не ведёт к доверенному центру.
    HostnameMismatch,   // Имя сервера не соответствует сертификату.
    InvalidCertificate, // Проверка сертификата отклонена по другой причине.
}

/// Подключает вывод безопасной категории отказа в системный журнал отладочной сборки.
#[cfg(all(target_os = "android", debug_assertions))]
pub fn install_android_tls_diagnostics(report: fn(CertificateFailure)) {
    ANDROID_TLS_DIAGNOSTICS.get_or_init(|| report);
}

/// Передаёт только категорию отказа, когда TLS отклонил сертификат.
#[cfg(all(target_os = "android", debug_assertions))]
pub(crate) fn report_android_certificate_failure(mut error: &(dyn std::error::Error + 'static)) {
    use rustls::CertificateError;

    let Some(report) = ANDROID_TLS_DIAGNOSTICS.get() else {
        return;
    };
    loop {
        if let Some(rustls::Error::InvalidCertificate(reason)) = error.downcast_ref() {
            let failure = match reason {
                CertificateError::UnknownIssuer => CertificateFailure::UnknownIssuer,
                CertificateError::NotValidForName
                | CertificateError::NotValidForNameContext { .. } => {
                    CertificateFailure::HostnameMismatch
                }
                _ => CertificateFailure::InvalidCertificate,
            };
            report(failure);
            return;
        }
        let next = error
            .downcast_ref::<std::io::Error>()
            .and_then(std::io::Error::get_ref)
            .map(|inner| inner as &dyn std::error::Error)
            .or_else(|| error.source());
        let Some(next) = next else { return };
        error = next;
    }
}

/// Системная проверка сертификатов ещё не подключена в Android-процессе.
#[derive(Debug, thiserror::Error)]
#[error("Workspace system TLS is unavailable")]
pub(crate) struct TlsSetupError;

/// Выбирает системный маршрут или явно заданный интерфейс для соединений Workspace.
#[derive(Clone, Default)]
pub enum WorkspaceRoute {
    #[default]
    System, // Ядро ОС выбирает маршрут по своим настройкам.
    #[cfg(target_os = "macos")]
    Direct(DirectInterface), // Сокеты закреплены за выбранным интерфейсом.
}

/// Хранит проверенное имя интерфейса для HTTPS и WSS.
#[cfg(target_os = "macos")]
#[derive(Clone)]
pub struct DirectInterface(String); // Имя интерфейса macOS, например `en0`.

impl WorkspaceRoute {
    /// Включает прямой режим, если указанный сетевой интерфейс существует.
    #[cfg(target_os = "macos")]
    pub fn direct(interface: &str) -> io::Result<Self> {
        interface_index(interface)?;
        Ok(Self::Direct(DirectInterface(interface.to_owned())))
    }

    /// Настраивает общие правила HTTPS для запросов к сервисам Workspace.
    pub(crate) fn https(
        &self,
        certificate: Option<Certificate>,
    ) -> Result<ClientBuilder, TlsSetupError> {
        let mut builder = Client::builder()
            .https_only(true)
            .redirect(Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(20));
        if let Some(certificate) = certificate {
            builder = builder
                .tls_built_in_root_certs(false)
                .add_root_certificate(certificate);
        } else {
            #[cfg(target_os = "ios")]
            {
                builder = builder.use_preconfigured_tls(ios_http1_tls());
            }
            #[cfg(target_os = "android")]
            {
                builder = builder.use_preconfigured_tls(android_tls()?.clone());
            }
        }
        #[cfg(target_os = "macos")]
        if let Self::Direct(interface) = self {
            return Ok(builder.no_proxy().interface(&interface.0));
        }
        Ok(builder)
    }

    /// Привязывает блокирующий HTTPS-клиент авторизации к тому же интерфейсу.
    pub(crate) fn iam_https(
        &self,
        builder: reqwest::blocking::ClientBuilder,
    ) -> Result<reqwest::blocking::ClientBuilder, TlsSetupError> {
        #[cfg(target_os = "macos")]
        if let Self::Direct(interface) = self {
            return Ok(builder.no_proxy().interface(&interface.0));
        }
        #[cfg(target_os = "ios")]
        let builder = builder.use_preconfigured_tls(ios_http1_tls());
        #[cfg(target_os = "android")]
        let builder = builder.use_preconfigured_tls(android_tls()?.clone());
        Ok(builder)
    }

    /// Открывает WSS выбранным маршрутом, сохраняя исходный адрес для проверки TLS.
    pub(crate) async fn websocket(
        &self,
        request: Request,
        config: WebSocketConfig,
        connector: Option<Connector>,
    ) -> Result<(WebSocketStream<MaybeTlsStream<TcpStream>>, Response), Error> {
        #[cfg(target_os = "macos")]
        if let Self::Direct(interface) = self {
            let stream = interface.connect(&request).await?;
            return tokio_tungstenite::client_async_tls_with_config(
                request,
                stream,
                Some(config),
                connector,
            )
            .await;
        }
        #[cfg(target_os = "ios")]
        let connector = connector.or_else(|| Some(Connector::Rustls(ios_http1_tls().into())));
        #[cfg(target_os = "android")]
        let connector = match connector {
            Some(connector) => Some(connector),
            None => {
                let tls = android_tls().map_err(std::io::Error::other)?;
                Some(Connector::Rustls(tls.clone().into()))
            }
        };
        connect_async_tls_with_config(request, Some(config), false, connector).await
    }
}

/// Возвращает системную проверку Android или останавливает запрос до выхода в сеть.
#[cfg(target_os = "android")]
fn android_tls() -> Result<&'static rustls::ClientConfig, TlsSetupError> {
    ANDROID_TLS.get().ok_or(TlsSetupError)
}

/// Настраивает TLS для HTTP/1.1 и WSS с проверкой сертификатов через системное хранилище iOS.
#[cfg(target_os = "ios")]
fn ios_http1_tls() -> rustls::ClientConfig {
    use rustls_platform_verifier::BuilderVerifierExt;

    // На iOS Security.framework проверяет цепочку и имя сервера с системными настройками доверия.
    let mut tls = rustls::ClientConfig::builder_with_provider(
        rustls::crypto::ring::default_provider().into(),
    )
    .with_safe_default_protocol_versions()
    .expect("ring поддерживает стандартные версии TLS")
    .with_platform_verifier()
    .expect("системная проверка iOS настраивается без дополнительных корней")
    .with_no_client_auth();
    tls.alpn_protocols = vec![b"http/1.1".to_vec()];
    tls
}

/// Проверяет, что адрес аккаунта задаёт корень HTTPS-сервера Workspace.
pub(crate) fn https_origin(server: &str) -> Option<Url> {
    let url = Url::parse(server).ok()?;
    (url.scheme() == "https"
        && url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.path() == "/"
        && url.query().is_none()
        && url.fragment().is_none())
    .then_some(url)
}

#[cfg(target_os = "macos")]
impl DirectInterface {
    /// Пробует адреса сервера через выбранный интерфейс и возвращает первое успешное соединение.
    async fn connect(&self, request: &Request) -> io::Result<TcpStream> {
        use futures::{StreamExt, stream::FuturesUnordered};

        let host = request
            .uri()
            .host()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Не указан сервер WSS"))?;
        let host = host.trim_start_matches('[').trim_end_matches(']');
        let port = request.uri().port_u16().unwrap_or(443);
        let interface = interface_index(&self.0)?;
        let addresses = tokio::net::lookup_host((host, port)).await?;
        // Недоступный IPv6 не должен задерживать подключение по рабочему IPv4.
        let mut attempts = addresses
            .map(|address| connect_bound(address, interface))
            .collect::<FuturesUnordered<_>>();
        let mut last_error = io::Error::new(io::ErrorKind::NotFound, "DNS не вернул адрес сервера");
        while let Some(result) = attempts.next().await {
            match result {
                Ok(stream) => return Ok(stream),
                Err(error) => last_error = error,
            }
        }
        Err(last_error)
    }
}

/// Получает индекс интерфейса из текущей конфигурации macOS.
#[cfg(target_os = "macos")]
fn interface_index(interface: &str) -> io::Result<NonZeroU32> {
    if interface.is_empty()
        || interface.len() >= libc::IFNAMSIZ
        || !interface.bytes().all(|byte| byte.is_ascii_alphanumeric())
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Неверное имя интерфейса",
        ));
    }
    let name = CString::new(interface)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "Неверное имя интерфейса"))?;
    // CString держит корректную строку C в памяти на время системного вызова.
    let index = unsafe { libc::if_nametoindex(name.as_ptr()) };
    NonZeroU32::new(index)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Сетевой интерфейс не найден"))
}

/// Закрепляет сокет за интерфейсом до соединения с сервером.
#[cfg(target_os = "macos")]
async fn connect_bound(address: SocketAddr, interface: NonZeroU32) -> io::Result<TcpStream> {
    use socket2::SockRef;
    use tokio::net::TcpSocket;

    let socket = match address {
        SocketAddr::V4(_) => {
            let socket = TcpSocket::new_v4()?;
            SockRef::from(&socket).bind_device_by_index_v4(Some(interface))?;
            socket
        }
        SocketAddr::V6(_) => {
            let socket = TcpSocket::new_v6()?;
            SockRef::from(&socket).bind_device_by_index_v6(Some(interface))?;
            socket
        }
    };
    socket.set_nodelay(true)?;
    socket.connect(address).await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Системная проверка отклоняет частный CA, а явный CA разрешает тот же WSS.
    #[tokio::test]
    async fn private_websocket_ca_overrides_system_trust() {
        use rustls::{
            ClientConfig, RootCertStore, ServerConfig,
            crypto::ring,
            pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
        };
        use std::{io::ErrorKind, sync::Arc};
        use tokio::{net::TcpListener, time::timeout};
        use tokio_rustls::TlsAcceptor;
        use tokio_tungstenite::{accept_async, tungstenite::client::IntoClientRequest};

        let cert = CertificateDer::from_pem_slice(include_bytes!(
            "../../../tests/fixtures/tls/localhost.pem"
        ))
        .unwrap();
        let key = PrivateKeyDer::from_pem_slice(include_bytes!(
            "../../../tests/fixtures/tls/localhost-key.pem"
        ))
        .unwrap();
        let ca =
            CertificateDer::from_pem_slice(include_bytes!("../../../tests/fixtures/tls/ca.pem"))
                .unwrap();
        let provider = Arc::new(ring::default_provider());
        let server = ServerConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert], key)
            .unwrap();
        let acceptor = TlsAcceptor::from(Arc::new(server));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("wss://{}/events", listener.local_addr().unwrap());
        let mut roots = RootCertStore::empty();
        roots.add(ca).unwrap();
        let private_tls = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();

        let route = WorkspaceRoute::System;
        let server = async {
            let (default, _) = listener.accept().await.unwrap();
            assert!(acceptor.accept(default).await.is_err());
            let (explicit, _) = listener.accept().await.unwrap();
            let trusted = acceptor.accept(explicit).await.unwrap();
            accept_async(trusted).await.unwrap();
        };
        let client = async {
            let untrusted = route
                .websocket(
                    url.as_str().into_client_request().unwrap(),
                    WebSocketConfig::default(),
                    None,
                )
                .await
                .expect_err("частный CA отсутствует в системном доверии");
            // На iOS отказ должен прийти из проверки цепочки, а не из загрузки корней.
            assert!(
                matches!(untrusted, Error::Io(error) if error.kind() == ErrorKind::InvalidData)
            );
            route
                .websocket(
                    url.into_client_request().unwrap(),
                    WebSocketConfig::default(),
                    Some(Connector::Rustls(Arc::new(private_tls))),
                )
                .await
                .unwrap();
        };
        timeout(Duration::from_secs(5), async {
            tokio::join!(server, client);
        })
        .await
        .expect("проверка WSS с системным и частным доверием");
    }

    /// Ошибочный интерфейс отклоняется при включении режима.
    #[cfg(target_os = "macos")]
    #[test]
    fn rejects_invalid_interface() {
        assert!(WorkspaceRoute::direct("").is_err());
        assert!(WorkspaceRoute::direct("wpNoDevice99").is_err());
    }

    /// Фиксирует интерфейс исходящего TCP для обоих семейств адресов.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn connects_through_selected_interface() {
        use socket2::SockRef;
        use std::time::Duration;
        use tokio::net::TcpListener;
        use tokio::time::timeout;

        let WorkspaceRoute::Direct(interface) = WorkspaceRoute::direct("lo0").unwrap() else {
            panic!("ожидался прямой маршрут");
        };
        let expected = interface_index("lo0").unwrap();
        for address in ["127.0.0.1:0", "[::1]:0"] {
            let listener = TcpListener::bind(address).await.unwrap();
            let address = listener.local_addr().unwrap();
            let request = Request::builder()
                .uri(format!("wss://{address}/events"))
                .body(())
                .unwrap();
            let client = timeout(Duration::from_secs(3), interface.connect(&request))
                .await
                .unwrap()
                .unwrap();
            let socket = SockRef::from(&client);
            let bound = if address.is_ipv4() {
                socket.device_index_v4()
            } else {
                socket.device_index_v6()
            };
            assert_eq!(bound.unwrap(), Some(expected));
        }
    }
}
