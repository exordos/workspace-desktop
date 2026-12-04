//! Загружает политику и метаданные GitHub, сверяет пакет и хранит последний принятый выпуск.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

use semver::Version;
use serde::{Deserialize, Serialize};
use workspace_core::update_policy::{UpdatePolicy, parse_policy};

use super::{Update, package::Package, parse_tag};

const LATEST_URL: &str = "https://api.github.com/repos/exordos/workspace-desktop/releases/latest";
const RELEASE_ROOT: &str = "https://github.com/exordos/workspace-desktop/releases";
const POLICY_NAME: &str = "update-policy.json";
const POLICY_LIMIT: usize = 128 * 1024;
const CACHE_NAME: &str = "update-policy-cache.json";

/// Условия проверки для текущей сборки и установленной системы.
#[derive(Clone)]
pub(super) struct Target {
    pub(super) key: &'static str,          // Ключ платформы из политики.
    pub(super) package: &'static str,      // Ожидаемое имя установщика для этой сборки.
    pub(super) os_version: Option<String>, // Установленная версия ОС, если адаптер её знает.
}

/// Политика, у которой проверены формат и соответствие тегу релиза.
pub(super) struct ReleasePolicy {
    pub(super) tag: String,          // Тег GitHub, к которому привязаны ассеты.
    pub(super) policy: UpdatePolicy, // Политика с данными пакетов и правилами.
}

/// Результат запроса. Для старых выпусков доступна обычная ссылка на загрузку.
pub(super) enum Latest {
    Policy(ReleasePolicy),  // Новый снимок прошёл проверку формата и метаданных.
    Legacy(Option<Update>), // Выпуск без политики, подходящий пакет может отсутствовать.
}

/// Сохраняет JSON вместе с тегом, по которому его скачали.
#[derive(Deserialize, Serialize)]
struct CachedRelease {
    tag: String,  // Тег, с которым сверяется версия в JSON.
    body: String, // Исходный файл из GitHub Releases.
}

impl CachedRelease {
    /// Проверяет формат JSON и связь с указанным тегом.
    fn parse(&self) -> Result<ReleasePolicy, &'static str> {
        let policy = parse_policy(self.body.as_bytes(), &self.tag).map_err(|_| "invalid_policy")?;
        Ok(ReleasePolicy {
            tag: self.tag.clone(),
            policy,
        })
    }
}

/// Описывает поля выпуска, нужные для сравнения версии и скачивания ассетов.
#[derive(Deserialize)]
struct GitHubRelease {
    tag_name: String,         // Тег GitHub с префиксом v.
    draft: bool,              // Черновик нельзя рекомендовать к установке.
    prerelease: bool,         // Предварительные выпуски исключены из стабильного канала.
    assets: Vec<GitHubAsset>, // Имена и метаданные опубликованных файлов.
}

/// Описывает ассет в выдаче GitHub Releases.
#[derive(Deserialize)]
struct GitHubAsset {
    name: String,                         // Имя файла в релизе.
    state: String,                        // Пакет доступен после завершения загрузки в GitHub.
    browser_download_url: Option<String>, // Ссылка, привязанная к тегу.
    size: Option<u64>,                    // Размер опубликованного файла в байтах.
    digest: Option<String>,               // SHA-256, если его вернул GitHub.
}

impl GitHubAsset {
    /// Берёт размер и SHA-256 из метаданных старого релиза, если GitHub их предоставляет.
    fn package(&self) -> Option<Package> {
        let size = self.size.filter(|size| *size > 0)?;
        let sha256 = self.digest.as_deref()?.strip_prefix("sha256:")?;
        if sha256.len() != 64 || !sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        Some(Package {
            name: self.name.clone(),
            size,
            sha256: sha256.to_ascii_lowercase(),
        })
    }
}

impl GitHubRelease {
    /// Возвращает стабильную версию без предварительного суффикса.
    fn version(&self) -> Option<Version> {
        let version = parse_tag(&self.tag_name)?;
        (!self.draft && !self.prerelease && version.pre.is_empty() && version.build.is_empty())
            .then_some(version)
    }

    /// Ищет файл, который GitHub уже опубликовал.
    fn asset(&self, name: &str) -> Option<&GitHubAsset> {
        self.assets
            .iter()
            .find(|asset| asset.name == name && asset.state == "uploaded")
    }

