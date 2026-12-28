// Локальная проверка правил доступа без проекта Supabase: настоящий Postgres (PGlite),
// поверх него подделка Supabase (supabase_stub.sql) и наша миграция.
//
//   deno run --config supabase/deno.json --allow-read --allow-env --allow-net=registry.npmjs.org supabase/tests/local.ts
//
// Проверяет, что чужое не читается и не пишется, и что функции делают то, что обещают.
// Как ведёт себя сам Realtime (вход в канал, доставка), проверяет live.ts на настоящем проекте.

import { PGlite } from "npm:@electric-sql/pglite@0.3";

const here = new URL(".", import.meta.url);
const stub = await Deno.readTextFile(new URL("supabase_stub.sql", here));
const migration = await Deno.readTextFile(new URL("../migrations/0001_friends.sql", here));
// В PGlite нет расширения http: вместо него подделка из supabase_stub.sql.
const elyMigration = (await Deno.readTextFile(new URL("../migrations/0002_ely.sql", here)))
  .split("\n").filter((l) => !l.includes("hearth:local-skip")).join("\n");

const pingMigration = await Deno.readTextFile(new URL("../migrations/0003_ping.sql", here));

const db = new PGlite();
await db.exec(stub);
await db.exec(migration);
await db.exec(migration); // повторный запуск должен проходить
await db.exec(elyMigration);
await db.exec(elyMigration);
await db.exec(pingMigration);
await db.exec(pingMigration);

let failed = 0;
let passed = 0;
function check(name: string, cond: boolean, detail?: unknown) {
  if (cond) {
    passed++;
  } else {
    failed++;
    console.log(`✗ ${name}`, detail ?? "");
  }
}

type Row = Record<string, unknown>;

/** Выполнить запрос от имени пользователя (uid) или anon (null). */
async function as(uid: string | null, sql: string, params: unknown[] = []): Promise<Row[]> {
  await db.exec(`select set_config('request.jwt.claim.sub', '${uid ?? ""}', false)`);
  await db.exec(`set role ${uid ? "authenticated" : "anon"}`);
  try {
    const r = await db.query<Row>(sql, params);
    return r.rows;
  } finally {
    await db.exec(`reset role; select set_config('request.jwt.claim.sub', '', false); select set_config('realtime.topic', '', false)`);
  }
}

/** Ждём ошибку, в тексте которой есть expect. */
async function denied(name: string, uid: string | null, sql: string, params: unknown[] = [], expect = "") {
  try {
    const rows = await as(uid, sql, params);
    check(name, false, `ожидалась ошибка «${expect}», а вернулось ${JSON.stringify(rows)}`);
  } catch (e) {
    const msg = (e as Error).message;
    check(name, msg.includes(expect), `ошибка «${msg}», ожидалась «${expect}»`);
  }
}

async function admin(sql: string, params: unknown[] = []): Promise<Row[]> {
  return (await db.query<Row>(sql, params)).rows;
}

/** Сколько событий event лежит в личном канале uid (смотрим глазами самого uid, через RLS). */
async function inbox(uid: string, event: string): Promise<Row[]> {
  await db.exec(`select set_config('realtime.topic', 'user:${uid}', false)`);
  await db.exec(`select set_config('request.jwt.claim.sub', '${uid}', false)`);
  await db.exec(`set role authenticated`);
  try {
    return (await db.query<Row>(
      `select payload from realtime.messages where topic = $1 and event = $2 order by id`,
      [`user:${uid}`, event],
    )).rows;
  } finally {
    await db.exec(`reset role; select set_config('realtime.topic', '', false)`);
  }
}

const A = crypto.randomUUID();
const B = crypto.randomUUID();
const C = crypto.randomUUID();
const D = crypto.randomUUID();
const E = crypto.randomUUID();

// ── профили появляются сами ──
await admin(`insert into auth.users (id, raw_user_meta_data) values
  ($1, '{"name":"Алиса"}'), ($2, '{"name":"  Боб\\n"}'), ($3, '{}'),
  ($4, $6), ($5, '{"name":"Ева"}')`,
  [A, B, C, D, E, JSON.stringify({ name: "Д".repeat(40) })]);

