-- Hearth Launcher: друзья, статусы, приглашения.
--
-- Применять целиком в SQL Editor проекта Supabase (см. supabase/README.md).
-- Повторный запуск безопасен: таблицы не пересоздаются, функции и правила заменяются.
--
-- Устройство защиты:
--   * лаунчер знает только URL проекта и anon-ключ, поэтому вся защита здесь;
--   * таблицы клиенту доступны только на чтение, и только свои строки (RLS);
--   * всё, что меняет данные, идёт через функции public.* (security definer),
--     каждая сама проверяет, кто зовёт и имеет ли право;
--   * уведомления идут в приватный канал Realtime `user:<id>`, читать его может
--     только владелец, писать в него клиенты не могут вообще (только эти функции).
--
-- Ошибки: функции бросают исключение с кодом P0001 и сообщением-ключом
-- (not_signed_in, self, already_friends, request_exists, not_friends, not_found,
-- expired, rate_limited, too_many_friends, target_full, too_many_invites, bad_input).
-- Перевод на русский делает лаунчер.

create schema if not exists private;

-- ───────────────────────── таблицы ─────────────────────────

create table if not exists public.profiles (
  id          uuid primary key references auth.users(id) on delete cascade,
  friend_code text not null unique check (friend_code ~ '^HEARTH-[A-HJ-NP-Z2-9]{6}$'),
  name        text not null check (
                char_length(name) between 1 and 32
                and name = btrim(name)
                and name !~ '[[:cntrl:]]'),
  created_at  timestamptz not null default now()
);

-- Одна строка на пару: user_a < user_b, поэтому заявки A→B и B→A не задвоятся.
create table if not exists public.friendships (
  user_a       uuid not null references public.profiles(id) on delete cascade,
  user_b       uuid not null references public.profiles(id) on delete cascade,
  requested_by uuid not null,
  status       text not null default 'pending' check (status in ('pending', 'accepted')),
  created_at   timestamptz not null default now(),
  accepted_at  timestamptz,
  primary key (user_a, user_b),
  check (user_a < user_b),
  check (requested_by in (user_a, user_b))
);
create index if not exists friendships_user_b on public.friendships (user_b);

-- Статус. «В сети» = online и last_seen свежее 150 секунд (лаунчер шлёт сердцебиение раз в минуту).
create table if not exists public.presence (
  user_id   uuid primary key references public.profiles(id) on delete cascade,
  online    boolean not null default false,
  activity  text not null default 'online' check (activity in ('online', 'playing')),
  game      text check (game is null or (char_length(game) between 1 and 64 and game !~ '[[:cntrl:]]')),
  server    text check (server is null or (char_length(server) <= 255 and server ~ '^[A-Za-z0-9.:\[\]_-]+$')),
  last_seen timestamptz not null default now()
);

create table if not exists public.invites (
  id          uuid primary key default gen_random_uuid(),
  from_id     uuid not null references public.profiles(id) on delete cascade,
  to_id       uuid not null references public.profiles(id) on delete cascade,
  kind        text not null check (kind in ('pack', 'server')),
  pack_code   text check (pack_code is null or (char_length(pack_code) <= 32768
                and pack_code ~ '^HEARTHPACK[0-9]+:[A-Za-z0-9_-]+$')),
  server      text check (server is null or (char_length(server) <= 255
                and server ~ '^[A-Za-z0-9.:\[\]_-]+$')),
  status      text not null default 'pending' check (status in ('pending', 'accepted', 'declined')),
  created_at  timestamptz not null default now(),
  answered_at timestamptz,
  check (from_id <> to_id),
  check ((kind = 'pack' and pack_code is not null and server is null)
      or (kind = 'server' and server is not null))
);
create index if not exists invites_to on public.invites (to_id, created_at);
create index if not exists invites_from on public.invites (from_id, created_at);
create index if not exists invites_created on public.invites (created_at);

-- Журнал для ограничения частоты. Клиенту недоступен (схема private не открыта в API).
create table if not exists private.rate_events (
  user_id uuid not null references auth.users(id) on delete cascade,
  action  text not null,
  at      timestamptz not null default now()
);
create index if not exists rate_events_lookup on private.rate_events (user_id, action, at);

-- ───────────────────────── права на таблицы ─────────────────────────
-- Supabase по умолчанию выдаёт anon и authenticated всё на таблицы public.
-- Забираем: писать напрямую нельзя никому, читать может только вошедший (и только своё, см. RLS).

alter table public.profiles    enable row level security;
alter table public.friendships enable row level security;
alter table public.presence    enable row level security;
alter table public.invites     enable row level security;
alter table private.rate_events enable row level security;

