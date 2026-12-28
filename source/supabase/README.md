# Supabase для «Друзей»

Бесплатный проект Supabase — точка встречи лаунчеров: профили, дружба, статусы, приглашения.
Лаунчер знает только URL проекта и публичный ключ (publishable), вся защита — в
[migrations/0001_friends.sql](migrations/0001_friends.sql). Секретный ключ (`sb_secret_…`,
он же `service_role`) не нужен ни лаунчеру, ни тестам и не должен попасть в репозиторий.

Адрес и публичный ключ рабочего проекта записаны в `crates/hearth-core/src/friends/supabase.rs`.
Для своей версии лаунчера и для тестов заведите свой проект.

## Настройка проекта (один раз)

1. https://supabase.com → **New project**. Регион Central EU (Frankfurt). Пароль базы
   сгенерировать (лаунчеру не нужен, сбросить можно в Database Settings).
   **Enable Data API** — включено; «Grant API access to new tables automatically» — выключено
   (миграция сама выдаёт права только на то, что нужно).
2. **Authentication → Sign In / Providers**: включить **Allow anonymous sign-ins**, Save changes.
3. **Realtime → Settings**: выключить **Allow public access to channels** (остаются только
   приватные каналы, их пускают правила из миграции), Save changes.
4. **SQL Editor → New query**: вставить весь `migrations/0001_friends.sql`, **Run**. На
   предупреждение о destructive operations (это `drop ... if exists`) — Run query.
   Запускать можно повторно, например после исправлений.
5. **SQL Editor → New query**: так же весь `migrations/0002_ely.sql` (привязка Ely.by). Он
   включает расширение `http` (база сама спрашивает у Ely.by `hasJoined`); если **Run** ругается
   на расширение, включить **http** в Database → Extensions и запустить ещё раз.
6. **SQL Editor → New query**: весь `migrations/0003_ping.sql` (пинг, чтобы проект не засыпал).
7. **Project Settings → API Keys**: Project URL и **Publishable key** (`sb_publishable_…`).
   Legacy anon-ключи Supabase отключает в 2027 году, их не берём.

Первое подключение к Realtime сразу после настройки может получить `Unauthorized` и пройти
со второй попытки: клиент должен повторять вход в канал.

## Чтобы проект не засыпал

Бесплатный проект Supabase останавливается после недели без запросов к базе, и «Друзья»
перестают работать у всех. Поэтому раз в день GitHub Actions
(`supabase-ping.yml`) зовёт `public.ping()` из
`0003_ping.sql` — единственную функцию, открытую без входа; она только отвечает `"ok"`.

- Проверить сейчас: `gh workflow run supabase-ping.yml`, результат — `gh run list -w supabase-ping.yml`.
- Упавший запуск GitHub присылает письмом. Если проект всё же остановлен: supabase.com →
  проект → **Restore project** (доступно 90 дней), данные и ключи остаются прежними.
- При переезде на другой проект поменять URL и ключ в workflow и в
  `crates/hearth-core/src/friends/supabase.rs`.

## Проверка

Локально, без проекта (Postgres в WASM с подделкой Supabase):

```powershell
deno run --config supabase/deno.json --allow-read --allow-env --allow-net=registry.npmjs.org supabase/tests/local.ts
```

Клиент лаунчера на Rust на настоящем проекте (два анонимных пользователя, в конце удаляются):

```powershell
cargo run -p hearth-core --example friends_live
```

Привязка Ely.by и восстановление на настоящих Supabase и Ely.by (нужен вход в Ely.by в
лаунчере; три анонимных пользователя, в конце удаляются; уже привязанный настоящий аккаунт
не трогает):

```powershell
cargo run -p hearth-core --example ely_live
```

На настоящем проекте, включая Realtime (создаёт и удаляет трёх анонимных пользователей):

```powershell
$env:HEARTH_SUPABASE_URL = "https://<проект>.supabase.co"; $env:HEARTH_SUPABASE_ANON_KEY = "<publishable-ключ>"; deno run --config supabase/deno.json --allow-env --allow-net=registry.npmjs.org,<проект>.supabase.co supabase/tests/live.ts
```

