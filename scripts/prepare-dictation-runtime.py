"""Готовит проверенную CPU-библиотеку ONNX Runtime и её лицензии для пакета клиента."""

from __future__ import annotations

import argparse
import hashlib
import platform
import shutil
import subprocess
import tempfile
import urllib.request
import zipfile
from pathlib import Path

# Закреплённые пакеты Microsoft из PyPI. Из них нужны только библиотека и лицензии.
# Версия 1.22.1 поставляет универсальную сборку macOS с обеими архитектурами.
WHEELS = {
    "Darwin": (
        "https://files.pythonhosted.org/packages/82/ff/4a1a6747e039ef29a8d4ee4510060e9a805982b6da906a3da2306b7a3be6/onnxruntime-1.22.1-cp311-cp311-macosx_13_0_universal2.whl",
        "f4581bccb786da68725d8eac7c63a8f31a89116b8761ff8b4989dc58b61d49a0",
        "libonnxruntime.1.22.1.dylib",
        "libonnxruntime.dylib",
    ),
    "Linux": (
        "https://files.pythonhosted.org/packages/59/f3/c93eb4167d4f36ea947930f82850231f7ce0900cb00e1a53dc4995b60479/onnxruntime-1.22.1-cp311-cp311-manylinux_2_27_x86_64.manylinux_2_28_x86_64.whl",
        "f6effa1299ac549a05c784d50292e3378dbbf010346ded67400193b09ddc2f04",
        "libonnxruntime.so.1.22.1",
        "libonnxruntime.so",
    ),
    "Windows": (
        "https://files.pythonhosted.org/packages/a8/01/e536397b03e4462d3260aee5387e6f606c8fa9d2b20b1728f988c3c72891/onnxruntime-1.22.1-cp311-cp311-win_amd64.whl",
        "f28a42bb322b4ca6d255531bb334a2b3e21f172e37c1741bd5e66bc4b7b61f03",
        "onnxruntime.dll",
        "onnxruntime.dll",
    ),
}


def verified_wheel(cache: Path, url: str, expected_hash: str) -> Path:
    """Сохраняет в кэш только архив, прошедший проверку SHA-256."""
    cache.mkdir(parents=True, exist_ok=True)
    wheel = cache / url.rsplit("/", 1)[-1]
    if wheel.is_file() and sha256(wheel) == expected_hash:
        return wheel
    with tempfile.TemporaryDirectory(dir=cache) as temporary:
        download = Path(temporary) / wheel.name
        with urllib.request.urlopen(url, timeout=30) as response, download.open("wb") as file:
            shutil.copyfileobj(response, file)
        if sha256(download) != expected_hash:
            raise ValueError(f"ONNX Runtime wheel SHA-256 mismatch: {wheel.name}")
        download.replace(wheel)
    return wheel


def sha256(path: Path) -> str:
    """Считает SHA-256 файла без загрузки целого архива в память."""
    digest = hashlib.sha256()
    with path.open("rb") as file:
        for block in iter(lambda: file.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def extract(wheel: zipfile.ZipFile, entry: str, destination: Path) -> None:
    """Копирует один ожидаемый файл без распаковки путей из архива."""
    with wheel.open(entry) as source, destination.open("wb") as output:
        shutil.copyfileobj(source, output)


def prepare(destination: Path, cache: Path, macos_arch: str | None) -> None:
    """Раскладывает библиотеку и лицензии для текущей платформы."""
    system = platform.system()
    arch = macos_arch or platform.machine().lower()
    supported = {"Darwin": {"arm64", "x86_64"}, "Linux": {"x86_64"}, "Windows": {"amd64"}}
    if system not in supported or arch not in supported[system] or (macos_arch and system != "Darwin"):
        raise ValueError(f"No bundled ONNX Runtime for {system} {arch}")
    url, digest, library, filename = WHEELS[system]
    destination.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(verified_wheel(cache, url, digest)) as wheel:
        with tempfile.TemporaryDirectory(dir=destination) as temporary:
            staging = Path(temporary)
            extract(wheel, f"onnxruntime/capi/{library}", staging / library)
            output = staging / filename
            if system == "Darwin":
                subprocess.run(
                    ["lipo", staging / library, "-thin", arch, "-output", output],
                    check=True,
                )
            elif library != filename:
                (staging / library).rename(output)
            output.replace(destination / filename)
        for license_name in ("LICENSE", "ThirdPartyNotices.txt"):
            extract(wheel, f"onnxruntime/{license_name}", destination / f"ONNXRuntime-{license_name}")


def main() -> None:
    """Подготавливает файлы в каталоге, который передаёт скрипт сборки."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("destination", type=Path)
    parser.add_argument("--macos-arch", choices=("arm64", "x86_64"))
    parser.add_argument(
        "--cache", type=Path,
        default=Path(__file__).resolve().parents[1] / "target/dictation-runtime",
    )
    args = parser.parse_args()
    prepare(args.destination, args.cache, args.macos_arch)


if __name__ == "__main__":
    main()
