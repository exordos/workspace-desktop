//! Разбирает политику обновлений и выбирает правило для платформы.
//! Сначала проверяются версия схемы, продукт, канал, тег и все платформы,
//! затем метод разрешения собирает итоговые правила и решение для установки.

use std::collections::BTreeMap;

use semver::Version;
use serde::Deserialize;
use thiserror::Error;

const PRODUCT: &str = "workspace-desktop";
const REQUIRED_RELEASE_TARGETS: [&str; 3] = ["macos-aarch64", "windows-x86_64", "linux-x86_64"];

/// Ошибки формата или несовместимой политики.
#[derive(Debug, Error)]
pub enum PolicyError {
    /// JSON или обязательные поля имеют неверный формат.
    #[error("invalid update policy: {0}")]
    Invalid(String), // Неверные данные или несовместимая политика.
}

/// Политика релиза после проверки формата, версии и данных пакетов.
#[derive(Debug)]
pub struct UpdatePolicy {
    payload: PolicyPayload,   // Проверенные исходные правила и пакеты выпуска.
    release_version: Version, // Версия релиза из JSON-политики.
}

impl UpdatePolicy {
    /// Возвращает версию релиза для сравнения с кэшированной политикой.
    pub fn release_version(&self) -> &Version {
        &self.release_version
    }

    /// Возвращает идентификатор релиза из JSON-политики.
    pub fn release_version_text(&self) -> &str {
        &self.payload.release_version
    }

    /// Применяет наследование для target и определяет решение для установленной версии.
    pub fn resolve_target(
        &self,
        target: &str,
        installed_version: &str,
        now_unix_seconds: i64,
        installed_os_version: Option<&str>,
    ) -> Result<ResolvedUpdate, PolicyError> {
        let package = self.payload.packages.get(target).cloned();
        let override_rule = self.payload.overrides.get(target);
        let offer = override_rule.and_then(|o| o.offer.as_ref()).map_or_else(
            || self.payload.defaults.offer.clone(),
            |o| o.apply(&self.payload.defaults.offer),
        );
        let required = match override_rule {
            None => self.payload.defaults.required_update.clone(),
            Some(o) => match &o.required_update {
                RequiredOverride::Inherit => self.payload.defaults.required_update.clone(),
                RequiredOverride::Clear(_) => None,
                RequiredOverride::Replace(patch) => {
                    Some(patch.apply(self.payload.defaults.required_update.as_ref())?)
                }
            },
        };
        let installed = parse_version(installed_version, "installedVersion")?;
        let os_compatible = package
            .as_ref()
            .is_some_and(|p| match &p.minimum_os_version {
                None => true,
                Some(minimum) => installed_os_version
                    .and_then(|v| compare_os_versions(v, minimum))
                    .is_some_and(|ordering| !ordering.is_lt()),
            });
        let decision = match (&package, os_compatible, &required) {
            (_, _, _) if installed >= self.release_version => UpdateDecision::Current,
            (None, _, _) => UpdateDecision::MissingPackage,
            (_, false, _) => UpdateDecision::IncompatibleOs,
            (Some(_), true, Some(rule)) if installed < rule.minimum_version => {
                if now_unix_seconds < rule.enforce_at {
                    UpdateDecision::Upcoming
                } else if now_unix_seconds < rule.expires_at {
                    UpdateDecision::Required
                } else if installed < self.release_version {
                    offer_decision()
                } else {
                    UpdateDecision::Current
                }
            }
            (Some(_), true, _) if installed < self.release_version => offer_decision(),
            _ => UpdateDecision::Current,
        };
        Ok(ResolvedUpdate {
            package,
            offer,
            required_update: required,
            decision,
        })
    }
}

/// Разбирает JSON и проверяет его привязку к стабильному тегу выпуска.
pub fn parse_policy(json: &[u8], expected_release_tag: &str) -> Result<UpdatePolicy, PolicyError> {
    let policy: PolicyPayload = serde_json::from_slice(json).map_err(invalid)?;
    let tag_version = parse_stable_release_tag(expected_release_tag)?;
    validate_policy(&policy, &tag_version)?;
    Ok(UpdatePolicy {
        release_version: parse_version(&policy.release_version, "releaseVersion")?,
        payload: policy,
    })
}

