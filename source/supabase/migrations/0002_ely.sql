-- Hearth Launcher: привязка Ely.by к аккаунту «Друзей» и восстановление на новом компьютере.
--
-- Применять после 0001_friends.sql, целиком, в SQL Editor. Повторный запуск безопасен.
--
-- Как база убеждается, что пользователь владеет аккаунтом Ely.by (так же, как сервер Minecraft):
--   1. лаунчер берёт у базы разовый serverId (ely_challenge);
--   2. лаунчер своим ключом Ely.by делает join на сессионном сервере Ely.by с этим serverId;
--   3. база сама спрашивает у Ely.by hasJoined(ник, serverId) и узнаёт uuid аккаунта (ely_link).
-- Ключ Ely.by в базу не попадает, нику и uuid со слов лаунчера база не верит.
-- serverId придумывает база, а не лаунчер: чужой сервер Minecraft не может подсунуть игроку
-- нужный serverId (в хэш, с которым игра делает join, входит случайный секрет самой игры).
--
-- Восстановление (ely_restore): новый аккаунт (тот, что завёл лаунчер на новом компьютере)
-- забирает у старого код друга, имя, дружбы и приглашения, старый удаляется. Аккаунт живёт
-- на одном компьютере: лаунчер на старом получает account_moved и выходит.
--
-- Новые ключи ошибок: ely_not_verified (Ely.by не подтвердил вход), ely_unavailable (Ely.by
-- не ответил). ely_link возвращает их в поле status, а не исключением: иначе откатилась бы
-- и запись в журнал частоты, и перебор запросов к Ely.by ничем бы не ограничивался.

create extension if not exists http with schema extensions;  -- hearth:local-skip

-- ───────────────────────── таблицы (клиенту закрыты целиком) ─────────────────────────

-- Привязка: один аккаунт Ely.by — не больше одного аккаунта «Друзей».
create table if not exists private.ely_links (
  user_id   uuid primary key references public.profiles(id) on delete cascade,
  ely_uuid  uuid not null unique,
  ely_name  text not null,
  linked_at timestamptz not null default now()
);

-- Разовый serverId: живёт 2 минуты, один на пользователя.
create table if not exists private.ely_challenges (
  user_id    uuid primary key references auth.users(id) on delete cascade,
  server_id  text not null,
  created_at timestamptz not null default now()
);

-- Подтверждённое владение аккаунтом Ely.by, который привязан к другому аккаунту «Друзей».
-- Действует 10 минут: столько есть у пользователя, чтобы нажать «Восстановить».
create table if not exists private.ely_proofs (
  user_id  uuid primary key references auth.users(id) on delete cascade,
  ely_uuid uuid not null,
  ely_name text not null,
  at       timestamptz not null default now()
);

alter table private.ely_links      enable row level security;
alter table private.ely_challenges enable row level security;
alter table private.ely_proofs     enable row level security;
revoke all on private.ely_links, private.ely_challenges, private.ely_proofs from anon, authenticated;

-- ───────────────────────── проверка у Ely.by ─────────────────────────

-- Разовый serverId для join. 40 шестнадцатеричных знаков, как sha1 у Minecraft.
create or replace function public.ely_challenge() returns text
language plpgsql security definer set search_path = '' as $$
declare
  me  uuid := private.require_user();
  sid text := left(replace(gen_random_uuid()::text, '-', '') || replace(gen_random_uuid()::text, '-', ''), 40);
begin
  perform private.hit_rate('ely_challenge', 10, interval '1 hour');
  insert into private.ely_challenges (user_id, server_id) values (me, sid)
  on conflict (user_id) do update set server_id = excluded.server_id, created_at = now();
  return sid;
end $$;

-- Спросить Ely.by, сделал ли p_username join с нашим serverId. serverId одноразовый.
-- {uuid, name} или {fail: ely_not_verified | ely_unavailable}.
create or replace function private.ely_check(me uuid, p_username text) returns jsonb
language plpgsql security definer set search_path = '' as $$
declare
  ch   private.ely_challenges;
  r    extensions.http_response;
  body jsonb;
  v_id text;
