-- Минимальная подделка Supabase для локальной проверки миграции в PGlite.
-- Повторяет то, на что опирается 0001_friends.sql: роли, auth.users, auth.uid(),
-- realtime.messages, realtime.send, realtime.topic и права, которые Supabase выдаёт по умолчанию.

create role anon nologin;
create role authenticated nologin;

create schema auth;
create table auth.users (
  id uuid primary key,
  raw_user_meta_data jsonb not null default '{}'::jsonb
);
create function auth.uid() returns uuid language sql stable as $$
  select coalesce(
    nullif(current_setting('request.jwt.claim.sub', true), ''),
    (nullif(current_setting('request.jwt.claims', true), '')::jsonb ->> 'sub')
  )::uuid
$$;
grant usage on schema auth to anon, authenticated;
grant execute on function auth.uid() to anon, authenticated;

create schema realtime;
create table realtime.messages (
  id          bigserial primary key,
  topic       text not null,
  extension   text not null,
  event       text,
  payload     jsonb,
  private     boolean default false,
  inserted_at timestamptz not null default now()
);
alter table realtime.messages enable row level security;
create function realtime.topic() returns text language sql stable as $$
  select nullif(current_setting('realtime.topic', true), '')
$$;
-- Как в Supabase: не security definer, вставляет от имени вызвавшего, ошибки глотает.
create function realtime.send(payload jsonb, event text, topic text, private boolean default true)
returns void language plpgsql as $$
begin
  begin
    execute format('set local realtime.topic to %L', topic);
    insert into realtime.messages (payload, event, topic, private, extension)
    values (payload, event, topic, private, 'broadcast');
  exception when others then
    raise warning 'ErrorSendingBroadcastMessage: %', sqlerrm;
  end;
end $$;
grant usage on schema realtime to anon, authenticated;
grant select, insert on realtime.messages to anon, authenticated;
grant usage on sequence realtime.messages_id_seq to anon, authenticated;
grant execute on function realtime.topic() to anon, authenticated;

-- Supabase по умолчанию раздаёт anon и authenticated всё в public.
grant usage on schema public to anon, authenticated;
alter default privileges in schema public grant all on tables to anon, authenticated;
alter default privileges in schema public grant all on functions to anon, authenticated;
alter default privileges in schema public grant all on sequences to anon, authenticated;

-- Расширение http (0002_ely.sql ходит из базы к Ely.by). Ответы задаёт тест в http_mock:
-- адреса нет — 401, как у Ely.by на неизвестный serverId; status null — сбой сети.
create schema extensions;
create type extensions.http_request as (method text, uri text, headers jsonb, content_type text, content text);
create type extensions.http_response as (status int, content_type text, headers jsonb, content text);
create table extensions.http_mock (uri text primary key, status int, content text);
create table extensions.http_calls (id bigserial primary key, uri text not null);
create function extensions.http_set_curlopt(curlopt text, value text) returns boolean
language sql as $$ select true $$;
create function extensions.http(req extensions.http_request) returns extensions.http_response
language plpgsql as $$
declare m extensions.http_mock;
begin
  insert into extensions.http_calls (uri) values (req.uri);
  select * into m from extensions.http_mock where uri = req.uri;
  if not found then
    return row(401, 'application/json', null,
      '{"error":"ForbiddenOperationException","errorMessage":"Invalid token."}')::extensions.http_response;
  end if;
  if m.status is null then raise exception 'Operation timed out'; end if;
  return row(m.status, 'application/json', null, m.content)::extensions.http_response;
end $$;
grant usage on schema extensions to anon, authenticated;