/// Принимает только стабильный тег вида `v1.2.3`, без prerelease и build metadata.
pub fn parse_stable_release_tag(tag: &str) -> Result<Version, PolicyError> {
    let raw = tag
        .strip_prefix('v')
        .ok_or_else(|| PolicyError::Invalid("stable release tag must start with v".into()))?;
    let version = parse_stable_version(raw, "stable release tag")?;
    if raw != format!("{}.{}.{}", version.major, version.minor, version.patch) {
        return Err(PolicyError::Invalid(
            "stable release tag must be vMAJOR.MINOR.PATCH".into(),
        ));
    }
    Ok(version)
}

/// Проверенный пакет и итоговые правила для выбранной платформы.
#[derive(Debug, Clone)]
pub struct ResolvedUpdate {
    /// Метаданные установщика, если этот target опубликован.
    pub package: Option<Package>, // Установщик, если он опубликован для target.
    /// Настройки обычного предложения после наследования.
    pub offer: Offer, // Параметры обычного предложения после наследования.
    /// Действующее правило минимума после наследования.
    pub required_update: Option<RequiredUpdate>, // Итоговый обязательный минимум.
    /// Результат сравнения версий, сроков и совместимости ОС.
    pub decision: UpdateDecision, // Решение для версии и времени проверки.
}

/// Результат проверки состояния обновления.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateDecision {
    /// Версия актуальна либо правило уже истекло.
    Current, // Установленная версия не ниже доступного выпуска.
    /// Обновление доступно или рекомендовано.
    Offer, // Доступен обычный выпуск с приоритетом из offer.
    /// Минимум назначен, но срок принуждения ещё не наступил.
    Upcoming, // Минимум назначен, но принуждение ещё не началось.
    /// Требуется обновление до истечения правила.
    Required, // Правило действует до срока expiresAt.
    /// Платформа не имеет пакета в релизе.
    MissingPackage, // Для платформы нет установщика в политике.
    /// ОС ниже минимума либо её версию нельзя подтвердить.
    IncompatibleOs, // ОС ниже минимума либо её версия неизвестна.
}

/// Возвращает решение обычного предложения; приоритет доступен через Offer.
fn offer_decision() -> UpdateDecision {
    UpdateDecision::Offer
}

/// Превращает ошибку разбора в единый тип ошибки политики.
fn invalid(error: impl std::fmt::Display) -> PolicyError {
    PolicyError::Invalid(error.to_string())
}
/// Разбирает SemVer и добавляет имя поля к сообщению об ошибке.
fn parse_version(value: &str, field: &str) -> Result<Version, PolicyError> {
    Version::parse(value).map_err(|e| PolicyError::Invalid(format!("{field}: {e}")))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(Clone)]
