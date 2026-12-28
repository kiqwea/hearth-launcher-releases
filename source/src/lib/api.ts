// Типы и вызовы команд Rust (src-tauri/src/lib.rs).

import { invoke } from "@tauri-apps/api/core";

export type Loader = "vanilla" | "fabric" | "forge" | "neoForge";

export const LOADERS: { id: Loader; title: string }[] = [
  { id: "vanilla", title: "Ванилла" },
  { id: "fabric", title: "Fabric" },
  { id: "forge", title: "Forge" },
  { id: "neoForge", title: "NeoForge" },
];

export const loaderTitle = (l: Loader) => LOADERS.find((x) => x.id === l)?.title ?? l;
export const supportsOptimization = (l: Loader) => l === "fabric" || l === "neoForge";

export type Instance = {
  id: string;
  name: string;
  gameVersion: string;
  loader: Loader;
  optimization: boolean;
  /** `null` — «Авто»: память подбирает лаунчер. */
  memoryMb: number | null;
  /** `null` — разрешение выбирает игра (на полном экране — как у монитора). */
  resolution: [number, number] | null;
  /** Сборка из модпака: его название. Оптимизацией тогда управляет модпак. */
  modpack: string | null;
  /** Модпак из каталога Modrinth: по этим полям ищем обновления. */
  modpackProject?: string | null;
  modpackVersion?: string | null;
  modpackVersionName?: string | null;
  loaderVersion: string | null;
  createdAt: number;
  lastPlayed: number | null;
};

/** Как друзья видят игру (то же, что `friends::game_label` в ядре). */
export function gameLabel(i: Instance): string {
  const label =
    i.modpack?.trim() || (i.loader === "vanilla" ? `Minecraft ${i.gameVersion}` : `Minecraft ${i.gameVersion} · ${loaderTitle(i.loader)}`);
  return label.slice(0, 64).trim();
}

/** Похоже на адрес сервера: `host`, `host:порт`, `[ipv6]:порт` (как `ServerAddr` в ядре). */
export function serverAddressOk(address: string): boolean {
  // Адрес в скобках проверяет сам браузер: по нему видно, настоящий ли это IPv6.
  if (address.trim().startsWith("[") && !URL.canParse(`http://${address.trim()}`)) return false;
  const m = /^(?:\[[0-9A-Fa-f:.]+\]|[A-Za-z0-9][A-Za-z0-9._-]*)(?::(\d{1,5}))?$/.exec(address.trim());
  return !!m && address.trim().length <= 255 && (m[1] === undefined || (+m[1] > 0 && +m[1] <= 65535));
}

/** Свой сервер из серверного Hearth с адресом для друзей. */
export type HearthServer = { name: string; address: string; instanceId: string | null };

/** `current` — сервер, на котором сейчас игра. */
export type ServerTargets = { current: string | null; hearth: HearthServer[] };

export type OnPlay = "minimize" | "close" | "keep";

export type Settings = {
  nick: string;
  accountMode: "offline" | "microsoft";
  selected: string | null;
  onPlay: OnPlay;
  gameLanguage: string;
  showSnapshots: boolean;
  carrySettings: boolean;
  /** Порядок сборок слева (id), как их расставили перетаскиванием. */
  instanceOrder: string[];
  /** Показывать друзьям адрес сервера, на котором играешь. */
  shareServer: boolean;
};

/**
 * Сколько памяти дать игре по умолчанию — с расчётом на высокие настройки и
 * большую прорисовку: ванилле 4 ГБ, с модами и шейдерами 6 ГБ, большим
 * модпакам 8 ГБ. Больше 8 ГБ не помогает: Java дольше чистит память.
 * И не больше половины памяти компьютера: остальное нужно системе, браузеру
 * и Discord. `capped` — упёрлись в память компьютера.
 */
export function recommendedMemory(totalMb: number, loader: Loader, mods: number): { mb: number; capped: boolean } {
  const want = loader === "vanilla" ? 4096 : loader === "forge" || mods > 40 ? 8192 : 6144;
  const cap = Math.floor(totalMb / 2 / 512) * 512;
  const mb = Math.max(2048, Math.min(want, cap));
  return { mb, capped: mb < want };
}

