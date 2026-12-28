// Диалоги: новая сборка, настройки, обновление лаунчера, вылет игры; уведомления.

import { useEffect, useRef, useState } from "react";
import { ArrowUp, Folder, Loader2, SquareTerminal } from "lucide-react";
import { check } from "@tauri-apps/plugin-updater";
import { relaunch } from "@tauri-apps/plugin-process";

import { api, copyText, errorMessage, OPTIMIZATION_PROJECTS } from "../lib/api";
import type { DiskUsage, OnPlay } from "../lib/api";

function gb(bytes: number) {
  const v = bytes / 1_073_741_824;
  return v >= 0.1 ? `${v.toFixed(1).replace(".", ",")} ГБ` : `${Math.max(1, Math.round(bytes / 1_048_576))} МБ`;
}
import { useApp } from "../lib/store";
import { ElyHead } from "./Ely";
import { Button, Dialog, ProgressBar, Segmented, Toggle } from "./ui";

const ON_PLAY_HINT: Record<OnPlay, string> = {
  minimize: "Лаунчер свернётся и вернётся сам, когда вы выйдете из игры.",
  close: "Лаунчер закроется, игра продолжит работать. Окна с ошибкой при вылете не будет.",
  keep: "Лаунчер останется открытым рядом с игрой.",
};