const profiles = await admin(`select id, name, friend_code from public.profiles`);
const prof = (id: string) => profiles.find((p) => p.id === id)!;
check("профили созданы", profiles.length === 5, profiles);
check("имя очищено", prof(B).name === "Боб", prof(B).name);
check("имя по умолчанию", prof(C).name === "Игрок", prof(C).name);
check("имя обрезано до 32", (prof(D).name as string).length === 32, prof(D).name);
check("коды вида HEARTH-XXXXXX",
  profiles.every((p) => /^HEARTH-[A-HJ-NP-Z2-9]{6}$/.test(p.friend_code as string)), profiles);
const code = (id: string) => prof(id).friend_code as string;

// ── anon не может ничего ──
await denied("anon: профили", null, `select * from public.profiles`, [], "permission denied");
await denied("anon: friend_list", null, `select * from public.friend_list`, [], "permission denied");
await denied("anon: заявка", null, `select public.send_friend_request($1)`, [code(A)], "permission denied");
await denied("anon: статус", null, `select public.set_status('online')`, [], "permission denied");

// ── прямая запись запрещена ──
await denied("insert в friendships", A,
  `insert into public.friendships (user_a, user_b, requested_by, status) values (least($1::uuid,$2::uuid), greatest($1::uuid,$2::uuid), $1, 'accepted')`,
  [A, B], "permission denied");
await denied("update чужого профиля", A, `update public.profiles set name = 'взлом' where id = $1`, [B], "permission denied");
await denied("update своего профиля напрямую", A, `update public.profiles set friend_code = 'HEARTH-AAAAAA' where id = $1`, [A], "permission denied");
await denied("insert в presence", A, `insert into public.presence (user_id, online) values ($1, true)`, [B], "permission denied");
await denied("insert в invites", A,
  `insert into public.invites (from_id, to_id, kind, pack_code) values ($1, $2, 'pack', 'HEARTHPACK1:x')`, [A, B], "permission denied");
await denied("delete из profiles", A, `delete from public.profiles where id = $1`, [B], "permission denied");
await denied("журнал частоты закрыт", A, `select * from private.rate_events`, [], "permission denied");
await denied("служебная notify закрыта", A, `select private.notify($1, 'invite', '{}')`, [B], "permission denied");
await denied("служебная hit_rate закрыта", A, `select private.hit_rate('x', 1, '1 hour')`, [], "permission denied");
await denied("служебная new_friend_code закрыта", A, `select private.new_friend_code()`, [], "permission denied");

// broadcast в чужой канал: realtime.send глотает ошибку, поэтому смотрим, что сообщение не появилось
await as(C, `select realtime.send('{"x":1}', 'invite', $1, true)`, [`user:${B}`]);
const fake = await admin(`select * from realtime.messages where topic = $1`, [`user:${B}`]);
check("клиент не пишет в чужой канал", fake.length === 0, fake);
await denied("insert в realtime.messages", C,
  `insert into realtime.messages (topic, extension, event, payload, private) values ($1, 'broadcast', 'invite', '{}', true)`,
  [`user:${B}`], "row-level security");

// ── свой профиль виден, чужой нет ──
check("A видит только себя", (await as(A, `select id from public.profiles`)).length === 1);
check("A не находит B по коду через select",
  (await as(A, `select id from public.profiles where friend_code = $1`, [code(B)])).length === 0);

// ── заявки ──
const req = await as(A, `select public.send_friend_request($1) as r`, [` ${code(B).toLowerCase()} `]);
check("заявка A→B", (req[0].r as Row)?.status === "pending" && (req[0].r as Row)?.name === "Боб", req);
await denied("повторная заявка", A, `select public.send_friend_request($1)`, [code(B)], "request_exists");
await denied("заявка себе", A, `select public.send_friend_request($1)`, [code(A)], "self");
check("неизвестный код → null",
  (await as(A, `select public.send_friend_request('HEARTH-ZZZZZZ') as r`))[0].r === null);

