// Базовые элементы интерфейса в стиле Hearth.

import { useEffect, useRef, useState } from "react";
import type { ReactNode } from "react";
import { Check, ChevronDown, X } from "lucide-react";

export function Toggle({ on, onChange, label }: { on: boolean; onChange: (v: boolean) => void; label: string }) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={on}
      aria-label={label}
      onClick={() => onChange(!on)}
      className={`w-[42px] h-6 shrink-0 rounded-full p-[3px] flex transition-colors ${
        on ? "bg-accent justify-end" : "bg-line-strong justify-start"
      }`}
    >
      <span className={`size-[18px] rounded-full transition-colors ${on ? "bg-accent-ink" : "bg-muted"}`} />
    </button>
  );
}

/** Галочка в стиле приложения вместо белого системного квадрата. */
export function Checkbox({ checked, onChange, label }: { checked: boolean; onChange: (v: boolean) => void; label: string }) {
  return (
    <button
      type="button"
      role="checkbox"
      aria-checked={checked}
      onClick={() => onChange(!checked)}
      className="group flex items-center gap-2 text-[12px] text-muted hover:text-soft"
    >
      <span
        className={`size-4 shrink-0 rounded-[5px] border flex items-center justify-center transition-colors ${
          checked ? "bg-accent border-accent" : "bg-bg border-line-strong group-hover:border-faint"
        }`}
      >
        {checked && <Check size={12} strokeWidth={3} className="text-accent-ink" aria-hidden="true" />}
      </span>
      {label}
    </button>
  );
}

export function Segmented<T extends string>({
  value,
  options,
  onChange,
  small,
}: {
  value: T;
  options: { id: T; title: string }[];
  onChange: (v: T) => void;
  small?: boolean;
}) {
  return (
    <div className="flex bg-bg rounded-[10px] p-[3px]" role="tablist">
      {options.map((o) => (
        <button
          key={o.id}
          type="button"
          role="tab"
          aria-selected={o.id === value}
          onClick={() => onChange(o.id)}
          className={`flex-1 whitespace-nowrap rounded-[8px] font-semibold transition-colors ${small ? "px-3 py-1.5 text-[12px]" : "px-3.5 py-[7px] text-[13px]"} ${
            o.id === value ? "bg-hover text-ink" : "text-faint hover:text-soft"
          }`}
        >
          {o.title}
        </button>
      ))}
    </div>
  );
}

/** Ряд фильтров-«таблеток» (категории поиска). `null` — «Все». */
export function Chips({
  value,
  options,
  onChange,
}: {
  value: string | null;
  options: { id: string | null; title: string }[];
  onChange: (v: string | null) => void;
}) {
  return (
    <div className="flex flex-wrap gap-1.5" role="group" aria-label="Категория">
      {options.map((o) => (
        <button
          key={o.id ?? "all"}
          type="button"
          aria-pressed={o.id === value}
          onClick={() => onChange(o.id)}
          className={`rounded-full border px-3 py-1 text-[12px] font-semibold transition-colors ${
            o.id === value
              ? "bg-accent-soft border-[#3a2a1a] text-accent-text"
              : "border-line text-muted hover:text-soft hover:bg-line-soft"
          }`}
        >
          {o.title}
        </button>
      ))}
    </div>
  );
}

export type DropdownItem = { id: string; title: string; hint?: string };

