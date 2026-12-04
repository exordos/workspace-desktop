//! Готовит подписанное приложение рядом с установленным и заменяет его одним действием файловой системы.

use std::{
    ffi::CString,
    fs::{self, File, OpenOptions},
    io,
    os::{
        fd::AsRawFd,
        unix::{ffi::OsStrExt, fs::MetadataExt},
    },
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

const APP_NAME: &str = "Workspace Desktop.app";
const APP_IDENTITY: &str = r#"identifier "com.exordos.workspace-desktop" and anchor apple generic and certificate leaf[field.1.2.840.113635.100.6.1.13] exists"#;

/// Установка, готовая к замене приложения после остановки фоновой работы.
pub(in crate::gpui_client::client::updates) struct Prepared {
    directory: tempfile::TempDir, // Закрытый каталог на том же диске. Удаляется вместе со старой копией.
    installed: PathBuf,           // Путь, по которому LaunchServices снова откроет приложение.
    installed_id: (u64, u64), // Устройство и inode исходной папки, чтобы заметить замену на диске.
    _lock: File,              // Не позволяет двум клиентам одновременно менять одну установку.
}

impl Prepared {
    /// Атомарно меняет местами пакеты. При ошибке исходное приложение остаётся по прежнему пути.
    pub(in crate::gpui_client::client::updates) fn install(self) -> Result<(), &'static str> {
        if file_id(&self.installed).map_err(|_| "installed_missing")? != self.installed_id {
            return Err("installed_changed");
        }
        exchange(&self.directory.path().join(APP_NAME), &self.installed)
            .map_err(|_| "replace_bundle")
    }
}

/// Распаковывает релизный ZIP и проверяет его версию и подпись до запроса перезапуска.
pub(super) fn prepare(profile: &Path, archive: &Path, tag: &str) -> Result<Prepared, &'static str> {
    let executable = std::env::current_exe().map_err(|_| "executable")?;
    let installed = executable
        .ancestors()
        .nth(3)
        .filter(|path| path.extension().is_some_and(|ext| ext == "app"))
        .ok_or("not_installed_bundle")?;
    if executable.strip_prefix(installed).ok()
        != Some(Path::new("Contents/MacOS/workspace-desktop"))
    {
        return Err("not_installed_bundle");
    }

    prepare_for(profile, archive, tag, installed)
}

/// Готовит замену для пути, по которому сейчас находится приложение.
fn prepare_for(
    profile: &Path,
    archive: &Path,
    tag: &str,
    installed: &Path,
) -> Result<Prepared, &'static str> {
    let lock = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(profile.join("update-install.lock"))
        .map_err(|_| "install_lock")?;
    // Блокировка принадлежит открытому файлу и сбрасывается системой даже после аварийного выхода.
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Err("install_busy");
    }

    let installed_id = file_id(installed).map_err(|_| "installed_missing")?;
    let requirement = installed_requirement(installed)?;
    let parent = installed.parent().ok_or("installed_parent")?;
    let directory = tempfile::Builder::new()
        .prefix(".workspace-desktop-update-")
        .tempdir_in(parent)
        .map_err(|_| "install_directory")?;
    checked(
        Command::new("/usr/bin/ditto")
            .args(["-x", "-k"])
            .arg(archive)
            .arg(directory.path()),
    )
    .map_err(|_| "extract_bundle")?;
    let staged = directory.path().join(APP_NAME);
    if !staged
        .symlink_metadata()
        .is_ok_and(|metadata| metadata.is_dir())
    {
        return Err("missing_bundle");
    }
    verify_signature(&staged, &requirement)?;
    let version = checked(
        Command::new("/usr/bin/plutil")
            .args(["-extract", "CFBundleShortVersionString", "raw"])
            .arg(staged.join("Contents/Info.plist")),
    )
    .map_err(|_| "bundle_version")?;
    if tag.strip_prefix('v') != Some(String::from_utf8_lossy(&version.stdout).trim()) {
        return Err("bundle_version");
    }
    checked(
        Command::new("/usr/sbin/spctl")
            .args(["--assess", "--type", "execute"])
            .arg(&staged),
    )
    .map_err(|_| "system_assessment")?;
    Ok(Prepared {
        directory,
        installed: installed.to_owned(),
        installed_id,
        _lock: lock,
    })
}