begin
  delete from private.ely_challenges where user_id = me returning * into ch;
  if not found or ch.created_at < now() - interval '2 minutes' then
    return jsonb_build_object('fail', 'ely_not_verified');
  end if;
  -- Ник идёт в адрес: только знаки, которым не нужно экранирование.
  if p_username is null or p_username !~ '^[A-Za-z0-9_.-]{1,32}$' then
    return jsonb_build_object('fail', 'ely_not_verified');
  end if;

  begin
    perform extensions.http_set_curlopt('CURLOPT_TIMEOUT', '5');
  exception when others then
    null;  -- без своего таймаута действует таймаут расширения (5 с)
  end;
  begin
    r := extensions.http(row('GET',
           'https://account.ely.by/api/minecraft/session/hasJoined?username=' || p_username
             || '&serverId=' || ch.server_id,
           null, null, null)::extensions.http_request);
  exception when others then
    return jsonb_build_object('fail', 'ely_unavailable');
  end;

  -- 401 «Invalid token.» — join с таким serverId не было.
  if r.status in (204, 401, 403, 404) then return jsonb_build_object('fail', 'ely_not_verified'); end if;
  if r.status <> 200 then return jsonb_build_object('fail', 'ely_unavailable'); end if;
  begin
    body := r.content::jsonb;
  exception when others then
    return jsonb_build_object('fail', 'ely_unavailable');
  end;
  v_id := body ->> 'id';
  if v_id is null or v_id !~ '^[0-9a-fA-F]{8}-?[0-9a-fA-F]{4}-?[0-9a-fA-F]{4}-?[0-9a-fA-F]{4}-?[0-9a-fA-F]{12}$' then
    return jsonb_build_object('fail', 'ely_unavailable');
  end if;
  return jsonb_build_object('uuid', v_id::uuid,
                            'name', coalesce(private.clean_name(body ->> 'name'), p_username));
end $$;

-- Привязать Ely.by к своему аккаунту. Перед вызовом: ely_challenge и join у Ely.by.
-- {status: linked, ely_name}                        — привязан к этому аккаунту;
-- {status: elsewhere, ely_name, name, friend_code}  — привязан к другому, можно ely_restore;
-- {status: ely_not_verified | ely_unavailable}      — не вышло.
create or replace function public.ely_link(p_username text) returns jsonb
language plpgsql security definer set search_path = '' as $$
declare
  me     uuid := private.require_user();
  v      jsonb;
  v_uuid uuid;
  v_name text;
  owner  uuid;
  other  public.profiles;
begin
  perform private.hit_rate('ely_link', 10, interval '1 hour');
  v := private.ely_check(me, p_username);
  if v ? 'fail' then return jsonb_build_object('status', v ->> 'fail'); end if;
  v_uuid := (v ->> 'uuid')::uuid;
  v_name := v ->> 'name';

  select user_id into owner from private.ely_links where ely_uuid = v_uuid;
  if owner is null or owner = me then
    -- Свой аккаунт мог быть привязан к другому Ely.by: заменяем.
    insert into private.ely_links (user_id, ely_uuid, ely_name) values (me, v_uuid, v_name)
    on conflict (user_id) do update
      set ely_uuid = excluded.ely_uuid, ely_name = excluded.ely_name,
          linked_at = case when private.ely_links.ely_uuid = excluded.ely_uuid
                           then private.ely_links.linked_at else now() end;
    return jsonb_build_object('status', 'linked', 'ely_name', v_name);
  end if;

  insert into private.ely_proofs (user_id, ely_uuid, ely_name) values (me, v_uuid, v_name)
  on conflict (user_id) do update set ely_uuid = excluded.ely_uuid, ely_name = excluded.ely_name, at = now();
  select * into other from public.profiles where id = owner;
  return jsonb_build_object('status', 'elsewhere', 'ely_name', v_name,
                            'name', other.name, 'friend_code', other.friend_code);
end $$;

-- Имя аккаунта Ely.by, привязанного к своему аккаунту, или null.
create or replace function public.ely_status() returns text
language sql stable security definer set search_path = '' as $$
  select ely_name from private.ely_links where user_id = (select auth.uid());
$$;

