// Кнопка «Друзья» в правом верхнем углу; повторное нажатие возвращает на главный экран.

import { Users } from "lucide-react";

import { pendingCount, useFriends } from "../lib/friends";
import { useApp } from "../lib/store";

export function FriendsButton() {
  const open = useApp((s) => s.screen === "friends");
  const pending = useFriends(pendingCount);
  const set = useApp((s) => s.set);
  return (
    <button
      type="button"
      onClick={() => set({ screen: open ? "home" : "friends" })}
      aria-pressed={open}
      className={`flex items-center gap-2 rounded-full border border-line py-[5px] px-3.5 text-[13px] hover:text-ink ${
        open ? "bg-hover text-ink" : "text-muted hover:bg-line-soft"
      }`}
    >
      <Users size={15} aria-hidden="true" /> Друзья
      {pending > 0 && (
        <span
          aria-label={`Ждут ответа: ${pending}`}
          className="min-w-5 h-5 -mr-1.5 px-1.5 rounded-full bg-accent text-accent-ink text-[11px] font-bold flex items-center justify-center"
        >
          {pending}
        </span>
      )}
    </button>
  );
}
