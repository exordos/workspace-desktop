#!/usr/bin/env python3
"""Собирает иконки релиза из SVG Exordos.

Исходник app-icon-light.svg экспортирован из Figma, узел 9494:32987 файла
xBAYTi98vlpFB2JjCY7OwD. Для обновления ассетов запустите этот скрипт с resvg
0.45.1 в PATH или передайте путь к нему через --resvg. В CI сборки берут
готовые файлы из репозитория, им конвертер не нужен.
"""

import argparse
from pathlib import Path
import struct
import subprocess


BRANDING = Path(__file__).resolve().parents[1] / "crates/workspace-desktop/assets/branding"
RESVG_VERSION = "0.45.1"
X11_SIZES = (16, 32, 48, 64, 128)
LINUX_SIZES = (*X11_SIZES, 256, 512)
ICO_SIZES = (16, 20, 24, 32, 40, 48, 64, 96, 128, 256)
ICNS_ENTRIES = (
    (b"icp4", 16), (b"ic11", 32),
    (b"icp5", 32), (b"ic12", 64),
    (b"ic07", 128), (b"ic13", 256),
    (b"ic08", 256), (b"ic14", 512),
    (b"ic09", 512), (b"ic10", 1024),
)


def make_ico(images):
    """Записывает одну группу Windows с PNG разных размеров и альфа-каналом."""
    header = struct.pack("<HHH", 0, 1, len(ICO_SIZES))
    offset = len(header) + 16 * len(ICO_SIZES)
    directory = bytearray()
    payload = bytearray()
    for size in ICO_SIZES:
        png = images[size]
        # Размер 256 в однобайтовом поле обозначается нулём.
        dimension = size % 256
        directory.extend(
            struct.pack("<BBBBHHII", dimension, dimension, 0, 0, 1, 32, len(png), offset)
        )
        payload.extend(png)
        offset += len(png)
    return header + directory + payload


def make_icns(images):
    """Записывает обычные и Retina-представления иконки macOS."""
    entries = b"".join(
        struct.pack(">4sI", kind, 8 + len(images[size])) + images[size]
        for kind, size in ICNS_ENTRIES
    )
    return struct.pack(">4sI", b"icns", 8 + len(entries)) + entries


def make_app_tile(source, background):
    """Сохраняет одинаковый размер знака и прозрачные углы в обеих темах."""
    sign = source.replace(b"<svg ", b'<svg x="26.5" y="26.5" ', 1).rstrip()
    return (
        b'<svg xmlns="http://www.w3.org/2000/svg" width="256" height="256" viewBox="0 0 256 256">\n'
        b'<rect width="256" height="256" rx="56" fill="%s"/>\n' % background
        + sign + b"\n</svg>\n"
    )


def make_platform_assets(resvg, tile, stem, png_sizes):
    """Готовит изображения для систем, которые принимают форматы ICO, ICNS или PNG."""
    sizes = set(png_sizes) | set(ICO_SIZES) | {size for _, size in ICNS_ENTRIES}
    images = {
        size: subprocess.run(
            [resvg, "--resources-dir", str(BRANDING), "--width", str(size), "-", "-c"],
            input=tile,
            stdout=subprocess.PIPE,
            check=True,
        ).stdout
        for size in sorted(sizes)
    }
    return {
        f"{stem}.ico": make_ico(images),
        f"{stem}.icns": make_icns(images),
        **{f"{stem}-{size}.png": images[size] for size in png_sizes},
    }


def main():
    """Создаёт производные ассеты или сверяет их с файлами в репозитории."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--resvg", default="resvg", help="Путь к resvg")
    parser.add_argument("--check", action="store_true", help="Сверить файлы без записи")
    args = parser.parse_args()
    version = subprocess.check_output([args.resvg, "--version"], text=True).strip()
    if version != RESVG_VERSION:
        parser.error(f"Нужен resvg {RESVG_VERSION}, найден {version}")

    source = (BRANDING / "app-icon-light.svg").read_bytes()
    dark = source.replace(b'fill="black"', b'fill="#FFFFFF"')
    dark = dark.replace(b'stroke="black"', b'stroke="#FFFFFF"')
    light_tile = make_app_tile(source, b"#FFFFFF")
    # Графитовый цвет взят из тёмной плитки Figma, узел 9507:33171.
    dark_tile = make_app_tile(dark, b"#1B1B1D")
    assets = {
        "app-icon-dark.svg": dark,
        "app-icon.svg": light_tile,
        "app-icon-dark-tile.svg": dark_tile,
        **make_platform_assets(args.resvg, light_tile, "app-icon", LINUX_SIZES),
        **make_platform_assets(args.resvg, dark_tile, "app-icon-dark", X11_SIZES),
    }
    for name, content in assets.items():
        path = BRANDING / name
        if args.check:
            if not path.is_file() or path.read_bytes() != content:
                parser.error(f"Обновите {path}")
        else:
            path.write_bytes(content)


if __name__ == "__main__":
    main()