/** «1 мод», «2 мода», «5 модов». */
export function plural(n: number, one: string, few: string, many: string): string {
  const n10 = n % 10;
  const n100 = n % 100;
  if (n10 === 1 && n100 !== 11) return one;
  if (n10 >= 2 && n10 <= 4 && (n100 < 12 || n100 > 14)) return few;
  return many;
}

export function formatGb(mb: number): string {
  const gb = mb / 1024;
  return `${Number.isInteger(gb) ? gb : gb.toFixed(1).replace(".", ",")} ГБ`;
}

/**
 * Разрешения игры, которые помещаются на экран: на Windows — для полного экрана (и окна,
 * если игрок переключился на него в игре), на Mac — размеры окна (полный экран там всегда
 * в разрешении экрана). `current` — выбранный в сборке, даже если не помещается.
 */
export function resolutionOptions(
  platform: "macos" | "windows" | "other",
  current: [number, number] | null,
): { id: string; title: string }[] {
  const sizes = platform === "macos" ? macSizes() : windowsSizes();
  if (current && !sizes.some(([w, h]) => w === current[0] && h === current[1])) sizes.push(current);
  sizes.sort((a, b) => a[0] - b[0]);
  return [
    { id: "auto", title: platform === "macos" ? "Обычное окно" : "Как у экрана" },
    ...sizes.map(([w, h]) => ({ id: `${w}x${h}`, title: `${w} × ${h}` })),
  ];
}

/** Windows: привычные 16:9 в пикселях монитора. */
function windowsSizes(): [number, number][] {
  const screenW = Math.round(window.screen.width * window.devicePixelRatio);
  const screenH = Math.round(window.screen.height * window.devicePixelRatio);
  const sizes: [number, number][] = [
    [1280, 720],
    [1600, 900],
    [1920, 1080],
    [2560, 1440],
    [3840, 2160],
  ];
  return sizes.filter(([w, h]) => w <= screenW && h <= screenH);
}

/**
 * Mac: игра задаёт окно в точках, а не в пикселях Retina (как «Выглядит как» в настройках
 * дисплея), и у экранов Mac свои пропорции (1470 × 956, 1512 × 982…). Поэтому размеры —
 * в пропорциях экрана и такие, чтобы окно с заголовком поместилось под строкой меню.
 */
function macSizes(): [number, number][] {
  const TITLE_BAR = 28;
  const aspect = window.screen.width / window.screen.height;
  const maxW = window.screen.availWidth;
  const maxH = window.screen.availHeight - TITLE_BAR;
  return [1024, 1280, 1440, 1680, 1920, 2560]
    .map((w): [number, number] => [w, Math.round(w / aspect)])
    .filter(([w, h]) => w <= maxW && h <= maxH);
}

/** `canInstall` — лаунчер ставит Hearth сам (Windows); иначе открываем страницу загрузки. */
export type HearthStatus = { installed: boolean; canInstall: boolean };

export type Bootstrap = {
  settings: Settings;
  instances: Instance[];
  totalMemoryMb: number;
  appVersion: string;
  hearth: HearthStatus;
  running: string | null;
  ely: ElyProfile | null;
  platform: "macos" | "windows" | "other";
};

/** Аккаунт Ely.by (ключ входа хранит приложение, сюда он не попадает). */
export type ElyProfile = { name: string; uuid: string };

export type Stage = "metadata" | "java" | "files" | "prepare" | "loader" | "mods" | "starting";
export type Progress = { stage: Stage; done: number; total: number };

export type VersionList = { latestRelease: string; versions: { id: string; kind: string }[] };

export type InstalledMod = {
  file: string;
  enabled: boolean;
  projectId: string | null;
  title: string;
  description: string;
  iconUrl: string | null;
  version: string | null;
};

export type ContentKind = "mod" | "shader" | "resourcePack";

export type ModHit = {
  projectId: string;
  slug: string | null;
  title: string;
  description: string;
  iconUrl: string | null;
  author: string;
  downloads: number;
  installed: boolean;
};

export type ModSearch = { hits: ModHit[]; total: number };

