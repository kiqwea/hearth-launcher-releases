// Контент сборки: моды, шейдеры, ресурспаки — установленные и поиск на Modrinth.

import { useCallback, useEffect, useRef, useState } from "react";
import { ArrowLeft, Folder, Loader2, RefreshCw, Search, Trash2 } from "lucide-react";

import { openUrl } from "@tauri-apps/plugin-opener";

import { api, CATEGORIES, downloadsText, errorMessage, loaderTitle, mergeHits, modrinthUrl, plural, shortList } from "../lib/api";
import type { ContentKind, InstalledMod, Instance, ModHit, ModUpdate } from "../lib/api";
import { useApp } from "../lib/store";
import { Button, Chips, ModIcon, Segmented, Toggle } from "../components/ui";

const TABS: { id: ContentKind; title: string }[] = [
  { id: "mod", title: "Моды" },
  { id: "shader", title: "Шейдеры" },
  { id: "resourcePack", title: "Ресурспаки" },
];

const FOLDER: Record<ContentKind, "mods" | "shaderpacks" | "resourcepacks"> = {
  mod: "mods",
  shader: "shaderpacks",
  resourcePack: "resourcepacks",
};

const PLACEHOLDER: Record<ContentKind, string> = {
  mod: "Например, JourneyMap, Lithium, Mod Menu",
  shader: "Например, Complementary, BSL, Solas",
  resourcePack: "Например, Faithful, Fresh Animations",
};

