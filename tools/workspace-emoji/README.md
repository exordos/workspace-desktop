# Обновление каталога эмодзи

Генератор собирает Unicode Emoji 18.0, аннотации CLDR 49.0.0 на русском и английском и изображения Noto Emoji 2D. Используйте Node.js 20 или новее. Текущая сборка Desktop читает уже готовый пакет и работает без Node.js и сети.

Подготовьте каталог исходников следующими командами в оболочке Bash.

```sh
emoji_source=$(mktemp -d)
git clone --depth 1 --branch v2026-09-24-unicode18_0 --filter=blob:none --sparse \
  https://github.com/googlefonts/noto-emoji.git "$emoji_source/noto"
git -C "$emoji_source/noto" sparse-checkout set 2D/svg third_party/region-flags/waved-svg
curl -fL https://www.unicode.org/Public/18.0.0/emoji/emoji-test.txt -o "$emoji_source/emoji-test.txt"
curl -fL https://www.unicode.org/license.txt -o "$emoji_source/unicode-license.txt"
cldr_url=https://raw.githubusercontent.com/unicode-org/cldr-json/49.0.0/cldr-json
for language in en ru; do
  curl -fL "$cldr_url/cldr-annotations-full/annotations/$language/annotations.json" \
    -o "$emoji_source/$language.json"
  curl -fL "$cldr_url/cldr-annotations-derived-full/annotationsDerived/$language/annotations.json" \
    -o "$emoji_source/$language-derived.json"
done
npm ci --prefix tools/workspace-emoji
node tools/workspace-emoji/generate.mjs "$emoji_source"
```

Тег Noto указывает на `e20cbc2bbec1926686be9f9bee7d1d2cfa1fea0e`. Генератор пишет результаты в `crates/workspace-desktop/assets/emoji/`. Первая строка `catalog.tsv` содержит группы, вторая — число базовых плиток. Дальше идут базовые записи, затем варианты оттенка, сгруппированные по базовой записи. У каждой записи есть диапазон байтов одного PNG 64 × 64 в `images.bin`. Варианты одинаковых флагов могут ссылаться на общий PNG. Запись без перевода получает имя из английского CLDR или стандарта Unicode.

После обновления запустите `cargo test -p workspace-desktop --lib emoji_data::tests`. Он проверяет все записи, включая декодирование флагов и составных эмодзи. Если поменялась версия источника, обновите число последовательностей в тесте и сведения о лицензиях в пакете и на экране «О программе».
