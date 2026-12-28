// Вкладка «Друзья»: свой код, добавление по коду, заявки и список со статусами.

import { useCallback, useEffect, useRef, useState } from "react";
import type { FormEvent, MouseEvent, ReactNode } from "react";
import { Check, Copy, Loader2, MoreHorizontal, Pencil, X } from "lucide-react";

import { errorMessage, nickError } from "../lib/api";
import { friendsApi, useFriends } from "../lib/friends";
import type { Friend, Invite, Me } from "../lib/friends";
import { ElyHead } from "../components/Ely";
import { useApp } from "../lib/store";
import { ContextMenu } from "../components/ContextMenu";
import type { MenuAt } from "../components/ContextMenu";
import { Button, Dialog, Toggle } from "../components/ui";
import { SendPackDialog } from "../components/Share";
import { InviteServerDialog } from "../components/Server";

const INPUT =
  "min-w-0 bg-bg border border-line-strong rounded-[10px] px-3 py-2 text-[14px] text-ink outline-none focus:border-faint";

const ICON_BUTTON =
  "size-8 shrink-0 flex items-center justify-center rounded-lg text-faint hover:bg-hover hover:text-ink";

/** Действие с друзьями: ошибку показываем всплывашкой. */
async function act(action: () => Promise<unknown>) {
  try {
    await action();
  } catch (e) {
    useApp.getState().toast("error", errorMessage(e));
  }
}

/** Кнопка действия: пока оно идёт, второй раз не нажать. */
function ActButton({
  run,
  icon,
  label,
  children,
}: {
  run: () => Promise<unknown>;
  /** Значок вместо кнопки с текстом. */
  icon?: boolean;
  label?: string;
  children: ReactNode;
}) {
  const [busy, setBusy] = useState(false);
  const alive = useRef(true);
  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);
  async function click() {
    setBusy(true);
    await act(run);
    if (alive.current) setBusy(false);
  }
  if (icon) {
    return (
      <button type="button" aria-label={label} title={label} disabled={busy} onClick={click} className={`${ICON_BUTTON} disabled:opacity-50`}>
        {children}
      </button>
    );
  }
  return (
    <Button variant={label === "primary" ? "primary" : "ghost"} disabled={busy} onClick={click}>
      {children}
    </Button>
  );
}

async function copyCode(code: string) {
  const { toast } = useApp.getState();
  try {
    await navigator.clipboard.writeText(code);
    toast("info", "Код друга скопирован");
  } catch {
    toast("error", "Не получилось скопировать: выделите код и скопируйте вручную");
  }
}

/** «5 мин назад», «вчера»… */
function ago(iso: string | null): string {
  const t = iso ? Date.parse(iso) : NaN;
  if (Number.isNaN(t)) return "";
  const min = Math.floor((Date.now() - t) / 60_000);
  if (min < 2) return "только что";
  if (min < 60) return `${min} мин назад`;
  const hours = Math.floor(min / 60);
  if (hours < 24) return `${hours} ч назад`;
  const days = Math.floor(hours / 24);
  return days === 1 ? "вчера" : `${days} дн. назад`;
}

const rank = (f: Friend) => (!f.online ? 2 : f.activity === "playing" ? 0 : 1);

function statusText(f: Friend) {
  if (!f.online) {
    const seen = ago(f.lastSeen);
    return seen ? `Не в сети · ${seen}` : "Не в сети";
  }
  if (f.activity !== "playing") return "В сети";
  return `Играет${f.server ? " на сервере" : ""}${f.game ? `: ${f.game}` : ""}`;
}

function Avatar({ name, dot }: { name: string; dot?: string }) {
  return (
    <span className="relative size-9 shrink-0 rounded-[9px] bg-chip text-soft flex items-center justify-center text-[14px] font-bold">
      {([...name][0] ?? "").toUpperCase()}
      {dot && <span className={`absolute -right-0.5 -bottom-0.5 size-3 rounded-full border-2 border-card ${dot}`} />}
    </span>
  );
}

