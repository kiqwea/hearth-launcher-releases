// Игра на сервере с другом: «Присоединиться» / «Принять» приглашение и
// «Пригласить на сервер».

import { useEffect, useState } from "react";
import { Loader2 } from "lucide-react";

import {
  api,
  errorMessage,
  gameLabel,
  isCancelled,
  isElyNick,
  loaderTitle,
  nickError,
  recommendedMemory,
  serverAddressOk,
} from "../lib/api";
import type { CodeInfo, ServerTargets, ShareCode } from "../lib/api";
import { friendsApi } from "../lib/friends";
import type { Friend } from "../lib/friends";
import { useApp, withPackProgress } from "../lib/store";
import type { Join } from "../lib/store";
import { finishInstall, PackProgressView } from "./Packs";
import { BuildPicker } from "./Share";
import { Button, Dialog } from "./ui";

/** Пункт списка сборок «поставить ту, что прислал друг». */
const FRIEND_PACK = "friend-pack";
/** Пункт «не отправлять сборку». */
const NO_PACK = "no-pack";

export function JoinDialog() {
  const join = useApp((s) => s.join);
  // Новое приглашение — новое окно: выбор и состав сборки не переносятся.
  return join ? <JoinForm key={join.invite?.id ?? `${join.from}:${join.server}`} join={join} /> : null;
}

function JoinForm({ join }: { join: Join }) {
  const instances = useApp((s) => s.instances);
  const selected = useApp((s) => s.settings.selected);
  const nick = useApp((s) => s.settings.nick);
  const ely = useApp((s) => s.ely);
  const busy = useApp((s) => s.launching || !!s.running);
  const { set, toast } = useApp.getState();
  const packCode = join.invite?.packCode ?? null;
  const [pack, setPack] = useState<CodeInfo | null>(null);
  const [packError, setPackError] = useState<string | null>(null);
  const [picked, setPicked] = useState<string | null>(null);
  const [installing, setInstalling] = useState(false);

  useEffect(() => {
    if (!packCode) return;
    let alive = true;
    api
      .inspectCode(packCode)
      .then((i) => alive && setPack(i))
      .catch((e) => alive && setPackError(errorMessage(e)));
    return () => {
      alive = false;
    };
  }, [packCode]);

  // Что выбрать заранее: уже поставленную такую же сборку, иначе присланную.
  // Без присланной — ту, во что играет друг.
  const same = pack
    ? instances.find((i) => i.name === pack.name && i.gameVersion === pack.gameVersion && i.loader === pack.loader)
    : instances.find((i) => gameLabel(i) === join.game);
  const fallback = same?.id ?? (pack ? FRIEND_PACK : (selected ?? instances[0]?.id));
  const choice = picked ?? fallback;
  const reading = !!packCode && !pack && !packError;
  const badNick = isElyNick(nick, ely) ? null : nickError(nick);

  const close = () => !installing && set({ join: null });

  async function play() {
    let inst = instances.find((i) => i.id === choice);
    if (choice === FRIEND_PACK && packCode) {
      setInstalling(true);
      try {
        inst = await withPackProgress(() => api.installCode(packCode));
        finishInstall(inst);
      } catch (e) {
        if (isCancelled(e)) toast("info", "Установка отменена");
        else toast("error", errorMessage(e));
        setInstalling(false);
        return;
      }
    }
    if (!inst) return;
    const app = useApp.getState();
    // Пока считаем моды, окно открыто: иначе можно успеть запустить игру без сервера.
    setInstalling(true);
    let mods = 0;
    if (inst.loader !== "vanilla") mods = await api.listMods(inst.id).then((m) => m.length, () => 0);
    set({ join: null, screen: "home" });
    app.select(inst.id);
    const memory = inst.memoryMb ?? recommendedMemory(app.totalMemoryMb, inst.loader, mods).mb;
    // «Принято» у друга — когда игра действительно запустилась.
    if ((await useApp.getState().play(memory, join.server, inst.id)) && join.invite) {
      friendsApi.answerInvite(join.invite.id, true).catch((e) => toast("error", `${join.from} не узнает, что вы приняли приглашение: ${errorMessage(e)}`));
    }
  }

  return (
    <Dialog
      open
      onClose={close}
      title={join.invite ? `${join.from} зовёт на сервер` : `Присоединиться: ${join.from}`}
      footer={
        <>
          <Button variant="ghost" onClick={close} disabled={installing}>
            Отмена
          </Button>
          <Button variant="primary" onClick={play} disabled={reading || installing || busy || !!badNick || !choice}>
            {installing ? <Loader2 size={15} className="animate-spin" /> : null}
            {choice === FRIEND_PACK ? "Установить и играть" : "Играть"}
          </Button>
        </>
      }
    >
      <span className="text-[13px]">
        Сервер <span className="selectable font-mono text-accent-text break-all">{join.server}</span>
        {join.game ? ` · ${join.game}` : ""}
      </span>
      {reading ? (
        <span className="flex items-center gap-2 text-[13px] text-muted">
          <Loader2 size={15} className="animate-spin" /> Читаю сборку друга…
        </span>
      ) : (
        <>
          <span className="text-[12px] text-faint">С какой сборкой зайти</span>
          <BuildPicker
            value={choice}
            onChange={(id) => !installing && setPicked(id)}
            first={
              pack
                ? {
                    id: FRIEND_PACK,
                    title: `Поставить «${pack.name}» от друга`,
                    hint: `${pack.gameVersion} · ${loaderTitle(pack.loader)}`,
                  }
                : undefined
            }
          />
        </>
      )}
      {packError && <span className="text-[13px] text-err">Сборку друга прочитать не вышло: {packError}</span>}
      {installing && choice === FRIEND_PACK && <PackProgressView />}
      {busy && <span className="text-[13px] text-err">Сначала закройте запущенную игру.</span>}
      {badNick && <span className="text-[13px] text-err">Ник на главном экране не подходит. {badNick}.</span>}
    </Dialog>
  );
}

