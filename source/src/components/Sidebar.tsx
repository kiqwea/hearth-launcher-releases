// Левая панель: сборки, серверный Hearth, настройки.

import { useRef, useState } from "react";
import type { KeyboardEvent, PointerEvent } from "react";
import { Flame, Plus, Server, SlidersHorizontal } from "lucide-react";

import { loaderTitle } from "../lib/api";
import type { Instance } from "../lib/api";
import { useApp } from "../lib/store";
import { ProgressBar } from "./ui";

function badge(inst: Instance) {
  return inst.loader === "vanilla" ? "В" : loaderTitle(inst.loader).slice(0, 1);
}

function subtitle(inst: Instance) {
  if (inst.modpack) return `Модпак · ${inst.gameVersion} · ${loaderTitle(inst.loader)}`;
  if (inst.optimization) return `${loaderTitle(inst.loader)} · Sodium + Iris`;
  return loaderTitle(inst.loader);
}

/** Перетаскивание началось, только если мышь сдвинулась больше чем на столько пикселей. */
const DRAG_THRESHOLD = 4;

/**
 * Перетаскивание сборок мышью. HTML5 drag-and-drop в Tauri на Windows занят
 * перетаскиванием файлов, поэтому своё: на pointer-событиях.
 */
function useReorder(ids: string[], onDrop: (ids: string[]) => void) {
  const [drag, setDrag] = useState<{ id: string; order: string[] } | null>(null);
  const start = useRef<{ id: string; y: number } | null>(null);
  const items = useRef(new Map<string, HTMLElement>());
  /** После перетаскивания браузер всё равно пришлёт click: его пропускаем. */
  const dragged = useRef(false);

  function onPointerDown(id: string, e: PointerEvent<HTMLElement>) {
    if (e.button !== 0) return;
    start.current = { id, y: e.clientY };
    dragged.current = false;
    e.currentTarget.setPointerCapture(e.pointerId);
  }

  function onPointerMove(e: PointerEvent<HTMLElement>) {
    const s = start.current;
    if (!s) return;
    if (!drag && Math.abs(e.clientY - s.y) < DRAG_THRESHOLD) return;
    const order = drag?.order ?? ids;
    // Место среди остальных сборок: сколько их середин выше курсора.
    const others = order.filter((id) => id !== s.id);
    const index = others.filter((id) => {
      const r = items.current.get(id)?.getBoundingClientRect();
      return r ? r.top + r.height / 2 < e.clientY : false;
    }).length;
    const next = [...others.slice(0, index), s.id, ...others.slice(index)];
    dragged.current = true;
    if (!drag || next.join() !== drag.order.join()) setDrag({ id: s.id, order: next });
  }

  function onPointerUp() {
    if (drag && drag.order.join() !== ids.join()) onDrop(drag.order);
    start.current = null;
    setDrag(null);
  }

  return {
    order: drag?.order ?? ids,
    draggingId: drag?.id ?? null,
    wasDrag: () => dragged.current,
    ref: (id: string) => (el: HTMLElement | null) => {
      if (el) items.current.set(id, el);
      else items.current.delete(id);
    },
    handlers: (id: string) => ({
      onPointerDown: (e: PointerEvent<HTMLElement>) => onPointerDown(id, e),
      onPointerMove,
      onPointerUp,
      onPointerCancel: onPointerUp,
    }),
  };
}

function mb(bytes: number) {
  return (bytes / 1_048_576).toFixed(1).replace(".", ",");
}