export function Mods() {
  const inst = useApp((s) => s.selected());
  const { set, toast, patchInstance, changeLoader } = useApp.getState();

  const [kind, setKind] = useState<ContentKind>("mod");
  const [installed, setInstalled] = useState<InstalledMod[] | null>(null);
  const [query, setQuery] = useState("");
  const [hits, setHits] = useState<ModHit[] | null>(null);
  const [total, setTotal] = useState(0);
  const [category, setCategory] = useState<string | null>(null);
  const [searching, setSearching] = useState(false);
  const [loadingMore, setLoadingMore] = useState(false);
  const [installing, setInstalling] = useState<Set<string>>(new Set());
  const [updates, setUpdates] = useState<ModUpdate[]>([]);
  const [updating, setUpdating] = useState(false);
  /** Сколько модов вернёт «Отменить обновление» (0 — отменять нечего). */
  const [undo, setUndo] = useState(0);
  const searchSeq = useRef(0);
  /** Щелчки по одному моду выполняем по порядку: иначе «включить» обгонит «выключить». */
  const toggles = useRef(new Map<string, Promise<void>>());

  const id = inst?.id ?? "";
  const modded = !!inst && inst.loader !== "vanilla";
  // Шейдеры и ресурспаки работают и без загрузчика модов (шейдерам нужен Iris).
  const available = kind !== "mod" || modded;

  /** Что сейчас на экране: ответы для другой сборки или вкладки пропускаем. */
  const shown = useRef("");
  shown.current = `${id}:${kind}`;

  const refreshInstalled = useCallback(() => {
    if (!id) return;
    const key = `${id}:${kind}`;
    api
      .listContent(id, kind)
      .then((list) => shown.current === key && setInstalled(list))
      .catch((e) => {
        toast("error", errorMessage(e));
        if (shown.current === key) setInstalled((list) => list ?? []);
      });
  }, [id, kind, toast]);

  useEffect(() => {
    setInstalled(null);
    setHits(null);
    refreshInstalled();
  }, [refreshInstalled, inst?.loader, inst?.gameVersion]);

  // Обновления модов проверяем тихо: без сети просто не покажем кнопку.
  const refreshUpdates = useCallback(() => {
    const key = `${id}:mod`;
    const fresh = () => shown.current === key;
    api.modUpdates(id).then((u) => fresh() && setUpdates(u), () => {});
    api.modUpdateUndo(id).then((u) => fresh() && setUndo(u?.mods ?? 0), () => {});
  }, [id]);
  useEffect(() => {
    setUpdates([]);
    setUndo(0);
    if (kind === "mod" && modded) refreshUpdates();
  }, [kind, modded, inst?.gameVersion, inst?.loader, refreshUpdates]);

  // Поиск с паузой после ввода, чтобы не дёргать Modrinth на каждую букву.
  useEffect(() => {
    const seq = ++searchSeq.current;
    if (!available) return setSearching(false);
    setSearching(true);
    let timer = setTimeout(() => run(0), query ? 350 : 0);
    function run(retry: number) {
      api
        .searchContent(id, kind, query, 0, category)
        .then((r) => {
          if (seq !== searchSeq.current) return;
          setHits(r.hits);
          setTotal(r.total);
        })
        .catch((e) => {
          if (seq !== searchSeq.current) return;
          // Загрузчик только что сменили, и на диск он ещё не записан: спросим ещё раз.
          if (retry < 2 && errorMessage(e).startsWith("Моды работают с")) {
            timer = setTimeout(() => run(retry + 1), 500);
            return;
          }
          toast("error", errorMessage(e));
          // Прошлые находки к новому запросу не относятся.
          setHits([]);
          setTotal(0);
        })
        .finally(() => seq === searchSeq.current && setSearching(false));
    }
    return () => clearTimeout(timer);
  }, [id, kind, query, category, available, inst?.gameVersion, inst?.loader, toast]);

  async function loadMore() {
    if (!hits) return;
    const seq = searchSeq.current;
    setLoadingMore(true);
    try {
      const r = await api.searchContent(id, kind, query, hits.length, category);
      if (seq === searchSeq.current) setHits((h) => mergeHits(h ?? [], r.hits));
    } catch (e) {
      toast("error", errorMessage(e));
    } finally {
      setLoadingMore(false);
    }
  }

  if (!inst) return null;

  /** Ставится ли проект в эту сборку: в другой он ставится отдельно. */
  const jobOf = (project: string) => `${id}:${project}`;

  async function install(hit: ModHit) {
    // Пока ставится, могут открыть другую сборку: её списки не трогаем.
    const key = shown.current;
    const job = jobOf(hit.projectId);
    setInstalling((s) => new Set(s).add(job));
    try {
      const { installed: added, missing } = await api.installContent(id, kind, hit.projectId);
      if (added.length > 1) toast("info", `Поставлено: ${shortList(added)}`);
      else toast("info", added.length ? `Поставлен ${hit.title}` : `${hit.title} уже стоит`);
      if (missing.length) {
        toast("error", `Для «${hit.title}» нужны моды, которых нет под эту версию: ${shortList(missing)}. Игра с ним может не запуститься`);
      }
      if (shown.current === key) {
        setHits((h) => h?.map((x) => (x.projectId === hit.projectId ? { ...x, installed: true } : x)) ?? null);
      }
    } catch (e) {
      toast("error", errorMessage(e));
    } finally {
      // И после ошибки: часть зависимостей могла уже встать.
      if (shown.current === key) refreshInstalled();
      setInstalling((s) => {
        const n = new Set(s);
        n.delete(job);
        return n;
      });
    }
  }

  // Выключили или удалили Sodium/Iris — лаунчер снял «Оптимизацию», чтобы запуск не вернул мод.
  function optimizationOff(changed: Instance | null) {
    if (!changed) return;
    useApp.setState((s) => ({ instances: s.instances.map((i) => (i.id === changed.id ? changed : i)) }));
    toast("info", "Выключил «Оптимизацию и шейдеры», чтобы запуск не вернул мод");
    refreshInstalled();
  }

  function toggle(item: InstalledMod, enabled: boolean) {
    const key = shown.current;
    const job = jobOf(item.file);
    setInstalled((list) => list?.map((m) => (m.file === item.file ? { ...m, enabled } : m)) ?? null);
    const next = (toggles.current.get(job) ?? Promise.resolve()).then(async () => {
      try {
        optimizationOff(await api.setContentEnabled(id, kind, item.file, enabled));
      } catch (e) {
        toast("error", errorMessage(e));
        if (shown.current === key) refreshInstalled();
      }
    });
    toggles.current.set(job, next);
  }

  async function remove(item: InstalledMod) {
    const key = shown.current;
    try {
      const changed = await api.removeContent(id, kind, item.file);
      if (shown.current === key) {
        setInstalled((list) => list?.filter((m) => m.file !== item.file) ?? null);
        setHits((h) => h?.map((x) => (x.projectId === item.projectId ? { ...x, installed: false } : x)) ?? null);
        setUpdates((list) => list.filter((u) => u.file !== item.file));
      }
      toast("info", `${item.title} удалён`);
      optimizationOff(changed);
    } catch (e) {
      toast("error", errorMessage(e));
    }
  }

  async function updateAll() {
    const key = shown.current;
    setUpdating(true);
    try {
      const { updated, skipped } = await api.updateMods(id);
      if (updated.length) toast("info", `Обновлено: ${shortList(updated)}`);
      else if (!skipped.length) toast("info", "Обновлять нечего");
      if (skipped.length) toast("info", `Не обновлены, иначе игра не запустится: ${shortList(skipped)}`);
    } catch (e) {
      toast("error", `Моды остались прежними. ${errorMessage(e)}`);
    } finally {
      setUpdating(false);
      if (shown.current === key) {
        refreshUpdates();
        refreshInstalled();
      }
    }
  }

  async function undoUpdate() {
    const key = shown.current;
    setUpdating(true);
    try {
      toast("info", `Вернул прежние версии: ${shortList(await api.undoModUpdate(id))}`);
    } catch (e) {
      toast("error", errorMessage(e));
    } finally {
      setUpdating(false);
      if (shown.current === key) {
        refreshUpdates();
        refreshInstalled();
      }
    }
  }

  function openPage(project: string) {
    openUrl(modrinthUrl(kind, project)).catch((e) => toast("error", errorMessage(e)));
  }

  const count = installed?.length ?? 0;

  return (
    <div className="flex-1 min-h-0 overflow-y-auto">
      <div className="max-w-[860px] mx-auto flex flex-col gap-3.5 pb-6">
        <div className="flex items-center gap-3">
          <button
            type="button"
            aria-label="Назад"
            onClick={() => set({ screen: "home" })}
            className="size-9 shrink-0 flex items-center justify-center border border-line rounded-[10px] text-soft hover:bg-line-soft"
          >
            <ArrowLeft size={16} />
          </button>
          <h1 className="m-0 min-w-0 truncate text-[24px] font-bold" title={inst.name}>{inst.name}</h1>
          <span className="bg-chip rounded-[7px] px-2.5 py-1 text-[12px] text-soft whitespace-nowrap">
            {inst.gameVersion} · {loaderTitle(inst.loader)}
          </span>
          <div className="flex-1" />
          <button
            type="button"
            onClick={() => api.openFolder(id, FOLDER[kind]).catch((e) => toast("error", errorMessage(e)))}
            className="shrink-0 flex items-center gap-2 border border-line rounded-[10px] px-3 py-2 text-[13px] text-soft hover:bg-line-soft whitespace-nowrap"
          >
            <Folder size={15} aria-hidden="true" /> Открыть папку
          </button>
        </div>

        <div className="self-start">
          <Segmented value={kind} options={TABS} onChange={(k) => { setKind(k); setQuery(""); setCategory(null); }} />
        </div>

        {kind === "shader" && !inst.optimization && !inst.modpack && (
          <div className="flex items-center gap-3 bg-accent-soft border border-[#3a2a1a] rounded-[12px] px-4 py-3 text-[13px] text-accent-text">
            {inst.loader === "forge" ? (
              <span className="flex-1">Шейдеры работают через Iris, а он есть только для Fabric и NeoForge.</span>
            ) : (
              <>
                <span className="flex-1">Шейдеры работают через Iris. Включите «Оптимизация и шейдеры» для этой сборки.</span>
                <Button
                  variant="primary"
                  onClick={() => (modded ? patchInstance({ optimization: true }) : changeLoader(id, "fabric", true))}
                >
                  Включить
                </Button>
              </>
            )}
          </div>
        )}

        {!available ? (
          <div className="bg-card border border-line rounded-[14px] p-5 flex flex-col gap-3 items-start">
            <span className="text-[15px] font-semibold">В ванильной сборке моды не работают</span>
            <span className="text-[13px] text-muted">
              Моды ставятся на загрузчик. Fabric подходит для большинства модов и для Sodium + Iris.
            </span>
            <Button variant="primary" onClick={() => changeLoader(id, "fabric", true)}>
              Переключить на Fabric
            </Button>
          </div>
        ) : (
          <>
            <section className="bg-card border border-line rounded-[14px] px-4 py-3.5 flex flex-col gap-1">
              <div className="flex items-center justify-between pb-1.5">
                <span className="text-[15px] font-semibold">Установлено{installed ? ` · ${count}` : ""}</span>
                <div className="flex-1" />
                {undo > 0 && (
                  <button
                    type="button"
                    onClick={undoUpdate}
                    disabled={updating}
                    title={`Вернуть прежние версии: ${undo} ${plural(undo, "мод", "мода", "модов")}`}
                    className="mr-3 text-[12px] text-muted hover:text-ink disabled:opacity-60"
                  >
                    Отменить обновление
                  </button>
                )}
                {updates.length > 0 && (
                  <Button onClick={updateAll} disabled={updating} className="!py-1.5 !text-[13px]">
                    {updating ? <Loader2 size={14} className="animate-spin" /> : <RefreshCw size={14} aria-hidden="true" />}
                    Обновить все · {updates.length}
                  </Button>
                )}
              </div>
              {installed === null && <span className="text-[13px] text-muted py-2">Загружаю список…</span>}
              {installed?.length === 0 && (
                <span className="text-[13px] text-muted py-2">Пока пусто. Найдите что-нибудь ниже или положите файл в папку.</span>
              )}
              {installed?.map((m) => {
                const upd = updates.find((u) => u.file === m.file);
                const info = (
                  <>
                    <ModIcon url={m.iconUrl} title={m.title} size={32} />
                    <span className="flex-1 min-w-0 flex flex-col">
                      <span className={`text-[13px] font-semibold truncate ${m.enabled ? "" : "text-muted"} ${m.projectId ? "group-hover/info:underline" : ""}`}>
                        {m.title}
                      </span>
                      <span className="text-[12px] text-muted truncate">
                        {m.version ?? m.file}
                        {upd && <span className="text-accent-text"> → {upd.to}</span>}
                      </span>
                    </span>
                  </>
                );
                return (
                  <div key={m.file} className="group flex items-center gap-3 py-1.5">
                    {/* С Modrinth — по щелчку его страница; положенный в папку руками файл открыть негде. */}
                    {m.projectId ? (
                      <button
                        type="button"
                        title={m.description || "Открыть на Modrinth"}
                        onClick={() => openPage(m.projectId!)}
                        className="group/info flex-1 min-w-0 flex items-center gap-3 text-left"
                      >
                        {info}
                      </button>
                    ) : (
                      <span title={m.description || undefined} className="flex-1 min-w-0 flex items-center gap-3">
                        {info}
                      </span>
                    )}
                    <button
                      type="button"
                      aria-label={`Удалить ${m.title}`}
                      onClick={() => remove(m)}
                      className="size-8 flex items-center justify-center rounded-lg text-faint opacity-0 group-hover:opacity-100 focus:opacity-100 hover:text-err hover:bg-err-bg"
                    >
                      <Trash2 size={15} />
                    </button>
                    <Toggle on={m.enabled} onChange={(v) => toggle(m, v)} label={`Включить ${m.title}`} />
                  </div>
                );
              })}
            </section>

            <section className="bg-card border border-line rounded-[14px] px-4 py-3.5 flex flex-col gap-2.5">
              <span className="text-[15px] font-semibold">Найти на Modrinth</span>
              <label className="flex items-center gap-2.5 bg-bg border border-line-strong rounded-[10px] px-3 focus-within:border-faint">
                <Search size={16} className="text-faint" aria-hidden="true" />
                <input
                  aria-label="Поиск"
                  placeholder={PLACEHOLDER[kind]}
                  value={query}
                  onChange={(e) => setQuery(e.target.value)}
                  className="flex-1 bg-transparent py-2.5 text-[14px] outline-none"
                />
                {searching && <Loader2 size={15} className="text-faint animate-spin" aria-hidden="true" />}
              </label>
              <Chips value={category} options={CATEGORIES[kind]} onChange={setCategory} />
              <span className="text-[12px] text-muted">
                {query ? "Результаты" : "Популярное"}
                {kind === "shader" ? " для Iris" : ` для ${inst.gameVersion}`}
                {kind === "mod" ? ` · ${loaderTitle(inst.loader)}` : ""}
              </span>
              {hits?.length === 0 && <span className="text-[13px] text-muted py-2">Ничего не нашлось</span>}
              {hits?.map((h) => (
                <div key={h.projectId} className="flex items-center gap-3 py-2 border-t border-line-soft">
                  <button
                    type="button"
                    title="Открыть на Modrinth"
                    onClick={() => openPage(h.slug ?? h.projectId)}
                    className="group/info flex-1 min-w-0 flex items-center gap-3 text-left"
                  >
                    <ModIcon url={h.iconUrl} title={h.title} />
                    <span className="flex-1 min-w-0 flex flex-col gap-0.5">
                      <span className="text-[13px]">
                        <span className="font-semibold group-hover/info:underline">{h.title}</span>
                        <span className="text-faint"> от {h.author}</span>
                      </span>
                      <span className="text-[12px] text-soft line-clamp-2">{h.description}</span>
                      <span className="text-[12px] text-faint">{downloadsText(h.downloads)}</span>
                    </span>
                  </button>
                  {h.installed ? (
                    <span className="shrink-0 px-4 py-2 text-[13px] text-muted">Установлен</span>
                  ) : (
                    <Button onClick={() => install(h)} disabled={installing.has(jobOf(h.projectId))} className="shrink-0">
                      {installing.has(jobOf(h.projectId)) ? <Loader2 size={15} className="animate-spin" /> : "Поставить"}
                    </Button>
                  )}
                </div>
              ))}
              {hits && hits.length < total && (
                <Button variant="ghost" onClick={loadMore} disabled={loadingMore || searching} className="self-center">
                  {loadingMore ? <Loader2 size={15} className="animate-spin" /> : null}
                  Показать ещё
                </Button>
              )}
              {count > 0 && kind !== "mod" && (
                <span className="text-[12px] text-faint pt-1">
                  {kind === "shader"
                    ? "Выбрать шейдер: в игре «Настройки → Видео → Шейдеры»."
                    : `Включить ${plural(count, "ресурспак", "ресурспаки", "ресурспаки")}: в игре «Настройки → Пакеты ресурсов».`}
                </span>
              )}
            </section>
          </>
        )}
      </div>
    </div>
  );
}