revoke all on public.profiles, public.friendships, public.presence, public.invites from anon, authenticated;
grant select on public.profiles, public.friendships, public.presence, public.invites to authenticated;
revoke all on private.rate_events from anon, authenticated;

-- ───────────────────────── служебные функции ─────────────────────────

-- Заявка или дружба с other (в любом состоянии).
create or replace function private.knows(other uuid) returns boolean
language sql stable security definer set search_path = '' as $$
  select exists (
    select 1 from public.friendships
    where user_a = least((select auth.uid()), other)
      and user_b = greatest((select auth.uid()), other));
$$;

-- Подтверждённая дружба с other.
create or replace function private.are_friends(other uuid) returns boolean
language sql stable security definer set search_path = '' as $$
  select exists (
    select 1 from public.friendships
    where user_a = least((select auth.uid()), other)
      and user_b = greatest((select auth.uid()), other)
      and status = 'accepted');
$$;

create or replace function private.require_user() returns uuid
language plpgsql stable set search_path = '' as $$
declare me uuid := auth.uid();
begin
  if me is null then raise exception 'not_signed_in'; end if;
  return me;
end $$;

-- Не больше p_max действий p_action за p_window. Считает только состоявшиеся вызовы
-- (если функция дальше упадёт, запись откатится вместе с ней).
create or replace function private.hit_rate(p_action text, p_max int, p_window interval) returns void
language plpgsql security definer set search_path = '' as $$
declare
  me uuid := auth.uid();
  n  int;
begin
  delete from private.rate_events
   where user_id = me and action = p_action and at < now() - p_window;
  select count(*) into n from private.rate_events where user_id = me and action = p_action;
  if n >= p_max then raise exception 'rate_limited'; end if;
  insert into private.rate_events (user_id, action) values (me, p_action);
end $$;

-- Код друга: HEARTH- и 6 знаков из 32 (без I, O, 0, 1). 32^6 ≈ 10^9, перебором не найти.
create or replace function private.new_friend_code() returns text
language plpgsql volatile set search_path = '' as $$
declare
  alphabet constant text := 'ABCDEFGHJKLMNPQRSTUVWXYZ23456789';
  r    bytea := uuid_send(gen_random_uuid());  -- первые 6 байт случайны целиком
  code text  := 'HEARTH-';
begin
  for i in 0..5 loop
    code := code || substr(alphabet, (get_byte(r, i) % 32) + 1, 1);
  end loop;
  return code;
end $$;

-- Имя для показа: без управляющих символов, без пробелов по краям, до 32 знаков. Пустое → null.
create or replace function private.clean_name(raw text) returns text
language sql immutable set search_path = '' as $$
  select nullif(btrim(left(btrim(regexp_replace(coalesce(raw, ''), '[[:cntrl:]]', '', 'g')), 32)), '');
$$;

create or replace function private.clean_server(raw text) returns text
language plpgsql immutable set search_path = '' as $$
declare s text := nullif(btrim(coalesce(raw, '')), '');
begin
  if s is null then return null; end if;
  if char_length(s) > 255 or s !~ '^[A-Za-z0-9.:\[\]_-]+$' then raise exception 'bad_input'; end if;
  return s;
end $$;

-- Отправить событие в личный канал пользователя. realtime.send сам ловит свои ошибки,
-- так что сбой Realtime не ломает вызов.
create or replace function private.notify(target uuid, event text, payload jsonb) returns void
language sql security definer set search_path = '' as $$
  select realtime.send(payload, event, 'user:' || target::text, true);
$$;

create or replace function private.notify_friends(me uuid, event text, payload jsonb) returns void
language plpgsql security definer set search_path = '' as $$
declare fid uuid;
begin
  for fid in
    select case when user_a = me then user_b else user_a end
      from public.friendships
     where status = 'accepted' and (user_a = me or user_b = me)
  loop
    perform private.notify(fid, event, payload);
  end loop;
end $$;

create or replace function private.presence_json(p public.presence) returns jsonb
language sql stable set search_path = '' as $$
  select jsonb_build_object(
    'user_id', p.user_id,
    'online', p.online and p.last_seen > now() - interval '150 seconds',
    'activity', p.activity,
    'game', p.game,
    'server', p.server,
    'last_seen', p.last_seen);
$$;

-- ───────────────────────── профиль ─────────────────────────