export function Sidebar() {
  const instances = useApp((s) => s.instances);
  const selectedId = useApp((s) => s.settings.selected);
  const running = useApp((s) => s.running);
  const hearthInstalled = useApp((s) => s.hearthInstalled);
  const platform = useApp((s) => s.platform);
  const hearthProgress = useApp((s) => s.hearthProgress);
  const screen = useApp((s) => s.screen);
  const { select, set, reorder, openHearth } = useApp.getState();

  const ids = instances.map((i) => i.id);
  const drag = useReorder(ids, reorder);
  const byId = new Map(instances.map((i) => [i.id, i]));

  /** Alt + стрелка: то же перетаскивание с клавиатуры. */
  function onKeyDown(id: string, e: KeyboardEvent) {
    if (!e.altKey || (e.key !== "ArrowUp" && e.key !== "ArrowDown")) return;
    e.preventDefault();
    const from = ids.indexOf(id);
    const to = from + (e.key === "ArrowUp" ? -1 : 1);
    if (to < 0 || to >= ids.length) return;
    const next = [...ids];
    [next[from], next[to]] = [next[to], next[from]];
    reorder(next);
  }

  const hearthPct = hearthProgress && hearthProgress.total > 0 ? (hearthProgress.done / hearthProgress.total) * 100 : null;

  return (
    <aside className="w-[232px] shrink-0 flex flex-col gap-4 bg-side border-r border-line px-3 pt-5 pb-3">
      <div className="flex items-center gap-2.5 px-2">
        <Flame size={22} className="text-accent" aria-hidden="true" />
        <span className="text-[19px] font-bold">Hearth</span>
      </div>

      <nav className="flex flex-col gap-0.5 min-h-0" aria-label="Сборки">
        <span className="text-[11px] font-semibold tracking-[0.08em] text-faint px-2 pb-1.5">СБОРКИ</span>
        <div className="flex flex-col gap-0.5 overflow-y-auto max-h-[calc(100vh-300px)]">
          {drag.order.map((id) => {
            const inst = byId.get(id);
            if (!inst) return null;
            const active = inst.id === selectedId && screen !== "friends";
            const moving = drag.draggingId === inst.id;
            return (
              <button
                key={inst.id}
                ref={drag.ref(inst.id)}
                type="button"
                {...drag.handlers(inst.id)}
                onClick={(e) => {
                  // detail 0 — нажали с клавиатуры: к перетаскиванию это не относится.
                  if (e.detail !== 0 && drag.wasDrag()) return;
                  select(inst.id);
                  if (screen === "friends") set({ screen: "home" });
                }}
                onKeyDown={(e) => onKeyDown(inst.id, e)}
                aria-current={active}
                title="Перетащите, чтобы поменять порядок"
                className={`flex items-center gap-2.5 rounded-[10px] px-2 py-[7px] text-left touch-none select-none ${
                  moving
                    ? "bg-hover shadow-[0_6px_18px_rgb(0_0_0/0.35)] cursor-grabbing relative z-10"
                    : `transition-colors ${active ? "bg-hover" : "hover:bg-line-soft"}`
                }`}
              >
                <span
                  className={`size-[30px] shrink-0 rounded-[8px] flex items-center justify-center text-[12px] font-bold ${
                    active ? "bg-accent-soft text-accent" : "bg-chip text-muted"
                  }`}
                >
                  {badge(inst)}
                </span>
                <span className="flex flex-col min-w-0">
                  <span className="text-[13px] font-semibold truncate">{inst.name}</span>
                  <span className="text-[12px] text-muted truncate">
                    {running === inst.id ? <span className="text-accent-text">Игра запущена</span> : subtitle(inst)}
                  </span>
                </span>
              </button>
            );
          })}
        </div>
        <button
          type="button"
          onClick={() => set({ newBuildOpen: true })}
          className="flex items-center gap-2 rounded-[10px] px-2.5 py-2 text-[13px] text-muted hover:text-ink hover:bg-line-soft"
        >
          <Plus size={15} aria-hidden="true" /> Новая сборка
        </button>
      </nav>

      <div className="flex-1" />

      {platform === "macos" ? null : hearthProgress ? (
        <div className="flex flex-col gap-2 border border-line rounded-[10px] p-2.5" aria-live="polite">
          <span className="flex items-center gap-2.5">
            <Server size={16} className="text-accent shrink-0" aria-hidden="true" />
            <span className="flex flex-col">
              <span className="text-[13px] font-semibold">Ставлю Hearth</span>
              <span className="text-[12px] text-muted">
                {hearthPct === null
                  ? "Готовлю…"
                  : hearthPct >= 100
                    ? "Устанавливаю…"
                    : `${mb(hearthProgress.done)} / ${mb(hearthProgress.total)} МБ`}
              </span>
            </span>
          </span>
          <ProgressBar value={hearthPct !== null && hearthPct < 100 ? hearthPct : null} />
        </div>
      ) : (
        <button
          type="button"
          onClick={openHearth}
          className="flex items-center gap-2.5 text-left border border-line rounded-[10px] p-2.5 hover:bg-line-soft transition-colors"
        >
          <Server size={16} className="text-accent shrink-0" aria-hidden="true" />
          <span className="flex flex-col">
            <span className="text-[13px] font-semibold">Сервер для друзей</span>
            <span className="text-[12px] text-link">{hearthInstalled ? "Открыть Hearth" : "Установить Hearth"}</span>
          </span>
        </button>
      )}
      <button
        type="button"
        onClick={() => set({ settingsOpen: true })}
        className="flex items-center gap-2.5 rounded-[10px] px-2 py-1.5 text-[13px] text-muted hover:text-ink hover:bg-line-soft"
      >
        <SlidersHorizontal size={16} aria-hidden="true" /> Настройки
      </button>
    </aside>
  );
}
