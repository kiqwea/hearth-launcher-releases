// Проверка на настоящем проекте Supabase: правила доступа и приватные каналы Realtime.
//
//   $env:HEARTH_SUPABASE_URL = "https://<проект>.supabase.co"
//   $env:HEARTH_SUPABASE_ANON_KEY = "<publishable-ключ sb_publishable_…>"
//   deno run --config supabase/deno.json --allow-env --allow-net=registry.npmjs.org,<проект>.supabase.co supabase/tests/live.ts
//
// Заводит трёх анонимных пользователей, гоняет сценарий и в конце удаляет их (delete_account).
// Ключ service_role не нужен и не используется.

import { createClient, type SupabaseClient } from "npm:@supabase/supabase-js@2";

const url = Deno.env.get("HEARTH_SUPABASE_URL");
const key = Deno.env.get("HEARTH_SUPABASE_ANON_KEY");
if (!url || !key) {
  console.error("Нужны HEARTH_SUPABASE_URL и HEARTH_SUPABASE_ANON_KEY");
  Deno.exit(2);
}

let failed = 0;
let passed = 0;
function check(name: string, cond: boolean, detail?: unknown) {
  if (cond) {
    passed++;
    console.log(`✓ ${name}`);
  } else {
    failed++;
    console.log(`✗ ${name}`, detail ?? "");
  }
}

function client(): SupabaseClient {
  return createClient(url!, key!, { auth: { persistSession: false, autoRefreshToken: false } });
}

type User = { sb: SupabaseClient; id: string; code: string };

async function signUp(name: string): Promise<User> {
  const sb = client();
  const { data, error } = await sb.auth.signInAnonymously({ options: { data: { name } } });
  if (error || !data.user) throw new Error(`вход: ${error?.message}`);
  const { data: p, error: e2 } = await sb.from("profiles").select("friend_code").eq("id", data.user.id).single();
  if (e2) throw new Error(`профиль: ${e2.message}`);
  // токен для приватных каналов
  await sb.realtime.setAuth(data.session!.access_token);
  return { sb, id: data.user.id, code: p.friend_code };
}

type Msg = { event: string; payload: Record<string, unknown> };

/** Подписаться на приватный канал topic. Возвращает статус подписки и копилку событий. */
function listen(sb: SupabaseClient, topic: string): Promise<{ status: string; got: Msg[]; close: () => void }> {
  const got: Msg[] = [];
  const ch = sb.channel(topic, { config: { private: true } });
  ch.on("broadcast", { event: "*" }, (m) => got.push({ event: m.event, payload: m.payload }));
  return new Promise((resolve) => {
    let done = false;
    const finish = (status: string) => {
      if (done) return;
      done = true;
      resolve({ status, got, close: () => sb.removeChannel(ch) });
    };
    ch.subscribe((status, err) => {
      if (status !== "SUBSCRIBED") console.log(`  канал ${topic.slice(0, 13)}…: ${status} ${err?.message ?? ""}`);
      finish(status);
    });
    setTimeout(() => finish("TIMEOUT"), 10_000);
  });
}

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
async function waitFor(cond: () => boolean, ms = 5000) {
  const end = Date.now() + ms;
  while (!cond() && Date.now() < end) await sleep(100);
  return cond();
}

const anon = client();
const A = await signUp("Тест А");
const B = await signUp("Тест Б");
const C = await signUp("Тест В");