-- Профиль появляется сам при входе (в том числе анонимном). Имя берётся из
-- options.data.name при signInAnonymously, иначе «Игрок».
create or replace function private.on_auth_user_created() returns trigger
language plpgsql security definer set search_path = '' as $$
begin
  for attempt in 1..10 loop
    begin
      insert into public.profiles (id, friend_code, name)
      values (new.id, private.new_friend_code(),
              coalesce(private.clean_name(new.raw_user_meta_data ->> 'name'), 'Игрок'));
      return new;
    exception when unique_violation then
      -- совпал код друга (почти невозможно): пробуем другой
      if exists (select 1 from public.profiles where id = new.id) then return new; end if;
    end;
  end loop;
  raise exception 'could not generate friend code';
end $$;

drop trigger if exists hearth_on_auth_user_created on auth.users;
create trigger hearth_on_auth_user_created
  after insert on auth.users
  for each row execute function private.on_auth_user_created();

create or replace function public.set_name(new_name text) returns void
language plpgsql security definer set search_path = '' as $$
declare
  me uuid := private.require_user();
  nm text := private.clean_name(new_name);
begin
  if nm is null then raise exception 'bad_input'; end if;
  perform private.hit_rate('set_name', 10, interval '1 hour');
  update public.profiles set name = nm where id = me;
end $$;

-- Удалить аккаунт со всеми данными. Друзьям уходит friend_removed.
create or replace function public.delete_account() returns void
language plpgsql security definer set search_path = '' as $$
declare
  me  uuid := private.require_user();
  fid uuid;
begin
  for fid in
    select case when user_a = me then user_b else user_a end
      from public.friendships where user_a = me or user_b = me
  loop
    perform private.notify(fid, 'friend_removed', jsonb_build_object('by', me));
  end loop;
  delete from auth.users where id = me;
end $$;

-- ───────────────────────── дружба ─────────────────────────

-- Заявка по коду друга. Возвращает {id, name, status} или null, если код не найден
-- (null, а не ошибка: так неудачные попытки тоже идут в счёт ограничения частоты).
-- Если встречная заявка уже есть, дружба сразу подтверждается.
create or replace function public.send_friend_request(code text) returns jsonb
language plpgsql security definer set search_path = '' as $$
declare
  me    uuid := private.require_user();
  other public.profiles;
  f     public.friendships;
  a     uuid;
  b     uuid;
begin
  perform private.hit_rate('friend_request', 20, interval '1 hour');

  select * into other from public.profiles where friend_code = upper(btrim(coalesce(code, '')));
  if not found then return null; end if;
  if other.id = me then raise exception 'self'; end if;

  a := least(me, other.id);
  b := greatest(me, other.id);
  select * into f from public.friendships where user_a = a and user_b = b for update;

  if found then
    if f.status = 'accepted' then raise exception 'already_friends'; end if;
    if f.requested_by = me then raise exception 'request_exists'; end if;
    update public.friendships set status = 'accepted', accepted_at = now()
     where user_a = a and user_b = b;
    perform private.notify(other.id, 'friend_accepted', jsonb_build_object('by', me));
    return jsonb_build_object('id', other.id, 'name', other.name, 'status', 'accepted');
  end if;

  if (select count(*) from public.friendships where user_a = me or user_b = me) >= 300 then
    raise exception 'too_many_friends';
  end if;
  if (select count(*) from public.friendships where user_a = other.id or user_b = other.id) >= 300 then
    raise exception 'target_full';
  end if;

  insert into public.friendships (user_a, user_b, requested_by) values (a, b, me)
  on conflict do nothing;
  if not found then raise exception 'request_exists'; end if;

  perform private.notify(other.id, 'friend_request', jsonb_build_object('from', me));
  return jsonb_build_object('id', other.id, 'name', other.name, 'status', 'pending');
end $$;

-- Принять входящую заявку от other.
create or replace function public.accept_friend_request(other uuid) returns void
language plpgsql security definer set search_path = '' as $$
declare me uuid := private.require_user();
begin
  update public.friendships set status = 'accepted', accepted_at = now()
   where user_a = least(me, other) and user_b = greatest(me, other)
     and status = 'pending' and requested_by <> me;
  if not found then raise exception 'not_found'; end if;
  perform private.notify(other, 'friend_accepted', jsonb_build_object('by', me));
end $$;

-- Отклонить входящую, отозвать исходящую или удалить друга. Приглашения между ними пропадают.
create or replace function public.remove_friend(other uuid) returns void
language plpgsql security definer set search_path = '' as $$
declare me uuid := private.require_user();
begin
  delete from public.friendships
   where user_a = least(me, other) and user_b = greatest(me, other);
  if not found then raise exception 'not_found'; end if;
  delete from public.invites
   where (from_id = me and to_id = other) or (from_id = other and to_id = me);
  perform private.notify(other, 'friend_removed', jsonb_build_object('by', me));
