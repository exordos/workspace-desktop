// Собирает локальный каталог Unicode и цветные ресурсы Noto для пикера.
import { copyFileSync, existsSync, mkdirSync, readFileSync, realpathSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import sharp from "sharp";

const source = process.argv[2];
if (!source) {
  throw new Error("Укажите каталог с исходными данными из README.md");
}

const destination = process.argv[3] ??
  fileURLToPath(new URL("../../crates/workspace-desktop/assets/emoji/", import.meta.url));
const apacheLicense = new URL(
  "../../crates/workspace-core/src/messenger/quick_reactions/LICENSE-Apache-2.0.txt",
  import.meta.url,
);
const noto = join(source, "noto");
const selector = 0xfe0f;
const size = 64;
sharp.simd(false);

const groups = [];
const all = [];
let group = -1;
const unicodeData = readFileSync(join(source, "emoji-test.txt"), "utf8");
if (!unicodeData.includes("# Version: 18.0")) {
  throw new Error("Ожидался каталог Unicode Emoji 18.0");
}
for (const line of unicodeData.split(/\r?\n/u)) {
  if (line.startsWith("# group: ")) {
    const name = line.slice("# group: ".length);
    group = name === "Component" ? -1 : groups.push(name) - 1;
  }
  const record = /^([0-9A-F ]+); fully-qualified\s+# (\S+) E\S+ (.+)$/u.exec(line);
  if (record) {
    const [, hex, glyph, name] = record;
    const points = hex.trim().split(" ").map((point) => Number.parseInt(point, 16));
    if (glyph !== String.fromCodePoint(...points)) {
      throw new Error(`Последовательность не совпадает с эмодзи ${glyph}`);
    }
    if (group < 0) {
      throw new Error(`У квалифицированного эмодзи ${glyph} нет группы`);
    }
    all.push({ glyph, name, group, points });
  }
}

function isTone(point) {
  return point >= 0x1f3fb && point <= 0x1f3ff;
}

function presentationKey(points) {
  return points.filter((point) => point !== selector).join("_");
}

const baseEntries = all.filter((entry) => !entry.points.some(isTone));
const baseByPoints = new Map(baseEntries.map((entry, index) => [presentationKey(entry.points), index]));
const baseByName = new Map(baseEntries.map((entry, index) => [entry.name, index]));
const variants = baseEntries.map(() => []);
const toneName = "(?:light|medium-light|medium|medium-dark|dark) skin tone";
const firstTone = new RegExp(`: ${toneName}, `, "u");
const remainingTones = new RegExp(`(?:[:,] )${toneName}(?=,|$)`, "gu");
const legacyNames = {
  "kiss: person, person": "kiss",
  "couple with heart: person, person": "couple with heart",
};

for (const entry of all.filter((item) => item.points.some(isTone))) {
  const baseKey = presentationKey(entry.points.filter((point) => !isTone(point)));
  const baseName = entry.name.replace(firstTone, ": ").replace(remainingTones, "");
  const parent = baseByPoints.get(baseKey) ?? baseByName.get(legacyNames[baseName] ?? baseName);
  if (parent === undefined) {
    throw new Error(`Не найден базовый эмодзи для ${entry.glyph}: ${entry.name}`);
  }
  variants[parent].push(entry);
}

function annotations(code) {
  const direct = JSON.parse(readFileSync(join(source, `${code}.json`), "utf8"));
  const derived = JSON.parse(readFileSync(join(source, `${code}-derived.json`), "utf8"));
  return { ...derived.annotationsDerived.annotations, ...direct.annotations.annotations };
}

function annotation(table, entry) {
  return table[entry.glyph] ?? table[entry.glyph.replaceAll("\ufe0f", "")];
}

const english = annotations("en");
const russian = annotations("ru");
const assetDirectories = ["2D/svg", "third_party/region-flags/waved-svg"];
const pngCache = new Map();
const images = [];
let offset = 0;

function imageSource(path) {
  const resolved = realpathSync(path);
  const source = readFileSync(resolved);
  // На Windows Git может записать относительную ссылку Noto как обычный файл.
  const alias = source.length < 128 ? source.toString("utf8").trim() : "";
  if (/^emoji_u[\da-f_]+\.svg$/u.test(alias)) {
    return imageSource(join(dirname(resolved), alias));
  }
  return [resolved, source];
}

async function imageSpan(entry) {
  // Имена ресурсов Noto иногда опускают селектор эмодзи.
  const padded = (point) => point.toString(16).padStart(4, "0");
  const fullName = entry.points.map(padded).join("_");
  const shortName = entry.points.filter((point) => point !== selector).map(padded).join("_");
  const path = [fullName, shortName].flatMap((name) =>
    assetDirectories.map((directory) => join(noto, directory, `emoji_u${name}.svg`))
  ).find(existsSync);
  if (path === undefined) {
    throw new Error(`В Noto нет картинки для ${entry.glyph}: ${entry.name}`);
  }
  const [resolved, source] = imageSource(path);
  const cached = pngCache.get(resolved);
  if (cached) {
    return cached;
  }
  const image = await sharp(source)
    .resize(size, size, { fit: "contain", background: "#00000000" })
    .png({ compressionLevel: 9 })
    .toBuffer()
    .catch((cause) => { throw new Error(`Не удалось обработать ${path}`, { cause }); });
  const end = offset + image.length;
  const span = [offset, end];
  images.push(image);
  pngCache.set(resolved, span);
  offset = end;
  return span;
}

async function metadata(entry, baseIndex) {
  const en = annotation(english, entry);
  const ru = annotation(russian, entry);
  const [start, end] = await imageSpan(entry);
  return [
    entry.glyph, entry.group, baseIndex, start, end,
    en?.tts?.[0] ?? entry.name, ru?.tts?.[0] ?? "",
    en?.default?.join(" ") ?? "", ru?.default?.join(" ") ?? "",
  ].map((text) => String(text).replace(/[\t\r\n]/gu, " ")).join("\t");
}

const rows = [groups.join("\t"), String(baseEntries.length)];
for (const [index, entry] of baseEntries.entries()) {
  rows.push(await metadata(entry, index));
}
for (const [baseIndex, entries] of variants.entries()) {
  for (const entry of entries) {
    rows.push(await metadata(entry, baseIndex));
  }
}
mkdirSync(destination, { recursive: true });
writeFileSync(join(destination, "catalog.tsv"), `${rows.join("\n")}\n`);
writeFileSync(join(destination, "images.bin"), Buffer.concat(images));
const notoCopyright = readFileSync(join(noto, "2D/svg/LICENSE"), "utf8").trimEnd();
const apacheTerms = readFileSync(apacheLicense, "utf8");
writeFileSync(join(destination, "LICENSE-Noto.txt"), `${notoCopyright}\n\n${apacheTerms}`);
copyFileSync(join(noto, "third_party/region-flags/LICENSE"), join(destination, "LICENSE-Flags.txt"));
copyFileSync(join(source, "unicode-license.txt"), join(destination, "LICENSE-Unicode.txt"));
console.log(`${all.length} эмодзи, ${baseEntries.length} базовых, ${images.length} PNG, ${offset} байт`);