check("B видит A после заявки", (await as(B, `select id from public.profiles`)).length === 2);
check("C не видит ни A, ни B", (await as(C, `select id from public.profiles`)).length === 1);
check("C не видит заявку", (await as(C, `select * from public.friendships`)).length === 0);
check("C: friend_list пуст", (await as(C, `select * from public.friend_list`)).length === 0);
const bList = await as(B, `select * from public.friend_list`);
check("B: входящая заявка", bList.length === 1 && bList[0].incoming === true && bList[0].status === "pending", bList);
check("B: статус ещё не виден", bList[0].online === false && bList[0].activity === null, bList);

await denied("C принимает чужую заявку", C, `select public.accept_friend_request($1)`, [A], "not_found");
await denied("A принимает свою же заявку", A, `select public.accept_friend_request($1)`, [B], "not_found");
await denied("C удаляет чужую дружбу", C, `select public.remove_friend($1)`, [A], "not_found");

check("B получил friend_request", (await inbox(B, "friend_request")).length === 1);
check("C не читает канал B", (await (async () => {
  await db.exec(`select set_config('realtime.topic', 'user:${B}', false)`);
  return await as(C, `select * from realtime.messages where topic = $1`, [`user:${B}`]);
})()).length === 0);

await as(B, `select public.accept_friend_request($1)`, [A]);
check("A получил friend_accepted", (await inbox(A, "friend_accepted")).length === 1);
const aList = await as(A, `select * from public.friend_list`);
check("A и B друзья", aList.length === 1 && aList[0].status === "accepted" && aList[0].id === B, aList);
await denied("заявка уже другу", A, `select public.send_friend_request($1)`, [code(B)], "already_friends");

// встречная заявка сразу даёт дружбу
await as(C, `select public.send_friend_request($1)`, [code(D)]);
const mutual = await as(D, `select public.send_friend_request($1) as r`, [code(C)]);
check("встречная заявка = дружба", (mutual[0].r as Row)?.status === "accepted", mutual);

// ── статус ──
await as(A, `select public.set_status('playing', 'Fabric 1.21.1', 'mc.example.org:25565')`);
const seen = await as(B, `select * from public.presence where user_id = $1`, [A]);
check("B видит статус A", seen.length === 1 && seen[0].server === "mc.example.org:25565", seen);
check("C не видит статус A", (await as(C, `select * from public.presence where user_id = $1`, [A])).length === 0);
const bl = await as(B, `select * from public.friend_list where id = $1`, [A]);
check("friend_list: A играет", bl[0].online === true && bl[0].activity === "playing" && bl[0].game === "Fabric 1.21.1", bl);
check("B получил status", (await inbox(B, "status")).length === 1);
check("C не получил status A", (await inbox(C, "status")).length === 0);
await as(A, `select public.set_status('playing', 'Fabric 1.21.1', 'mc.example.org:25565')`);
check("сердцебиение без перемен не шлёт событие", (await inbox(B, "status")).length === 1);
await as(A, `select public.set_status('online', 'игнор', 'игнор.org')`);
const online = await as(B, `select * from public.presence where user_id = $1`, [A]);
check("online сбрасывает игру и сервер", online[0].game === null && online[0].server === null, online);
check("смена статуса шлёт событие", (await inbox(B, "status")).length === 2);
await denied("неизвестный статус", A, `select public.set_status('flying')`, [], "bad_input");
await denied("сервер с мусором", A, `select public.set_status('playing', 'x', 'evil;drop table')`, [], "bad_input");
await denied("игра с переводом строки", A, `select public.set_status('playing', E'a\\nb')`, [], "bad_input");
await denied("игра длиннее 64", A, `select public.set_status('playing', $1)`, ["x".repeat(65)], "bad_input");
await as(A, `select public.go_offline()`);
const off = await as(B, `select * from public.friend_list where id = $1`, [A]);
check("go_offline", off[0].online === false, off);
check("go_offline шлёт событие", (await inbox(B, "status")).length === 3);
await as(A, `select public.set_status('online')`);
await admin(`update public.presence set last_seen = now() - interval '10 minutes' where user_id = $1`, [A]);
const stale = await as(B, `select * from public.friend_list where id = $1`, [A]);
check("старое сердцебиение = не в сети", stale[0].online === false, stale);

