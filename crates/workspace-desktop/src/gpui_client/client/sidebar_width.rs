//! Рассчитывает ширину каталога чатов и запоминает выбор в локальном профиле.

use std::{
    io,
    ops::RangeInclusive,
    path::{Path, PathBuf},
};

use gpui::{Pixels, px};

const FILE_NAME: &str = "sidebar-width.json";
const DEFAULT_WIDTH: f32 = 299.;
const MIN_WIDTH: f32 = 240.;
const MAX_WIDTH: f32 = 720.;

/// Предпочтение пользователя в логических пикселях каталога без рейки папок.
pub(super) struct SidebarWidth {
    preferred: Pixels,     // Ширина до ограничений текущего окна.
    saved: Pixels,         // Последнее успешно записанное значение или размер первого запуска.
    path: Option<PathBuf>, // Файл профиля, None у окна без записи на диск.
}

impl SidebarWidth {
    /// Читает ширину из профиля или использует исходный размер каталога.
    pub(super) fn load(profile: Option<&Path>) -> Self {
        let path = profile.map(|profile| profile.join(FILE_NAME));
        let preferred = px(path.as_deref().and_then(read).unwrap_or(DEFAULT_WIDTH));
        Self {
            preferred,
            saved: preferred,
            path,
        }
    }

    /// Возвращает предпочтение без учёта текущей геометрии окна.
    pub(super) fn preferred(&self) -> Pixels {
        self.preferred
    }

    /// Принимает подтверждённую ширину каталога и записывает её в профиль.
    pub(super) fn commit(&mut self, width: Pixels) {
        let width = f32::from(width).round();
        let preferred = px(width.clamp(MIN_WIDTH, MAX_WIDTH));
        self.preferred = preferred;
        if self.saved != preferred
            && let Some(path) = self.path.as_deref()
        {
            match save(path, f32::from(preferred)) {
                Ok(()) => {
                    self.saved = preferred;
                    log::debug!("event=workspace_sidebar_width_save width={preferred:?} result=ok");
                }
                Err(error) => log::warn!(
                    "event=workspace_sidebar_width_save width={preferred:?} result=failed kind={:?}",
                    error.kind()
                ),
            }
        }
    }
}

/// Возвращает пределы каталога по правилам Electron и доступному месту рядом с правой панелью.
pub(super) fn bounds(viewport: Pixels, docked_maximum: Option<Pixels>) -> RangeInclusive<Pixels> {
    let viewport = f32::from(viewport);
    let maximum = (viewport * 0.4).round().clamp(MIN_WIDTH, MAX_WIDTH);
    let maximum = docked_maximum.map_or(maximum, |available| {
        maximum.min(f32::from(available).floor()).max(MIN_WIDTH)
    });
    let minimum = (viewport * 0.12).round().clamp(MIN_WIDTH, maximum);
    px(minimum)..=px(maximum)
}

/// Читает последнее допустимое значение, игнорируя отсутствующий или испорченный файл.
fn read(path: &Path) -> Option<f32> {
    let value = serde_json::from_slice::<f32>(&std::fs::read(path).ok()?).ok()?;
    (MIN_WIDTH..=MAX_WIDTH)
        .contains(&value)
        .then_some(value.round())
}

/// Заменяет прежнюю ширину только после успешной записи временного файла.
fn save(path: &Path, width: f32) -> io::Result<()> {
    let directory = path
        .parent()
        .ok_or_else(|| io::Error::other("Нет каталога профиля"))?;
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    serde_json::to_writer(file.as_file_mut(), &width)?;
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Проверяет исходную ширину и восстановление сделанного выбора из профиля.
    #[test]
    fn restores_committed_sidebar_width() {
        let directory = tempfile::tempdir().unwrap();
        let profile = Some(directory.path());
        let mut width = SidebarWidth::load(profile);
        assert_eq!(width.preferred(), px(299.));

        width.commit(px(410.));
        assert_eq!(SidebarWidth::load(profile).preferred(), px(410.));

        std::fs::write(directory.path().join(FILE_NAME), "0").unwrap();
        assert_eq!(SidebarWidth::load(profile).preferred(), px(299.));
    }

    /// Проверяет пределы в широком и узком окне и резерв рядом с правой панелью.
    #[test]
    fn limits_catalog_width_to_the_window() {
        assert_eq!(bounds(px(700.), None), px(240.)..=px(280.));
        assert_eq!(bounds(px(1440.), None), px(240.)..=px(576.));
        assert_eq!(bounds(px(3200.), None), px(384.)..=px(720.));
        assert_eq!(bounds(px(1050.), Some(px(311.))), px(240.)..=px(311.));
    }
}
