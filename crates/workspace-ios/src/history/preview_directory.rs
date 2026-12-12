//! Хранит временные копии Quick Look в отдельном каталоге кэша профиля.
//! Блокировка защищает активные копии, а при повторном открытии удаляются остатки прошлого запуска.

use std::{fs::File, path::PathBuf};

/// Общий каталог копий, заблокированный до завершения последнего превью.
pub(crate) struct PreviewDirectory {
    pub(super) path: PathBuf, // Каталог временных копий Quick Look.
    _lock: File,              // Удерживает исключительную блокировку каталога.
}

#[cfg(any(target_os = "ios", test))]
mod startup {
    use std::{
        fs::{self, DirBuilder, OpenOptions},
        io,
        path::{Path, PathBuf},
    };

    use super::PreviewDirectory;

    impl PreviewDirectory {
        /// Блокирует каталог профиля и один раз убирает файлы прежнего запуска.
        pub(crate) fn open(profile_cache: &Path) -> io::Result<Self> {
            let path = private_cache_child(profile_cache, "received-previews")?;
            let mut options = OpenOptions::new();
            options.read(true).write(true).create(true).truncate(false);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options
                    .mode(0o600)
                    .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
            }
            let lock = options.open(path.join(".lock"))?;
            if !lock.metadata()?.is_file() {
                return Err(io::Error::other("invalid preview lock file"));
            }
            lock.try_lock().map_err(io::Error::from)?;

            for entry in fs::read_dir(&path)? {
                let entry = entry?;
                if entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(super::PREVIEW_PREFIX)
                    && entry.file_type()?.is_file()
                {
                    fs::remove_file(entry.path())?;
                }
            }
            Ok(Self { path, _lock: lock })
        }
    }

    /// Создаёт приватный подкаталог и отклоняет ссылки вместо ожидаемого каталога.
    pub(crate) fn private_cache_child(parent: &Path, name: &str) -> io::Result<PathBuf> {
        let path = parent.join(name);
        let mut builder = DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        match builder.create(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        if !fs::symlink_metadata(&path)?.is_dir() {
            return Err(io::Error::other("invalid profile cache directory"));
        }
        Ok(path)
    }
}

/// Общий префикс временных копий для записи и восстановления профиля.
pub(super) const PREVIEW_PREFIX: &str = "workspace-preview-";

#[cfg(target_os = "ios")]
pub(crate) use startup::private_cache_child;

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::Builder;

    use super::{PREVIEW_PREFIX, PreviewDirectory};

    /// Повторное открытие удаляет остатки после аварии и сохраняет посторонние файлы.
    #[test]
    fn reopens_preview_directory_and_reaps_only_stale_copies() {
        let directory = tempfile::tempdir().unwrap();
        let other_profile = tempfile::tempdir().unwrap();
        let other = PreviewDirectory::open(other_profile.path()).unwrap();
        let unrelated_preview = Builder::new()
            .prefix(PREVIEW_PREFIX)
            .tempfile_in(&other.path)
            .unwrap();
        let active = PreviewDirectory::open(directory.path()).unwrap();
        let (_, stale_path) = Builder::new()
            .prefix(PREVIEW_PREFIX)
            .suffix(".pdf")
            .tempfile_in(&active.path)
            .unwrap()
            .keep()
            .unwrap();
        fs::write(&stale_path, b"partial synthetic test bytes").unwrap();
        let unrelated_file = active.path.join("other-file");
        fs::write(&unrelated_file, b"keep").unwrap();
        assert!(PreviewDirectory::open(directory.path()).is_err());
        assert!(stale_path.is_file());

        drop(active);
        let _reopened = PreviewDirectory::open(directory.path()).unwrap();
        assert!(!stale_path.exists());
        assert!(unrelated_file.exists());
        assert!(unrelated_preview.path().is_file());
    }

    /// Отклоняет подмену каталога ссылкой и пропускает ссылки при очистке.
    #[cfg(unix)]
    #[test]
    fn does_not_follow_links_during_cleanup() {
        use std::os::unix::fs::symlink;

        let profile = tempfile::tempdir().unwrap();
        let unrelated = tempfile::tempdir().unwrap();
        let target = unrelated.path().join(format!("{PREVIEW_PREFIX}unrelated"));
        fs::write(&target, b"keep").unwrap();
        let preview_path = profile.path().join("received-previews");
        symlink(unrelated.path(), &preview_path).unwrap();
        assert!(PreviewDirectory::open(profile.path()).is_err());

        fs::remove_file(&preview_path).unwrap();
        fs::create_dir(&preview_path).unwrap();
        let link = preview_path.join(format!("{PREVIEW_PREFIX}link"));
        symlink(&target, &link).unwrap();
        let _directory = PreviewDirectory::open(profile.path()).unwrap();
        assert!(target.is_file());
        assert!(link.is_symlink());
    }
}