// ── приглашения ──
await denied("приглашение не другу", A, `select public.send_invite($1, 'pack', 'HEARTHPACK1:abc')`, [C], "not_friends");
await denied("приглашение себе", A, `select public.send_invite($1, 'pack', 'HEARTHPACK1:abc')`, [A], "not_friends");
await denied("кривой код сборки", A, `select public.send_invite($1, 'pack', 'http://evil/x.jar')`, [B], "bad_input");
await denied("pack без кода", A, `select public.send_invite($1, 'pack')`, [B], "bad_input");
await denied("pack с сервером", A, `select public.send_invite($1, 'pack', 'HEARTHPACK1:abc', 'a.org')`, [B], "bad_input");
await denied("server без адреса", A, `select public.send_invite($1, 'server')`, [B], "bad_input");
await denied("неизвестный вид", A, `select public.send_invite($1, 'exe', 'HEARTHPACK1:abc')`, [B], "bad_input");

const inv1 = (await as(A, `select public.send_invite($1, 'pack', 'HEARTHPACK1:abc_-1') as id`, [B]))[0].id as string;
check("B получил invite", (await inbox(B, "invite")).some((m) => (m.payload as Row).id === inv1));
check("B видит приглашение", (await as(B, `select * from public.invites where id = $1`, [inv1])).length === 1);
check("C не видит приглашение", (await as(C, `select * from public.invites`)).length === 0);
await denied("C отвечает на чужое", C, `select public.answer_invite($1, true)`, [inv1], "not_found");
await denied("отправитель отвечает сам себе", A, `select public.answer_invite($1, true)`, [inv1], "not_found");
await denied("C отзывает чужое", C, `select public.cancel_invite($1)`, [inv1], "not_found");
await denied("получатель отзывает", B, `select public.cancel_invite($1)`, [inv1], "not_found");
await as(B, `select public.answer_invite($1, true)`, [inv1]);
check("A получил invite_answered", (await inbox(A, "invite_answered")).length === 1);
await denied("второй ответ", B, `select public.answer_invite($1, false)`, [inv1], "not_found");

const inv2 = (await as(A, `select public.send_invite($1, 'server', null, 'play.example.org') as id`, [B]))[0].id as string;
await as(A, `select public.cancel_invite($1)`, [inv2]);
check("B получил invite_cancelled", (await inbox(B, "invite_cancelled")).length === 1);

const inv3 = (await as(A, `select public.send_invite($1, 'server', 'HEARTHPACK1:x', '[::1]:25565') as id`, [B]))[0].id as string;
await admin(`update public.invites set created_at = now() - interval '2 days' where id = $1`, [inv3]);
await denied("просроченное приглашение", B, `select public.answer_invite($1, true)`, [inv3], "expired");

for (let i = 0; i < 5; i++) await as(A, `select public.send_invite($1, 'pack', 'HEARTHPACK1:abc')`, [B]);
await denied("не больше 5 висящих одному другу", A, `select public.send_invite($1, 'pack', 'HEARTHPACK1:abc')`, [B], "too_many_invites");

// ── ограничение частоты: неудачные коды тоже считаются ──
for (let i = 0; i < 20; i++) await as(E, `select public.send_friend_request('HEARTH-ZZZZZZ')`);
await denied("перебор кодов упирается в лимит", E, `select public.send_friend_request($1)`, [code(A)], "rate_limited");

// ── имя ──
await as(A, `select public.set_name('  Алиса 2  ')`);
check("set_name", (await as(A, `select name from public.profiles where id = $1`, [A]))[0].name === "Алиса 2");
await denied("пустое имя", A, `select public.set_name('   ')`, [], "bad_input");