try {
  // ── без входа ничего ──
  {
    const { data, error } = await anon.from("profiles").select("*");
    check("anon: профили закрыты", !!error || (data?.length ?? 0) === 0, { data, error });
    const r = await anon.rpc("send_friend_request", { code: A.code });
    check("anon: функции закрыты", !!r.error, r);
  }

  // ── прямая запись ──
  {
    const r1 = await A.sb.from("friendships").insert({ user_a: A.id, user_b: B.id, requested_by: A.id, status: "accepted" });
    check("insert в friendships запрещён", !!r1.error, r1);
    const r2 = await A.sb.from("profiles").update({ name: "взлом" }).eq("id", B.id).select();
    check("update чужого профиля запрещён", !!r2.error || (r2.data?.length ?? 0) === 0, r2);
    const r3 = await A.sb.from("presence").upsert({ user_id: A.id, online: true });
    check("запись в presence запрещена", !!r3.error, r3);
    const r4 = await A.sb.from("invites").insert({ from_id: A.id, to_id: B.id, kind: "pack", pack_code: "HEARTHPACK1:x" });
    check("insert в invites запрещён", !!r4.error, r4);
    const r5 = await A.sb.schema("private" as "public").from("rate_events").select("*");
    check("схема private не открыта", !!r5.error, r5);
  }

  // ── каналы ──
  const bInbox = await listen(B.sb, `user:${B.id}`);
  check("B входит в свой канал", bInbox.status === "SUBSCRIBED", bInbox.status);
  const aInbox = await listen(A.sb, `user:${A.id}`);
  check("A входит в свой канал", aInbox.status === "SUBSCRIBED", aInbox.status);
  const spy = await listen(C.sb, `user:${B.id}`);
  check("C не входит в канал B", spy.status !== "SUBSCRIBED", spy.status);
  spy.close();

  // C пытается слать в канал B через broadcast REST и через публичный канал с тем же именем
  {
    const ch = C.sb.channel(`user:${B.id}`, { config: { private: true } });
    await ch.send({ type: "broadcast", event: "invite", payload: { id: "поддельное" } });
    C.sb.removeChannel(ch);
    const pubCh = C.sb.channel(`user:${B.id}`);
    const pubStatus = await new Promise<string>((res) => {
      pubCh.subscribe((s) => res(s));
      setTimeout(() => res("TIMEOUT"), 10_000);
    });
    if (pubStatus === "SUBSCRIBED") {
      await pubCh.send({ type: "broadcast", event: "invite", payload: { id: "поддельное" } });
    }
    check("публичные каналы выключены в настройках", pubStatus !== "SUBSCRIBED", pubStatus);
    C.sb.removeChannel(pubCh);
    await sleep(1500);
    check("поддельное событие не дошло до B", !bInbox.got.some((m) => m.payload?.id === "поддельное"), bInbox.got);
  }

  // ── заявка и дружба ──
  {
    const r = await A.sb.rpc("send_friend_request", { code: B.code });
    check("заявка A→B", r.data?.status === "pending", r);
    check("B получил friend_request", await waitFor(() => bInbox.got.some((m) => m.event === "friend_request")), bInbox.got);
    const nf = await A.sb.rpc("send_friend_request", { code: "HEARTH-ZZZZZZ" });
    check("неизвестный код → null", !nf.error && nf.data === null, nf);

    const cSees = await C.sb.from("profiles").select("id");
    check("C видит только себя", cSees.data?.length === 1, cSees);
    const cFr = await C.sb.from("friendships").select("*");
    check("C не видит чужие заявки", cFr.data?.length === 0, cFr);
    const steal = await C.sb.rpc("accept_friend_request", { other: A.id });
    check("C не принимает чужую заявку", steal.error?.message === "not_found", steal);

    const acc = await B.sb.rpc("accept_friend_request", { other: A.id });
    check("B принимает", !acc.error, acc);
    check("A получил friend_accepted", await waitFor(() => aInbox.got.some((m) => m.event === "friend_accepted")), aInbox.got);
    const list = await A.sb.from("friend_list").select("*");
    check("friend_list у A", list.data?.length === 1 && list.data[0].status === "accepted", list);
  }

  // ── статус ──
  {
    const r = await A.sb.rpc("set_status", { p_activity: "playing", p_game: "Fabric 1.21.1", p_server: "mc.example.org" });
    check("set_status", !r.error, r);
    check("B получил status",
      await waitFor(() => bInbox.got.some((m) => m.event === "status" && m.payload.server === "mc.example.org")), bInbox.got);
    const cSees = await C.sb.from("presence").select("*").eq("user_id", A.id);
    check("C не видит статус A", cSees.data?.length === 0, cSees);
    const bSees = await B.sb.from("friend_list").select("online, game, server").eq("id", A.id).single();
    check("B видит A в игре", bSees.data?.online === true && bSees.data?.game === "Fabric 1.21.1", bSees);
  }

  // ── приглашения ──
  {
    const bad = await A.sb.rpc("send_invite", { p_to: C.id, p_kind: "pack", p_pack_code: "HEARTHPACK1:abc" });
    check("приглашение не другу запрещено", bad.error?.message === "not_friends", bad);
    const inv = await A.sb.rpc("send_invite", { p_to: B.id, p_kind: "pack", p_pack_code: "HEARTHPACK1:abc" });
    check("приглашение другу", !inv.error && typeof inv.data === "string", inv);
    check("B получил invite", await waitFor(() => bInbox.got.some((m) => m.event === "invite" && m.payload.id === inv.data)), bInbox.got);
    const cSees = await C.sb.from("invites").select("*");
    check("C не видит приглашение", cSees.data?.length === 0, cSees);
    const cAns = await C.sb.rpc("answer_invite", { p_id: inv.data, p_accept: true });
    check("C не отвечает на чужое", cAns.error?.message === "not_found", cAns);
    const ans = await B.sb.rpc("answer_invite", { p_id: inv.data, p_accept: true });
    check("B отвечает", !ans.error, ans);
    check("A получил invite_answered", await waitFor(() => aInbox.got.some((m) => m.event === "invite_answered")), aInbox.got);
  }

  // ── удаление друга ──
  {
    const r = await B.sb.rpc("remove_friend", { other: A.id });
    check("B удаляет A", !r.error, r);
    check("A получил friend_removed", await waitFor(() => aInbox.got.some((m) => m.event === "friend_removed")), aInbox.got);
    const aSees = await A.sb.from("profiles").select("id");
    check("A больше не видит B", aSees.data?.length === 1, aSees);
  }

  aInbox.close();
  bInbox.close();
} finally {
  for (const u of [A, B, C]) {
    const r = await u.sb.rpc("delete_account");
    if (r.error) console.log(`не удалось удалить тестового пользователя: ${r.error.message}`);
  }
  for (const u of [A, B, C, { sb: anon }]) u.sb.realtime.disconnect();
}

console.log(`\n${passed} проверок прошло, ${failed} не прошло`);
Deno.exit(failed ? 1 : 0);