end $$;

-- ───────────────────────── статус ─────────────────────────

-- Сердцебиение и смена статуса. Звать раз в минуту и при каждой смене.
-- Друзьям событие status уходит только когда для них что-то поменялось.
create or replace function public.set_status(
  p_activity text default 'online', p_game text default null, p_server text default null)
returns void
language plpgsql security definer set search_path = '' as $$
declare
  me      uuid := private.require_user();
  old     public.presence;
  cur     public.presence;
  v_game   text := nullif(btrim(coalesce(p_game, '')), '');
  v_server text;
  changed  boolean;
begin
  if p_activity is null or p_activity not in ('online', 'playing') then raise exception 'bad_input'; end if;
  if p_activity = 'online' then
    v_game := null;  -- в лаунчере: игра и сервер не нужны
  else
    if v_game is not null and (char_length(v_game) > 64 or v_game ~ '[[:cntrl:]]') then
      raise exception 'bad_input';
    end if;
    v_server := private.clean_server(p_server);
  end if;

  select * into old from public.presence where user_id = me for update;
  changed := not found
          or not old.online
          or old.last_seen <= now() - interval '150 seconds'
          or old.activity is distinct from p_activity
          or old.game is distinct from v_game
          or old.server is distinct from v_server;

  insert into public.presence as p (user_id, online, activity, game, server, last_seen)
  values (me, true, p_activity, v_game, v_server, now())
  on conflict (user_id) do update
    set online = true, activity = excluded.activity, game = excluded.game,
        server = excluded.server, last_seen = now()
  returning * into cur;

  if changed then
    perform private.hit_rate('status', 30, interval '1 minute');
    perform private.notify_friends(me, 'status', private.presence_json(cur));
  end if;
end $$;

-- Выход из сети (закрытие лаунчера). Если лаунчер упал, друзья увидят «не в сети» через 150 секунд.
create or replace function public.go_offline() returns void
language plpgsql security definer set search_path = '' as $$
declare
  me  uuid := private.require_user();
  cur public.presence;
begin
  update public.presence set online = false, last_seen = now()
   where user_id = me and online
  returning * into cur;
  if found then
    perform private.notify_friends(me, 'status', private.presence_json(cur));
  end if;
end $$;

-- ───────────────────────── приглашения ─────────────────────────

-- Пригласить друга: kind 'pack' (pack_code обязателен) или 'server' (server обязателен,
-- pack_code по желанию: какая сборка нужна для сервера). Возвращает id приглашения.
create or replace function public.send_invite(
  p_to uuid, p_kind text, p_pack_code text default null, p_server text default null)
returns uuid
language plpgsql security definer set search_path = '' as $$
declare
  me     uuid := private.require_user();
  v_pack   text := nullif(btrim(coalesce(p_pack_code, '')), '');
  v_server text := private.clean_server(p_server);
  new_id   uuid;
begin
  if not private.are_friends(p_to) then raise exception 'not_friends'; end if;
  if p_kind is null or p_kind not in ('pack', 'server') then raise exception 'bad_input'; end if;
  if v_pack is not null and (char_length(v_pack) > 32768 or v_pack !~ '^HEARTHPACK[0-9]+:[A-Za-z0-9_-]+$') then
    raise exception 'bad_input';
  end if;
  if (p_kind = 'pack' and (v_pack is null or v_server is not null))
     or (p_kind = 'server' and v_server is null) then
    raise exception 'bad_input';
  end if;

  perform private.hit_rate('invite', 20, interval '10 minutes');
  if (select count(*) from public.invites
       where from_id = me and to_id = p_to and status = 'pending'
         and created_at > now() - interval '1 day') >= 5 then
    raise exception 'too_many_invites';
  end if;

  -- уборка: старые приглашения никому не нужны
  delete from public.invites where created_at < now() - interval '7 days';

  insert into public.invites (from_id, to_id, kind, pack_code, server)
  values (me, p_to, p_kind, v_pack, v_server)
  returning id into new_id;

  perform private.notify(p_to, 'invite', jsonb_build_object('id', new_id, 'from', me, 'kind', p_kind));
  return new_id;
end $$;

-- Ответить на приглашение (только получатель, только непросроченное: сутки).
create or replace function public.answer_invite(p_id uuid, p_accept boolean) returns void
language plpgsql security definer set search_path = '' as $$
declare
  me  uuid := private.require_user();
  inv public.invites;