/// Строгая форма payload после проверки схемы и тега.
struct PolicyPayload {
    #[serde(rename = "schemaVersion")]
    schema_version: u32, // Версия схемы политики.
    product: String, // Идентификатор приложения.
    channel: String, // Канал выпуска.
    #[serde(rename = "releaseVersion")]
    release_version: String, // Версия без префикса v.
    defaults: Defaults, // Общие правила предложения и минимума.
    overrides: BTreeMap<String, Override>, // Исключения по платформам.
    packages: BTreeMap<String, Package>, // Данные установщиков для всех платформ.
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(Clone)]
/// Общие настройки, унаследованные всеми платформами.
struct Defaults {
    offer: Offer, // Общие параметры предложения новой версии.
    #[serde(
        rename = "requiredUpdate",
        deserialize_with = "nullable_required_update"
    )]
    required_update: Option<RequiredUpdate>, // Явный null отключает обязательный минимум.
}
/// Разбирает обязательное поле, где null означает отсутствие минимума.
fn nullable_required_update<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<RequiredUpdate>, D::Error> {
    Option::<RequiredUpdate>::deserialize(d)
}
#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
/// Параметры предложения новой версии.
pub struct Offer {
    pub priority: Priority, // Можно пропустить или следует выделить предложение.
    #[serde(rename = "systemNotice")]
    pub system_notice: SystemNotice, // Когда показывать системное уведомление.
}
#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
/// Приоритет предложения обновления.
pub enum Priority {
    Optional,    // Предложение можно пропустить.
    Recommended, // Предложение нужно заметно показать.
}
#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
/// Частота системного уведомления.
pub enum SystemNotice {
    Off,            // Не показывать системное уведомление.
    OncePerRelease, // Показать один раз для выпуска.
    EachLaunch,     // Показывать не чаще раза за запуск.
}
#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
/// Минимальная версия и сроки обязательного обновления.
pub struct RequiredUpdate {
    #[serde(rename = "minimumVersion", deserialize_with = "stable_version_string")]
    pub minimum_version: Version, // Установленные версии ниже этого значения ограничиваются.
    #[serde(rename = "enforceAt", deserialize_with = "utc_timestamp")]
    pub enforce_at: i64, // Unix-время начала ограничения, в секундах.
    #[serde(rename = "expiresAt", deserialize_with = "utc_timestamp")]
    pub expires_at: i64, // Unix-время окончания ограничения, в секундах.
    pub reason: RequiredReason, // Причина, которую покажет локализованный экран.
    #[serde(rename = "systemNotice")]
    pub system_notice: SystemNotice, // Режим уведомления для обязательного правила.
}
#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
/// Причина обязательного обновления.
pub enum RequiredReason {
    Security,      // Исправление безопасности.
    Compatibility, // Совместимость с сервером или форматом данных.
    Stability,     // Устранение проблемы стабильности.
    Other,         // Другая причина.
}
/// Разбирает стабильный SemVer из поля JSON.
fn stable_version_string<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Version, D::Error> {
    let s = String::deserialize(d)?;
    parse_stable_version(&s, "minimumVersion").map_err(serde::de::Error::custom)
}
/// Разбирает непустую версию в частичном правиле исключения.
fn optional_stable_version<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<Version>, D::Error> {
    let s = String::deserialize(d)?;
    parse_stable_version(&s, "minimumVersion")
        .map(Some)
        .map_err(serde::de::Error::custom)
}
/// Проверяет, что SemVer не содержит предварительную или build-версию.
fn parse_stable_version(value: &str, field: &str) -> Result<Version, PolicyError> {
    let version =
        Version::parse(value).map_err(|error| PolicyError::Invalid(format!("{field}: {error}")))?;
    if !version.pre.is_empty() || !version.build.is_empty() {
        return Err(PolicyError::Invalid(format!(
            "{field} must be a stable SemVer version"
        )));
    }
    Ok(version)
}
/// Разбирает UTC-время схемы и возвращает Unix-секунды.
fn utc_timestamp<'de, D: serde::Deserializer<'de>>(d: D) -> Result<i64, D::Error> {
    let s = String::deserialize(d)?;
    parse_utc(&s).map_err(serde::de::Error::custom)
}

#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
/// Метаданные опубликованного установщика и ограничение ОС.
pub struct Package {
    #[serde(rename = "assetName")]
    pub asset_name: String, // Точное имя установщика в выпуске.
    #[serde(rename = "sizeBytes")]
    pub size_bytes: u64, // Размер файла в байтах.
    pub sha256: String, // SHA-256 опубликованного файла.
    #[serde(rename = "minimumOsVersion", default)]
    pub minimum_os_version: Option<String>, // Минимальная версия ОС в точечной записи.
}

/// Сравнивает версии ОС из числовых компонентов, дополняя пропущенные нулями.
fn compare_os_versions(installed: &str, minimum: &str) -> Option<std::cmp::Ordering> {
    let parse = |value: &str| -> Option<Vec<u64>> {
        value
            .split('.')
            .map(|part| {
                if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
                    None
                } else {
                    part.parse().ok()
                }
            })
            .collect()
    };
    let installed = parse(installed)?;
    let minimum = parse(minimum)?;
    for index in 0..installed.len().max(minimum.len()) {
        let ordering = installed
            .get(index)
            .copied()
            .unwrap_or(0)
            .cmp(&minimum.get(index).copied().unwrap_or(0));
        if !ordering.is_eq() {
            return Some(ordering);
        }
    }
    Some(std::cmp::Ordering::Equal)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(Clone)]
