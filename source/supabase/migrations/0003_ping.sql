-- Hearth Launcher: запрос-«пинг», чтобы бесплатный проект Supabase не засыпал.
--
-- Бесплатный проект останавливается после недели без запросов к базе. Раз в день эту функцию
-- зовёт GitHub Actions (.github/workflows/supabase-ping.yml) с публичным ключом, без входа.
-- Применять после 0001, целиком, в SQL Editor. Повторный запуск безопасен.
--
-- Единственная функция, открытая anon: ничего не читает, не пишет и всегда отвечает одно и то же.

create or replace function public.ping() returns text
language sql stable set search_path = ''
as $$ select 'ok'::text $$;

revoke execute on function public.ping() from public, authenticated;
grant execute on function public.ping() to anon;
