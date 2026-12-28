// Код сборки: «Скопировать код» и «Поделиться с другом» у своей сборки,
// «Вставить код» и «Принять» приглашение у присланной.

import { useEffect, useState } from "react";
import { Check, Loader2 } from "lucide-react";

import { api, errorMessage, isCancelled, loaderTitle, plural } from "../lib/api";
import type { CodeInfo, Instance, ShareCode } from "../lib/api";
import { friendsApi } from "../lib/friends";
import type { Friend } from "../lib/friends";
import { useApp, withPackProgress } from "../lib/store";
import { finishInstall, PackProgressView } from "./Packs";
import { Button, Dialog } from "./ui";

const modsText = (n: number) => `${n} ${plural(n, "мод", "мода", "модов")}`;

const CODE_BOX =
  "w-full resize-none bg-bg border border-line-strong rounded-[10px] px-3 py-2.5 font-mono text-[12px] text-ink break-all outline-none focus:border-faint";

export function ShareCodeDialog({ inst, open, onClose }: { inst: Instance; open: boolean; onClose: () => void }) {
  const { toast } = useApp.getState();
  const [share, setShare] = useState<ShareCode | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    setShare(null);
    setError(null);
    if (!open) return;
    let alive = true;
    api
      .shareCode(inst.id)
      .then((s) => alive && setShare(s))
      .catch((e) => alive && setError(errorMessage(e)));
    return () => {
      alive = false;
    };
  }, [open, inst.id]);

  async function copy() {
    if (!share) return;
    try {
      await navigator.clipboard.writeText(share.code);
      toast("info", "Код скопирован: отправьте его другу");
      onClose();
    } catch {
      toast("error", "Не получилось скопировать: выделите код и скопируйте вручную");
    }
  }

  return (
    <Dialog
      open={open}
      onClose={onClose}
      title="Код сборки"
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Закрыть
          </Button>
          <Button variant="primary" onClick={copy} disabled={!share}>
            Скопировать
          </Button>
        </>
      }
    >
      {error ? (
        <span className="text-err">{error}</span>
      ) : !share ? (
        <span className="flex items-center gap-2 text-muted">
          <Loader2 size={15} className="animate-spin" /> Проверяю моды на Modrinth…
        </span>
      ) : (
        <>
          <span className="text-[13px]">
            Друг нажимает «Новая сборка» → «Вставить код» и получает {inst.gameVersion} · {loaderTitle(inst.loader)}
            {share.mods ? ` и ${share.mods === 1 ? "тот же" : "те же"} ${modsText(share.mods)}` : " без модов"}.
          </span>
          <textarea
            readOnly
            aria-label="Код сборки"
            rows={4}
            value={share.code}
            onFocus={(e) => e.currentTarget.select()}
            className={CODE_BOX}
          />
          {share.skipped.length > 0 && (
            <div className="bg-accent-soft border border-[#3a2a1a] rounded-[10px] px-3.5 py-2.5 text-[13px] text-accent-text">
              Не попадут в код, их нет на Modrinth: {share.skipped.join(", ")}
            </div>
          )}
          <span className="text-[12px] text-faint">
            Миры, настройки, шейдеры и ресурспаки код не переносит.
          </span>
        </>
      )}
    </Dialog>
  );
}

export function PasteCodeDialog() {
  const pasting = useApp((s) => s.codeOpen);
  const invite = useApp((s) => s.codeInvite);
  const open = pasting || !!invite;
  const { set, toast } = useApp.getState();
  const [typed, setCode] = useState("");
  const code = invite?.code ?? typed;
  const [info, setInfo] = useState<CodeInfo | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [installing, setInstalling] = useState(false);

  useEffect(() => {
    if (!open) setCode("");
  }, [open]);

  const trimmed = code.trim();
  useEffect(() => {
    setInfo(null);
    setError(null);
    if (!trimmed) return;
    let alive = true;
    // Код вставляют целиком, но на случай набора руками не проверяем каждую букву.
    const t = setTimeout(() => {
      api
        .inspectCode(trimmed)
        .then((i) => alive && setInfo(i))
        .catch((e) => alive && setError(errorMessage(e)));
    }, 200);
    return () => {
      alive = false;
      clearTimeout(t);
    };
  }, [trimmed]);

  const close = () => !installing && set({ codeOpen: false, codeInvite: null });

  async function install() {
    setInstalling(true);
    try {
      const inst = await withPackProgress(() => api.installCode(trimmed));
      finishInstall(inst);
      set({ codeOpen: false, codeInvite: null });
      // Отвечаем после установки, чтобы «принято» у друга значило «поставилось».
      // Приглашение могли уже отозвать: сборка всё равно на месте.
      if (invite) friendsApi.answerInvite(invite.id, true).catch(() => {});
    } catch (e) {
      if (isCancelled(e)) toast("info", "Установка отменена");
      else toast("error", errorMessage(e));
    } finally {
      setInstalling(false);
    }
  }

  return (
    <Dialog
      open={open}
      onClose={close}
      title={invite ? `Сборка от ${invite.from}` : "Сборка по коду"}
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
      {!invite && (
        <textarea
          autoFocus
          aria-label="Код сборки"
          placeholder="Вставьте сюда код от друга"
          rows={3}
          spellCheck={false}
          value={code}
          disabled={installing}
          onChange={(e) => setCode(e.target.value)}
          className={CODE_BOX}
        />
      )}
      {error && <span className="text-[13px] text-err">{error}</span>}
      {trimmed && !error && !info && <span className="text-[13px] text-muted">Читаю код…</span>}
      {info && (
        <>
          <div className="flex flex-col gap-1">
            <span className="text-[18px] font-semibold text-ink">{info.name}</span>
            <span className="text-[13px]">
              Minecraft {info.gameVersion} · {loaderTitle(info.loader)}
              {info.loaderVersion ? ` ${info.loaderVersion}` : ""}
              {info.mods.length ? ` · ${modsText(info.mods.length)}` : ""}
            </span>
          </div>
          {info.mods.length > 0 && (
            <ul className="m-0 p-0 list-none max-h-[180px] overflow-y-auto text-[13px] flex flex-col gap-1">
              {info.mods.map((m, i) => (
                <li key={i} className="truncate shrink-0">
                  {m}
                </li>
              ))}
            </ul>
          )}
          {info.missing > 0 && (
            <span className="text-[13px] text-err">
              Ещё {plural(info.missing, `${info.missing} мода`, `${info.missing} модов`, `${info.missing} модов`)} из кода на Modrinth больше нет: {info.missing === 1 ? "он не поставится" : "они не поставятся"}.
            </span>
          )}
          {installing && <PackProgressView />}
        </>
      )}
    </Dialog>
  );
}