/// Частичное исключение для одного target.
struct Override {
    #[serde(default, deserialize_with = "present_non_null")]
    offer: Option<OfferPatch>, // Заменяет только явно указанные поля предложения.
    #[serde(rename = "requiredUpdate", default)]
    required_update: RequiredOverride, // Наследует, заменяет или снимает минимум.
}
#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields)]
#[derive(Clone)]
/// Частичная замена параметров предложения.
struct OfferPatch {
    #[serde(default, deserialize_with = "present_non_null")]
    priority: Option<Priority>, // Новая важность или наследование.
    #[serde(
        rename = "systemNotice",
        default,
        deserialize_with = "present_non_null"
    )]
    system_notice: Option<SystemNotice>, // Новый режим баннера или наследование.
}
impl OfferPatch {
    /// Сливает исключение с общими настройками предложения.
    fn apply(&self, base: &Offer) -> Offer {
        Offer {
            priority: self.priority.unwrap_or(base.priority),
            system_notice: self.system_notice.unwrap_or(base.system_notice),
        }
    }
}
#[derive(Debug, Deserialize, Default)]
#[serde(untagged)]
#[derive(Clone)]
/// Состояние исключения обязательного правила в JSON.
enum RequiredOverride {
    Clear(()),              // Явный null снимает обязательность.
    Replace(RequiredPatch), // Объект меняет только переданные поля.
    #[default]
    Inherit,  // Поле отсутствует, поэтому действует общее правило.
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(Clone)]
/// Частичная замена обязательного правила.
struct RequiredPatch {
    #[serde(
        rename = "minimumVersion",
        default,
        deserialize_with = "optional_stable_version"
    )]
    minimum_version: Option<Version>, // Новый минимум или прежнее значение.
    #[serde(
        rename = "enforceAt",
        default,
        deserialize_with = "optional_utc_timestamp"
    )]
    enforce_at: Option<i64>, // Новый срок включения или прежнее значение.
    #[serde(
        rename = "expiresAt",
        default,
        deserialize_with = "optional_utc_timestamp"
    )]
    expires_at: Option<i64>, // Новый срок окончания или прежнее значение.
    #[serde(default, deserialize_with = "present_non_null")]
    reason: Option<RequiredReason>, // Новая причина или прежнее значение.
    #[serde(
        rename = "systemNotice",
        default,
        deserialize_with = "present_non_null"
    )]
    system_notice: Option<SystemNotice>, // Новый режим уведомлений или прежнее значение.
}
/// Читает заданное поле и отклоняет null вместо допустимого значения.
fn present_non_null<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(d).map(Some)
}
/// Разбирает UTC-время, которое присутствует в частичном правиле.
fn optional_utc_timestamp<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<i64>, D::Error> {
    let s = String::deserialize(d)?;
    parse_utc(&s).map(Some).map_err(serde::de::Error::custom)
}
impl RequiredPatch {
    /// Наследует пропущенные значения или требует полный объект для нового правила.
    fn apply(&self, base: Option<&RequiredUpdate>) -> Result<RequiredUpdate, PolicyError> {
        let base = base.ok_or_else(|| {
            PolicyError::Invalid(
                "override introducing requiredUpdate must provide every field".into(),
            )
        })?;
        Ok(RequiredUpdate {
            minimum_version: self
                .minimum_version
                .clone()
                .unwrap_or_else(|| base.minimum_version.clone()),
            enforce_at: self.enforce_at.unwrap_or(base.enforce_at),
            expires_at: self.expires_at.unwrap_or(base.expires_at),
            reason: self.reason.unwrap_or(base.reason),
            system_notice: self.system_notice.unwrap_or(base.system_notice),
        })
    }
}