function Row({
  name,
  note,
  noteClass = "text-muted",
  dot,
  children,
  onContextMenu,
}: {
  name: string;
  note: string;
  noteClass?: string;
  dot?: string;
  children?: ReactNode;
  onContextMenu?: (e: MouseEvent) => void;
}) {
  return (
    <li onContextMenu={onContextMenu} className="flex items-center gap-3 rounded-[10px] px-2.5 py-2 hover:bg-line-soft">
      <Avatar name={name} dot={dot} />
      <span className="flex-1 min-w-0 flex flex-col">
        <span className="text-[14px] font-semibold truncate">{name}</span>
        <span className={`text-[12px] truncate ${noteClass}`} title={note}>
          {note}
        </span>
      </span>
      {children}
    </li>
  );
}

function Section({ title, children }: { title: string; children: ReactNode }) {
  return (
    <section className="flex flex-col gap-1">
      <h2 className="m-0 px-2.5 text-[11px] font-semibold tracking-[0.08em] text-faint uppercase">{title}</h2>
      <ul className="m-0 p-0 list-none flex flex-col gap-0.5">{children}</ul>
    </section>
  );
}

function SignIn() {
  const nick = useApp((s) => s.settings.nick);
  const ely = useApp((s) => s.ely);
  const movedAway = useFriends((s) => s.movedAway);
  const lost = useFriends((s) => s.lost);
  const [name, setName] = useState(nickError(nick) ? "" : nick.trim());
  const [busy, setBusy] = useState(false);

  async function submit(e: FormEvent) {
    e.preventDefault();
    setBusy(true);
    let ok = false;
    await act(async () => {
      await friendsApi.signIn(name.trim());
      await useFriends.getState().refresh();
      ok = true;
    });
    // С Ely.by — сразу привязать. Если он уже у другого аккаунта (новый компьютер),
    // откроется «Перенести аккаунт сюда?».
    if (ok && useApp.getState().ely) await useFriends.getState().linkEly();
    setBusy(false);
  }

  return (
    <form onSubmit={submit} className="m-auto w-full max-w-[380px] flex flex-col gap-3 text-center">
      <span className="text-[18px] font-semibold">Играйте с друзьями</span>
      {movedAway && (
        <span className="bg-raised border border-line rounded-[10px] px-3 py-2 text-[13px] text-soft">
          Ваш аккаунт «Друзей» перенесли на другой компьютер через Ely.by, здесь он больше не работает. Вернуть его
          сюда можно так же: включите «Друзей» и согласитесь перенести.
        </span>
      )}
      {lost && (
        <span className="bg-raised border border-line rounded-[10px] px-3 py-2 text-[13px] text-soft">
          Прежний вход больше не действует.{" "}
          {ely
            ? "Если аккаунт был привязан к Ely.by, включите «Друзей», и его можно будет перенести сюда."
            : "Если аккаунт был привязан к Ely.by, сначала войдите в Ely.by в настройках: тогда его можно будет перенести сюда."}
        </span>
      )}
      <span className="text-[13px] text-muted">
        Без почты и пароля. Вы получите код друга: дайте его тому, с кем хотите играть. Друзья будут видеть ваше имя,
        в сети ли вы и во что играете.
      </span>
      <input
        aria-label="Ваше имя для друзей"
        placeholder="Ваше имя для друзей"
        maxLength={32}
        value={name}
        onChange={(e) => setName(e.target.value)}
        className={`${INPUT} text-center`}
      />
      <button
        type="submit"
        disabled={busy || !name.trim()}
        className="flex items-center justify-center gap-2 rounded-[10px] px-4 py-2 font-semibold bg-accent text-accent-ink hover:brightness-110 disabled:opacity-60"
      >
        {busy && <Loader2 size={15} className="animate-spin" />}
        Включить «Друзей»
      </button>
      <span className="text-[12px] text-faint">
        {ely
          ? `Аккаунт привяжется к Ely.by ${ely.name}: по нему его можно будет восстановить на другом компьютере. Если он уже привязан, предложим перенести аккаунт сюда.`
          : "Аккаунт хранится на этом компьютере."}
      </span>
    </form>
  );
}

/** Отказ привязать Ely.by: вместо вопроса остаётся неброская ссылка. */
const ELY_DECLINED = "hearth.friends.elyDeclined";