/** Список сборок для выбора одной; `first` — особый пункт сверху. */
export function BuildPicker({
  value,
  onChange,
  first,
}: {
  value: string | undefined;
  onChange: (id: string) => void;
  first?: { id: string; title: string; hint: string };
}) {
  const instances = useApp((s) => s.instances);
  const rows = instances.map((i) => ({ id: i.id, title: i.name, hint: `${i.gameVersion} · ${loaderTitle(i.loader)}` }));
  if (first) rows.unshift(first);
  return (
    <div role="radiogroup" aria-label="Сборка" className="max-h-[190px] shrink-0 overflow-y-auto flex flex-col gap-0.5">
      {rows.map((r) => (
        <button
          key={r.id}
          type="button"
          role="radio"
          aria-checked={r.id === value}
          onClick={() => onChange(r.id)}
          className={`shrink-0 flex items-center gap-2 text-left rounded-[10px] border px-3 py-2 ${
            r.id === value ? "bg-hover border-line-strong" : "border-transparent hover:bg-line-soft"
          }`}
        >
          <span className="flex-1 truncate text-[14px] text-ink">{r.title}</span>
          <span className="text-[12px] text-faint">{r.hint}</span>
          <Check size={15} className={r.id === value ? "text-accent" : "invisible"} aria-hidden="true" />
        </button>
      ))}
    </div>
  );
}

/** «Поделиться сборкой» из меню друга: выбрать сборку и отправить её код. */
export function SendPackDialog({ friend, onClose }: { friend: Friend | null; onClose: () => void }) {
  const instances = useApp((s) => s.instances);
  const selected = useApp((s) => s.settings.selected);
  const { toast } = useApp.getState();
  const [picked, setPicked] = useState<string | null>(null);
  const [share, setShare] = useState<ShareCode | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [sending, setSending] = useState(false);
  const open = !!friend;
  const inst = instances.find((i) => i.id === (picked ?? selected)) ?? instances[0];
  const id = inst?.id;

  useEffect(() => {
    if (!open) setPicked(null);
  }, [open]);

  useEffect(() => {
    setShare(null);
    setError(null);
    if (!open || !id) return;
    let alive = true;
    api
      .shareCode(id)
      .then((s) => alive && setShare(s))
      .catch((e) => alive && setError(errorMessage(e)));
    return () => {
      alive = false;
    };
  }, [open, id]);

  async function send() {
    if (!friend || !share) return;
    setSending(true);
    try {
      await friendsApi.sendPack(friend.id, share.code);
      toast("info", `Приглашение отправлено: ${friend.name}`);
      onClose();
    } catch (e) {
      toast("error", errorMessage(e));
    } finally {
      setSending(false);
    }
  }

  return (
    <Dialog
      open={open}
      onClose={onClose}
      title={`Поделиться сборкой с ${friend?.name ?? ""}`}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Отмена
          </Button>
          <Button variant="primary" onClick={send} disabled={!share || sending}>
            {sending ? <Loader2 size={15} className="animate-spin" /> : null}
            Отправить
          </Button>
        </>
      }
    >
      <BuildPicker value={id} onChange={setPicked} />
      {error ? (
        <span className="text-[13px] text-err">{error}</span>
      ) : !share ? (
        <span className="flex items-center gap-2 text-[13px] text-muted">
          <Loader2 size={15} className="animate-spin" /> Проверяю моды на Modrinth…
        </span>
      ) : (
        <span className="text-[13px]">
          {share.mods ? `${modsText(share.mods)} ${plural(share.mods, "поставится сам", "поставятся сами", "поставятся сами")}, когда друг нажмёт «Принять».` : "Сборка без модов."}
        </span>
      )}
      {share && share.skipped.length > 0 && (
        <div className="bg-accent-soft border border-[#3a2a1a] rounded-[10px] px-3.5 py-2.5 text-[13px] text-accent-text">
          Не попадут к другу, их нет на Modrinth: {share.skipped.join(", ")}
        </div>
      )}
      <span className="text-[12px] text-faint">Миры, настройки, шейдеры и ресурспаки не передаются.</span>
    </Dialog>
  );
}