// ── удаление друга ──
await as(B, `select public.remove_friend($1)`, [A]);
check("A получил friend_removed", (await inbox(A, "friend_removed")).length === 1);
check("A больше не видит B", (await as(A, `select id from public.profiles`)).length === 1);
check("A больше не видит статус B", (await as(A, `select * from public.presence where user_id = $1`, [B])).length === 0);
check("приглашения между ними удалены",
  (await admin(`select * from public.invites where (from_id = $1 and to_id = $2) or (from_id = $2 and to_id = $1)`, [A, B])).length === 0);
await denied("приглашение бывшему другу", A, `select public.send_invite($1, 'pack', 'HEARTHPACK1:abc')`, [B], "not_friends");

// ── удаление аккаунта ──
await as(C, `select public.delete_account()`);
check("аккаунт C удалён", (await admin(`select * from public.profiles where id = $1`, [C])).length === 0);
check("дружба C–D удалена", (await admin(`select * from public.friendships where user_a = $1 or user_b = $1`, [C])).length === 0);
check("D получил friend_removed", (await inbox(D, "friend_removed")).length === 1);
await denied("anon не удаляет аккаунт", null, `select public.delete_account()`, [], "permission denied");

// ───────────────────────── Ely.by (0002_ely.sql) ─────────────────────────

const ELY = "https://account.ely.by/api/minecraft/session/hasJoined";
const elyUrl = (nick: string, sid: string) => `${ELY}?username=${nick}&serverId=${sid}`;
const httpCalls = async () => Number((await admin(`select count(*)::int as n from extensions.http_calls`))[0].n);
const challenge = async (uid: string) => (await as(uid, `select public.ely_challenge() as s`))[0].s as string;
const link = async (uid: string, nick: string) => (await as(uid, `select public.ely_link($1) as r`, [nick]))[0].r as Row;
const elyStatus = async (uid: string) => (await as(uid, `select public.ely_status() as s`))[0].s;
/** Как будто лаунчер сделал join у Ely.by: hasJoined с этим serverId отдаст профиль. */
async function joined(nick: string, sid: string, elyId: string, status = 200) {
  await admin(`insert into extensions.http_mock (uri, status, content) values ($1, $2, $3)`,
    [elyUrl(nick, sid), status, JSON.stringify({ id: elyId.replaceAll("-", ""), name: nick, properties: [] })]);
}
async function newUser(name: string): Promise<string> {
  const id = crypto.randomUUID();
  await admin(`insert into auth.users (id, raw_user_meta_data) values ($1, $2)`, [id, JSON.stringify({ name })]);
  return id;
}
const codeOf = async (id: string) => (await admin(`select friend_code from public.profiles where id = $1`, [id]))[0]?.friend_code;

const F = await newUser("Фёдор");   // старый компьютер, привяжет Ely.by «Steve»
const G = await newUser("Гоша");    // друг F
const H = await newUser("Хома");    // F отправил ему заявку
const K = await newUser("Катя");    // прислала заявку F
const N = await newUser("Игрок");   // тот же человек на новом компьютере
const STEVE = crypto.randomUUID();

// ── закрыто для чужих ──
await denied("anon: ely_challenge", null, `select public.ely_challenge()`, [], "permission denied");
await denied("anon: ely_link", null, `select public.ely_link('Steve')`, [], "permission denied");
await denied("anon: ely_restore", null, `select public.ely_restore()`, [], "permission denied");
await denied("служебная ely_check закрыта", F, `select private.ely_check($1, 'Steve')`, [F], "permission denied");
await denied("привязки закрыты", F, `select * from private.ely_links`, [], "permission denied");
await denied("serverId закрыты", F, `select * from private.ely_challenges`, [], "permission denied");
await denied("подтверждения закрыты", F, `select * from private.ely_proofs`, [], "permission denied");
await denied("в привязки напрямую не пишется", F,
  `insert into private.ely_links (user_id, ely_uuid, ely_name) values ($1, $2, 'Steve')`, [F, STEVE], "permission denied");