/** Привязка Ely.by: «привязан» с «Отвязать» или вопрос «Привязать?», если вошли в Ely.by позже. */
function ElyLinkRow({ me }: { me: Me }) {
  const ely = useApp((s) => s.ely);
  const [declined, setDeclined] = useState(() => localStorage.getItem(ELY_DECLINED));
  const [busy, setBusy] = useState(false);
  const [unlinking, setUnlinking] = useState(false);

  if (me.ely) {
    return (
      <div className="flex items-center gap-2.5 px-2.5 text-[13px] text-muted">
        <ElyHead name={me.ely} size={20} />
        <span className="flex-1 min-w-0">
          Привязан Ely.by <span className="text-soft font-semibold">{me.ely}</span>: по нему аккаунт можно восстановить на
          другом компьютере
        </span>
        <Button variant="ghost" onClick={() => setUnlinking(true)}>
          Отвязать
        </Button>
        <Dialog
          open={unlinking}
          onClose={() => setUnlinking(false)}
          title="Отвязать Ely.by?"
          footer={
            <>
              <Button variant="ghost" onClick={() => setUnlinking(false)}>
                Отмена
              </Button>
              <Button
                variant="primary"
                onClick={() => {
                  setUnlinking(false);
                  act(async () => useFriends.setState({ me: await friendsApi.unlinkEly() }));
                }}
              >
                Отвязать
              </Button>
            </>
          }
        >
          <p className="m-0">
            Восстановить аккаунт «Друзей» на другом компьютере будет нельзя: если этот лаунчер удалить, код друга и
            список друзей пропадут. Привязать снова можно в любой момент.
          </p>
        </Dialog>
      </div>
    );
  }
  if (!ely) return null;
  if (declined === ely.uuid) {
    return (
      <button
        type="button"
        onClick={() => {
          localStorage.removeItem(ELY_DECLINED);
          setDeclined(null);
        }}
        className="self-start px-2.5 text-[12px] text-faint hover:text-ink"
      >
        Привязать Ely.by {ely.name}
      </button>
    );
  }
  return (
    <div className="flex items-center gap-2.5 bg-card border border-line rounded-[12px] px-3.5 py-2.5 text-[13px]">
      <ElyHead name={ely.name} size={24} />
      <span className="flex-1 min-w-0 text-soft">
        Привязать Ely.by {ely.name}? Тогда аккаунт «Друзей» можно будет восстановить на другом компьютере.
      </span>
      <Button
        variant="primary"
        disabled={busy}
        onClick={async () => {
          setBusy(true);
          await useFriends.getState().linkEly();
          setBusy(false);
        }}
      >
        {busy && <Loader2 size={14} className="animate-spin" />}
        Привязать
      </Button>
      <Button
        variant="ghost"
        onClick={() => {
          localStorage.setItem(ELY_DECLINED, ely.uuid);
          setDeclined(ely.uuid);
        }}
      >
        Не надо
      </Button>
    </div>
  );
}

/** Ely.by уже привязан к другому аккаунту «Друзей»: перенести его сюда? */
function RestoreDialog() {
  const offer = useFriends((s) => s.restore);
  const [busy, setBusy] = useState(false);
  const close = () => !busy && useFriends.setState({ restore: null });

  async function restore() {
    setBusy(true);
    try {
      const me = await friendsApi.restoreEly();
      useFriends.setState({ restore: null, me });
      await useFriends.getState().refresh();
      useApp.getState().toast("info", `Аккаунт ${me.name} перенесён на этот компьютер`);
    } catch (e) {
      useApp.getState().toast("error", errorMessage(e));
      useFriends.setState({ restore: null });
    } finally {
      setBusy(false);
    }
  }

  return (
    <Dialog
      open={!!offer}
      onClose={close}
      title="Перенести аккаунт сюда?"
      footer={
        <>
          <Button variant="ghost" disabled={busy} onClick={close}>
            Не сейчас
          </Button>
          <Button variant="primary" disabled={busy} onClick={restore}>
            {busy && <Loader2 size={14} className="animate-spin" />}
            Перенести
          </Button>
        </>
      }
    >
      {offer && (
        <div className="flex flex-col gap-3">
          <div className="flex items-center gap-3 bg-raised border border-line rounded-[10px] px-3 py-2.5">
            <Avatar name={offer.name} />
            <span className="flex-1 min-w-0 flex flex-col">
              <span className="font-semibold truncate">{offer.name}</span>
              <span className="font-mono text-[13px] text-accent-text">{offer.friendCode}</span>
            </span>
          </div>
          <p className="m-0">
            К Ely.by {offer.elyName} уже привязан этот аккаунт «Друзей». Код друга, друзья и приглашения перейдут на этот
            компьютер, а на другом «Друзья» выключатся.
          </p>
          <p className="m-0 text-muted text-[13px]">
            «Не сейчас» — остаться с новым аккаунтом. Перенести можно и позже: «Привязать» во вкладке «Друзья».
          </p>
        </div>
      )}
    </Dialog>
  );
}

