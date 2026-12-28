// Новая сборка (своя или модпак с Modrinth) и установка сборки из файла .mrpack.

import { useEffect, useRef, useState } from "react";
import { ClipboardPaste, FileDown, Loader2, Search, Server } from "lucide-react";

import { api, CATEGORIES, downloadsText, errorMessage, isCancelled, LOADERS, loaderTitle, mergeHits, plural, supportsOptimization } from "../lib/api";
import type { Instance, Loader, ModHit, PackInfo, Progress, VersionList } from "../lib/api";
import { useApp, withPackProgress } from "../lib/store";
import { Button, Chips, Dialog, Dropdown, ModIcon, ProgressBar, Segmented } from "./ui";

const PACK_STAGES: Partial<Record<Progress["stage"], string>> = {
  metadata: "Скачиваю сборку",
  files: "Скачиваю моды",
  prepare: "Раскладываю файлы",
};

export function PackProgressView() {
  const p = useApp((s) => s.packProgress);
  const [cancelling, setCancelling] = useState(false);
  const pct = p && p.total > 0 ? (p.done / p.total) * 100 : null;
  // Раскладка файлов идёт секунды: отменять её незачем.
  const canCancel = p?.stage !== "prepare";
  return (
    <div className="flex flex-col gap-2">
      <div className="flex justify-between text-[13px]">
        <span className="text-ink font-semibold">{cancelling ? "Отменяю…" : ((p && PACK_STAGES[p.stage]) ?? "Готовлю")}</span>
        {pct !== null && <span className="text-muted">{Math.round(pct)}%</span>}
      </div>
      <ProgressBar value={pct} />
      {canCancel && (
        <button
          type="button"
          disabled={cancelling}
          onClick={() => {
            setCancelling(true);
            api.cancel("pack").catch(() => setCancelling(false));
          }}
          className="self-end text-[12px] text-muted hover:text-ink disabled:opacity-60"
        >
          Отменить
        </button>
      )}
    </div>
  );
}

/** После установки модпака или сборки по коду: сборка в списке и выбрана. */
export function finishInstall(inst: Instance, hasServers = false) {
  const { addInstance, toast, set } = useApp.getState();
  addInstance(inst);
  set({ screen: "home" });
  toast("info", hasServers ? `Сборка «${inst.name}» готова, сервер уже в списке серверов игры` : `Сборка «${inst.name}» готова`);
}