## Что лежит в базе

| Таблица | Кто читает | Как меняется |
|---|---|---|
| `profiles` (id, `friend_code` HEARTH-XXXXXX, name) | сам и те, с кем есть заявка или дружба | создаётся при входе, имя — `set_name` |
| `friendships` (пара user_a < user_b, pending/accepted) | оба участника | `send_friend_request`, `accept_friend_request`, `remove_friend` |
| `presence` (online, activity, game, server, last_seen) | сам и друзья | `set_status` (сердцебиение раз в минуту), `go_offline` |
| `invites` (pack / server, код сборки, адрес) | отправитель и получатель | `send_invite`, `answer_invite`, `cancel_invite` |
| `friend_list` (вид) | друзья и заявки текущего пользователя со статусами | — |

Напрямую в таблицы писать нельзя никому: только функции, и каждая проверяет, кто зовёт.

## Ely.by (0002_ely.sql)

Привязка нужна, чтобы восстановить аккаунт на другом компьютере. Владение аккаунтом Ely.by база
проверяет так же, как сервер Minecraft: `ely_challenge()` выдаёт разовый serverId (40 hex, живёт
2 минуты), лаунчер делает `join` на `account.ely.by/api/minecraft/session/join` своим ключом,
`ely_link(ник)` — база сама спрашивает `hasJoined` у Ely.by и узнаёт uuid. Ключ Ely.by в базу не
попадает. Всё в схеме `private` (клиенту закрыто): `ely_links` (аккаунт ↔ uuid Ely.by, один к
одному), `ely_challenges`, `ely_proofs` (подтверждение на 10 минут для восстановления).

| Функция | Что делает |
|---|---|
| `ely_challenge()` → text | разовый serverId (10 в час) |
| `ely_link(p_username)` → jsonb | `{status: linked, ely_name}`, `{status: elsewhere, ely_name, name, friend_code}` (привязан к другому аккаунту) или `{status: ely_not_verified \| ely_unavailable}` (10 в час) |
| `ely_restore()` | после `elsewhere`: код друга, имя, дружбы и приглашения старого аккаунта — себе, старый удаляется |
| `ely_status()` → text | ник привязанного Ely.by или null |
| `ely_unlink()` | отвязать |

События: `friend_moved` `{from, to}` — друзьям и заявкам восстановленного (перечитать список),
`account_moved` `{}` — старому аккаунту перед удалением (лаунчер выходит). Ошибка
`ely_not_verified` бросается и из `ely_restore` (нет свежего подтверждения).
«В сети» = `online` и `last_seen` свежее 150 секунд. Приглашение действует сутки,
через неделю удаляется.

Ограничения: 20 заявок в час (неудачные коды тоже считаются), 300 друзей и заявок,
20 приглашений за 10 минут, не больше 5 висящих приглашений одному другу,
30 смен статуса в минуту, 10 смен имени в час.

## Realtime

Каждый слушает свой приватный канал `user:<свой id>`; чужой канал не пускает, писать в
каналы клиенты не могут. События (полезная нагрузка — подсказка, правда лежит в таблицах,
после переподключения лаунчер перечитывает их):

| Событие | Кому | Данные |
|---|---|---|
| `friend_request` | получателю заявки | `{from}` |
| `friend_accepted` | отправителю заявки | `{by}` |
| `friend_removed` | второму (отказ, отзыв, удаление, удаление аккаунта) | `{by}` |
| `status` | всем друзьям, только при смене | `{user_id, online, activity, game, server, last_seen}` |
| `invite` | получателю | `{id, from, kind}` |
| `invite_answered` | отправителю | `{id, accepted}` |
| `invite_cancelled` | получателю | `{id}` |

Ошибки функций — исключение с сообщением-ключом: `not_signed_in`, `self`,
`already_friends`, `request_exists`, `not_friends`, `not_found`, `expired`,
`rate_limited`, `too_many_friends`, `target_full`, `too_many_invites`, `bad_input`, `ely_not_verified`.
`send_friend_request` с неизвестным кодом возвращает `null`, а не ошибку.