const MODRINTH_PATH: Record<ContentKind, string> = { mod: "mod", shader: "shader", resourcePack: "resourcepack" };

/** Страница проекта на Modrinth: описание, картинки, список изменений. Сайт понимает и slug, и id. */
export const modrinthUrl = (kind: ContentKind, project: string) =>
  `https://modrinth.com/${MODRINTH_PATH[kind]}/${encodeURIComponent(project)}`;

type Category = { id: string | null; title: string };

/** Категории поиска на Modrinth: для модов, шейдеров, ресурспаков и модпаков свои. */
export const CATEGORIES: Record<ContentKind | "modpack", Category[]> = {
  mod: [
    { id: null, title: "Все" },
    { id: "optimization", title: "Оптимизация" },
    { id: "utility", title: "Полезное" },
    { id: "decoration", title: "Декор" },
    { id: "adventure", title: "Приключения" },
    { id: "technology", title: "Техника" },
    { id: "magic", title: "Магия" },
    { id: "worldgen", title: "Генерация мира" },
    { id: "mobs", title: "Мобы" },
    { id: "storage", title: "Хранение" },
    { id: "food", title: "Еда" },
  ],
  shader: [
    { id: null, title: "Все" },
    { id: "vanilla-like", title: "Как в ванилле" },
    { id: "realistic", title: "Реалистичные" },
    { id: "fantasy", title: "Фэнтези" },
    { id: "cartoon", title: "Мультяшные" },
    { id: "potato", title: "Для слабых ПК" },
  ],
  resourcePack: [
    { id: null, title: "Все" },
    { id: "vanilla-like", title: "Как в ванилле" },
    { id: "realistic", title: "Реалистичные" },
    { id: "simplistic", title: "Простые" },
    { id: "gui", title: "Интерфейс" },
    { id: "items", title: "Предметы" },
    { id: "blocks", title: "Блоки" },
  ],
  modpack: [
    { id: null, title: "Все" },
    { id: "optimization", title: "Оптимизация" },
    { id: "adventure", title: "Приключения" },
    { id: "technology", title: "Техника" },
    { id: "magic", title: "Магия" },
    { id: "quests", title: "Квесты" },
    { id: "lightweight", title: "Лёгкие" },
    { id: "multiplayer", title: "Для мультиплеера" },
  ],
};

/** Склеивает страницы поиска без повторов (Modrinth иногда сдвигает выдачу). */
export function mergeHits(a: ModHit[], b: ModHit[]): ModHit[] {
  const seen = new Set(a.map((h) => h.projectId));
  return a.concat(b.filter((h) => !seen.has(h.projectId)));
}

/** Итог «Обновить все»: `skipped` не обновлены, с ними сборка не запустится. */
export type UpdateReport = { updated: string[]; skipped: string[] };
/** Последнее «Обновить все» можно отменить: столько модов вернётся к прежней версии. */
export type UpdateUndo = { mods: number };
/** Поставленное и обязательные зависимости, которых нет под эту версию игры. */
export type InstallReport = { installed: string[]; missing: string[] };
/** Что лаунчер поменял в модах перед запуском. */
export type ModChanges = { fixed: string[]; disabled: string[] };
export type ModUpdate = { file: string; title: string; from: string | null; to: string };

export type PackInfo = {
  name: string;
  gameVersion: string;
  loader: Loader;
  loaderVersion: string | null;
  files: number;
  hasServers: boolean;
};

/** Код сборки и то, что в него не вошло (моды не с Modrinth). */
export type ShareCode = { code: string; mods: number; skipped: string[] };

/** Что внутри присланного кода; `mods` — названия, `missing` — удалённые с Modrinth. */
export type CodeInfo = {
  name: string;
  gameVersion: string;
  loader: Loader;
  loaderVersion: string | null;
  mods: string[];
  missing: number;
};

/** Мод, который, судя по логу, уронил игру. */
export type Culprit = { file: string; title: string; modId: string | null; projectId: string | null;
  /** Недавно обновился: номер прежней версии, которую можно вернуть. */
  previous: string | null };

/** `gameVersion` — если вместе с модпаком сменится версия игры. */
export type PackUpdate = { versionId: string; version: string; gameVersion: string | null };