/// Читает правило подписи установленного Developer ID приложения, включая команду издателя.
fn installed_requirement(installed: &Path) -> Result<String, &'static str> {
    verify_signature(installed, APP_IDENTITY)?;
    let output = checked(
        Command::new("/usr/bin/codesign")
            .args(["--display", "-r-"])
            .arg(installed),
    )
    .map_err(|_| "installed_signature")?;
    let requirement = [output.stdout, output.stderr].concat();
    String::from_utf8_lossy(&requirement)
        .lines()
        .find_map(|line| line.strip_prefix("designated => ").map(str::to_owned))
        .ok_or("installed_signature")
}

/// Сверяет подпись приложения целиком и переданное правило от установленного издателя.
fn verify_signature(path: &Path, requirement: &str) -> Result<(), &'static str> {
    checked(
        Command::new("/usr/bin/codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(format!("-R={requirement}"))
            .arg(path),
    )
    .map(|_| ())
    .map_err(|_| "bundle_signature")
}

/// Запускает системную команду и возвращает вывод только при успехе.
fn checked(command: &mut Command) -> io::Result<Output> {
    let output = command.stdin(Stdio::null()).output()?;
    if output.status.success() {
        Ok(output)
    } else {
        Err(io::Error::other("Системная проверка не пройдена"))
    }
}

/// Возвращает стабильный для исходной папки идентификатор без перехода по ссылке.
fn file_id(path: &Path) -> io::Result<(u64, u64)> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() {
        return Err(io::Error::other("Пакет должен быть каталогом"));
    }
    Ok((metadata.dev(), metadata.ino()))
}

/// Обменивает два пути на одном диске без промежуточного состояния с отсутствующим приложением.
fn exchange(from: &Path, to: &Path) -> io::Result<()> {
    let from = CString::new(from.as_os_str().as_bytes())?;
    let to = CString::new(to.as_os_str().as_bytes())?;
    // Оба C-пути заканчиваются нулём и живут до возврата системного вызова.
    if unsafe {
        libc::renameatx_np(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_SWAP,
        )
    } == 0
    {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Устанавливает подписанный релиз на временную копию ранее опубликованного приложения.
    #[test]
    #[ignore = "нужны два подписанных релиза и доступ к системной проверке Gatekeeper"]
    fn replaces_real_signed_release_in_temporary_directory() {
        let source = PathBuf::from(std::env::var_os("WORKSPACE_UPDATE_TEST_APP").unwrap());
        let archive = PathBuf::from(std::env::var_os("WORKSPACE_UPDATE_TEST_ZIP").unwrap());
        let tag = std::env::var("WORKSPACE_UPDATE_TEST_TAG").unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let installed = scratch.path().join(APP_NAME);
        checked(Command::new("/usr/bin/ditto").arg(source).arg(&installed)).unwrap();
        let old_id = file_id(&installed).unwrap();

        let rejected = prepare_for(scratch.path(), &archive, "v0.0.0", &installed);
        assert!(matches!(rejected, Err("bundle_version")));
        assert_eq!(file_id(&installed).unwrap(), old_id);
        let prepared = prepare_for(scratch.path(), &archive, &tag, &installed)
            .unwrap_or_else(|reason| panic!("Подготовка подписанного пакета: {reason}"));
        prepared.install().unwrap();
        assert_ne!(file_id(&installed).unwrap(), old_id);
        verify_signature(&installed, APP_IDENTITY).unwrap();
    }

    /// После замены новый каталог виден по прежнему пути, а старый остаётся в месте подготовки.
    #[test]
    fn swaps_bundles_and_preserves_installed_bundle_on_failure() {
        let directory = tempfile::tempdir().unwrap();
        let installed = directory.path().join("installed.app");
        let staged = directory.path().join("staged.app");
        fs::create_dir(&installed).unwrap();
        fs::create_dir(&staged).unwrap();
        fs::write(installed.join("old"), "").unwrap();
        fs::write(staged.join("new"), "").unwrap();

        assert!(exchange(&directory.path().join("missing.app"), &installed).is_err());
        assert!(installed.join("old").is_file());
        exchange(&staged, &installed).unwrap();
        assert!(installed.join("new").is_file());
        assert!(staged.join("old").is_file());
    }
}
