// Главный экран: карточка «ник → версия → Играть».

import { useEffect, useRef, useState } from "react";
import { ChevronDown, Folder, Package, Play, Zap } from "lucide-react";

import {
  api,
  errorMessage,
  formatGb,
  isNetwork,
  LOADERS,
  loaderTitle,
  isElyNick,
  nickError,
  plural,
  recommendedMemory,
  resolutionOptions,
} from "../lib/api";
import type { Loader, Progress, VersionList } from "../lib/api";
import { useApp } from "../lib/store";
import { Button, Checkbox, Dialog, Dropdown, ProgressBar, Segmented, Toggle } from "../components/ui";
import { PackUpdateBanner, WorldsDialog } from "../components/Worlds";
import { ElyHead } from "../components/Ely";
import { ShareCodeDialog } from "../components/Share";

const STAGES: Record<Progress["stage"], string> = {
  metadata: "Получаю данные версии",
  java: "Скачиваю Java",
  files: "Скачиваю файлы игры",
  prepare: "Готовлю файлы",
  loader: "Устанавливаю загрузчик модов (пара минут)",
  mods: "Ставлю Sodium и Iris",
  starting: "Игра запускается",
};

function mb(bytes: number) {
  return (bytes / 1_048_576).toFixed(bytes > 100 * 1_048_576 ? 0 : 1).replace(".", ",");
}