    /// Сохраняет обычную загрузку для релиза, выпущенного до поддержки политики.
    fn legacy_update(&self, current: &Version, package: &str) -> Option<Update> {
        let version = self.version()?;
        let asset = self.asset(package)?;
        version.cmp_precedence(current).is_gt().then(|| {
            let url = download_url(&self.tag_name, package);
            let verified = (asset.browser_download_url.as_deref() == Some(url.as_str()))
                .then(|| asset.package())
                .flatten();
            Update::legacy(self.tag_name.clone(), verified)
        })
    }
}

/// Загружает последний выпуск, а затем JSON политики для того же тега.
pub(super) fn fetch(
    current: &Version,
    target: &Target,
    use_policy: bool,
    profile: Option<&Path>,
) -> Result<Latest, &'static str> {
    let client = reqwest::blocking::Client::builder()
        .https_only(true)
        .timeout(Duration::from_secs(5))
        .user_agent("Workspace-Desktop")
        .build()
        .map_err(|_| "client")?;
    let response = get(&client, LATEST_URL, 512 * 1024)?;
    let release: GitHubRelease = serde_json::from_slice(&response).map_err(|_| "metadata")?;
    if release.version().is_none() {
        return Err("unstable_release");
    }
    if !use_policy {
        return Ok(Latest::Legacy(
            release.legacy_update(current, target.package),
        ));
    }
    let Some(asset) = release.asset(POLICY_NAME) else {
        if release.assets.iter().any(|asset| asset.name == POLICY_NAME) {
            return Err("policy_not_uploaded");
        }
        return Ok(Latest::Legacy(
            release.legacy_update(current, target.package),
        ));
    };
    let expected_url = download_url(&release.tag_name, POLICY_NAME);
    if asset.browser_download_url.as_deref() != Some(expected_url.as_str()) {
        return Err("policy_url");
    }
    let bytes = get(&client, &expected_url, POLICY_LIMIT)?;
    let cache = CachedRelease {
        tag: release.tag_name.clone(),
        body: String::from_utf8(bytes).map_err(|_| "policy_encoding")?,
    };
    let policy = cache.parse()?;
    let resolved = policy
        .policy
        .resolve_target(
            target.key,
            &current.to_string(),
            0,
            target.os_version.as_deref(),
        )
        .map_err(|_| "policy_target")?;
    if let Some(package) = resolved.package {
        let asset = release
            .asset(&package.asset_name)
            .ok_or("package_missing")?;
        if package.asset_name != target.package
            || asset.size != Some(package.size_bytes)
            || asset.digest.as_ref().is_some_and(|digest| {
                digest.strip_prefix("sha256:") != Some(package.sha256.as_str())
            })
        {
            return Err("package_metadata");
        }
    }
    if let Some(profile) = profile
        && let Ok(Some(newer)) = save_cache(profile, &cache, &policy)
    {
        return Ok(Latest::Policy(newer));
    }
    Ok(Latest::Policy(policy))
}

/// Загружает небольшой ответ и отбрасывает данные сверх лимита.
fn get(
    client: &reqwest::blocking::Client,
    url: &str,
    limit: usize,
) -> Result<Vec<u8>, &'static str> {
    let response = client
        .get(url)
        .send()
        .and_then(reqwest::blocking::Response::error_for_status)
        .map_err(|_| "network")?;
    limited(response, limit).map_err(|_| "response_size")
}

/// Отличает полный ответ от обрезанного файла, даже если его начало содержит корректный JSON.
fn limited(reader: impl Read, limit: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(io::Error::other(
            "Файл политики превышает допустимый размер",
        ));
    }
    Ok(bytes)
}

/// Отдаёт ранее принятую политику после повторной проверки формата и тега.
pub(super) fn load_cache(profile: &Path) -> Option<ReleasePolicy> {
    let file = File::open(profile.join(CACHE_NAME)).ok()?;
    let bytes = limited(file, 2 * POLICY_LIMIT + 1024).ok()?;
    let cache: CachedRelease = serde_json::from_slice(&bytes).ok()?;
    cache.parse().ok()
}

/// Под блокировкой профиля обновлений сохраняет снимок атомарно и защищает от отката версии.
fn save_cache(
    profile: &Path,
    cache: &CachedRelease,
    policy: &ReleasePolicy,
) -> io::Result<Option<ReleasePolicy>> {
    fs::create_dir_all(profile)?;
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(profile.join("update-policy-cache.lock"))?;
    lock.lock()?;
    if let Some(previous) = load_cache(profile)
        && !policy
            .policy
            .release_version()
            .cmp_precedence(previous.policy.release_version())
            .is_gt()
    {
        return Ok(Some(previous));
    }
    let mut file = tempfile::NamedTempFile::new_in(profile)?;
    serde_json::to_writer(&mut file, cache)?;
    file.flush()?;
    file.as_file().sync_all()?;
    file.persist(profile.join(CACHE_NAME))?;
    Ok(None)
}