export type WorldBackup = { file: string; createdAt: number; size: number; worlds: number };

/** Место на диске: всё, папки сборок и не нужное сборкам (байты). */
export type DiskUsage = { total: number; instances: number; unused: number };

export type GameExit = { instanceId: string; code: number | null; log: string[]; culprit: Culprit | null };

/** id Sodium и Iris на Modrinth: их включает выключатель «Оптимизация». */
export const OPTIMIZATION_PROJECTS = ["AANobbMI", "YL57xq9U"];

/** Нет интернета (или сервис недоступен). */
export function isNetwork(e: unknown): boolean {
  return !!e && typeof e === "object" && "kind" in e && (e as { kind: unknown }).kind === "network";
}

/** Нажали «Отменить»: это не ошибка, сообщение не показываем. */
export function isCancelled(e: unknown): boolean {
  return !!e && typeof e === "object" && "kind" in e && (e as { kind: unknown }).kind === "cancelled";
}

/** Сборки в порядке, который выбрал игрок; новых (их нет в `order`) — сверху. */
export function orderInstances(list: Instance[], order: string[]): Instance[] {
  const pos = new Map(order.map((id, i) => [id, i]));
  const fresh = list.filter((i) => !pos.has(i.id));
  const placed = list.filter((i) => pos.has(i.id)).sort((a, b) => pos.get(a.id)! - pos.get(b.id)!);
  return [...fresh, ...placed];
}

export function errorMessage(e: unknown): string {
  if (e && typeof e === "object" && "message" in e) return String((e as { message: unknown }).message);
  return String(e);
}

export const api = {
  bootstrap: () => invoke<Bootstrap>("bootstrap"),
  saveSettings: (settings: Settings) => invoke<void>("save_settings", { settings }),
  listVersions: (snapshots: boolean, loader: Loader) => invoke<VersionList>("list_versions", { snapshots, loader }),
  createInstance: (name: string, gameVersion: string, loader: Loader) =>
    invoke<Instance>("create_instance", { name, gameVersion, loader }),
  updateInstance: (instance: Instance) => invoke<Instance>("update_instance", { instance }),
  play: (instanceId: string, nick: string, memoryMb: number, server: string | null) =>
    invoke<ModChanges>("play", { instanceId, nick, memoryMb, server }),
  serverTargets: () => invoke<ServerTargets>("server_targets"),
  openFolder: (instanceId: string, kind: "game" | "mods" | "shaderpacks" | "resourcepacks" | "crash-reports" | "root") =>
    invoke<void>("open_folder", { instanceId, kind }),
  deleteInstance: (instanceId: string) => invoke<void>("delete_instance", { instanceId }),
  listContent: (instanceId: string, kind: ContentKind) => invoke<InstalledMod[]>("list_content", { instanceId, kind }),
  listMods: (instanceId: string) => invoke<InstalledMod[]>("list_content", { instanceId, kind: "mod" }),
  searchContent: (instanceId: string, kind: ContentKind, query: string, offset = 0, category: string | null = null) =>
    invoke<ModSearch>("search_content", { instanceId, kind, query, offset, category }),
  installContent: (instanceId: string, kind: ContentKind, projectId: string) =>
    invoke<InstallReport>("install_content", { instanceId, kind, projectId }),
  setContentEnabled: (instanceId: string, kind: ContentKind, file: string, enabled: boolean) =>
    invoke<Instance | null>("set_content_enabled", { instanceId, kind, file, enabled }),
  removeContent: (instanceId: string, kind: ContentKind, file: string) =>
    invoke<Instance | null>("remove_content", { instanceId, kind, file }),
  modUpdates: (instanceId: string) => invoke<ModUpdate[]>("mod_updates", { instanceId }),
  modUpdateUndo: (instanceId: string) => invoke<UpdateUndo | null>("mod_update_undo", { instanceId }),
  undoModUpdate: (instanceId: string) => invoke<string[]>("undo_mod_update", { instanceId }),
  undoOneMod: (instanceId: string, file: string) => invoke<void>("undo_one_mod", { instanceId, file }),
  isWorking: () => invoke<boolean>("is_working"),
  updateMods: (instanceId: string) => invoke<UpdateReport>("update_mods", { instanceId }),
  searchModpacks: (query: string, offset = 0, category: string | null = null) =>
    invoke<ModSearch>("search_modpacks", { query, offset, category }),
  installModpack: (projectId: string) => invoke<Instance>("install_modpack", { projectId }),
  inspectMrpack: (path: string) => invoke<PackInfo>("inspect_mrpack", { path }),
  installMrpack: (path: string) => invoke<Instance>("install_mrpack", { path }),
  pickMrpack: () => invoke<string | null>("pick_mrpack"),
  shareCode: (instanceId: string) => invoke<ShareCode>("share_code", { instanceId }),
  inspectCode: (code: string) => invoke<CodeInfo>("inspect_code", { code }),
  installCode: (code: string) => invoke<Instance>("install_code", { code }),
  modpackUpdate: (instanceId: string) => invoke<PackUpdate | null>("modpack_update", { instanceId }),
  updateModpack: (instanceId: string) => invoke<Instance>("update_modpack", { instanceId }),
  listBackups: (instanceId: string) => invoke<WorldBackup[]>("list_backups", { instanceId }),
  backupWorlds: (instanceId: string) => invoke<WorldBackup>("backup_worlds", { instanceId }),
  restoreBackup: (instanceId: string, file: string) => invoke<void>("restore_backup", { instanceId, file }),
  deleteBackup: (instanceId: string, file: string) => invoke<void>("delete_backup", { instanceId, file }),
  takePendingImport: () => invoke<string | null>("take_pending_import"),
  hearthStatus: () => invoke<HearthStatus>("hearth_status"),
  openHearth: () => invoke<void>("open_hearth"),
  installHearth: () => invoke<void>("install_hearth"),
  openHearthPage: () => invoke<void>("open_hearth_page"),
  diskUsage: () => invoke<DiskUsage>("disk_usage"),
  elyLogin: (login: string, password: string, code: string | null) =>
    invoke<ElyProfile>("ely_login", { login, password, code }),
  elyLogout: () => invoke<void>("ely_logout"),
  cleanupNow: () => invoke<{ freed: number; removed: string[] }>("cleanup_now"),
  cancel: (what: "launch" | "pack") => invoke<void>("cancel", { what }),
};

