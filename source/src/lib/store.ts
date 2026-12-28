// Состояние приложения (zustand): настройки, сборки, запуск игры, уведомления.

import { create } from "zustand";
import { listen } from "@tauri-apps/api/event";
import type { Update } from "@tauri-apps/plugin-updater";

import { api, compareVersions, errorMessage, isCancelled, isElyNick, loaderTitle, nickError, OPTIMIZATION_PROJECTS, orderInstances, shortList, supportsOptimization } from "./api";
import type { ElyProfile, GameExit, Instance, Loader, Progress, Settings } from "./api";

/** Сколько строк лога держит консоль. */
const CONSOLE_MAX = 3000;

export type Toast = { id: number; kind: "info" | "error"; text: string };
export type Screen = "home" | "mods" | "friends";

/** Заход на сервер друга: из меню «Присоединиться» или по приглашению. */
export type Join = {
  from: string;
  server: string;
  /** Во что играет друг (из статуса). */
  game: string | null;
  invite?: { id: string; packCode: string | null };
};

type State = {
  ready: boolean;
  bootError: string | null;
  settings: Settings;
  instances: Instance[];
  totalMemoryMb: number;
  appVersion: string;
  hearthInstalled: boolean;
  hearthCanInstall: boolean;
  platform: "macos" | "windows" | "other";
  /** Вход в Ely.by, если есть. */
  ely: ElyProfile | null;
  elyLoginOpen: boolean;
  /** Установка Hearth из лаунчера: скачано/всего, байты. */
  hearthProgress: { done: number; total: number } | null;
  running: string | null;
  launching: boolean;
  progress: Progress | null;
  screen: Screen;
  toasts: Toast[];
  crash: GameExit | null;
  /** Консоль игры: строки лога последнего запуска сборки `consoleFor`. */
  consoleLines: string[];
  consoleFor: string | null;
  consoleOpen: boolean;
  /** Память и сервер последнего запуска: для «Выключить мод и запустить снова». */
  lastMemoryMb: number;
  lastServer: string | null;
  update: Update | null;
  updateOpen: boolean;
  newBuildOpen: boolean;
  settingsOpen: boolean;
  /** Файл .mrpack, который предлагаем установить (двойной щелчок или «Из файла»). */
  importPath: string | null;
  /** Прогресс установки модпака. */
  packProgress: Progress | null;
  /** Окно «Вставить код». */
  codeOpen: boolean;
  /** Приглашение друга, которое принимаем: его код открывается в том же окне. */
  codeInvite: { id: string; from: string; code: string } | null;
  /** Окно захода на сервер друга. */
  join: Join | null;

  init: () => Promise<void>;
  selected: () => Instance | null;
  select: (id: string) => void;
  /** Меняет сборку (`id` или выбранную). `false` — не сохранилось, показали ошибку и вернули как было. */
  patchInstance: (patch: Partial<Instance>, id?: string) => Promise<boolean>;
  /** Меняет загрузчик; если он не умеет эту версию игры, берёт ближайшую подходящую. */
  changeLoader: (id: string, loader: Loader, optimization?: boolean) => Promise<void>;
  addInstance: (inst: Instance) => void;
  /** Новый порядок сборок слева (после перетаскивания). */
  reorder: (ids: string[]) => void;
  /** Удаляет сборку в корзину; если сборок не осталось, создаёт новую с последней версией. */
  removeInstance: (id: string) => Promise<void>;
  saveSettings: (patch: Partial<Settings>) => void;
  /** Запуск сборки (`id` или выбранной) с этой памятью (МБ), можно сразу на сервер. `true` — игра запустилась. */
  play: (memoryMb: number, server?: string | null, id?: string) => Promise<boolean>;
  /** Выключает мод-виновника вылета и запускает сборку снова. */
  /** Вернуть моду-виновнику версию до обновления и запустить снова. */
  relaunchWithPrevious: () => Promise<void>;
  relaunchWithoutCulprit: () => Promise<void>;
  refreshHearth: () => Promise<void>;
  /** Открывает Hearth, а если его нет — скачивает, ставит и открывает. */
  openHearth: () => Promise<void>;
  toast: (kind: Toast["kind"], text: string) => void;
  set: (patch: Partial<State>) => void;
};

const DEFAULT_SETTINGS: Settings = {
  nick: "",
  accountMode: "offline",
  selected: null,
  onPlay: "minimize",
  gameLanguage: "ru_ru",
  showSnapshots: false,
  carrySettings: true,
  instanceOrder: [],
  shareServer: true,
};