export function SettingsDialog() {
  const open = useApp((s) => s.settingsOpen);
  const settings = useApp((s) => s.settings);
  const appVersion = useApp((s) => s.appVersion);
  const selected = useApp((s) => s.settings.selected);
  const { set, saveSettings, toast } = useApp.getState();
  const [checking, setChecking] = useState(false);
  const [disk, setDisk] = useState<DiskUsage | null>(null);
  const [cleaning, setCleaning] = useState(false);
  const ely = useApp((s) => s.ely);

  async function elyLogout() {
    try {
      await api.elyLogout();
      set({ ely: null });
      toast("info", "Вы вышли из Ely.by");
    } catch (e) {
      toast("error", errorMessage(e));
    }
  }

  async function cleanNow() {
    setCleaning(true);
    try {
      const r = await api.cleanupNow();
      toast("info", r.freed > 0 ? `Освобождено ${gb(r.freed)}` : "Удалять нечего");
      setDisk(await api.diskUsage());
    } catch (e) {
      toast("error", errorMessage(e));
    } finally {
      setCleaning(false);
    }
  }

  useEffect(() => {
    if (open) api.diskUsage().then(setDisk).catch(() => setDisk(null));
  }, [open]);

  async function checkUpdates() {
    setChecking(true);
    try {
      const u = await check();
      if (u) set({ update: u, updateOpen: true, settingsOpen: false });
      else toast("info", "У вас последняя версия");
    } catch {
      toast("error", "Не удалось проверить обновления. Проверьте интернет.");
    } finally {
      setChecking(false);
    }
  }

  return (
    <Dialog open={open} onClose={() => set({ settingsOpen: false })} title="Настройки">
      <div className="flex flex-col gap-2">
        <span className="text-ink font-semibold">Когда игра запущена</span>
        <Segmented<OnPlay>
          value={settings.onPlay}
          options={[
            { id: "minimize", title: "Свернуть" },
            { id: "close", title: "Закрыть лаунчер" },
            { id: "keep", title: "Не трогать" },
          ]}
          onChange={(v) => saveSettings({ onPlay: v })}
        />
        <span className="text-[12px] text-muted">{ON_PLAY_HINT[settings.onPlay]}</span>
      </div>

      <div className="flex flex-col gap-2">
        <span className="text-ink font-semibold">Язык игры</span>
        <Segmented
          value={settings.gameLanguage}
          options={[
            { id: "ru_ru", title: "Русский" },
            { id: "en_us", title: "English" },
          ]}
          onChange={(v) => saveSettings({ gameLanguage: v })}
        />
        <span className="text-[12px] text-muted">
          Ставится при первом запуске новой сборки. Потом язык меняется в самой игре.
        </span>
      </div>

      <div className="flex items-center gap-3">
        <span className="flex-1 flex flex-col gap-0.5">
          <span className="text-ink font-semibold">Переносить настройки в новые сборки</span>
          <span className="text-[12px] text-muted">
            Управление, графика, звук и список серверов берутся из сборки, в которую вы играли последней
          </span>
        </span>
        <Toggle
          on={settings.carrySettings}
          onChange={(v) => saveSettings({ carrySettings: v })}
          label="Переносить настройки в новые сборки"
        />
      </div>

      <div className="h-px bg-line" />

      <div className="flex items-center gap-3">
        <span className="flex-1 flex flex-col gap-0.5">
          <span className="text-ink font-semibold">Папка лаунчера</span>
          <span className="text-[12px] text-muted">
            {disk ? `Занимает ${gb(disk.total)}, из них миры, моды и настройки сборок ${gb(disk.instances)}` : "Сборки, версии игры, Java и библиотеки"}
          </span>
          <span className="text-[12px] text-faint">
            {disk && disk.unused > 100 * 1_048_576
              ? `${gb(disk.unused)} не нужно ни одной сборке: удалится само через две недели или сразу по кнопке. Миры и моды не трогаются.`
              : "Файлы версий, которые не нужны ни одной сборке, удаляются сами. Миры и моды не трогаются."}
          </span>
        </span>
        {disk && disk.unused > 100 * 1_048_576 && (
          <Button onClick={cleanNow} disabled={cleaning}>
            {cleaning ? <Loader2 size={15} className="animate-spin" /> : null}
            Очистить
          </Button>
        )}
        <button
          type="button"
          aria-label="Открыть папку лаунчера"
          title="Открыть папку лаунчера"
          onClick={() => api.openFolder(selected ?? "", "root").catch((e) => toast("error", errorMessage(e)))}
          className="size-9 shrink-0 flex items-center justify-center rounded-[10px] bg-raised border border-line-strong text-soft hover:bg-hover hover:text-ink"
        >
          <Folder size={17} aria-hidden="true" />
        </button>
      </div>
      <div className="flex items-center gap-3">
        {ely && <ElyHead name={ely.name} size={36} />}
        <span className="flex-1 flex flex-col gap-0.5">
          <span className="text-ink font-semibold">{ely ? `Ely.by · ${ely.name}` : "Аккаунт Ely.by"}</span>
          <span className="text-[12px] text-muted">
            {ely ? `Скин работает, когда в поле ника стоит ${ely.name}` : "Ник и скин из аккаунта Ely.by для серверов с Ely.by"}
          </span>
        </span>
        {ely ? (
          <Button variant="ghost" onClick={elyLogout}>
            Выйти
          </Button>
        ) : (
          <Button onClick={() => set({ settingsOpen: false, elyLoginOpen: true })}>Войти</Button>
        )}
      </div>
      <div className="flex items-center gap-3">
        <span className="flex-1 flex flex-col gap-0.5">
          <span className="text-ink font-semibold">Консоль игры</span>
          <span className="text-[12px] text-muted">Лог последнего запуска, для разбора проблем с модами</span>
        </span>
        <button
          type="button"
          aria-label="Открыть консоль игры"
          title="Консоль игры"
          onClick={() => set({ settingsOpen: false, consoleOpen: true })}
          className="size-9 shrink-0 flex items-center justify-center rounded-[10px] bg-raised border border-line-strong text-soft hover:bg-hover hover:text-ink"
        >
          <SquareTerminal size={17} aria-hidden="true" />
        </button>
      </div>
      <div className="flex items-center gap-3">
        <span className="flex-1 flex flex-col gap-0.5">
          <span className="text-ink font-semibold">Hearth Launcher {appVersion}</span>
          <span className="text-[12px] text-muted">Обновления проверяются сами при запуске</span>
        </span>
        <Button onClick={checkUpdates} disabled={checking}>
          {checking ? "Проверяю…" : "Проверить обновления"}
        </Button>
      </div>

      <span className="text-center text-[12px] text-muted">powered by kiqwea_</span>
    </Dialog>
  );
}