/** Своё имя и код друга. */
function MyCard({ me }: { me: Me }) {
  const [editing, setEditing] = useState(false);
  const [name, setName] = useState(me.name);

  async function save(e: FormEvent) {
    e.preventDefault();
    const next = name.trim();
    if (!next || next === me.name) return setEditing(false);
    await act(async () => {
      await friendsApi.setName(next);
      setEditing(false);
    });
  }

  return (
    <div className="flex items-center gap-3 bg-card border border-line rounded-[12px] px-3.5 py-3">
      <Avatar name={me.name} />
      {editing ? (
        <form onSubmit={save} className="flex-1 flex items-center gap-1.5">
          <input
            autoFocus
            aria-label="Ваше имя"
            maxLength={32}
            value={name}
            onChange={(e) => setName(e.target.value)}
            onKeyDown={(e) => e.key === "Escape" && setEditing(false)}
            className={`${INPUT} flex-1 py-1`}
          />
          <button type="submit" aria-label="Сохранить имя" title="Сохранить" className={ICON_BUTTON}>
            <Check size={16} />
          </button>
        </form>
      ) : (
        <span className="flex-1 min-w-0 flex items-center gap-1">
          <span className="font-semibold truncate">{me.name}</span>
          <button
            type="button"
            aria-label="Изменить имя"
            title="Изменить имя"
            onClick={() => {
              setName(me.name);
              setEditing(true);
            }}
            className={ICON_BUTTON}
          >
            <Pencil size={14} />
          </button>
        </span>
      )}
      <span className="flex flex-col items-end">
        <span className="text-[11px] text-faint">Ваш код друга</span>
        <span className="selectable font-mono text-[14px] text-accent-text">{me.friendCode}</span>
      </span>
      <button
        type="button"
        aria-label="Скопировать код друга"
        title="Скопировать код"
        onClick={() => copyCode(me.friendCode)}
        className={ICON_BUTTON}
      >
        <Copy size={16} />
      </button>
    </div>
  );
}