export function Home() {
  const inst = useApp((s) => s.selected());
  const settings = useApp((s) => s.settings);
  const totalMemoryMb = useApp((s) => s.totalMemoryMb);
  const running = useApp((s) => s.running);
  const launching = useApp((s) => s.launching);
  const progress = useApp((s) => s.progress);
  const ely = useApp((s) => s.ely);
  const platform = useApp((s) => s.platform);
  const { saveSettings, patchInstance, changeLoader, play, toast, set, removeInstance } = useApp.getState();

  const [nick, setNick] = useState(settings.nick);
  const [touched, setTouched] = useState(false);
  useEffect(() => setNick(settings.nick), [settings.nick]);
  const [more, setMore] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [versions, setVersions] = useState<VersionList | null>(null);
  const [modsCount, setModsCount] = useState<number | null>(null);
  const [name, setName] = useState(inst?.name ?? "");
  const [cancelling, setCancelling] = useState(false);
  const [worldsOpen, setWorldsOpen] = useState(false);
  const [shareOpen, setShareOpen] = useState(false);

  useEffect(() => setName(inst?.name ?? ""), [inst?.id, inst?.name]);
  // Число модов прошлой сборки не должно повлиять на память этой.
  useEffect(() => setModsCount(null), [inst?.id]);
  /** Esc в поле названия: уход из поля не должен сохранить набранное. */
  const nameCancelled = useRef(false);
  useEffect(() => {
    if (!launching) setCancelling(false);
  }, [launching]);

  const loader = inst?.loader ?? "vanilla";
  useEffect(() => {
    let alive = true;
    setVersions(null);
    api
      .listVersions(settings.showSnapshots, loader)
      .then((v) => alive && setVersions(v))
      .catch((e) => {
        if (!alive) return;
        // Без интернета список не получить, но играть в скачанную версию можно:
        // показываем только текущую, без ошибки.
        setVersions({ latestRelease: "", versions: [] });
        if (!isNetwork(e)) toast("error", errorMessage(e));
      });
    return () => {
      alive = false;
    };
  }, [loader, settings.showSnapshots, toast]);

  useEffect(() => {
    if (!inst || inst.loader === "vanilla") return setModsCount(null);
    let alive = true;
    api
      .listMods(inst.id)
      .then((m) => alive && setModsCount(m.length))
      .catch(() => alive && setModsCount(null));
    return () => {
      alive = false;
    };
  }, [inst?.id, inst?.loader, inst?.gameVersion, running, launching]);

  if (!inst) {
    return (
      <div className="m-auto flex flex-col items-center gap-3 text-muted">
        <span>Сборок пока нет</span>
        <Button variant="primary" onClick={() => set({ newBuildOpen: true })}>
          Новая сборка
        </Button>
      </div>
    );
  }
  const nickProblem = isElyNick(nick, ely) ? null : nickError(nick);
  const error = touched ? nickProblem : null;
  const busy = launching || !!running;
  const isRunningHere = running === inst.id;

  function toggleOptimization(on: boolean) {
    if (!inst) return;
    if (!on) return patchInstance({ optimization: false });
    if (inst.loader === "forge") {
      return toast("info", "Sodium и Iris работают на Fabric и NeoForge. Выберите один из них.");
    }
    if (inst.loader === "vanilla") {
      toast("info", "Sodium и Iris работают через Fabric: переключил сборку на Fabric");
      return changeLoader(inst.id, "fabric", true);
    }
    patchInstance({ optimization: true });
  }

  const pct = progress && progress.total > 0 ? (progress.done / progress.total) * 100 : null;
  const versionItems = (versions?.versions ?? [{ id: inst.gameVersion, kind: "release" }]).map((v) => ({
    id: v.id,
    title: v.id,
    hint: v.kind === "snapshot" ? "снапшот" : v.id === versions?.latestRelease ? "последняя" : undefined,
  }));
  if (!versionItems.some((v) => v.id === inst.gameVersion)) {
    versionItems.unshift({ id: inst.gameVersion, title: inst.gameVersion, hint: undefined });
  }
  const { mb: recommended, capped: memoryCapped } = recommendedMemory(totalMemoryMb, inst.loader, modsCount ?? 0);
  // Больше 3/4 памяти компьютера игре давать нельзя: система начнёт тормозить.
  const maxMemory = Math.max(2048, Math.floor((totalMemoryMb * 0.75) / 512) * 512);
  const memory = Math.min(inst.memoryMb ?? recommended, maxMemory);
  const resolutionId = inst.resolution ? inst.resolution.join("x") : "auto";

  function startGame() {
    if (settings.accountMode === "microsoft") {
      return toast("info", "Вход через Microsoft ещё не готов. Выберите «Без лицензии», чтобы играть");
    }
    // Щелчок по «Играть» прямо из поля: проверяем то, что набрано, а не прошлый ник.
    setTouched(true);
    if (nickProblem) return;
    if (nick.trim() !== settings.nick) saveSettings({ nick: nick.trim() });
    play(memory);
  }

  function saveName() {
    const next = name.trim();
    if (nameCancelled.current) {
      nameCancelled.current = false;
      return;
    }
    if (!inst || next === inst.name) return;
    // Пустое название: ядро подставит «версия · загрузчик».
    patchInstance({ name: next });
  }

  function cancelLaunch() {
    setCancelling(true);
    api.cancel("launch").catch(() => setCancelling(false));
  }

  function changeResolution(id: string) {
    if (id === "auto") return patchInstance({ resolution: null });
    const [w, h] = id.split("x").map(Number);
    patchInstance({ resolution: [w, h] });
  }

  return (
    <div className="flex-1 min-h-0 overflow-y-auto flex flex-col">
      {/* my-auto центрирует по вертикали, но не обрезает верх, когда карточка выше окна. */}
      <div className="my-auto flex flex-col items-center gap-4 py-6">
      <div className="w-[460px] max-w-full bg-card border border-line rounded-[18px] p-[22px] flex flex-col gap-3.5">
        <div className="self-start">
          <Segmented
            value={settings.accountMode}
            options={[
              { id: "offline", title: "Без лицензии" },
              { id: "microsoft", title: "Microsoft" },
            ]}
            onChange={(mode) => saveSettings({ accountMode: mode })}
          />
        </div>

        {settings.accountMode === "offline" ? (
          <div className="flex flex-col gap-1.5">
            <div className="relative">
            {isElyNick(nick, ely) && ely && (
              <span className="absolute left-3 top-1/2 -translate-y-1/2 flex" title="Скин из Ely.by">
                <ElyHead name={ely.name} size={22} />
              </span>
            )}
            <input
              aria-label="Ник"
              placeholder="Ваш ник"
              value={nick}
              maxLength={16}
              spellCheck={false}
              onChange={(e) => setNick(e.target.value)}
              onBlur={() => {
                setTouched(true);
                if (!nickProblem) saveSettings({ nick: nick.trim() });
              }}
              onKeyDown={(e) => {
                if (e.key === "Enter") startGame();
              }}
              className={`w-full bg-bg border rounded-[10px] ${isElyNick(nick, ely) ? "pl-11 pr-3.5" : "px-3.5"} py-[11px] text-[15px] outline-none transition-colors ${
                error ? "border-err" : "border-line-strong focus:border-faint"
              }`}
            />
            </div>
            {error ? (
              <span className="text-[12px] text-err">{error}</span>
            ) : (
              <span className="text-[12px] text-faint">Одиночная игра и серверы, которые пускают без лицензии</span>
            )}
          </div>
        ) : (
          <div className="flex flex-col gap-1.5">
            <button
              type="button"
              onClick={() => toast("info", "Вход через Microsoft появится в одной из следующих версий")}
              className="flex items-center justify-center gap-2.5 bg-raised border border-line-strong rounded-[10px] py-3 text-[15px] font-semibold hover:bg-hover"
            >
              <svg width="15" height="15" viewBox="0 0 24 24" aria-hidden="true">
                <rect x="1" y="1" width="10" height="10" fill="#f25022" />
                <rect x="13" y="1" width="10" height="10" fill="#7fba00" />
                <rect x="1" y="13" width="10" height="10" fill="#00a4ef" />
                <rect x="13" y="13" width="10" height="10" fill="#ffb900" />
              </svg>
              Войти через Microsoft
            </button>
            <span className="text-[12px] text-faint">Для лицензионных серверов. Скоро</span>
          </div>
        )}

        <div className="h-px bg-line" />

        <div className="grid grid-cols-2 gap-2">
          <Dropdown
            label="Версия игры"
            value={inst.gameVersion}
            items={versionItems}
            loading={!versions}
            onChange={(v) => patchInstance({ gameVersion: v })}
            footer={
              <Checkbox
                label="Показывать снапшоты"
                checked={settings.showSnapshots}
                onChange={(v) => saveSettings({ showSnapshots: v })}
              />
            }
          />
          <Dropdown
            label="Загрузчик модов"
            value={inst.loader}
            items={LOADERS.map((l) => ({ id: l.id, title: l.title }))}
            onChange={(v) => v !== inst.loader && changeLoader(inst.id, v as Loader)}
          />
        </div>

        <div className="flex items-center gap-3">
          <Zap size={17} className="text-accent shrink-0" aria-hidden="true" />
          <span className="flex-1 flex flex-col gap-0.5">
            <span className="font-semibold text-ink">Оптимизация и шейдеры</span>
            <span className="text-[12px] text-muted">
              {inst.modpack ? `Настраивает сборка «${inst.modpack}»` : "Sodium + Iris вместо OptiFine"}
            </span>
          </span>
          {!inst.modpack && (
            <Toggle on={inst.optimization} onChange={toggleOptimization} label="Оптимизация и шейдеры" />
          )}
        </div>

        <button
          type="button"
          onClick={() => setMore(!more)}
          aria-expanded={more}
          className="self-start flex items-center gap-1.5 text-[13px] text-muted hover:text-ink"
        >
          {more ? "Скрыть настройки" : "Больше настроек"}
          <ChevronDown size={15} className={`transition-transform ${more ? "rotate-180" : ""}`} aria-hidden="true" />
        </button>
        {more && (
          <div className="flex flex-col gap-3.5 bg-bg border border-line rounded-[12px] p-3.5 text-[13px]">
            <label className="flex items-center justify-between gap-3">
              <span className="text-soft">Название</span>
              <input
                value={name}
                maxLength={60}
                spellCheck={false}
                placeholder={`${inst.gameVersion} · ${loaderTitle(inst.loader)}`}
                onChange={(e) => setName(e.target.value)}
                onBlur={saveName}
                onKeyDown={(e) => {
                  if (e.key === "Enter") e.currentTarget.blur();
                  if (e.key === "Escape") {
                    setName(inst.name);
                    nameCancelled.current = true;
                    e.currentTarget.blur();
                  }
                }}
                className="w-[190px] bg-card border border-line-strong rounded-[10px] px-3 py-2 text-[13px] text-ink outline-none focus:border-faint"
              />
            </label>
            <div className="flex flex-col gap-2">
              <div className="flex items-baseline justify-between gap-2">
                <label htmlFor="memory" className="text-soft">
                  Память для игры
                </label>
                <span className="text-ink font-semibold">
                  {formatGb(memory)}
                  {/* Система резервирует часть памяти: 32 ГБ видны как 31,7. Показываем как на коробке. */}
                  <span className="font-normal text-faint"> из {formatGb(Math.ceil(totalMemoryMb / 1024) * 1024)}</span>
                </span>
              </div>
              <div className="relative">
                <input
                  id="memory"
                  type="range"
                  min={1024}
                  max={maxMemory}
                  step={512}
                  value={memory}
                  onChange={(e) => patchInstance({ memoryMb: Number(e.target.value) })}
                  className="w-full"
                />
                {/* Метка рекомендуемого значения под ползунком. */}
                <span
                  aria-hidden="true"
                  className="absolute -bottom-1 w-px h-1.5 bg-accent"
                  style={{ left: `calc(${((recommended - 1024) / (maxMemory - 1024)) * 100}% + ${8 - ((recommended - 1024) / (maxMemory - 1024)) * 16}px)` }}
                />
              </div>
              <div className="flex justify-between text-[12px]">
                <span className="text-faint">
                  {inst.memoryMb === null
                    ? `Авто: ${formatGb(recommended)} для ${loaderTitle(inst.loader)}${
                        modsCount ? ` и ${modsCount} ${plural(modsCount, "мода", "модов", "модов")}` : ""
                      }`
                    : `Рекомендуется ${formatGb(recommended)}`}
                  <br />
                  {memoryCapped
                    ? `Больше давать нельзя: компьютеру нужна память для системы`
                    : `Хватит на высокие настройки и большую прорисовку`}
                </span>
              </div>
            </div>
            {/* Игра стартует на полный экран; окно игрок включает в самой игре (F11). */}
            <div className="flex items-center justify-between gap-3">
              <span className="text-soft">{platform === "macos" ? "Размер окна" : "Разрешение"}</span>
              <div className="w-[190px]">
                <Dropdown
                  up
                  label={platform === "macos" ? "Размер окна игры" : "Разрешение игры"}
                  value={resolutionId}
                  items={resolutionOptions(platform, inst.resolution)}
                  onChange={changeResolution}
                />
              </div>
            </div>
            <div className="flex justify-between">
              <span className="text-soft">Java</span>
              <span className="text-ink">подбирается сама</span>
            </div>
            <div className="flex justify-between">
              <span className="text-soft">Моды в сборке</span>
              <span className="text-ink">{modsCount ?? "нет"}</span>
            </div>
            <div className="flex items-center justify-between gap-3">
              <span className="text-soft">Копии миров</span>
              <Button onClick={() => setWorldsOpen(true)} className="!py-1.5 !text-[13px]">
                Открыть
              </Button>
            </div>
            <div className="flex items-center justify-between gap-3">
              <span className="text-soft">Поделиться сборкой</span>
              <Button onClick={() => setShareOpen(true)} className="!py-1.5 !text-[13px]">
                Скопировать код
              </Button>
            </div>
            <button
              type="button"
              onClick={() => setConfirmDelete(true)}
              className="self-start text-[13px] text-err hover:underline"
            >
              Удалить сборку
            </button>
          </div>
        )}
        <Dialog
          open={confirmDelete}
          onClose={() => setConfirmDelete(false)}
          title="Удалить сборку?"
          footer={
            <>
              <Button variant="ghost" onClick={() => setConfirmDelete(false)}>
                Отмена
              </Button>
              <Button
                onClick={async () => {
                  setConfirmDelete(false);
                  try {
                    await removeInstance(inst.id);
                    toast("info", `Сборка «${inst.name}» перемещена в корзину`);
                  } catch (e) {
                    toast("error", errorMessage(e));
                  }
                }}
                className="!bg-err-bg !border-[#5a2a24] !text-err"
              >
                Удалить
              </Button>
            </>
          }
        >
          <p className="m-0">
            «{inst.name}» со всеми мирами, модами и настройками переместится в корзину. Если передумаете, её можно
            восстановить оттуда.
          </p>
        </Dialog>

        <ShareCodeDialog inst={inst} open={shareOpen} onClose={() => setShareOpen(false)} />
        <WorldsDialog inst={inst} open={worldsOpen} onClose={() => setWorldsOpen(false)} />
        {!launching && <PackUpdateBanner inst={inst} />}

        {launching && progress ? (
          <div className="flex flex-col gap-2 bg-bg border border-line rounded-[12px] px-4 py-3.5">
            <div className="flex justify-between text-[13px]">
              <span className="text-ink font-semibold">{cancelling ? "Отменяю…" : STAGES[progress.stage]}</span>
              {pct !== null && (
                <span className="text-muted">
                  {(progress.stage === "files" || progress.stage === "java") && progress.total > 0
                    ? `${mb(progress.done)} / ${mb(progress.total)} МБ`
                    : `${Math.round(pct)}%`}
                </span>
              )}
            </div>
            <ProgressBar value={pct} />
            {/* Когда игра уже стартует, отменять поздно: процесс запущен. */}
            {progress.stage !== "starting" && (
              <button
                type="button"
                onClick={cancelLaunch}
                disabled={cancelling}
                className="self-end text-[12px] text-muted hover:text-ink disabled:opacity-60"
              >
                Отменить
              </button>
            )}
          </div>
        ) : (
          <button
            type="button"
            onClick={startGame}
            disabled={busy}
            className="flex items-center justify-center gap-2.5 bg-accent text-accent-ink rounded-[12px] py-[15px] text-[17px] font-bold hover:brightness-110 transition disabled:opacity-70"
          >
            <Play size={17} fill="currentColor" aria-hidden="true" />
            {isRunningHere ? "Игра запущена" : running ? "Запущена другая сборка" : "Играть"}
          </button>
        )}
      </div>

      <div className="flex gap-2">
        <button
          type="button"
          onClick={() => api.openFolder(inst.id, "game").catch((e) => toast("error", errorMessage(e)))}
          className="flex items-center gap-2 border border-line rounded-[10px] px-3.5 py-2 text-[13px] text-soft hover:bg-line-soft"
        >
          <Folder size={16} aria-hidden="true" /> Папка игры
        </button>
        <button
          type="button"
          onClick={() => set({ screen: "mods" })}
          className="flex items-center gap-2 border border-line rounded-[10px] px-3.5 py-2 text-[13px] text-soft hover:bg-line-soft"
        >
          <Package size={16} aria-hidden="true" /> Моды
          {modsCount !== null && modsCount > 0 && (
            <span className="bg-chip rounded-md px-1.5 text-[12px] text-muted">{modsCount}</span>
          )}
        </button>
      </div>
      </div>
    </div>
  );
}