/// Проверяет соответствие payload тегу, платформам и итоговым унаследованным правилам.
fn validate_policy(policy: &PolicyPayload, tag: &Version) -> Result<(), PolicyError> {
    if policy.schema_version != 1 || policy.product != PRODUCT || policy.channel != "stable" {
        return Err(PolicyError::Invalid(
            "unsupported schema, product, or channel".into(),
        ));
    }
    let release = parse_version(&policy.release_version, "releaseVersion")?;
    if &release != tag || !release.pre.is_empty() || !release.build.is_empty() {
        return Err(PolicyError::Invalid(
            "releaseVersion does not match stable tag".into(),
        ));
    }
    if policy.packages.is_empty() {
        return Err(PolicyError::Invalid("packages must not be empty".into()));
    }
    if REQUIRED_RELEASE_TARGETS
        .iter()
        .any(|target| !policy.packages.contains_key(*target))
    {
        return Err(PolicyError::Invalid(
            "packages must contain every required release target".into(),
        ));
    }
    for target in policy.packages.keys().chain(policy.overrides.keys()) {
        if expected_asset_name(target).is_none() {
            return Err(PolicyError::Invalid(format!("unsupported target {target}")));
        }
    }
    for target in policy.overrides.keys() {
        if !policy.packages.contains_key(target) {
            return Err(PolicyError::Invalid(format!(
                "override has no package for {target}"
            )));
        }
    }
    if let Some(req) = &policy.defaults.required_update {
        validate_requirement(req, &release)?;
    }
    for (target, over) in &policy.overrides {
        let req = match &over.required_update {
            RequiredOverride::Inherit => policy.defaults.required_update.as_ref(),
            RequiredOverride::Clear(_) => None,
            RequiredOverride::Replace(p) => {
                Some(&p.apply(policy.defaults.required_update.as_ref())?)
            }
        };
        if let Some(req) = req {
            validate_requirement(req, &release)
                .map_err(|e| PolicyError::Invalid(format!("{target}: {e}")))?;
        }
    }
    for (target, package) in &policy.packages {
        if expected_asset_name(target) != Some(package.asset_name.as_str())
            || package.size_bytes == 0
            || package.sha256.len() != 64
            || !package.sha256.bytes().all(|b| b.is_ascii_hexdigit())
            || package
                .minimum_os_version
                .as_deref()
                .is_some_and(|version| !valid_os_version(version))
        {
            return Err(PolicyError::Invalid(format!(
                "invalid package metadata for {target}"
            )));
        }
    }
    Ok(())
}
/// Проверяет допустимый минимум и порядок сроков обязательного обновления.
fn validate_requirement(req: &RequiredUpdate, release: &Version) -> Result<(), PolicyError> {
    if req.minimum_version > *release || req.enforce_at >= req.expires_at {
        return Err(PolicyError::Invalid(
            "invalid requiredUpdate version or time range".into(),
        ));
    }
    Ok(())
}
/// Возвращает имя пакета платформы, включая Intel Mac для старых выпусков.
fn expected_asset_name(target: &str) -> Option<&'static str> {
    match target {
        "macos-x86_64" => Some("workspace-desktop-macos-x86_64.zip"),
        "macos-aarch64" => Some("workspace-desktop-macos-arm64.zip"),
        "windows-x86_64" => Some("workspace-desktop-windows-x64.msi"),
        "linux-x86_64" => Some("workspace-desktop-linux-x64.tar.gz"),
        _ => None,
    }
}

