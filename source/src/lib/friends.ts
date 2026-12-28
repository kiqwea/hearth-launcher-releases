// «Друзья»: состояние вкладки и вызовы команд Rust. Изменения приходят событием
// `friends` (см. `hearth_core::FriendsEvent`), уведомления показываются здесь же.

import { create } from "zustand";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { isPermissionGranted, requestPermission, sendNotification } from "@tauri-apps/plugin-notification";

import { errorMessage, isNetwork } from "./api";
import { useApp } from "./store";

/** `ely` — ник привязанного аккаунта Ely.by (по нему аккаунт восстанавливается на другом компьютере). */
export type Me = { id: string; friendCode: string; name: string; ely: string | null };

/** Чем кончилась привязка Ely.by: `elsewhere` — он уже привязан к другому аккаунту «Друзей». */
export type ElyLink =
  | { status: "linked"; elyName: string }
  | { status: "elsewhere"; elyName: string; name: string; friendCode: string };

export type Friend = {
  id: string;
  name: string;
  friendCode: string;
  status: "pending" | "accepted";
  /** Заявка пришла нам. */
  incoming: boolean;
  online: boolean;
  activity: string | null;
  game: string | null;
  server: string | null;
  lastSeen: string | null;
};

export type InviteKind = "pack" | "server";

export type Invite = {
  id: string;
  fromId: string;
  toId: string;
  kind: InviteKind;
  packCode: string | null;
  server: string | null;
  createdAt: string;
  incoming: boolean;
};

/** `synced` — список друзей уже получен: пустой значит, что друзей правда нет. */
export type Snapshot = { signedIn: boolean; connected: boolean; synced: boolean; me: Me | null; friends: Friend[]; invites: Invite[] };

type Notice =
  | { kind: "friendRequest" | "friendAccepted"; userId: string; name: string }
  | { kind: "invite"; inviteId: string; userId: string; name: string; invite: InviteKind }
  | { kind: "inviteAnswered"; inviteId: string; userId: string; name: string; accepted: boolean };

type FriendsEvent =
  | { type: "connection"; online: boolean }
  | { type: "me"; me: Me }
  | { type: "friends"; friends: Friend[] }
  | { type: "invites"; invites: Invite[] }
  | { type: "notice"; notice: Notice }
  | { type: "signedOut"; moved?: boolean };

const tauriApi = {
  state: () => invoke<Snapshot>("friends_state"),
  refresh: () => invoke<Snapshot>("friends_refresh"),
  signIn: (name: string) => invoke<Me>("friends_sign_in", { name }),
  setName: (name: string) => invoke<Me>("friends_set_name", { name }),
  add: (code: string) => invoke<{ id: string; name: string; status: "pending" | "accepted" }>("friends_add", { code }),
  accept: (userId: string) => invoke<void>("friends_accept", { userId }),
  remove: (userId: string) => invoke<void>("friends_remove", { userId }),
  sendPack: (to: string, packCode: string) => invoke<string>("friends_send_invite", { to, kind: "pack", packCode, server: null }),
  sendServer: (to: string, server: string, packCode: string | null) =>
    invoke<string>("friends_send_invite", { to, kind: "server", packCode, server }),
  answerInvite: (inviteId: string, accept: boolean) => invoke<void>("friends_answer_invite", { inviteId, accept }),
  cancelInvite: (inviteId: string) => invoke<void>("friends_cancel_invite", { inviteId }),
  linkEly: () => invoke<ElyLink>("friends_link_ely"),
  restoreEly: () => invoke<Me>("friends_restore_ely"),
  unlinkEly: () => invoke<Me>("friends_unlink_ely"),
};

export type FriendsApi = typeof tauriApi;

/** Тестовые друзья вместо сервиса (только `tauri dev`, см. `friendsDemo.ts`). */
const DEMO = import.meta.env.DEV && import.meta.env.VITE_FRIENDS_DEMO === "1";

export let friendsApi: FriendsApi = tauriApi;

/** Ely.by привязан к другому аккаунту «Друзей»: предложение перенести его сюда. */
export type RestoreOffer = Extract<ElyLink, { status: "elsewhere" }>;