const SIX_HOURS = 6 * 60 * 60 * 1000;

/** Проверка обновлений при запуске и раз в 6 часов; плашка «Доступна версия». */
export function UpdatePill() {
  const update = useApp((s) => s.update);
  const set = useApp((s) => s.set);

  useEffect(() => {
    const run = () =>
      check()
        .then((u) => u && set({ update: u }))
        .catch(() => {
          // нет сети или релизов ещё нет: проверим в следующий раз
        });
    run();
    const t = setInterval(run, SIX_HOURS);
    return () => clearInterval(t);
  }, [set]);

  if (!update) return null;
  return (
    <button
      type="button"
      onClick={() => set({ updateOpen: true })}
      className="flex items-center gap-2 bg-accent-soft border border-[#3a2a1a] rounded-full py-[5px] pl-3 pr-1.5 text-[13px] text-accent-text hover:brightness-110"
    >
      <ArrowUp size={14} aria-hidden="true" />
      Доступна версия {update.version}
      <span className="bg-accent text-accent-ink rounded-full px-2.5 py-[3px] font-semibold">Обновить</span>
    </button>
  );
}

export function UpdateDialog() {
  const update = useApp((s) => s.update);
  const open = useApp((s) => s.updateOpen);
  const appVersion = useApp((s) => s.appVersion);
  const launching = useApp((s) => s.launching);
  const packProgress = useApp((s) => s.packProgress);
  const { set, toast } = useApp.getState();
  const [progress, setProgress] = useState<{ done: number; total: number | null } | null>(null);

  if (!update) return null;
  const busy = progress !== null;
  // Обновление закрывает лаунчер: установка игры или сборки оборвалась бы посередине.
  const working = launching || !!packProgress;

  async function install() {
    if (!update) return;
    // Моды или сервер ещё ставятся: перезапуск оборвал бы их посередине.
    if (await api.isWorking().catch(() => false)) {
      return toast("info", "Лаунчер ещё что-то ставит: дождитесь конца и обновите");
    }
    setProgress({ done: 0, total: null });
    try {
      let done = 0;
      let total: number | null = null;
      await update.downloadAndInstall((e) => {
        if (e.event === "Started") total = e.data.contentLength ?? null;
        if (e.event === "Progress") done += e.data.chunkLength;
        setProgress({ done, total });
      });
      await relaunch();
    } catch (e) {
      setProgress(null);
      toast("error", `Не удалось обновиться: ${errorMessage(e)}`);
    }
  }

  return (
    <Dialog
      open={open}
      onClose={() => !busy && set({ updateOpen: false })}
      title={`Hearth Launcher ${update.version}`}
      footer={
        <>
          <Button variant="ghost" onClick={() => set({ updateOpen: false })} disabled={busy}>
            Позже
          </Button>
          <Button variant="primary" onClick={install} disabled={busy || working}>
            Обновить
          </Button>
        </>
      }
    >
      <p className="m-0">
        Сейчас у вас {appVersion}. Сборки, миры и моды останутся на месте. Если игра запущена, она продолжит работать.
      </p>
      {working && !busy && <span className="text-[13px] text-accent-text">Дождитесь конца загрузки: обновление перезапустит лаунчер.</span>}
      {update.body && (
        <div className="selectable whitespace-pre-wrap text-[13px] leading-relaxed bg-bg border border-line rounded-[10px] px-3.5 py-3 max-h-[220px] overflow-y-auto">
          {update.body}
        </div>
      )}
      {progress && (
        <div className="flex flex-col gap-2">
          <span className="text-ink font-semibold">Скачиваю обновление…</span>
          <ProgressBar value={progress.total ? (progress.done / progress.total) * 100 : null} />
        </div>
      )}
    </Dialog>
  );
}