function AddByCode() {
  const [code, setCode] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function submit(e: FormEvent) {
    e.preventDefault();
    if (!code.trim() || busy) return;
    setBusy(true);
    setError(null);
    try {
      const added = await friendsApi.add(code.trim());
      setCode("");
      useApp
        .getState()
        .toast("info", added.status === "accepted" ? `${added.name} теперь у вас в друзьях` : `Заявка отправлена: ${added.name}`);
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <form onSubmit={submit} className="flex flex-col gap-1.5">
      <div className="flex gap-2">
        <input
          aria-label="Код друга"
          placeholder="Добавить по коду: HEARTH-ABC234"
          spellCheck={false}
          maxLength={20}
          value={code}
          onChange={(e) => {
            setCode(e.target.value);
            setError(null);
          }}
          className={`${INPUT} flex-1`}
        />
        <button
          type="submit"
          disabled={busy || !code.trim()}
          className="flex items-center gap-2 rounded-[10px] px-4 py-2 font-semibold bg-raised border border-line-strong hover:bg-hover disabled:opacity-60"
        >
          {busy && <Loader2 size={15} className="animate-spin" />}
          Добавить
        </button>
      </div>
      {error && <span className="text-[13px] text-err">{error}</span>}
    </form>
  );
}

function inviteText(i: Invite) {
  return i.kind === "pack" ? "Делится с вами сборкой" : `Зовёт на сервер ${i.server ?? ""}`;
}

/** Сервер, на котором друг играет прямо сейчас. */
const serverOf = (f: Friend) => (f.online && f.activity === "playing" ? f.server : null);

/** Приватность: показывать ли друзьям, на каком я сервере. */
function ServerPrivacy() {
  const on = useApp((s) => s.settings.shareServer);
  return (
    <div className="flex items-center justify-between gap-3 px-2.5 text-[13px] text-muted">
      <span>Показывать друзьям сервер, на котором я играю</span>
      <Toggle
        on={on}
        onChange={(shareServer) => useApp.getState().saveSettings({ shareServer })}
        label="Показывать друзьям сервер, на котором я играю"
      />
    </div>
  );
}

export function Friends() {
  const { loaded, signedIn, connected, synced, me, friends, invites } = useFriends();
  const [error, setError] = useState<string | null>(null);
  const [menu, setMenu] = useState<{ at: MenuAt; friend: Friend } | null>(null);
  const [removing, setRemoving] = useState<Friend | null>(null);
  const [sharing, setSharing] = useState<Friend | null>(null);
  const [inviting, setInviting] = useState<Friend | null>(null);
  const [, setTick] = useState(0);
  const closeMenu = useCallback(() => setMenu(null), []);

  useEffect(() => {
    if (useFriends.getState().signedIn) useFriends.getState().refresh().then(setError);
    // Чтобы «5 мин назад» не застывало.
    const t = setInterval(() => setTick((n) => n + 1), 60_000);
    return () => clearInterval(t);
  }, []);

  // Связь вернулась: прошлая ошибка уже неправда.
  useEffect(() => {
    if (connected) useFriends.getState().refresh().then(setError);
  }, [connected]);

  if (!loaded) return <div className="m-auto text-muted">Загружаю…</div>;
  if (!signedIn) return <SignIn />;

  const incoming = friends.filter((f) => f.status === "pending" && f.incoming);
  const outgoing = friends.filter((f) => f.status === "pending" && !f.incoming);
  const accepted = friends
    .filter((f) => f.status === "accepted")
    .sort((a, b) => rank(a) - rank(b) || a.name.localeCompare(b.name, "ru"));
  const online = accepted.filter((f) => f.online);
  const offline = accepted.filter((f) => !f.online);
  const invited = invites.filter((i) => i.incoming);
  const sent = invites.filter((i) => !i.incoming);
  const nameOf = (id: string) => friends.find((f) => f.id === id)?.name ?? "Друг";
  const join = (f: Friend) => useApp.getState().set({ join: { from: f.name, server: serverOf(f)!, game: f.game } });

  const friendRow = (f: Friend) => (
    <Row
      key={f.id}
      name={f.name}
      note={statusText(f)}
      noteClass={!f.online ? "text-faint" : f.activity === "playing" ? "text-accent-text" : "text-ok"}
      dot={!f.online ? "bg-off" : f.activity === "playing" ? "bg-accent" : "bg-ok"}
      onContextMenu={(e) => {
        e.preventDefault();
        setMenu({ at: { x: e.clientX, y: e.clientY }, friend: f });
      }}
    >
      {serverOf(f) && <Button onClick={() => join(f)}>Присоединиться</Button>}
      <button
        type="button"
        aria-label={`Действия: ${f.name}`}
        title="Действия (или правая кнопка мыши)"
        onClick={(e) => {
          const r = e.currentTarget.getBoundingClientRect();
          setMenu({ at: { x: r.right - 210, y: r.bottom + 4 }, friend: f });
        }}
        className={ICON_BUTTON}
      >
        <MoreHorizontal size={17} />
      </button>
    </Row>
  );

  return (
    <div className="w-full max-w-[620px] mx-auto flex-1 min-h-0 flex flex-col gap-3">
      <div className="flex items-baseline justify-between gap-3">
        <h1 className="m-0 text-[20px] font-bold">Друзья</h1>
        {!connected && <span className="text-[12px] text-faint">Подключаюсь: статусы пока обновляются раз в минуту</span>}
      </div>

      {error && (
        <div className="flex items-center gap-3 bg-err-bg text-err rounded-[10px] px-3.5 py-2.5 text-[13px]">
          <span className="flex-1">{error}</span>
          <Button onClick={() => useFriends.getState().refresh().then(setError)}>Повторить</Button>
        </div>
      )}

      {me && <MyCard me={me} />}
      {me && <ElyLinkRow me={me} />}
      <AddByCode />
      <ServerPrivacy />

      <div className="flex-1 min-h-0 overflow-y-auto flex flex-col gap-4">
        {incoming.length > 0 && (
          <Section title="Заявки">
            {incoming.map((f) => (
              // Код рядом с именем: имя может поставить себе кто угодно.
              <Row key={f.id} name={f.name} note={`Хочет добавить вас в друзья · ${f.friendCode}`}>
                <ActButton label="primary" run={() => friendsApi.accept(f.id)}>
                  Принять
                </ActButton>
                <ActButton run={() => friendsApi.remove(f.id)}>Отклонить</ActButton>
              </Row>
            ))}
          </Section>
        )}
        {invited.length > 0 && (
          <Section title="Приглашения">
            {invited.map((i) => (
              <Row key={i.id} name={nameOf(i.fromId)} note={inviteText(i)}>
                {i.kind === "pack" && i.packCode && (
                  <Button
                    variant="primary"
                    onClick={() =>
                      useApp.getState().set({ codeInvite: { id: i.id, from: nameOf(i.fromId), code: i.packCode! } })
                    }
                  >
                    Принять
                  </Button>
                )}
                {i.kind === "server" && i.server && (
                  <Button
                    variant="primary"
                    onClick={() =>
                      useApp.getState().set({
                        join: { from: nameOf(i.fromId), server: i.server!, game: null, invite: { id: i.id, packCode: i.packCode } },
                      })
                    }
                  >
                    Принять
                  </Button>
                )}
                <ActButton run={() => friendsApi.answerInvite(i.id, false)}>Отклонить</ActButton>
              </Row>
            ))}
          </Section>
        )}
        {online.length > 0 && <Section title={`В сети · ${online.length}`}>{online.map(friendRow)}</Section>}
        {offline.length > 0 && <Section title={`Не в сети · ${offline.length}`}>{offline.map(friendRow)}</Section>}
        {outgoing.length + sent.length > 0 && (
          <Section title="Ждут ответа">
            {sent.map((i) => (
              <Row key={i.id} name={nameOf(i.toId)} note={i.kind === "pack" ? "Вы поделились сборкой" : "Вы позвали на сервер"}>
                <ActButton icon label="Отозвать приглашение" run={() => friendsApi.cancelInvite(i.id)}>
                  <X size={16} />
                </ActButton>
              </Row>
            ))}
            {outgoing.map((f) => (
              <Row key={f.id} name={f.name} note="Заявка отправлена">
                <ActButton icon label="Отозвать заявку" run={() => friendsApi.remove(f.id)}>
                  <X size={16} />
                </ActButton>
              </Row>
            ))}
          </Section>
        )}
        {friends.length === 0 && synced && !error && (
          <span className="px-2.5 text-[13px] text-muted">
            Пока никого. Отправьте свой код другу или введите его код выше.
          </span>
        )}
      </div>

      {menu && (
        <ContextMenu
          at={menu.at}
          onClose={closeMenu}
          items={[
            ...(serverOf(menu.friend) ? [{ title: "Присоединиться", onClick: () => join(menu.friend) }] : []),
            { title: "Пригласить на сервер", onClick: () => setInviting(menu.friend) },
            { title: "Поделиться сборкой", onClick: () => setSharing(menu.friend) },
            { title: "Скопировать код друга", onClick: () => copyCode(menu.friend.friendCode) },
            { title: "Удалить из друзей", danger: true, onClick: () => setRemoving(menu.friend) },
          ]}
        />
      )}
      <SendPackDialog friend={sharing} onClose={() => setSharing(null)} />
      <InviteServerDialog friend={inviting} onClose={() => setInviting(null)} />
      <RestoreDialog />
      <Dialog
        open={!!removing}
        onClose={() => setRemoving(null)}
        title="Удалить из друзей?"
        footer={
          <>
            <Button variant="ghost" onClick={() => setRemoving(null)}>
              Отмена
            </Button>
            <Button
              variant="primary"
              onClick={() => {
                const id = removing?.id;
                setRemoving(null);
                if (id) act(() => friendsApi.remove(id));
              }}
            >
              Удалить
            </Button>
          </>
        }
      >
        <p className="m-0">
          {removing?.name} пропадёт из списка, а вы — из списка этого друга. Снова подружиться можно по коду.
        </p>
      </Dialog>
    </div>
  );
}