begin
  select * into inv from public.invites
   where id = p_id and to_id = me and status = 'pending' for update;
  if not found then raise exception 'not_found'; end if;
  if inv.created_at <= now() - interval '1 day' then raise exception 'expired'; end if;

  update public.invites
     set status = case when coalesce(p_accept, false) then 'accepted' else 'declined' end,
         answered_at = now()
   where id = p_id;
  perform private.notify(inv.from_id, 'invite_answered',
    jsonb_build_object('id', p_id, 'accepted', coalesce(p_accept, false)));
end $$;

-- Отозвать своё неотвеченное приглашение.
create or replace function public.cancel_invite(p_id uuid) returns void
language plpgsql security definer set search_path = '' as $$
declare
  me uuid := private.require_user();
  to_user uuid;
begin
  delete from public.invites where id = p_id and from_id = me and status = 'pending'
  returning to_id into to_user;
  if not found then raise exception 'not_found'; end if;
  perform private.notify(to_user, 'invite_cancelled', jsonb_build_object('id', p_id));
end $$;

-- ───────────────────────── правила чтения (RLS) ─────────────────────────

drop policy if exists "hearth: свой профиль и знакомые" on public.profiles;
create policy "hearth: свой профиль и знакомые" on public.profiles
  for select to authenticated
  using (id = (select auth.uid()) or private.knows(id));

drop policy if exists "hearth: свои дружбы и заявки" on public.friendships;
create policy "hearth: свои дружбы и заявки" on public.friendships
  for select to authenticated
  using ((select auth.uid()) in (user_a, user_b));

drop policy if exists "hearth: свой статус и статусы друзей" on public.presence;
create policy "hearth: свой статус и статусы друзей" on public.presence
  for select to authenticated
  using (user_id = (select auth.uid()) or private.are_friends(user_id));

drop policy if exists "hearth: свои приглашения" on public.invites;
create policy "hearth: свои приглашения" on public.invites
  for select to authenticated
  using ((select auth.uid()) in (from_id, to_id));

-- Realtime: приватный канал user:<id> слушает только владелец. Правила на запись (insert)
-- нет, поэтому клиенты не могут слать broadcast ни в чей приватный канал, а presence
-- в приватных каналах тоже не работает. Публичные каналы выключаются в настройках проекта.
drop policy if exists "hearth: свой канал" on realtime.messages;
create policy "hearth: свой канал" on realtime.messages
  for select to authenticated
  using (
    (select realtime.topic()) = 'user:' || (select auth.uid())::text
    and realtime.messages.extension = 'broadcast');

-- ───────────────────────── список друзей одним запросом ─────────────────────────

-- security_invoker: работают правила RLS того, кто читает, чужого не покажет.
create or replace view public.friend_list with (security_invoker = true) as
select
  o.id,
  o.name,
  o.friend_code,
  f.status,
  (f.status = 'pending' and f.requested_by <> (select auth.uid())) as incoming,
  f.created_at,
  f.accepted_at,
  coalesce(s.online and s.last_seen > now() - interval '150 seconds', false) as online,
  s.activity,
  s.game,
  s.server,
  s.last_seen
from public.friendships f
join public.profiles o
  on o.id = case when f.user_a = (select auth.uid()) then f.user_b else f.user_a end
left join public.presence s
  on s.user_id = o.id and f.status = 'accepted'
where (select auth.uid()) in (f.user_a, f.user_b);

revoke all on public.friend_list from anon, authenticated;
grant select on public.friend_list to authenticated;

-- ───────────────────────── права на функции ─────────────────────────
-- По умолчанию функции может звать кто угодно (PUBLIC), а Supabase ещё и выдаёт их anon.

revoke execute on all functions in schema private from public, anon, authenticated;
grant usage on schema private to authenticated;
-- нужны правилам RLS, которые выполняются от имени читающего
grant execute on function private.knows(uuid), private.are_friends(uuid) to authenticated;

revoke execute on function
  public.set_name(text),
  public.delete_account(),
  public.send_friend_request(text),
  public.accept_friend_request(uuid),
  public.remove_friend(uuid),
  public.set_status(text, text, text),
  public.go_offline(),
  public.send_invite(uuid, text, text, text),
  public.answer_invite(uuid, boolean),
  public.cancel_invite(uuid)
from public, anon;

grant execute on function
  public.set_name(text),
  public.delete_account(),
  public.send_friend_request(text),
  public.accept_friend_request(uuid),
  public.remove_friend(uuid),
  public.set_status(text, text, text),
  public.go_offline(),
  public.send_invite(uuid, text, text, text),
  public.answer_invite(uuid, boolean),
  public.cancel_invite(uuid)
to authenticated;
