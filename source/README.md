# Hearth Launcher: исходный код

Лаунчер Minecraft на Rust (Tauri 2) с интерфейсом на React и TypeScript.

## Что где

- `crates/hearth-core`: ядро без интерфейса. Версии, загрузка, Java, загрузчики, моды, запуск.
- `src-tauri`: приложение Tauri, команды для интерфейса.
- `src`: интерфейс.
- `installer`: установщик `HearthLauncherSetup.exe`. Скачивает последнюю версию, проверяет подпись, ставит.
- `supabase`: база «Друзей». Таблицы, правила доступа и их проверки ([описание](supabase/README.md)).

## Сборка

Нужны [Node.js](https://nodejs.org) 22 или новее, [Rust](https://rustup.rs) и всё, что
[просит Tauri](https://v2.tauri.app/start/prerequisites/) для вашей системы.

```powershell
npm ci
npm run tauri dev
```

Готовая программа, без установщика (для него нужен закрытый ключ подписи обновлений). Появится в
`target/release`:

```powershell
npx tauri build --no-bundle
```

Тесты ядра: `cargo test -p hearth-core --lib`. Запуск игры из консоли:
`cargo run -p hearth-core --example play -- 1.21.4 Steve --fabric --opt --smoke`.

Данные лаунчера лежат в `%APPDATA%\.hearth`, на Mac в `~/Library/Application Support/.hearth`.
Сборка из кода использует ту же папку, что и установленный лаунчер.

## Если делаете свою версию

Замените, иначе она будет обновляться до официальной и пользоваться чужой базой:

- название, `identifier`, а также `pubkey` и `endpoints` в `src-tauri/tauri.conf.json`;
- `LATEST_URL` и `PUBKEY` в `installer/src/main.rs`;
- адрес и ключ базы в `crates/hearth-core/src/friends/supabase.rs` (свой проект Supabase бесплатный).

## Лицензия

Код распространяется по [GPL-3.0](LICENSE): его можно использовать и менять, но свою версию нужно
раздавать на тех же условиях и вместе с исходным кодом. Шрифт Onest распространяется по
[SIL OFL 1.1](installer/ui/fonts/OFL.txt).

Неофициальный проект. Не связан с Mojang и Microsoft и не одобрен ими.