/** Частые причины вылета по логу — человеческими словами. */
function crashHint(log: string[]): string {
  const text = log.join("\n");
  if (/Incompatible mods found|Mod resolution failed|Some of your mods are incompatible/i.test(text)) {
    return "Моды несовместимы между собой. Откройте «Моды» и обновите или выключите мод, который назван в логе.";
  }
  if (/requires (?:any version|version) .* of (?:mod )?'?minecraft|depends on .*minecraft/i.test(text)) {
    return "Один из модов сделан для другой версии игры. Откройте «Моды» и выключите его или смените версию сборки.";
  }
  if (/OutOfMemoryError|Could not reserve enough space/i.test(text)) {
    return "Игре не хватило памяти. Увеличьте память в «Больше настроек» или закройте лишние программы.";
  }
  if (/UnsupportedClassVersionError/i.test(text)) {
    return "Мод требует более новую Java. Скорее всего, он сделан для другой версии игры.";
  }
  return "Частые причины: несовместимые моды, мало памяти или мод не для этой версии.";
}

function openCrashReports(instanceId: string) {
  api.openFolder(instanceId, "crash-reports").catch((e) => useApp.getState().toast("error", errorMessage(e)));
}

function copyLog(lines: string[]) {
  const { toast } = useApp.getState();
  copyText(lines.join("\n")).then(
    () => toast("info", "Лог скопирован"),
    (e) => toast("error", errorMessage(e)),
  );
}

export function CrashDialog() {
  const crash = useApp((s) => s.crash);
  const optimized = useApp((s) => !!s.instances.find((i) => i.id === s.crash?.instanceId)?.optimization);
  const { set, relaunchWithoutCulprit, relaunchWithPrevious, toast } = useApp.getState();
  const crashed = crash?.instanceId;
  /** Моды недавно обновляли: предлагаем вернуть прежние версии. */
  const [undo, setUndo] = useState(0);
  useEffect(() => {
    setUndo(0);
    if (!crashed) return;
    let alive = true;
    api.modUpdateUndo(crashed).then((u) => alive && setUndo(u?.mods ?? 0), () => {});
    return () => {
      alive = false;
    };
  }, [crashed]);

  async function undoUpdate() {
    if (!crashed) return;
    try {
      await api.undoModUpdate(crashed);
      set({ crash: null });
      toast("info", "Вернул прежние версии модов. Запустите игру ещё раз");
    } catch (e) {
      toast("error", errorMessage(e));
    }
  }

  if (!crash) return null;
  const text = crash.log.slice(-60).join("\n");
  const culprit = crash.culprit;
  const byOptimization = !!culprit?.projectId && OPTIMIZATION_PROJECTS.includes(culprit.projectId) && optimized;
  return (
    <Dialog
      open
      wide
      onClose={() => set({ crash: null })}
      title="Игра закрылась с ошибкой"
      footer={
        <>
          <Button variant="ghost" onClick={() => openCrashReports(crash.instanceId)}>
            Отчёты о вылетах
          </Button>
          <Button variant="ghost" onClick={() => copyLog(crash.log)}>
            Скопировать лог
          </Button>
          <div className="flex-1" />
          {culprit ? (
            <>
              <Button variant={culprit.previous ? undefined : "primary"} onClick={relaunchWithoutCulprit}>
                Выключить и запустить
              </Button>
              {culprit.previous && (
                <Button variant="primary" onClick={relaunchWithPrevious}>
                  Вернуть прежнюю и запустить
                </Button>
              )}
            </>
          ) : (
            <Button variant="primary" onClick={() => set({ crash: null })}>
              Понятно
            </Button>
          )}
        </>
      }
    >
      {culprit?.previous ? (
        <p className="m-0 text-ink">
          Похоже, игру уронил мод <span className="font-semibold">«{culprit.title}»</span>: он недавно обновился. Можно
          вернуть ему прежнюю версию ({culprit.previous}), остальные моды останутся обновлёнными. Сломанную версию лаунчер
          больше не поставит.
        </p>
      ) : culprit ? (
        <p className="m-0 text-ink">
          Похоже, игру уронил мод <span className="font-semibold">«{culprit.title}»</span>. Его можно выключить и
          запустить игру без него: файл останется на месте, включить обратно можно{" "}
          {byOptimization ? "на главном экране" : "в «Модах»"}.
        </p>
      ) : (
        <p className="m-0 text-ink">{crashHint(crash.log)}</p>
      )}
      {undo > 0 && (
        <div className="flex items-center gap-3 bg-accent-soft border border-[#3a2a1a] rounded-[10px] px-3.5 py-2.5 text-[13px] text-accent-text">
          <span className="flex-1">{culprit?.previous ? `Не помогло? Можно вернуть прежние версии всех обновлённых модов (${undo}).` : `Недавно обновлялись моды (${undo}). Если игра перестала запускаться после этого, верните прежние версии.`}</span>
          <Button onClick={undoUpdate} className="shrink-0 !py-1 !text-[13px]">
            Вернуть все
          </Button>
        </div>
      )}
      <span className="text-[12px] text-muted">Код выхода {crash.code}. Последние строки лога:</span>
      <pre
        ref={(el) => {
          if (el) el.scrollTop = el.scrollHeight;
        }}
        className="selectable m-0 max-h-[300px] overflow-auto bg-term border border-line rounded-[10px] p-3 text-[11px] font-mono text-soft whitespace-pre-wrap">
        {text || "Лог пуст"}
      </pre>
    </Dialog>
  );
}