type State = Snapshot & {
  /** Снимок получен (до этого не знаем, вошёл ли пользователь). */
  loaded: boolean;
  /** Аккаунт восстановили на другом компьютере, здесь из «Друзей» вышли. */
  movedAway: boolean;
  /** Вход перестал действовать, и почему — неизвестно. */
  lost: boolean;
  /** Открыто окно «Перенести аккаунт сюда?». */
  restore: RestoreOffer | null;
  init: () => Promise<void>;
  /** Перечитать всё из базы (при открытии вкладки). Возвращает текст ошибки. */
  refresh: () => Promise<string | null>;
  /** Привязать вход Ely.by. Если он уже у другого аккаунта — открыть `restore`. Ошибка — всплывашкой. */
  linkEly: () => Promise<void>;
};

const isKind = (e: unknown, kind: string) =>
  !!e && typeof e === "object" && "kind" in e && (e as { kind: string }).kind === kind;

const EMPTY: Snapshot = { signedIn: false, connected: false, synced: false, me: null, friends: [], invites: [] };

/** Сколько ждёт внимания: входящие заявки и приглашения. */
export const pendingCount = (s: Snapshot) =>
  s.friends.filter((f) => f.status === "pending" && f.incoming).length + s.invites.filter((i) => i.incoming).length;

function noticeText(n: Notice): string {
  switch (n.kind) {
    case "friendRequest":
      return `Заявка в друзья от ${n.name}`;
    case "friendAccepted":
      return `${n.name} теперь у вас в друзьях`;
    case "invite":
      return n.invite === "pack" ? `${n.name} делится с вами сборкой` : `${n.name} зовёт вас на сервер`;
    case "inviteAnswered":
      return `${n.name}: приглашение ${n.accepted ? "принято" : "отклонено"}`;
  }
}

/** Всплывашка в окне, а если лаунчер свёрнут или не в фокусе — ещё и системное уведомление. */
async function notify(text: string) {
  useApp.getState().toast("info", text);
  if (document.hasFocus()) return;
  try {
    if (!(await isPermissionGranted()) && (await requestPermission()) !== "granted") return;
    sendNotification({ title: "Hearth Launcher", body: text });
  } catch (e) {
    console.warn("Уведомление не показано:", e);
  }
}

let started = false;

export const useFriends = create<State>((set, get) => ({
  ...EMPTY,
  loaded: false,
  movedAway: false,
  lost: false,
  restore: null,

  init: async () => {
    if (started) return;
    started = true;
    if (DEMO) {
      const { demoApi } = await import("./friendsDemo");
      friendsApi = demoApi((s) => set({ ...s }));
      set({ ...(await friendsApi.state()), loaded: true });
      return;
    }
    await listen<FriendsEvent>("friends", ({ payload: e }) => {
      switch (e.type) {
        case "connection":
          return set({ connected: e.online });
        case "me":
          return set({ signedIn: true, movedAway: false, lost: false, me: e.me });
        case "friends":
          return set({ friends: e.friends, synced: true });
        case "invites":
          return set({ invites: e.invites });
        case "notice":
          return void notify(noticeText(e.notice));
        case "signedOut":
          if (e.moved) void notify("Аккаунт «Друзей» перенесён на другой компьютер");
          else void notify("Вход в «Друзья» больше не действует");
          return set({ ...EMPTY, movedAway: !!e.moved, lost: !e.moved, restore: null });
      }
    });
    try {
      set({ ...(await friendsApi.state()), loaded: true });
      // Список приходит по расписанию; при запуске читаем сразу, чтобы был значок заявок.
      if (get().signedIn) await get().refresh();
    } catch (e) {
      console.warn("Друзья:", errorMessage(e));
      set({ loaded: true });
    }
  },

  refresh: async () => {
    try {
      set({ ...(await friendsApi.refresh()), loaded: true });
      return null;
    } catch (e) {
      if (isKind(e, "friendsSignedOut")) {
        set({ ...EMPTY, loaded: true });
        return null;
      }
      return isNetwork(e) ? "Нет связи с сервисом «Друзья». Проверьте интернет." : errorMessage(e);
    }
  },

  linkEly: async () => {
    const { toast, set: setApp } = useApp.getState();
    try {
      const r = await friendsApi.linkEly();
      if (r.status === "elsewhere") return set({ restore: r });
      const me = get().me;
      if (me) set({ me: { ...me, ely: r.elyName } });
      toast("info", `Аккаунт привязан к Ely.by ${r.elyName}`);
    } catch (e) {
      // Вход в Ely.by устарел: лаунчер его уже забыл.
      if (isKind(e, "loginExpired")) setApp({ ely: null });
      toast("error", errorMessage(e));
    }
  },
}));