/// Проверяет точечную запись версии ОС, которую выпускает CI.
fn valid_os_version(value: &str) -> bool {
    let mut parts = value.split('.');
    (1..=3).contains(&parts.clone().count())
        && parts.all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

/// Проверяет календарное UTC-время и переводит его в Unix-секунды.
fn parse_utc(s: &str) -> Result<i64, &'static str> {
    let b = s.as_bytes();
    if b.len() != 20
        || &b[4..5] != b"-"
        || &b[7..8] != b"-"
        || &b[10..11] != b"T"
        || &b[13..14] != b":"
        || &b[16..17] != b":"
        || &b[19..20] != b"Z"
    {
        return Err("timestamp must use UTC YYYY-MM-DDTHH:MM:SSZ");
    }
    let n = |a: usize, z: usize| {
        std::str::from_utf8(&b[a..z])
            .ok()
            .and_then(|v| v.parse::<i64>().ok())
            .ok_or("invalid timestamp")
    };
    let y = n(0, 4)?;
    let m = n(5, 7)?;
    let d = n(8, 10)?;
    let h = n(11, 13)?;
    let min = n(14, 16)?;
    let sec = n(17, 19)?;
    if !(1..=9999).contains(&y) || !(1..=12).contains(&m) || h > 23 || min > 59 || sec > 59 {
        return Err("invalid timestamp range");
    }
    let days = [
        31,
        if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) {
            29
        } else {
            28
        },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    if d < 1 || d > days[(m - 1) as usize] {
        return Err("invalid day of month");
    }
    let yy = y - if m <= 2 { 1 } else { 0 };
    let era = yy.div_euclid(400);
    let yoe = yy - era * 400;
    let mp = m + if m > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days_since = era * 146097 + doe - 719468;
    Ok(days_since * 86400 + h * 3600 + min * 60 + sec)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    /// Проверяет fixture обычного JSON и соответствие стабильному тегу.
    fn parses_plain_json_fixture() {
        let policy = parse_policy(include_bytes!("testdata/update-policy.json"), "v1.2.3")
            .expect("plain JSON fixture is valid");
        assert_eq!(policy.release_version(), &Version::new(1, 2, 3));
        let resolved = policy
            .resolve_target("macos-aarch64", "1.0.0", 0, Some("14.0"))
            .expect("target resolves");
        assert_eq!(resolved.decision, UpdateDecision::Offer);
        assert_eq!(
            resolved
                .package
                .expect("package exists")
                .minimum_os_version
                .as_deref(),
            Some("12.0")
        );
    }

    #[test]
    /// Принимает выпуск для Apple Silicon и сообщает об отсутствии пакета на Intel.
    fn resolves_policy_without_legacy_macos_intel_package() {
        let mut payload: serde_json::Value =
            serde_json::from_slice(include_bytes!("testdata/update-policy.json"))
                .expect("fixture is JSON");
        let packages = payload["packages"].as_object_mut().expect("packages map");
        packages.remove("macos-x86_64");
        let json = serde_json::to_vec(&payload).expect("policy serializes");
        let policy = parse_policy(&json, "v1.2.3").expect("Intel package is optional");
        let intel = policy
            .resolve_target("macos-x86_64", "1.0.0", 0, Some("14.0"))
            .expect("Intel target resolves");
        assert_eq!(intel.decision, UpdateDecision::MissingPackage);
        assert!(intel.package.is_none());
        let apple_silicon = policy
            .resolve_target("macos-aarch64", "1.0.0", 0, Some("14.0"))
            .expect("Apple Silicon target resolves");
        assert_eq!(apple_silicon.decision, UpdateDecision::Offer);

        let packages = payload["packages"].as_object_mut().expect("packages map");
        packages.remove("macos-aarch64");
        let json = serde_json::to_vec(&payload).expect("policy serializes");
        assert!(parse_policy(&json, "v1.2.3").is_err());
    }

    #[test]
    /// Проверяет явное снятие минимума и наследование частичных исключений.
    fn resolves_policy_overrides_and_required_dates() {
        let mut payload: serde_json::Value =
            serde_json::from_slice(include_bytes!("testdata/update-policy.json"))
                .expect("fixture is JSON");
        payload["defaults"]["requiredUpdate"] = serde_json::json!({
            "minimumVersion": "1.0.0",
            "enforceAt": "2026-12-10T09:00:00Z",
            "expiresAt": "2027-01-10T09:00:00Z",
            "reason": "security",
            "systemNotice": "eachLaunch"
        });
        payload["overrides"] = serde_json::json!({
            "macos-aarch64": { "requiredUpdate": null },
            "windows-x86_64": { "requiredUpdate": { "enforceAt": "2026-12-17T09:00:00Z" } }
        });
        let json = serde_json::to_vec(&payload).expect("policy serializes");
        let policy = parse_policy(&json, "v1.2.3").expect("effective rules are valid");
        let cleared = policy
            .resolve_target("macos-aarch64", "0.9.0", 0, Some("14.0"))
            .expect("target resolves");
        assert!(cleared.required_update.is_none());
        assert_eq!(cleared.decision, UpdateDecision::Offer);
        let upcoming = policy
            .resolve_target("windows-x86_64", "0.9.0", 0, None)
            .expect("target resolves");
        assert_eq!(upcoming.decision, UpdateDecision::Upcoming);
        assert_eq!(
            upcoming
                .required_update
                .expect("rule inherited")
                .minimum_version,
            Version::new(1, 0, 0)
        );
    }

    #[test]
    /// Отклоняет неправильную схему, несовпадение тега и нестабильные псевдонимы.
    fn rejects_invalid_policy_and_non_stable_aliases() {
        assert!(parse_stable_release_tag("v1.2.3-rc.1").is_err());
        assert!(parse_stable_release_tag("v1.2.3+build").is_err());
        assert!(parse_policy(include_bytes!("testdata/update-policy.json"), "v1.2.4").is_err());
        let invalid = br#"{"schemaVersion":1,"product":"workspace-desktop","channel":"stable","releaseVersion":"1.2.3"}"#;
        assert!(parse_policy(invalid, "v1.2.3").is_err());
    }

    #[test]
    /// Принимает только календарное UTC-время с секундной точностью.
    fn parses_only_utc_second_precision_timestamps() {
        assert_eq!(parse_utc("1970-01-01T00:00:00Z").unwrap(), 0);
        assert!(parse_utc("2026-12-10T09:00:00+00:00").is_err());
        assert!(parse_utc("2026-02-30T09:00:00Z").is_err());
    }

    #[test]
    /// Сравнивает версии ОС без требования к формату SemVer.
    fn compares_dotted_os_versions_without_assuming_semver() {
        assert_eq!(
            compare_os_versions("14.0", "13.6.1"),
            Some(std::cmp::Ordering::Greater)
        );
        assert_eq!(
            compare_os_versions("13.6", "13.6.0"),
            Some(std::cmp::Ordering::Equal)
        );
        assert_eq!(compare_os_versions("14.beta", "13.0"), None);
    }
}