/** Лог игры в реальном времени: для тех, кто разбирается с модами. */
export function ConsoleDialog() {
  const open = useApp((s) => s.consoleOpen);
  const lines = useApp((s) => s.consoleLines);
  const consoleFor = useApp((s) => s.consoleFor);
  const running = useApp((s) => s.running);
  const name = useApp((s) => s.instances.find((i) => i.id === s.consoleFor)?.name);
  const { set } = useApp.getState();
  const ref = useRef<HTMLPreElement>(null);
  /** Прокручено вниз: тогда держим низ при новых строках; если игрок листает вверх, не мешаем. */
  const stick = useRef(true);

  useEffect(() => {
    const el = ref.current;
    if (el && stick.current) el.scrollTop = el.scrollHeight;
  }, [lines, open]);

  const live = !!consoleFor && running === consoleFor;
  return (
    <Dialog
      open={open}
      wide
      onClose={() => set({ consoleOpen: false })}
      title={name ? `Консоль · ${name}` : "Консоль"}
      footer={
        <>
          {consoleFor && (
            <Button variant="ghost" onClick={() => openCrashReports(consoleFor)}>
              Отчёты о вылетах
            </Button>
          )}
          <div className="flex-1" />
          <Button
            onClick={() => copyLog(lines)}
            disabled={lines.length === 0}
          >
            Скопировать
          </Button>
        </>
      }
    >
      <span className="text-[12px] text-muted">
        {live ? "Игра запущена, новые строки появляются сами." : "Лог последнего запуска."}
      </span>
      <pre
        ref={ref}
        onScroll={(e) => {
          const el = e.currentTarget;
          stick.current = el.scrollHeight - el.scrollTop - el.clientHeight < 24;
        }}
        className="selectable m-0 h-[420px] overflow-auto bg-term border border-line rounded-[10px] p-3 text-[11px] font-mono text-soft whitespace-pre-wrap"
      >
        {lines.length ? lines.join("\n") : "Пока пусто. Лог появится, когда игра запустится."}
      </pre>
    </Dialog>
  );
}

export function Toasts() {
  const toasts = useApp((s) => s.toasts);
  return (
    <div className="fixed bottom-4 right-4 z-[200] flex flex-col gap-2 max-w-[380px]" aria-live="polite">
      {toasts.map((t) => (
        <div
          key={t.id}
          className={`rounded-[12px] px-4 py-3 text-[13px] [overflow-wrap:anywhere] border shadow-[0_8px_24px_rgb(0_0_0/0.4)] ${
            t.kind === "error" ? "bg-err-bg border-[#5a2a24] text-err" : "bg-raised border-line-strong text-ink"
          }`}
        >
          {t.text}
        </div>
      ))}
    </div>
  );
}
