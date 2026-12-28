// Меняет версию Hearth Launcher во всех местах сразу: package.json, Cargo.toml, tauri.conf.json.
// Использование: node scripts/bump-version.mjs 0.2.0

import { execSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";

const next = process.argv[2];
if (!/^\d+\.\d+\.\d+$/.test(next ?? "")) {
  console.error("Укажите версию в формате X.Y.Z, например: node scripts/bump-version.mjs 0.2.0");
  process.exit(1);
}

const pkgPath = "package.json";
const pkg = JSON.parse(readFileSync(pkgPath, "utf8"));
const current = pkg.version;

const parse = (v) => v.split(".").map(Number);
const [a, b] = [parse(current), parse(next)];
const newer = b[0] > a[0] || (b[0] === a[0] && (b[1] > a[1] || (b[1] === a[1] && b[2] > a[2])));
if (!newer) {
  console.error(`Новая версия ${next} должна быть больше текущей ${current}: иначе обновление не придёт.`);
  process.exit(1);
}

pkg.version = next;
writeFileSync(pkgPath, JSON.stringify(pkg, null, 2) + "\n");

// npm сам обновил бы её при следующей установке, и выпуск остановился бы на незакоммиченном файле.
const lockPath = "package-lock.json";
const lock = JSON.parse(readFileSync(lockPath, "utf8"));
lock.version = next;
lock.packages[""].version = next;
writeFileSync(lockPath, JSON.stringify(lock, null, 2) + "\n");

// Версия всех крейтов задаётся одна, в [workspace.package] корневого Cargo.toml.
const cargoPath = "Cargo.toml";
const cargo = readFileSync(cargoPath, "utf8");
writeFileSync(cargoPath, cargo.replace(/^version = "[^"]+"/m, `version = "${next}"`));

for (const confPath of ["src-tauri/tauri.conf.json", "installer/tauri.conf.json"]) {
  const conf = JSON.parse(readFileSync(confPath, "utf8"));
  conf.version = next;
  writeFileSync(confPath, JSON.stringify(conf, null, 2) + "\n");
}

// Обновляем версии своих крейтов в Cargo.lock, зависимости не трогаем.
execSync("cargo update --workspace", { stdio: "inherit" });

console.log(`Версия: ${current} -> ${next}`);