/** Выпадающий список в стиле приложения (нативный select в тёмной теме выглядит чужим). */
export function Dropdown({
  value,
  items,
  onChange,
  label,
  footer,
  loading,
  up,
}: {
  value: string;
  items: DropdownItem[];
  onChange: (id: string) => void;
  label: string;
  footer?: ReactNode;
  loading?: boolean;
  /** Раскрываться вверх (для списков у нижнего края окна). */
  up?: boolean;
}) {
  const [open, setOpen] = useState(false);
  const ref = useRef<HTMLDivElement>(null);
  const listRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!open) return;
    const close = (e: MouseEvent) => {
      if (!ref.current?.contains(e.target as Node)) setOpen(false);
    };
    // Раньше окна (фаза capture): Esc закрывает список, а не всё окно с ним.
    const esc = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      e.stopPropagation();
      setOpen(false);
    };
    document.addEventListener("mousedown", close);
    document.addEventListener("keydown", esc, true);
    listRef.current?.querySelector("[aria-selected=true]")?.scrollIntoView({ block: "center" });
    // В окне с прокруткой список у нижнего края был бы не виден.
    listRef.current?.parentElement?.scrollIntoView({ block: "nearest" });
    return () => {
      document.removeEventListener("mousedown", close);
      document.removeEventListener("keydown", esc, true);
    };
  }, [open]);

  const current = items.find((i) => i.id === value);
  return (
    <div ref={ref} className="relative min-w-0">
      <button
        type="button"
        aria-label={label}
        aria-expanded={open}
        onClick={() => setOpen(!open)}
        className="w-full flex items-center justify-between gap-2 bg-bg border border-line-strong rounded-[10px] px-3 py-2.5 text-[14px] hover:border-faint transition-colors"
      >
        <span className="truncate">{current?.title ?? value}</span>
        <ChevronDown size={16} className={`text-faint shrink-0 transition-transform ${open ? "rotate-180" : ""}`} />
      </button>
      {open && (
        <div className={`absolute z-30 left-0 right-0 ${up ? "bottom-full mb-1.5" : "mt-1.5"} bg-raised border border-line-strong rounded-[12px] shadow-[0_12px_32px_rgb(0_0_0/0.45)] overflow-hidden`}>
          <div ref={listRef} role="listbox" className="max-h-[260px] overflow-y-auto p-1">
            {loading && <div className="px-3 py-2 text-[13px] text-muted">Загружаю список…</div>}
            {items.map((i) => (
              <button
                key={i.id}
                type="button"
                role="option"
                aria-selected={i.id === value}
                onClick={() => {
                  onChange(i.id);
                  setOpen(false);
                }}
                className={`w-full flex items-center gap-2 text-left rounded-[8px] px-3 py-2 text-[14px] ${
                  i.id === value ? "bg-hover" : "hover:bg-hover"
                }`}
              >
                <span className="flex-1 truncate">{i.title}</span>
                {i.hint && <span className="text-[12px] text-faint">{i.hint}</span>}
                {i.id === value && <Check size={15} className="text-accent" />}
              </button>
            ))}
          </div>
          {footer && <div className="border-t border-line px-3 py-2">{footer}</div>}
        </div>
      )}
    </div>
  );
}

/** Открытые окна, верхнее — последнее. */
const dialogs: object[] = [];
let opened = 0;

