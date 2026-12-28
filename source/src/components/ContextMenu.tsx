// Меню по правой кнопке мыши (и по кнопке «⋯»).

import { useEffect, useLayoutEffect, useRef, useState } from "react";

export type MenuItem = { title: string; onClick: () => void; danger?: boolean };
export type MenuAt = { x: number; y: number };

export function ContextMenu({ at, items, onClose }: { at: MenuAt; items: MenuItem[]; onClose: () => void }) {
  const ref = useRef<HTMLDivElement>(null);
  const [pos, setPos] = useState(at);

  // Не выходим за край окна.
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    setPos({
      x: Math.max(8, Math.min(at.x, window.innerWidth - el.offsetWidth - 8)),
      y: Math.max(8, Math.min(at.y, window.innerHeight - el.offsetHeight - 8)),
    });
    el.querySelector("button")?.focus();
  }, [at]);

  useEffect(() => {
    const outside = (e: Event) => {
      if (!ref.current?.contains(e.target as Node)) onClose();
    };
    const key = (e: KeyboardEvent) => e.key === "Escape" && onClose();
    document.addEventListener("mousedown", outside);
    document.addEventListener("wheel", outside);
    document.addEventListener("keydown", key);
    window.addEventListener("blur", onClose);
    window.addEventListener("resize", onClose);
    return () => {
      document.removeEventListener("mousedown", outside);
      document.removeEventListener("wheel", outside);
      document.removeEventListener("keydown", key);
      window.removeEventListener("blur", onClose);
      window.removeEventListener("resize", onClose);
    };
  }, [onClose]);

  function arrows(e: React.KeyboardEvent) {
    if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
    e.preventDefault();
    const list = Array.from(ref.current?.querySelectorAll("button") ?? []);
    const i = list.indexOf(document.activeElement as HTMLButtonElement);
    list[(i + (e.key === "ArrowDown" ? 1 : list.length - 1)) % list.length]?.focus();
  }

  return (
    <div
      ref={ref}
      role="menu"
      onKeyDown={arrows}
      onContextMenu={(e) => e.preventDefault()}
      style={{ left: pos.x, top: pos.y }}
      className="fixed z-30 min-w-[210px] bg-raised border border-line-strong rounded-[12px] p-1 shadow-[0_12px_32px_rgb(0_0_0/0.45)]"
    >
      {items.map((item) => (
        <button
          key={item.title}
          type="button"
          role="menuitem"
          onClick={() => {
            onClose();
            item.onClick();
          }}
          className={`w-full text-left rounded-[8px] px-3 py-2 text-[13px] hover:bg-hover focus:bg-hover ${item.danger ? "text-err" : "text-ink"}`}
        >
          {item.title}
        </button>
      ))}
    </div>
  );
}