create or replace function public.ely_unlink() returns void
language plpgsql security definer set search_path = '' as $$
declare me uuid := private.require_user();
begin
  delete from private.ely_links where user_id = me;
end $$;

-- ───────────────────────── восстановление ─────────────────────────

-- Забрать себе аккаунт, к которому привязан подтверждённый (ely_link → elsewhere) Ely.by:
-- код друга, имя, дружбы, заявки, приглашения. Старый аккаунт удаляется.
create or replace function public.ely_restore() returns void
language plpgsql security definer set search_path = '' as $$
declare
  me    uuid := private.require_user();
  pr    private.ely_proofs;
  old   uuid;
  oldp  public.profiles;
  f     public.friendships;
  x     uuid;
begin
  select * into pr from private.ely_proofs where user_id = me;
  if not found or pr.at < now() - interval '10 minutes' then raise exception 'ely_not_verified'; end if;
  delete from private.ely_proofs where user_id = me;

  select user_id into old from private.ely_links where ely_uuid = pr.ely_uuid for update;
  if old is null or old = me then
    -- Старый аккаунт успели удалить или отвязать: просто привязываем к себе.
    insert into private.ely_links (user_id, ely_uuid, ely_name) values (me, pr.ely_uuid, pr.ely_name)
    on conflict (user_id) do update set ely_uuid = excluded.ely_uuid, ely_name = excluded.ely_name, linked_at = now();
    return;
  end if;
  select * into oldp from public.profiles where id = old for update;

  -- Дружба и приглашения между старым и новым аккаунтом не нужны.
  delete from public.friendships where user_a = least(me, old) and user_b = greatest(me, old);
  delete from public.invites where (from_id = me and to_id = old) or (from_id = old and to_id = me);

  -- Дружбы старого — новому (в паре всегда user_a < user_b). Если с этим человеком уже
  -- есть строка: дружба, если хоть одна сторона её подтвердила или заявки встречные.
  for f in select * from public.friendships where old in (user_a, user_b) loop
    x := case when f.user_a = old then f.user_b else f.user_a end;
    insert into public.friendships as g (user_a, user_b, requested_by, status, created_at, accepted_at)
    values (least(me, x), greatest(me, x), case when f.requested_by = old then me else x end,
            f.status, f.created_at, f.accepted_at)
    on conflict (user_a, user_b) do update set
      status = case when g.status = 'accepted' or excluded.status = 'accepted'
                      or g.requested_by <> excluded.requested_by
                    then 'accepted' else g.status end,
      accepted_at = case when g.status = 'accepted' then g.accepted_at
                         when excluded.status = 'accepted' or g.requested_by <> excluded.requested_by
                         then coalesce(excluded.accepted_at, now())
                         else null end;
  end loop;
  update public.invites set from_id = me where from_id = old;
  update public.invites set to_id = me where to_id = old;

  -- Лаунчеру на старом компьютере: аккаунта там больше нет.
  perform private.notify(old, 'account_moved', '{}'::jsonb);
  -- Профиль, статус, привязка и остатки старого уходят каскадом.
  delete from auth.users where id = old;

  update public.profiles set friend_code = oldp.friend_code, name = oldp.name where id = me;
  insert into private.ely_links (user_id, ely_uuid, ely_name) values (me, pr.ely_uuid, pr.ely_name)
  on conflict (user_id) do update set ely_uuid = excluded.ely_uuid, ely_name = excluded.ely_name, linked_at = now();

  -- Друзьям и тем, у кого заявка: id сменился, пусть перечитают список.
  for x in
    select case when user_a = me then user_b else user_a end
      from public.friendships where user_a = me or user_b = me
  loop
    perform private.notify(x, 'friend_moved', jsonb_build_object('from', old, 'to', me));
  end loop;
end $$;

-- ───────────────────────── права на функции ─────────────────────────

revoke execute on function private.ely_check(uuid, text) from public, anon, authenticated;

revoke execute on function
  public.ely_challenge(),
  public.ely_link(text),
  public.ely_status(),
  public.ely_unlink(),
  public.ely_restore()
from public, anon;

grant execute on function
  public.ely_challenge(),
  public.ely_link(text),
  public.ely_status(),
  public.ely_unlink(),
  public.ely_restore()
to authenticated;