/** Загрузок — коротко: «1,2 млн загрузок», «2 загрузки». */
export function downloadsText(n: number) {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1).replace(".", ",")} млн загрузок`;
  if (n >= 1_000) return `${Math.round(n / 1_000)} тыс. загрузок`;
  return `${n} ${plural(n, "загрузка", "загрузки", "загрузок")}`;
}

/** Длинный список в сообщение не влезет: первые пять и сколько ещё. */
export function shortList(names: string[]) {
  return names.length > 6 ? `${names.slice(0, 5).join(", ")} и ещё ${names.length - 5}` : names.join(", ");
}

/** `1.21.1` меньше `1.21.10`. Снапшоты не сравниваем. */
export function compareVersions(a: string, b: string) {
  const [x, y] = [a, b].map((v) => v.split(".").map((n) => Number(n) || 0));
  for (let i = 0; i < Math.max(x.length, y.length); i++) {
    const d = (x[i] ?? 0) - (y[i] ?? 0);
    if (d) return d;
  }
  return 0;
}

/** Ник как в ванильной игре. */
/** Ник совпадает с ником аккаунта Ely.by: игра пойдёт через Ely.by. */
export function isElyNick(nick: string, ely: ElyProfile | null): boolean {
  return !!ely && nick.trim().toLowerCase() === ely.name.toLowerCase();
}

export function nickError(nick: string): string | null {
  const n = nick.trim();
  if (!n) return "Введите ник";
  if (n.length < 3 || n.length > 16) return "От 3 до 16 символов";
  if (!/^[A-Za-z0-9_]+$/.test(n)) return "Только латиница, цифры и «_»";
  return null;
}

/** Копирует текст в буфер. Ошибку показывает вызывающий. */
export async function copyText(text: string): Promise<void> {
  try {
    await navigator.clipboard.writeText(text);
  } catch {
    throw new Error("Не удалось скопировать: буфер обмена занят другой программой");
  }
}