/** Сколько установок и обновлений модпака идёт. */
let packJobs = 0;

/** Выполняет установку сборки: прогресс показывается только пока она идёт. */
export async function withPackProgress<T>(job: () => Promise<T>): Promise<T> {
  packJobs++;
  useApp.setState({ packProgress: null });
  try {
    return await job();
  } finally {
    packJobs--;
    useApp.setState({ packProgress: null });
  }
}

let toastId = 0;
let listening = false;
/** Последний выбор загрузчика у каждой сборки. */
const loaderSeq = new Map<string, number>();
let hearthOpenedAt = 0;
/** Сборки, которые сейчас сохраняются, и что сохранить следом. */
const saves = new Map<string, { next: Instance | null; done: Promise<boolean> }>();

export const useApp = create<State>((set, get) => ({
  ready: false,
  bootError: null,
  settings: DEFAULT_SETTINGS,
  instances: [],
  totalMemoryMb: 8192,
  appVersion: "",
  hearthInstalled: false,
  hearthCanInstall: true,
  platform: "windows",
  ely: null,
  elyLoginOpen: false,
  hearthProgress: null,
  running: null,
  launching: false,
  progress: null,
  screen: "home",
  toasts: [],
  crash: null,
  consoleLines: [],
  consoleFor: null,
  consoleOpen: false,
  lastMemoryMb: 4096,
  lastServer: null,
  update: null,
  updateOpen: false,
  newBuildOpen: false,
  settingsOpen: false,
  importPath: null,
  packProgress: null,
  codeOpen: false,
  codeInvite: null,
  join: null,

  init: async () => {
    // «Повторить» после ошибки запуска не должно подписаться второй раз.
    if (!listening) {
      listening = true;
      listen<Progress>("pack-progress", (e) => {
        // Последнее событие может прийти уже после конца установки.
        if (packJobs > 0) set({ packProgress: e.payload });
      });
      listen<string>("import-pack", (e) => {
        set({ importPath: e.payload });
        // Путь получили: при следующем старте интерфейса он уже не нужен.
        api.takePendingImport().catch(() => {});
      });
      listen<Progress>("launch-progress", (e) => {
        // Последнее событие может прийти уже после отмены или ошибки.
        if (get().launching) set({ progress: e.payload });
      });
      listen<{ instanceId: string; lines: string[] }>("game-log", (e) => {
        const { consoleFor, consoleLines } = get();
        const base = consoleFor === e.payload.instanceId ? consoleLines : [];
        const next = base.concat(e.payload.lines);
        set({ consoleFor: e.payload.instanceId, consoleLines: next.length > CONSOLE_MAX ? next.slice(-CONSOLE_MAX) : next });
      });
      listen<{ done: number; total: number }>("hearth-progress", (e) => {
        if (get().hearthProgress) set({ hearthProgress: e.payload });
      });
      listen<string>("game-started", (e) => set({ running: e.payload, progress: null }));
      listen<GameExit>("game-exit", (e) => {
        set({ running: null });
        if (e.payload.code !== null && e.payload.code !== 0) set({ crash: e.payload });
      });
    }
    set({ bootError: null });
    try {
      const boot = await api.bootstrap();
      let instances = orderInstances(boot.instances, boot.settings.instanceOrder ?? []);
      // Первый запуск: одна сборка с последней версией, чтобы можно было сразу играть.
      if (instances.length === 0) {
        const versions = await api.listVersions(false, "vanilla");
        instances = [await api.createInstance("", versions.latestRelease, "vanilla")];
      }
      const selected =
        boot.settings.selected && instances.some((i) => i.id === boot.settings.selected)
          ? boot.settings.selected
          : instances[0].id;
      const pending = await api.takePendingImport();
      set({
        ready: true,
        settings: {
          ...boot.settings,
          selected,
          // Режима «ely» больше нет (Ely.by включается ником аккаунта).
          accountMode: boot.settings.accountMode === "microsoft" ? "microsoft" : "offline",
        },
        instances,
        totalMemoryMb: boot.totalMemoryMb,
        appVersion: boot.appVersion,
        hearthInstalled: boot.hearth.installed,
        hearthCanInstall: boot.hearth.canInstall,
        platform: boot.platform,
        ely: boot.ely,
        running: boot.running,
        importPath: get().importPath ?? pending,
      });
    } catch (e) {
      set({ bootError: errorMessage(e) });
    }
  },

  selected: () => {
    const { instances, settings } = get();
    return instances.find((i) => i.id === settings.selected) ?? instances[0] ?? null;
  },

  select: (id) => get().saveSettings({ selected: id }),

  patchInstance: (patch, id) => {
    const cur = id ? get().instances.find((i) => i.id === id) : get().selected();
    if (!cur) return Promise.resolve(false);
    const next: Instance = { ...cur, ...patch };
    if (!supportsOptimization(next.loader)) next.optimization = false;
    set({ instances: get().instances.map((i) => (i.id === cur.id ? next : i)) });
    // Сохраняем по одному: ползунок памяти шлёт изменения десятками, и ответы
    // не должны обгонять друг друга.
    const job = saves.get(cur.id);
    if (job) {
      job.next = next;
      return job.done;
    }
    const started = { next: next as Instance | null, done: Promise.resolve(true) };
    started.done = (async () => {
      let saved = cur;
      let ok = true;
      while (started.next) {
        const sending = started.next;
        started.next = null;
        try {
          saved = await api.updateInstance(sending);
          ok = true;
        } catch (e) {
          ok = false;
          get().toast("error", errorMessage(e));
        }
      }
      saves.delete(cur.id);
      set({ instances: get().instances.map((i) => (i.id === saved.id ? { ...saved, lastPlayed: i.lastPlayed } : i)) });
      return ok;
    })();
    saves.set(cur.id, started);
    return started.done;
  },

  changeLoader: async (id, loader, optimization) => {
    const inst = get().instances.find((i) => i.id === id);
    if (!inst) return;
    const seq = (loaderSeq.get(id) ?? 0) + 1;
    loaderSeq.set(id, seq);
    const { toast, patchInstance, settings } = get();
    try {
      const list = await api.listVersions(settings.showSnapshots, loader);
      // Пока список грузился, выбрали другое: этот ответ уже не нужен.
      if (seq !== loaderSeq.get(id)) return;
      // …и версию игры за это время тоже могли сменить.
      const now = get().instances.find((i) => i.id === id);
      if (!now) return;
      const ok = list.versions.some((v) => v.id === now.gameVersion);
      // Ближайшая более новая: в более старой игре миры не откроются.
      const releases = list.versions.filter((v) => v.kind === "release").map((v) => v.id);
      const newer = releases.filter((v) => compareVersions(v, now.gameVersion) > 0).sort(compareVersions);
      const gameVersion = ok ? now.gameVersion : (newer[0] ?? releases[0] ?? list.versions[0]?.id);
      if (!gameVersion) return toast("error", `Для ${loaderTitle(loader)} нет версий`);
      if (!ok) toast("info", `${loaderTitle(loader)} нет для ${now.gameVersion}, выбрана ${gameVersion}`);
      await patchInstance({ loader, gameVersion, optimization: optimization ?? now.optimization }, id);
    } catch (e) {
      toast("error", errorMessage(e));
    }
  },

  addInstance: (inst) => {
    const instances = [inst, ...get().instances.filter((i) => i.id !== inst.id)];
    set({ instances });
    get().saveSettings({ selected: inst.id, instanceOrder: instances.map((i) => i.id) });
  },

  reorder: (ids) => {
    const byId = new Map(get().instances.map((i) => [i.id, i]));
    set({ instances: ids.map((id) => byId.get(id)).filter((i): i is Instance => !!i) });
    get().saveSettings({ instanceOrder: ids });
  },

  removeInstance: async (id) => {
    await api.deleteInstance(id);
    // Сборка уже в корзине: убираем её сразу, даже если замену создать не выйдет.
    const rest = get().instances.filter((i) => i.id !== id);
    set({ instances: rest, screen: "home" });
    const selected = rest.some((i) => i.id === get().settings.selected) ? get().settings.selected : (rest[0]?.id ?? null);
    get().saveSettings({ selected, instanceOrder: rest.map((i) => i.id) });
    if (rest.length === 0) {
      const versions = await api.listVersions(false, "vanilla");
      get().addInstance(await api.createInstance("", versions.latestRelease, "vanilla"));
    }
  },

  saveSettings: (patch) => {
    const settings = { ...get().settings, ...patch };
    set({ settings });
    api.saveSettings(settings).catch((e) => get().toast("error", errorMessage(e)));
  },

  play: async (memoryMb, server = null, id) => {
    const inst = id ? get().instances.find((i) => i.id === id) : get().selected();
    const nick = get().settings.nick.trim();
    if (!inst || get().launching || get().running) return false;
    // Ник аккаунта Ely.by годится любой: его уже проверил сам Ely.by.
    const bad = isElyNick(nick, get().ely) ? null : nickError(nick);
    if (bad) {
      get().toast("error", bad);
      return false;
    }
    set({
      launching: true,
      progress: { stage: "metadata", done: 0, total: 0 },
      lastMemoryMb: memoryMb,
      lastServer: server,
      consoleFor: inst.id,
      consoleLines: [],
    });
    try {
      const { fixed, disabled } = await api.play(inst.id, nick, memoryMb, server);
      if (fixed.length) get().toast("info", `Подобрал совместимые версии модов: ${shortList(fixed)}`);
      if (disabled.length) get().toast("error", `Выключил моды, которых нет для ${inst.gameVersion}: ${shortList(disabled)}`);
      // Время в секундах и целое: в Rust это u64.
      const lastPlayed = Math.floor(Date.now() / 1000);
      set({ instances: get().instances.map((i) => (i.id === inst.id ? { ...i, lastPlayed } : i)) });
      return true;
    } catch (e) {
      if (!isCancelled(e)) get().toast("error", errorMessage(e));
      // Вход в Ely.by устарел: лаунчер его уже забыл, иконка скина пропадёт.
      if (e && typeof e === "object" && "kind" in e && (e as { kind: string }).kind === "loginExpired") {
        set({ ely: null });
      }
      return false;
    } finally {
      set({ launching: false, progress: null });
    }
  },

  relaunchWithPrevious: async () => {
    const crash = get().crash;
    if (!crash?.culprit?.previous) return;
    set({ crash: null });
    try {
      await api.undoOneMod(crash.instanceId, crash.culprit.file);
      get().toast("info", `«${crash.culprit.title}» снова версии ${crash.culprit.previous}`);
    } catch (e) {
      get().toast("error", errorMessage(e));
      set({ crash });
      return;
    }
    get().select(crash.instanceId);
    await get().play(get().lastMemoryMb, get().lastServer, crash.instanceId);
  },

  relaunchWithoutCulprit: async () => {
    const crash = get().crash;
    const culprit = crash?.culprit;
    const inst = get().instances.find((i) => i.id === crash?.instanceId);
    if (!crash || !culprit || !inst) return;
    set({ crash: null });
    try {
      // Sodium и Iris включает выключатель «Оптимизация»: просто выключить файл не поможет.
      if (culprit.projectId && OPTIMIZATION_PROJECTS.includes(culprit.projectId) && !inst.modpack && inst.optimization) {
        if (!(await get().patchInstance({ optimization: false }, inst.id))) return set({ crash });
        get().toast("info", "Выключил оптимизацию (Sodium и Iris). Включить обратно можно на главном экране");
      } else {
        const changed = await api.setContentEnabled(inst.id, "mod", culprit.file, false);
        if (changed) set({ instances: get().instances.map((i) => (i.id === changed.id ? changed : i)) });
        get().toast("info", `Мод «${culprit.title}» выключен. Включить обратно можно в «Модах»`);
      }
    } catch (e) {
      get().toast("error", errorMessage(e));
      set({ crash });
      return;
    }
    get().select(inst.id);
    await get().play(get().lastMemoryMb, get().lastServer, inst.id);
  },

  refreshHearth: async () => {
    try {
      set({ hearthInstalled: (await api.hearthStatus()).installed });
    } catch {
      // не страшно: карточка просто останется как была
    }
  },

  openHearth: async () => {
    if (get().hearthProgress) return;
    try {
      if (get().hearthInstalled) {
        // Двойной щелчок не должен открыть два окна.
        if (Date.now() - hearthOpenedAt < 3000) return;
        hearthOpenedAt = Date.now();
        await api.openHearth();
        return;
      }
      if (!get().hearthCanInstall) {
        await api.openHearthPage();
        return;
      }
      set({ hearthProgress: { done: 0, total: 0 } });
      await api.installHearth();
      set({ hearthInstalled: true });
      get().toast("info", "Hearth установлен и открывается");
    } catch (e) {
      get().toast("error", errorMessage(e));
      // Не вышло поставить самим: пусть скачает со страницы релизов.
      if (!get().hearthInstalled) api.openHearthPage().catch(() => {});
      get().refreshHearth();
    } finally {
      set({ hearthProgress: null });
    }
  },

  toast: (kind, text) => {
    const id = ++toastId;
    set({ toasts: [...get().toasts, { id, kind, text }] });
    setTimeout(() => set({ toasts: get().toasts.filter((t) => t.id !== id) }), kind === "error" ? 7000 : 4000);
  },

  set: (patch) => set(patch),
}));
