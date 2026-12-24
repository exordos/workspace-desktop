//! Скачивает пакет выпуска в профиль и публикует его локально после проверки размера и SHA-256.

use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

use sha2::{Digest, Sha256};

use super::transport;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub(super) use macos::Prepared;

/// Метаданные опубликованного пакета для текущей системы.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Package {
    pub(super) name: String,   // Имя ассета в выбранном выпуске.
    pub(super) size: u64,      // Ожидаемое число байт.
    pub(super) sha256: String, // Ожидаемый SHA-256 в нижнем регистре.
}

/// Готовый локальный файл и результат подготовки платформенной установки.
pub(super) struct Downloaded {
    pub(super) path: PathBuf, // Путь к проверенному пакету в профиле.
    #[cfg(target_os = "macos")]
    pub(super) prepared: Result<Prepared, &'static str>, // Готовая замена или причина ручного начала.
}

/// Скачивает пакет и готовит установку вне потока окна.
pub(super) fn fetch(
    profile: &Path,
    tag: &str,
    package: &Package,
    progress: impl FnMut(u8),
) -> Result<Downloaded, &'static str> {
    let path = download(profile, tag, package, progress)?;
    Ok(Downloaded {
        #[cfg(target_os = "macos")]
        prepared: macos::prepare(profile, &path, tag),
        path,
    })
}

/// Загружает пакет из официального релиза и возвращает путь только после проверки.
fn download(
    profile: &Path,
    tag: &str,
    package: &Package,
    mut progress: impl FnMut(u8),
) -> Result<PathBuf, &'static str> {
    let directory = profile.join("update-packages").join(tag);
    fs::create_dir_all(&directory).map_err(|_| "create_directory")?;
    let path = directory.join(&package.name);
    if path
        .symlink_metadata()
        .is_ok_and(|metadata| metadata.is_file() && metadata.len() == package.size)
        && File::open(&path)
            .is_ok_and(|file| verify_copy(file, io::sink(), package, |_| {}).is_ok())
    {
        return Ok(path);
    }

    let client = reqwest::blocking::Client::builder()
        .https_only(true)
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(20 * 60))
        .user_agent("Workspace-Desktop")
        .build()
        .map_err(|_| "client")?;
    let url = transport::download_url(tag, &package.name);
    let response = client
        .get(url)
        .send()
        .and_then(reqwest::blocking::Response::error_for_status)
        .map_err(|_| "request")?;
    if response
        .content_length()
        .is_some_and(|size| size != package.size)
    {
        return Err("size");
    }

    let mut temporary = tempfile::NamedTempFile::new_in(&directory).map_err(|_| "temp_file")?;
    verify_copy(response, temporary.as_file_mut(), package, &mut progress)?;
    temporary.as_file().sync_all().map_err(|_| "sync_file")?;
    temporary.persist(&path).map_err(|_| "save_file")?;
    Ok(path)
}

/// Копирует поток частями и проверяет итог до того, как файл получит имя установщика.
fn verify_copy(
    mut source: impl Read,
    mut destination: impl Write,
    package: &Package,
    mut progress: impl FnMut(u8),
) -> Result<(), &'static str> {
    let mut hash = Sha256::new();
    let mut total = 0_u64;
    let mut previous = 0;
    let mut buffer = [0; 64 * 1024];
    loop {
        let read = source.read(&mut buffer).map_err(|_| "read")?;
        if read == 0 {
            break;
        }
        total = total.checked_add(read as u64).ok_or("size")?;
        if total > package.size {
            return Err("size");
        }
        let chunk = &buffer[..read];
        destination.write_all(chunk).map_err(|_| "write")?;
        hash.update(chunk);
        let percent = (u128::from(total) * 100 / u128::from(package.size)).min(99) as u8;
        if percent != previous {
            progress(percent);
            previous = percent;
        }
    }
    if total != package.size || total == 0 {
        return Err("size");
    }
    if format!("{:x}", hash.finalize()) != package.sha256 {
        return Err("checksum");
    }
    Ok(())
}

/// Передаёт проверенный MSI Windows Installer с системным UI и без перезапуска компьютера.
#[cfg(target_os = "windows")]
pub(super) fn open_installer(path: &Path) -> io::Result<()> {
    installer_command(path)?.spawn()?;
    Ok(())
}

/// Собирает команду Windows Installer с полным путём к проверенному MSI.
#[cfg(target_os = "windows")]
fn installer_command(path: &Path) -> io::Result<std::process::Command> {
    let system = std::env::var_os("SystemRoot").ok_or_else(|| io::Error::other("SystemRoot"))?;
    // Windows Installer отклоняет путь профиля с прямой косой чертой.
    let path = std::path::absolute(path)?;
    let mut command =
        std::process::Command::new(PathBuf::from(system).join("System32").join("msiexec.exe"));
    command.arg("/i").arg(path).arg("/norestart");
    Ok(command)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Установщик получает путь с обратными косыми чертами, включая сетевой профиль.
    #[cfg(target_os = "windows")]
    #[test]
    fn installer_command_normalizes_msi_path() {
        use std::ffi::OsStr;

        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
        let installer = system.join("System32").join("msiexec.exe");
        for (profile, expected) in [
            (
                r"C:\Users\Тест\Workspace Desktop/auth",
                r"C:\Users\Тест\Workspace Desktop\auth\update-packages\v0.2.1\workspace-desktop-windows-x64.msi",
            ),
            (
                r"\\server/share/Workspace Desktop/Тест",
                r"\\server\share\Workspace Desktop\Тест\update-packages\v0.2.1\workspace-desktop-windows-x64.msi",
            ),
        ] {
            let path = Path::new(profile)
                .join("update-packages")
                .join("v0.2.1")
                .join("workspace-desktop-windows-x64.msi");
            let command = installer_command(&path).unwrap();
            assert_eq!(command.get_program(), installer.as_os_str());
            let expected = ["/i", expected, "/norestart"].map(OsStr::new);
            assert_eq!(command.get_args().collect::<Vec<_>>(), expected);
        }
    }

    /// Только полный пакет с нужной суммой проходит проверку и совпадает с исходными байтами.
    #[test]
    fn verifies_complete_package_and_rejects_truncation_overflow_and_corruption() {
        let expected = b"abc";
        let package = Package {
            name: "test.zip".into(),
            size: expected.len() as u64,
            sha256: format!("{:x}", Sha256::digest(expected)),
        };
        let mut bytes = Vec::new();
        assert_eq!(
            verify_copy(&expected[..], &mut bytes, &package, |_| {}),
            Ok(())
        );
        assert_eq!(bytes, expected);
        for (contents, error) in [
            (&b"ab"[..], "size"),
            (&b"abcd"[..], "size"),
            (&b"abd"[..], "checksum"),
        ] {
            assert_eq!(
                verify_copy(contents, io::sink(), &package, |_| {}),
                Err(error)
            );
        }
    }
}