export function Dialog({
  open,
  onClose,
  title,
  children,
  footer,
  wide,
}: {
  open: boolean;
  onClose: () => void;
  title: string;
  children: ReactNode;
  footer?: ReactNode;
  /** Шире обычного (для логов). */
  wide?: boolean;
}) {
  const box = useRef<HTMLDivElement>(null);
  const close = useRef(onClose);
  close.current = onClose;
  /** Открытое позже — выше: клавиатуру тоже получает верхнее. */
  const [level, setLevel] = useState(0);

  // Клавиатура остаётся в верхнем окне: Esc закрывает только его, Tab не уходит
  // на кнопки под ним, а после закрытия фокус возвращается откуда пришёл.
  useEffect(() => {
    if (!open) return;
    const me = {};
    dialogs.push(me);
    setLevel(++opened);
    const before = document.activeElement as HTMLElement | null;
    if (!box.current?.contains(before)) box.current?.focus();
    const onKey = (e: KeyboardEvent) => {
      if (dialogs[dialogs.length - 1] !== me) return;
      if (e.key === "Escape") close.current();
      if (e.key !== "Tab" || !box.current) return;
      const items = [...box.current.querySelectorAll<HTMLElement>("button, input, textarea, a[href], [tabindex='0']")].filter(
        (el) => !el.hasAttribute("disabled"),
      );
      const [first, last] = [items[0], items[items.length - 1]];
      const at = document.activeElement;
      if (!first) return e.preventDefault();
      if (!box.current.contains(at) || (e.shiftKey ? at === first || at === box.current : at === last)) {
        e.preventDefault();
        (e.shiftKey ? last : first).focus();
      }
    };
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("keydown", onKey);
      dialogs.splice(dialogs.indexOf(me), 1);
      if (dialogs.length === 0) opened = 0;
      if (before?.isConnected) before.focus();
    };
  }, [open]);
  if (!open) return null;
  return (
    <div
      className="fixed inset-0 bg-black/60 flex items-center justify-center p-6"
      style={{ zIndex: 40 + level }}
      onMouseDown={(e) => e.target === e.currentTarget && onClose()}
    >
      <div
        ref={box}
        tabIndex={-1}
        role="dialog"
        aria-modal="true"
        aria-label={title}
        className={`w-full ${wide ? "max-w-[860px]" : "max-w-[520px]"} max-h-full flex flex-col outline-none bg-card border border-line rounded-[16px] shadow-[0_20px_60px_rgb(0_0_0/0.5)]`}
      >
        <div className="flex items-center justify-between px-5 pt-4 pb-3">
          <h2 className="m-0 min-w-0 text-[17px] font-semibold [overflow-wrap:anywhere]">{title}</h2>
          <button type="button" aria-label="Закрыть" onClick={onClose} className="size-8 flex items-center justify-center rounded-lg text-faint hover:bg-hover hover:text-ink">
            <X size={17} />
          </button>
        </div>
        <div className="px-5 pb-4 flex flex-col gap-4 overflow-y-auto text-soft">{children}</div>
        {footer && <div className="flex justify-end gap-2 px-5 py-3.5 border-t border-line">{footer}</div>}
      </div>
    </div>
  );
}

export function Button({
  children,
  onClick,
  variant = "secondary",
  disabled,
  className = "",
}: {
  children: ReactNode;
  onClick?: () => void;
  variant?: "primary" | "secondary" | "ghost";
  disabled?: boolean;
  className?: string;
}) {
  const look =
    variant === "primary"
      ? "bg-accent text-accent-ink hover:brightness-110"
      : variant === "ghost"
        ? "text-soft hover:bg-hover"
        : "bg-raised border border-line-strong text-ink hover:bg-hover";
  return (
    <button
      type="button"
      onClick={onClick}
      disabled={disabled}
      className={`flex items-center justify-center gap-2 whitespace-nowrap rounded-[10px] px-4 py-2 text-[14px] font-semibold transition disabled:opacity-60 ${look} ${className}`}
    >
      {children}
    </button>
  );
}

export function ProgressBar({ value }: { value: number | null }) {
  return (
    <div className="h-1.5 rounded-full bg-line overflow-hidden" role="progressbar" aria-valuenow={value ?? undefined}>
      {value === null ? (
        <div className="h-full w-1/3 rounded-full bg-accent animate-[hearth-indeterminate_1.2s_ease-in-out_infinite]" />
      ) : (
        <div className="h-full rounded-full bg-accent transition-[width] duration-200" style={{ width: `${Math.min(100, value)}%` }} />
      )}
    </div>
  );
}

/** Иконка мода: картинка с Modrinth или первая буква. */
export function ModIcon({ url, title, size = 36 }: { url: string | null; title: string; size?: number }) {
  const [broken, setBroken] = useState(false);
  const style = { width: size, height: size };
  if (url && !broken) {
    return <img src={url} alt="" style={style} onError={() => setBroken(true)} className="shrink-0 rounded-[9px] bg-chip object-cover" />;
  }
  return (
    <span style={style} className="shrink-0 rounded-[9px] bg-chip text-soft flex items-center justify-center text-[13px] font-bold">
      {([...title][0] ?? "").toUpperCase()}
    </span>
  );
}