// ── проверка у Ely.by ──
const s1 = await challenge(F);
check("serverId: 40 hex", /^[0-9a-f]{40}$/.test(s1), s1);
check("serverId каждый раз новый", (await challenge(F)) !== s1);
let calls = await httpCalls();
check("без join — не подтверждено", (await link(F, "Steve")).status === "ely_not_verified");
check("база спросила Ely.by", (await httpCalls()) === calls + 1);
calls = await httpCalls();
check("serverId одноразовый", (await link(F, "Steve")).status === "ely_not_verified");
check("без serverId Ely.by не спрашиваем", (await httpCalls()) === calls);
check("без ely_challenge — не подтверждено", (await link(K, "Steve")).status === "ely_not_verified");

await challenge(F);
calls = await httpCalls();
check("ник с мусором не уходит в адрес", (await link(F, "Steve&serverId=x")).status === "ely_not_verified");
check("…и Ely.by не спрашиваем", (await httpCalls()) === calls);

let sid = await challenge(F);
await admin(`insert into extensions.http_mock (uri, status) values ($1, null)`, [elyUrl("Steve", sid)]);
check("Ely.by не ответил", (await link(F, "Steve")).status === "ely_unavailable");
sid = await challenge(F);
await admin(`insert into extensions.http_mock (uri, status, content) values ($1, 500, 'oops')`, [elyUrl("Steve", sid)]);
check("Ely.by ответил 500", (await link(F, "Steve")).status === "ely_unavailable");
sid = await challenge(F);
await admin(`insert into extensions.http_mock (uri, status, content) values ($1, 200, '{"id":"../x","name":"Steve"}')`, [elyUrl("Steve", sid)]);
check("кривой uuid от Ely.by", (await link(F, "Steve")).status === "ely_unavailable");

sid = await challenge(F);
await joined("Steve", sid, STEVE);
await admin(`update private.ely_challenges set created_at = now() - interval '3 minutes' where user_id = $1`, [F]);
check("старый serverId не годится", (await link(F, "Steve")).status === "ely_not_verified");

sid = await challenge(F);
await joined("Steve", sid, STEVE);
const linked = await link(F, "Steve");
check("привязано", linked.status === "linked" && linked.ely_name === "Steve", linked);
check("ely_status: Steve", (await elyStatus(F)) === "Steve");
check("у других ely_status пуст", (await elyStatus(G)) === null);
await denied("anon: ely_status", null, `select public.ely_status()`, [], "permission denied");

// ── у F друзья, заявки, приглашения ──
await as(F, `select public.send_friend_request($1)`, [await codeOf(G)]);
await as(G, `select public.accept_friend_request($1)`, [F]);
await as(F, `select public.send_friend_request($1)`, [await codeOf(H)]);
await as(K, `select public.send_friend_request($1)`, [await codeOf(F)]);
const invFG = (await as(F, `select public.send_invite($1, 'pack', 'HEARTHPACK1:abc') as id`, [G]))[0].id as string;
const invGF = (await as(G, `select public.send_invite($1, 'server', null, 'mc.example.org') as id`, [F]))[0].id as string;
await as(F, `select public.set_status('online')`);
const fCode = await codeOf(F);

// ── новый компьютер: тот же Ely.by уже привязан к F ──
await denied("восстановить без проверки", N, `select public.ely_restore()`, [], "ely_not_verified");
sid = await challenge(N);
await joined("Steve", sid, STEVE);
const found = await link(N, "Steve");
check("найден старый аккаунт", found.status === "elsewhere" && found.name === "Фёдор" && found.friend_code === fCode, found);
check("привязка не переехала сама", (await elyStatus(N)) === null && (await elyStatus(F)) === "Steve");
await denied("чужое подтверждение не годится", K, `select public.ely_restore()`, [], "ely_not_verified");

await as(N, `select public.ely_restore()`);
check("код друга перешёл", (await codeOf(N)) === fCode);
check("имя перешло", (await admin(`select name from public.profiles where id = $1`, [N]))[0].name === "Фёдор");
check("старый аккаунт удалён",
  (await admin(`select 1 from auth.users where id = $1`, [F])).length === 0 &&
  (await admin(`select 1 from public.profiles where id = $1`, [F])).length === 0);