export function NewBuildDialog() {
  const open = useApp((s) => s.newBuildOpen);
  const { set, addInstance, toast } = useApp.getState();
  const [mode, setMode] = useState<"custom" | "modpack">("custom");
  const [name, setName] = useState("");
  const [loader, setLoader] = useState<Loader>("fabric");
  const [versions, setVersions] = useState<VersionList | null>(null);
  const [version, setVersion] = useState("");
  const [versionsError, setVersionsError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  /** Номер поиска модпаков: «Показать ещё» от прошлого запроса не подмешиваем. */
  const packSeq = useRef(0);
  const [busy, setBusy] = useState(false);
  const [query, setQuery] = useState("");
  const [packs, setPacks] = useState<ModHit[] | null>(null);
  const [packTotal, setPackTotal] = useState(0);
  const [packCategory, setPackCategory] = useState<string | null>(null);
  const [loadingMore, setLoadingMore] = useState(false);
  const listRef = useRef<HTMLDivElement>(null);
  /** Что ставится: список под ним мог смениться новым поиском. */
  const [installing, setInstalling] = useState<ModHit | null>(null);

  useEffect(() => {
    if (!open || mode !== "custom") return;
    let alive = true;
    setVersions(null);
    setVersionsError(null);
    api
      .listVersions(false, loader)
      .then((v) => {
        if (!alive) return;
        setVersions(v);
        setVersion((cur) => (v.versions.some((x) => x.id === cur) ? cur : (v.versions[0]?.id ?? "")));
      })
      .catch((e) => alive && setVersionsError(errorMessage(e)));
    return () => {
      alive = false;
    };
  }, [open, mode, loader, attempt]);

  useEffect(() => {
    if (!open || mode !== "modpack") return;
    let alive = true;
    packSeq.current++;
    const t = setTimeout(() => {
      api
        .searchModpacks(query, 0, packCategory)
        .then((r) => {
          if (!alive) return;
          setPacks(r.hits);
          setPackTotal(r.total);
          // Новый поиск — с начала списка, а не с того места, куда долистали прошлый.
          listRef.current?.scrollTo({ top: 0 });
        })
        .catch((e) => {
          if (!alive) return;
          toast("error", errorMessage(e));
          setPacks([]);
          setPackTotal(0);
        });
    }, query ? 350 : 0);
    return () => {
      alive = false;
      clearTimeout(t);
    };
  }, [open, mode, query, packCategory, toast]);

  async function morePacks() {
    if (!packs) return;
    const seq = packSeq.current;
    setLoadingMore(true);
    try {
      const r = await api.searchModpacks(query, packs.length, packCategory);
      if (seq === packSeq.current) setPacks((p) => mergeHits(p ?? [], r.hits));
    } catch (e) {
      toast("error", errorMessage(e));
    } finally {
      setLoadingMore(false);
    }
  }

  const close = () => !installing && set({ newBuildOpen: false });

  async function create() {
    if (!version) return;
    setBusy(true);
    try {
      const inst = await api.createInstance(name, version, loader);
      addInstance(inst);
      setName("");
      set({ newBuildOpen: false });
    } catch (e) {
      toast("error", errorMessage(e));
    } finally {
      setBusy(false);
    }
  }

  async function installPack(hit: ModHit) {
    setInstalling(hit);
    try {
      const inst = await withPackProgress(() => api.installModpack(hit.projectId));
      finishInstall(inst);
      set({ newBuildOpen: false });
    } catch (e) {
      if (isCancelled(e)) toast("info", "Установка отменена");
      else toast("error", errorMessage(e));
    } finally {
      setInstalling(null);
    }
  }

  async function fromFile() {
    const path = await api.pickMrpack();
    if (path) set({ importPath: path, newBuildOpen: false });
  }

  const pasteCode = (
    <Button variant="ghost" onClick={() => set({ codeOpen: true, newBuildOpen: false })} disabled={!!installing}>
      <ClipboardPaste size={15} aria-hidden="true" /> Вставить код
    </Button>
  );

  return (
    <Dialog
      open={open}
      onClose={close}
      title="Новая сборка"
      footer={
        mode === "custom" ? (
          <>
            {pasteCode}
            <div className="flex-1" />
            <Button variant="ghost" onClick={close}>
              Отмена
            </Button>
            <Button variant="primary" onClick={create} disabled={!versions || !version || busy}>
              Создать
            </Button>
          </>
        ) : (
          <>
            <Button variant="ghost" onClick={fromFile} disabled={!!installing}>
              <FileDown size={15} aria-hidden="true" /> Из файла .mrpack
            </Button>
            {pasteCode}
            <div className="flex-1" />
            <Button variant="ghost" onClick={close} disabled={!!installing}>
              Закрыть
            </Button>
          </>
        )
      }
    >
      {!installing && (
        <Segmented
          value={mode}
          options={[
            { id: "custom", title: "Своя сборка" },
            { id: "modpack", title: "Модпаки" },
          ]}
          onChange={setMode}
        />
      )}

      {mode === "custom" ? (
        <>
          <label className="flex flex-col gap-1.5">
            <span className="text-[12px] text-muted">Название</span>
            <input
              value={name}
              maxLength={60}
              onChange={(e) => setName(e.target.value)}
              placeholder={version ? `${version} · ${loaderTitle(loader)}` : "Моя сборка"}
              className="bg-bg border border-line-strong rounded-[10px] px-3 py-2.5 text-[14px] text-ink outline-none focus:border-faint"
            />
          </label>
          <div className="flex flex-col gap-1.5">
            <span className="text-[12px] text-muted">Загрузчик</span>
            <Segmented value={loader} options={LOADERS} onChange={setLoader} />
            <span className="text-[12px] text-faint">
              {supportsOptimization(loader)
                ? "Sodium + Iris включатся сами: больше FPS и шейдеры."
                : loader === "forge"
                  ? "Для больших модпаков. Sodium и Iris для Forge нет."
                  : "Чистая игра без модов."}
            </span>
          </div>
          <div className="flex flex-col gap-1.5">
            <span className="text-[12px] text-muted">Версия игры</span>
            <Dropdown
              label="Версия игры"
              value={version}
              loading={!versions && !versionsError}
              items={(versions?.versions ?? []).map((v) => ({
                id: v.id,
                title: v.id,
                hint: v.id === versions?.latestRelease ? "последняя" : undefined,
              }))}
              onChange={setVersion}
            />
            {versionsError && (
              <span className="flex items-center gap-2 text-[12px] text-err">
                {versionsError}
                <button type="button" onClick={() => setAttempt((n) => n + 1)} className="text-link hover:underline">
                  Повторить
                </button>
              </span>
            )}
          </div>
        </>
      ) : installing ? (
        <div className="py-6 flex flex-col gap-4">
          <span className="text-ink">
            Ставлю «{installing.title}». Большие сборки качаются пару минут.
          </span>
          <PackProgressView />
        </div>
      ) : (
        <>
          <label className="flex items-center gap-2.5 bg-bg border border-line-strong rounded-[10px] px-3 focus-within:border-faint">
            <Search size={16} className="text-faint" aria-hidden="true" />
            <input
              aria-label="Поиск модпаков"
              placeholder="Например, Fabulously Optimized, Cobblemon"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              className="flex-1 bg-transparent py-2.5 text-[14px] text-ink outline-none"
            />
          </label>
          <Chips value={packCategory} options={CATEGORIES.modpack} onChange={setPackCategory} />
          <div ref={listRef} className="flex flex-col max-h-[340px] overflow-y-auto -mx-1 px-1">
            {packs === null && <span className="text-[13px] text-muted py-2">Загружаю…</span>}
            {packs?.length === 0 && <span className="text-[13px] text-muted py-2">Ничего не нашлось</span>}
            {packs?.map((p) => (
              <div key={p.projectId} className="flex items-center gap-3 py-2.5 border-t border-line-soft first:border-t-0">
                <ModIcon url={p.iconUrl} title={p.title} size={40} />
                <span className="flex-1 min-w-0 flex flex-col gap-0.5">
                  <span className="text-[13px] font-semibold text-ink truncate">{p.title}</span>
                  <span className="text-[12px] text-soft line-clamp-2">{p.description}</span>
                  <span className="text-[12px] text-faint">{downloadsText(p.downloads)}</span>
                </span>
                <Button onClick={() => installPack(p)} className="shrink-0">
                  Установить
                </Button>
              </div>
            ))}
            {packs && packs.length < packTotal && (
              <Button variant="ghost" onClick={morePacks} disabled={loadingMore} className="self-center my-1">
                {loadingMore ? <Loader2 size={15} className="animate-spin" /> : null}
                Показать ещё
              </Button>
            )}
          </div>
        </>
      )}
    </Dialog>
  );
}

/** «Установить сборку из файла?» — после двойного щелчка по .mrpack или «Из файла». */
export function ImportPackDialog() {
  const { set, toast } = useApp.getState();
  const [info, setInfo] = useState<PackInfo | null>(null);
  const [installing, setInstalling] = useState(false);
  /** Файл, который ставится: пока он не готов, следующий ждёт своей очереди. */
  const [current, setCurrent] = useState<string | null>(null);
  const opened = useApp((s) => s.importPath);
  const path = current ?? opened;

  useEffect(() => {
    setInfo(null);
    if (!path) return;
    let alive = true;
    api
      .inspectMrpack(path)
      .then((i) => alive && setInfo(i))
      .catch((e) => {
        if (!alive) return;
        toast("error", errorMessage(e));
        set({ importPath: null });
      });
    return () => {
      alive = false;
    };
  }, [path, set, toast]);

  if (!path) return null;
  const close = () => !installing && set({ importPath: null });

  async function install() {
    if (!path) return;
    setInstalling(true);
    setCurrent(path);
    try {
      const inst = await withPackProgress(() => api.installMrpack(path));
      finishInstall(inst, info?.hasServers);
      // Тем временем открыли другой файл: предложим и его.
      if (useApp.getState().importPath === path) set({ importPath: null });
    } catch (e) {
      if (isCancelled(e)) toast("info", "Установка отменена");
      else toast("error", errorMessage(e));
    } finally {
      setCurrent(null);
      setInstalling(false);
    }
  }

  return (
    <Dialog
      open
      onClose={close}
      title="Установить сборку"
      footer={
        <>
          <Button variant="ghost" onClick={close} disabled={installing}>
            Отмена
          </Button>
          <Button variant="primary" onClick={install} disabled={!info || installing}>
            {installing ? <Loader2 size={15} className="animate-spin" /> : null}
            Установить
          </Button>
        </>
      }
    >
      {!info ? (
        <span className="text-muted">Читаю файл…</span>
      ) : (
        <>
          <div className="flex flex-col gap-1">
            <span className="text-[18px] font-semibold text-ink">{info.name}</span>
            <span className="text-[13px]">
              Minecraft {info.gameVersion} · {loaderTitle(info.loader)}
              {info.loaderVersion ? ` ${info.loaderVersion}` : ""} · {info.files} {plural(info.files, "файл", "файла", "файлов")}
            </span>
          </div>
          {info.hasServers && (
            <div className="flex items-center gap-2.5 bg-accent-soft border border-[#3a2a1a] rounded-[10px] px-3.5 py-2.5 text-[13px] text-accent-text">
              <Server size={16} className="shrink-0" aria-hidden="true" />
              Сервер из сборки сразу появится в списке серверов игры.
            </div>
          )}
          <span className="text-[12px] text-faint">Сборка появится отдельной строкой слева, со своими модами и мирами.</span>
          {installing && <PackProgressView />}
        </>
      )}
    </Dialog>
  );
}