export function InviteServerDialog({ friend, onClose }: { friend: Friend | null; onClose: () => void }) {
  return friend ? <InviteServerForm key={friend.id} friend={friend} onClose={onClose} /> : null;
}

function InviteServerForm({ friend, onClose }: { friend: Friend; onClose: () => void }) {
  const instances = useApp((s) => s.instances);
  const selected = useApp((s) => s.settings.selected);
  const running = useApp((s) => s.running);
  const { toast } = useApp.getState();
  const [targets, setTargets] = useState<ServerTargets | null>(null);
  const [typed, setTyped] = useState<string | null>(null);
  const [picked, setPicked] = useState<string | null>(null);
  const [share, setShare] = useState<ShareCode | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [sending, setSending] = useState(false);

  useEffect(() => {
    let alive = true;
    api
      .serverTargets()
      .then((t) => alive && setTargets(t))
      .catch(() => alive && setTargets({ current: null, hearth: [] }));
    return () => {
      alive = false;
    };
  }, []);

  const address = typed ?? targets?.current ?? targets?.hearth[0]?.address ?? "";
  const ok = serverAddressOk(address);
  // Сборка по умолчанию: в которой играю на этом сервере, из которой он сделан, выбранная.
  const own = address === targets?.current ? running : null;
  const linked = targets?.hearth.find((h) => h.address === address)?.instanceId;
  const fallback = [own, linked, selected].find((id) => id && instances.some((i) => i.id === id)) ?? NO_PACK;
  const choice = picked ?? fallback;
  const packId = choice === NO_PACK || !targets ? null : choice;

  useEffect(() => {
    setShare(null);
    setError(null);
    if (!packId) return;
    let alive = true;
    api
      .shareCode(packId)
      .then((s) => alive && setShare(s))
      .catch((e) => alive && setError(errorMessage(e)));
    return () => {
      alive = false;
    };
  }, [packId]);

  async function send() {
    setSending(true);
    try {
      await friendsApi.sendServer(friend.id, address.trim(), packId ? (share?.code ?? null) : null);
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
      open
      onClose={onClose}
      title={`Позвать на сервер: ${friend.name}`}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Отмена
          </Button>
          <Button variant="primary" onClick={send} disabled={!ok || !targets || (!!packId && !share) || sending}>
            {sending ? <Loader2 size={15} className="animate-spin" /> : null}
            Отправить
          </Button>
        </>
      }
    >
      <label className="flex flex-col gap-1.5">
        <span className="text-[12px] text-faint">Адрес сервера</span>
        <input
          autoFocus
          spellCheck={false}
          maxLength={255}
          placeholder="Например: play.example.com"
          value={address}
          onChange={(e) => setTyped(e.target.value)}
          className="bg-bg border border-line-strong rounded-[10px] px-3 py-2 font-mono text-[13px] text-ink outline-none focus:border-faint"
        />
      </label>
      {address.trim() && !ok && <span className="text-[13px] text-err">Это не похоже на адрес сервера.</span>}
      {!!targets?.hearth.length && (
        <div className="flex flex-wrap items-center gap-1.5">
          <span className="text-[12px] text-faint">Мои из Hearth:</span>
          {targets.hearth.map((h) => (
            <button
              key={h.address}
              type="button"
              title={h.address}
              aria-pressed={h.address === address}
              onClick={() => {
                setTyped(h.address);
                setPicked(null);
              }}
              className={`rounded-lg border px-2.5 py-1 text-[12px] ${
                h.address === address ? "bg-hover border-line-strong text-ink" : "border-line hover:bg-line-soft"
              }`}
            >
              {h.name}
            </button>
          ))}
        </div>
      )}
      <span className="text-[12px] text-faint">Сборка для сервера (друг поставит её сам)</span>
      <BuildPicker value={choice} onChange={setPicked} first={{ id: NO_PACK, title: "Без сборки", hint: "только адрес" }} />
      {error ? (
        <span className="text-[13px] text-err">{error}</span>
      ) : packId && !share ? (
        <span className="flex items-center gap-2 text-[13px] text-muted">
          <Loader2 size={15} className="animate-spin" /> Проверяю моды на Modrinth…
        </span>
      ) : null}
      {share && share.skipped.length > 0 && (
        <div className="bg-accent-soft border border-[#3a2a1a] rounded-[10px] px-3.5 py-2.5 text-[13px] text-accent-text">
          Не попадут к другу, их нет на Modrinth: {share.skipped.join(", ")}
        </div>
      )}
    </Dialog>
  );
}
