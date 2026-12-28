// Тестовые друзья для проверки интерфейса: `VITE_FRIENDS_DEMO=1 npm run tauri dev`.
// Без сети и аккаунтов; действия меняют только то, что на экране. В выпуск не попадает.

import type { Friend, FriendsApi, Snapshot } from "./friends";

/** Настоящий код: Fabric 1.21.4 с оптимизацией, без модов. «Принять» поставит такую сборку. */
const PACK_CODE = "HEARTHPACK1:eJwBSwC0_3sibiI6ItCS0YvQttC40LLQsNC90LjQtSBNYXJpbmEiLCJnIjoiMS4yMS40IiwibCI6ImZhYnJpYyIsIm8iOnRydWUsIm0iOltdffTAHOs";

const ago = (minutes: number) => new Date(Date.now() - minutes * 60_000).toISOString();

function friend(id: string, name: string, extra: Partial<Friend> = {}): Friend {
  return {
    id,
    name,
    friendCode: `HEARTH-DEMO${id}2`,
    status: "accepted",
    incoming: false,
    online: false,
    activity: null,
    game: null,
    server: null,
    lastSeen: ago(1),
    ...extra,
  };
}

const playing = (game: string, server: string | null = null) => ({ online: true, activity: "playing", game, server });
const online = { online: true, activity: "online" };

let snap: Snapshot = {
  signedIn: true,
  connected: true,
  synced: true,
  me: { id: "me", friendCode: "HEARTH-ABC234", name: "kiqwea", ely: null },
  friends: [
    friend("1", "Steve", playing("Minecraft 1.21.4 · Fabric")),
    friend("2", "Alex", playing("Cobblemon", "play.example.com")),
    friend("3", "Marina", online),
    friend("4", "Dimon", online),
    friend("5", "Notch", { lastSeen: ago(25) }),
    friend("6", "Herobrine", { lastSeen: ago(60 * 30) }),
    friend("7", "Kirill", { status: "pending", incoming: true }),
    friend("8", "Sonya", { status: "pending" }),
  ],
  invites: [
    { id: "i1", fromId: "3", toId: "me", kind: "pack", packCode: PACK_CODE, server: null, createdAt: ago(2), incoming: true },
    { id: "i2", fromId: "2", toId: "me", kind: "server", packCode: PACK_CODE, server: "play.example.com", createdAt: ago(3), incoming: true },
  ],
};

export function demoApi(apply: (s: Snapshot) => void): FriendsApi {
  const change = (patch: Partial<Snapshot>) => {
    snap = { ...snap, ...patch };
    apply(snap);
  };
  const me = () => snap.me!;
  return {
    state: async () => snap,
    refresh: async () => snap,
    signIn: async () => me(),
    setName: async (name) => {
      change({ me: { ...me(), name } });
      return me();
    },
    add: async (code) => {
      const id = String(snap.friends.length + 1);
      change({ friends: [...snap.friends, friend(id, code.toUpperCase(), { status: "pending" })] });
      return { id, name: code.toUpperCase(), status: "pending" };
    },
    accept: async (userId) =>
      change({ friends: snap.friends.map((f) => (f.id === userId ? { ...f, status: "accepted", ...online } : f)) }),
    remove: async (userId) => change({ friends: snap.friends.filter((f) => f.id !== userId) }),
    sendPack: async (to, packCode) => {
      const id = `out${snap.invites.length + 1}-${to}`;
      change({ invites: [...snap.invites, { id, fromId: "me", toId: to, kind: "pack", packCode, server: null, createdAt: ago(0), incoming: false }] });
      return id;
    },
    sendServer: async (to, server, packCode) => {
      const id = `out${snap.invites.length + 1}-${to}`;
      change({ invites: [...snap.invites, { id, fromId: "me", toId: to, kind: "server", packCode, server, createdAt: ago(0), incoming: false }] });
      return id;
    },
    answerInvite: async (inviteId) => change({ invites: snap.invites.filter((i) => i.id !== inviteId) }),
    cancelInvite: async (inviteId) => change({ invites: snap.invites.filter((i) => i.id !== inviteId) }),
    // Первая привязка находит «старый» аккаунт, чтобы было видно окно переноса.
    linkEly: async () => ({ status: "elsewhere", elyName: "kiqwea", name: "kiqwea (старый ПК)", friendCode: "HEARTH-QWE789" }),
    restoreEly: async () => {
      change({ me: { ...me(), name: "kiqwea (старый ПК)", friendCode: "HEARTH-QWE789", ely: "kiqwea" } });
      return me();
    },
    unlinkEly: async () => {
      change({ me: { ...me(), ely: null } });
      return me();
    },
  };
}