/// Формирует ссылку на ассет конкретной версии в официальном репозитории.
pub(super) fn download_url(tag: &str, asset: &str) -> String {
    format!("{RELEASE_ROOT}/download/{tag}/{asset}")
}

/// Формирует страницу релиза для пользователя, который не может установить пакет автоматически.
pub(super) fn release_url(tag: &str) -> String {
    format!("{RELEASE_ROOT}/tag/{tag}")
}

/// Возвращает файл отметки, отдельный для обычного предложения и обязательного правила.
pub(super) fn marker(profile: &Path, tag: &str, action: &str) -> PathBuf {
    profile
        .join("update-notices")
        .join(format!("{tag}-{action}"))
}

/// Запоминает отметку для следующего запуска после показа баннера или пропуска версии.
pub(super) fn record_marker(path: &Path) -> io::Result<()> {
    let directory = path
        .parent()
        .ok_or_else(|| io::Error::other("Путь отметки"))?;
    fs::create_dir_all(directory)?;
    File::create(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const MSI: &str = "workspace-desktop-windows-x64.msi";

    /// Собирает локальный ответ GitHub с одним опубликованным установщиком.
    fn release(tag: &str) -> GitHubRelease {
        GitHubRelease {
            tag_name: tag.into(),
            draft: false,
            prerelease: false,
            assets: vec![GitHubAsset {
                name: MSI.into(),
                state: "uploaded".into(),
                browser_download_url: None,
                size: None,
                digest: None,
            }],
        }
    }

    /// Без хеша остаётся страница релиза, а черновики и другие платформы исключены.
    #[test]
    fn legacy_download_only_targets_newer_stable_matching_packages() {
        let current = parse_tag("v0.1.9").unwrap();
        let update = release("v0.1.10").legacy_update(&current, MSI).unwrap();
        assert!(update.package.is_none());

        let mut verified = release("v0.1.10");
        verified.assets[0].browser_download_url = Some(download_url("v0.1.10", MSI));
        verified.assets[0].size = Some(42);
        verified.assets[0].digest = Some(format!("sha256:{}", "a".repeat(64)));
        let package = verified
            .legacy_update(&current, MSI)
            .unwrap()
            .package
            .unwrap();
        assert_eq!(package.size, 42);

        verified.assets[0].browser_download_url = Some("https://example.org/setup.msi".into());
        assert!(
            verified
                .legacy_update(&current, MSI)
                .unwrap()
                .package
                .is_none()
        );
        for tag in ["v0.1.9", "v0.1.8", "v0.1.10-rc.2", "latest"] {
            assert!(release(tag).legacy_update(&current, MSI).is_none());
        }
        let mut draft = release("v0.1.10");
        draft.draft = true;
        assert!(draft.legacy_update(&current, MSI).is_none());
        assert!(
            release("v0.1.10")
                .legacy_update(&current, "other.msi")
                .is_none()
        );
        let rc = parse_tag("v0.1.10-rc.2").unwrap();
        assert!(release("v0.1.10").legacy_update(&rc, MSI).is_some());
    }

    /// Ограничивает полный ответ и отклоняет корректный JSON с лишними байтами.
    #[test]
    fn rejects_oversized_response() {
        assert_eq!(limited(&b"{}"[..], 2).unwrap(), b"{}");
        assert!(limited(&b"{} "[..], 2).is_err());
    }

    /// Перечитывает JSON от CI с диска и отбрасывает копию с неверным тегом.
    #[test]
    fn ci_policy_survives_restart_but_mismatched_tag_is_ignored() {
        let cache = CachedRelease {
            tag: "v1.2.3".into(),
            body: include_str!("../../../../../workspace-core/src/testdata/update-policy.json")
                .into(),
        };
        let policy = cache.parse().unwrap();
        let profile = tempfile::tempdir().unwrap();
        assert!(
            save_cache(profile.path(), &cache, &policy)
                .unwrap()
                .is_none()
        );
        let loaded = load_cache(profile.path()).unwrap();
        assert_eq!(loaded.tag, cache.tag);
        assert_eq!(
            loaded.policy.release_version(),
            policy.policy.release_version()
        );
        let altered = CachedRelease {
            tag: "v1.2.4".into(),
            body: cache.body,
        };
        fs::write(
            profile.path().join(CACHE_NAME),
            serde_json::to_vec(&altered).unwrap(),
        )
        .unwrap();
        assert!(load_cache(profile.path()).is_none());
    }
}