check("привязка у нового", (await elyStatus(N)) === "Steve");
const nList = await as(N, `select id, status, incoming from public.friend_list order by name`);
const row = (id: string) => nList.find((r) => r.id === id);
check("дружба с G перешла", row(G)?.status === "accepted", nList);
check("исходящая заявка H перешла", row(H)?.status === "pending" && row(H)?.incoming === false, nList);
check("входящая заявка K перешла", row(K)?.status === "pending" && row(K)?.incoming === true, nList);
const gList = await as(G, `select id, name, status from public.friend_list`);
check("G видит нового с прежним именем", gList.length === 1 && gList[0].id === N && gList[0].name === "Фёдор", gList);
const invs = await admin(`select id, from_id, to_id from public.invites where id in ($1, $2)`, [invFG, invGF]);
check("приглашения перешли",
  invs.find((i) => i.id === invFG)?.from_id === N && invs.find((i) => i.id === invGF)?.to_id === N, invs);
check("G получил friend_moved", (await inbox(G, "friend_moved")).some((m) => (m.payload as Row).to === N));
check("H и K получили friend_moved", (await inbox(H, "friend_moved")).length === 1 && (await inbox(K, "friend_moved")).length === 1);
check("старому лаунчеру — account_moved",
  (await admin(`select 1 from realtime.messages where topic = $1 and event = 'account_moved'`, [`user:${F}`])).length === 1);
await denied("подтверждение одноразовое", N, `select public.ely_restore()`, [], "ely_not_verified");

// ── слияние с уже занятым новым аккаунтом ──
const P = await newUser("Паша");    // старый аккаунт с Ely.by «Alex»
const Q = await newUser("Кью");
const S = await newUser("Сеня");
const R = await newUser("Рома");    // новый аккаунт того же человека, уже что-то успел
const ALEX = crypto.randomUUID();
sid = await challenge(P);
await joined("Alex", sid, ALEX);
check("P привязал Alex", (await link(P, "Alex")).status === "linked");
await as(P, `select public.send_friend_request($1)`, [await codeOf(Q)]);
await as(Q, `select public.accept_friend_request($1)`, [P]);
await as(P, `select public.send_friend_request($1)`, [await codeOf(S)]);
await as(R, `select public.send_friend_request($1)`, [await codeOf(Q)]);     // R→Q висит
await as(S, `select public.send_friend_request($1)`, [await codeOf(R)]);     // S→R висит, а P→S встречная
await as(P, `select public.send_friend_request($1)`, [await codeOf(R)]);     // P и R знакомы друг с другом
sid = await challenge(R);
await joined("Alex", sid, ALEX);
check("R: найден P", (await link(R, "Alex")).status === "elsewhere");
await as(R, `select public.ely_restore()`);
const rList = await as(R, `select id, status from public.friend_list`);
const rRow = (id: string) => rList.find((r) => r.id === id);
check("заявка R→Q + дружба P–Q = дружба", rRow(Q)?.status === "accepted", rList);
check("встречные заявки S→R и P→S = дружба", rRow(S)?.status === "accepted", rList);
check("сам себе не друг", !rList.some((r) => r.id === R || r.id === P), rList);

// ── прочее ──
await as(N, `select public.ely_unlink()`);
check("отвязка", (await elyStatus(N)) === null);
sid = await challenge(G);
await joined("Steve", sid, STEVE);
check("после отвязки Steve свободен", (await link(G, "Steve")).status === "linked");

for (let i = 0; i < 8; i++) await link(H, "Steve");   // + 2 выше у других не в счёт
await link(H, "Steve");
await link(H, "Steve");
await denied("ely_link не чаще 10 раз в час", H, `select public.ely_link('Steve')`, [], "rate_limited");

await as(R, `select public.delete_account()`);
check("удаление аккаунта убирает привязку", (await admin(`select 1 from private.ely_links where ely_uuid = $1`, [ALEX])).length === 0);

// ── пинг (0003): открыт только anon ──
check("ping для anon", (await as(null, `select public.ping() as p`))[0].p === "ok");
await denied("ping не для вошедших", H, `select public.ping()`, [], "permission denied");

console.log(`\n${passed} проверок прошло, ${failed} не прошло`);
Deno.exit(failed ? 1 : 0);
