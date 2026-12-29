<p align="center">
  <img src="docs/images/logo.png" alt="Nimbus" width="84">
</p>

<h1 align="center">Nimbus</h1>

<p align="center">
  Плеер SoundCloud для Windows 10 и 11. Быстрый, лёгкий и без браузера.
</p>

<p align="center">
  <a href="https://allah-agency.lol">Сайт</a>
  &nbsp;&nbsp;&nbsp;
  <a href="https://github.com/NimbusMusic/nimbus/releases/latest">Скачать</a>
  &nbsp;&nbsp;&nbsp;
  <a href="https://t.me/nimbusclient">Telegram</a>
  &nbsp;&nbsp;&nbsp;
  <a href="#сколько-жрёт">Память и CPU</a>
  &nbsp;&nbsp;&nbsp;
  <a href="#скриншоты">Скриншоты</a>
  &nbsp;&nbsp;&nbsp;
  <a href="#как-собрать">Сборка</a>
  &nbsp;&nbsp;&nbsp;
  <a href="#english">English</a>
</p>

<br>

<p align="center">
  <img src="docs/images/wave-winter.png" alt="Nimbus - Главная и Моя волна" width="100%">
</p>

---

SoundCloud в браузере спокойно съедает под гигабайт-полтора оперативки просто за то, что на фоне играет музыка. Nimbus сделан на Rust и GPUI как обычное Windows-приложение: открывается сразу, работает плавно под частоту монитора и почти не нагружает систему.

## Скачать

Скачать можно с [официального сайта](https://allah-agency.lol) или напрямую из [GitHub Releases](https://github.com/NimbusMusic/nimbus/releases/latest) (Windows 10 и 11 x64). Новости и свежие сборки публикуются в [Telegram-канале](https://t.me/nimbusclient).

- **Установщик:** `Nimbus-Setup.exe` (ставит приложение, регистрирует `nimbus://` и создаёт ярлыки; без прав администратора).
- **Portable:** `Nimbus-Portable.zip` (внутри `nimbus.exe` и пустой `portable.flag`, настройки и кэш хранятся рядом в этой же папке).
- **Контрольные суммы:** `SHA256SUMS.txt`.
- **Подпись кода:** бесплатная подпись Windows-сборок предоставляется [SignPath.io](https://about.signpath.io), сертификат - [SignPath Foundation](https://signpath.org/) (см. [Code signing policy](#code-signing-policy)).

## Сколько жрёт

Ниже сравнение с вкладкой SoundCloud в Chrome/Edge и с Rustsound (на старом `egui/wgpu`).

<p align="center">
  <img src="docs/images/resources.png" alt="Сравнение памяти и CPU: Nimbus, Rustsound и браузер" width="100%">
</p>

| | Nimbus | Rustsound | SoundCloud в браузере |
| --- | --- | --- | --- |
| Оперативка | **126-185 МБ** (Private 177-251 МБ) | 210-320 МБ | **350 МБ - 1.5 ГБ** |
| CPU в простое | **~0.6%** (в трее почти 0%) | 1.5-4.0% | 2-8% |
| Размер | один `nimbus.exe` (~49.2 МБ, установщик ~12.8 МБ) | отдельный `.exe` | весь браузер |

## Что есть внутри

- **Моя волна** с живым фоном под бит, настройкой настроения, характера и языка. Есть фильтр «Анти-мусор» - выкидывает `sped up`, `type beat`, `8d`, `remix`, `nightcore`, `bass boosted` и любые свои слова.
- **Лента, Рилсы, Медиатека и Итоги.** В рилсах треки включаются сразу с дропа (~32%) и показывают живой спектр. В медиатеке - лайки (карточками или списком), плейлисты, история, локальные файлы и офлайн-кэш. В итогах - радар вкусов и экспорт `Wrapped` в PNG и CSV.
- **Друзья и Jam.** Видно, кто онлайн и что слушает, плюс можно слушать треки синхронно в одной комнате (адрес своего WebSocket-сервера задаётся через `NIMBUS_JAM_SERVER_URL`).
- **Караоке (`F11`).** Полноэкранный режим с синхронными текстами и поддержкой эдлибов.
- **Цитаты и видео-сниппеты.** Из текста прямо в плеере можно собрать PNG-карточку (`1080px`) в буфер обмена для Telegram или Discord, либо отрендерить короткий ролик в MP4 `60 fps` (`9:16` или `1:1`, нужен установленный `ffmpeg`).
- **Звук и сеть.** Эквалайзер на 10, 15 или 31 полосу, DSP-пресеты, кнопки Windows (SMTC), статус в Discord и встроенный обход блокировок (DoH, TLS SNI Desync, CloudFront Edge) без сторонних утилит. Локальный HTTP-бэкенд оверлея для стримов (`obs_overlay.rs`) оставлен в коде под будущий виджет.
- **Dynamic Island.** Маленькая пилюля поверх окон с текущим треком и уведомлениями - клики не уводят фокус из игры или редактора.
- **Portable-режим.** Положите пустой файл `portable.flag` рядом с `nimbus.exe`, и настройки с кэшем будут лежать в той же папке.

<p align="center">
  <img src="docs/images/island.png" alt="Dynamic Island в Nimbus" width="100%">
</p>

## Скриншоты

<p align="center">
  <img src="docs/images/wave-active.jpg" alt="Nimbus - Активная Моя волна" width="100%">
</p>

<p align="center">
  <img src="docs/images/library.jpg" alt="Nimbus - Медиатека" width="100%">
</p>

<table>
  <tr>
    <td width="50%"><img src="docs/images/jam.jpg" alt="Комната Jam"><br><sub>Совместное прослушивание в комнате Jam</sub></td>
    <td width="50%"><img src="docs/images/friends.png" alt="Друзья и сообщество"><br><sub>Друзья, подписки и лента репостов</sub></td>
  </tr>
  <tr>
    <td width="50%"><img src="docs/images/reels.png" alt="Рилсы и открытия"><br><sub>Рилсы с живым спектром и стартом с дропа</sub></td>
    <td width="50%"><img src="docs/images/karaoke.png" alt="Полноэкранное караоке F11"><br><sub>Караоке (<code>F11</code>) с эдлибами и тайм-комментариями</sub></td>
  </tr>
</table>

<p align="center">
  <img src="docs/images/quote-card.png" alt="Карточка цитаты PNG из Nimbus" width="420"><br>
  <sub>Готовая PNG-карточка цитаты (<code>1080px</code>) в буфер обмена</sub>
</p>

## Вход в аккаунт

Аккаунт никуда не отправляется - всё хранится локально на вашем ПК:
- по кнопке подхватывает `oauth_token` из браузера (без нажатия ничего не сканирует);
- открывает обычный вход SoundCloud в отдельном окне WebView2 через встроенную сеть;
- либо можно просто вставить `oauth_token` / `Cookie` руками.

Токен шифруется через **Windows DPAPI** и лежит в локальной SQLite. Подробнее про безопасность и контрибьют - в [SECURITY.md](SECURITY.md) и [CONTRIBUTING.md](CONTRIBUTING.md).

## Как собрать

Понадобятся Windows 10/11 x64, Rust (`stable-x86_64-pc-windows-msvc`), Visual Studio Build Tools (C++ и Windows SDK) и Git.

```powershell
rustup default stable-x86_64-pc-windows-msvc
cargo build --release -p rc-app --locked
```

Готовый файл появится в `target/release/nimbus.exe`. Сборка `nimbus.exe` вместе с установщиком `dist/Nimbus-Setup.exe` (Inno Setup 6) запускается через `BUILD.cmd` или `scripts/build_inno.ps1`.

## Что где лежит

| Папка | Что внутри |
| --- | --- |
| `crates/rc-app` | `nimbus.exe`, трей, шрифты и иконки |
| `crates/rc-gpui` | весь интерфейс, Dynamic Island, караоке и карточки цитат |
| `crates/rc-ui-core` | состояние, кэш, темы и локализация |
| `crates/rc-core` | API SoundCloud, SQLite, DPAPI, Jam-клиент и вход |
| `crates/rc-audio` | плеер, эквалайзер, DSP, Discord RPC, SMTC и экспорт MP4 |
| `crates/rc-net` | DoH, TLS SNI Desync, CloudFront Edge и локальный bridge |
| `installer/nimbus.iss` | установщик Windows (Inno Setup 6) |
| `vendor/gpui_renderer_d3d11` | рендерер GPUI и шейдеры |

## Лицензия

Код открыт под **[GPL-3.0-only](LICENSE)**. В основе лежит код [Rustsound](https://github.com/xqeiks1337/rustsound) (`GPL-3.0-only`), все исходные уведомления сохранены в [COPYRIGHT](COPYRIGHT) и [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md). Проект не связан с SoundCloud.

---

<a id="english"></a>
## English

Lightweight native SoundCloud desktop client for Windows 10 and 11, built with **Rust** and **GPUI (D3D11)**. Starts instantly, renders smoothly at your monitor's refresh rate, and avoids keeping a full Chromium tab running in the background.

<p align="center">
  <a href="https://allah-agency.lol">Website</a>
  &nbsp;&nbsp;&nbsp;
  <a href="https://github.com/NimbusMusic/nimbus/releases/latest">Download</a>
  &nbsp;&nbsp;&nbsp;
  <a href="https://t.me/nimbusclient">Telegram</a>
  &nbsp;&nbsp;&nbsp;
  <a href="https://github.com/NimbusMusic/nimbus/issues">Issues</a>
</p>

### Download

Grab the latest Windows 10/11 x64 build from the [website](https://allah-agency.lol) or [GitHub Releases](https://github.com/NimbusMusic/nimbus/releases/latest).

- **Installer:** `Nimbus-Setup.exe` - per-user Inno Setup installer (no admin required), creates shortcuts and registers `nimbus://`.
- **Portable:** `Nimbus-Portable.zip` - contains `nimbus.exe` and an empty `portable.flag` so settings, DB, and cache stay in the same folder.
- **Checksums:** `SHA256SUMS.txt`.
- **Code signing:** free code signing for Windows builds is provided by [SignPath.io](https://about.signpath.io), certificate by [SignPath Foundation](https://signpath.org/) (see [Code signing policy](#code-signing-policy)).

### Memory & CPU

| | Nimbus | Rustsound (legacy `egui/wgpu`) | SoundCloud in a browser |
| --- | --- | --- | --- |
| RAM | **126-185 MB** (Private 177-251 MB) | 210-320 MB | **350 MB - 1.5 GB** |
| Idle CPU | **~0.6%** (near 0% in tray) | 1.5-4.0% | 2-8% |
| Size | single `nimbus.exe` (~49.2 MB, setup ~12.8 MB) | standalone `.exe` | full browser |

### Features

- **My Wave** with beat-reactive backdrop, mood/language tuning, winter/seasonal mode, and **Anti-garbage** filter (`sped up`, `type beat`, `8d`, `remix`, `nightcore`, `bass boosted`, plus custom keywords).
- **Feed, Reels, Library & Stats.** Reels jump straight to the drop (~32%) with a live spectrum. Library supports likes (grid or list), playlists, history, local files, and offline cache. Stats includes a Taste Radar and `Wrapped` export to PNG/CSV.
- **Friends & Jam rooms.** Live listening status and synchronized listening rooms over WebSocket (custom server via `NIMBUS_JAM_SERVER_URL`).
- **Karaoke (`F11`).** Fullscreen synced lyrics with ad-lib support.
- **Quote cards & video snippets.** Export `1080px` PNG quote cards to clipboard for Telegram/Discord, or render `60 fps` MP4 clips (`9:16` / `1:1`, requires `ffmpeg`).
- **Audio & networking.** 10/15/31-band EQ, DSP presets, Windows media controls (SMTC), Discord RPC, and built-in anti-block networking (DoH, TLS SNI Desync, CloudFront Edge). A local stream overlay HTTP backend (`obs_overlay.rs`) is kept in the codebase for a future widget UI.
- **Dynamic Island.** Non-focus-stealing pill above games and editors showing the current track and notifications.
- **Portable mode.** Place an empty `portable.flag` next to `nimbus.exe` to keep all data alongside the executable.

### Sign-in & Privacy

Everything stays local on your machine:
- optional one-click `oauth_token` detection from your browser (never scans automatically);
- standard SoundCloud sign-in inside a WebView2 window routed through the built-in network stack;
- manual `oauth_token` / `Cookie` paste.

Tokens are encrypted with **Windows DPAPI** in local SQLite. See [SECURITY.md](SECURITY.md) and [CONTRIBUTING.md](CONTRIBUTING.md).

### Build from Source

Requires Windows 10/11 x64, Rust (`stable-x86_64-pc-windows-msvc`), Visual Studio Build Tools (C++ + Windows SDK), and Git.

```powershell
rustup default stable-x86_64-pc-windows-msvc
cargo build --release -p rc-app --locked
```

Output: `target/release/nimbus.exe`. Run `BUILD.cmd` (or `scripts/build_inno.ps1`) to also package `dist/Nimbus-Setup.exe` with Inno Setup 6.

### Repository Layout

| Path | Description |
| --- | --- |
| `crates/rc-app` | `nimbus.exe` entry point, tray, fonts, and icons |
| `crates/rc-gpui` | GPUI desktop interface, Dynamic Island, karaoke, and quote cards |
| `crates/rc-ui-core` | Shared state, cache, themes, prefs, and i18n |
| `crates/rc-core` | SoundCloud API, SQLite, DPAPI, Jam client, and auth |
| `crates/rc-audio` | Audio engine, EQ, DSP, Discord RPC, SMTC, and MP4 export |
| `crates/rc-net` | DoH, TLS SNI Desync, CloudFront Edge, and local bridge |
| `installer/nimbus.iss` | Windows installer (Inno Setup 6) |
| `vendor/gpui_renderer_d3d11` | GPUI D3D11 renderer and shaders |

### Code signing policy

Free code signing provided by [SignPath.io](https://about.signpath.io), certificate by [SignPath Foundation](https://signpath.org).

- Committers and reviewers: [NimbusMusic](https://github.com/NimbusMusic)
- Approvers: [NimbusMusic](https://github.com/NimbusMusic)

Windows builds (installer and portable) are built transparently from this repository via GitHub Actions (`.github/workflows/release-windows.yml`). Every signing request is approved manually. See [docs/CODE_SIGNING.md](docs/CODE_SIGNING.md) for details and Ed25519 update manifest verification.

### License

Licensed under **[GPL-3.0-only](LICENSE)**. Based on [Rustsound](https://github.com/xqeiks1337/rustsound) (`GPL-3.0-only`); original copyright notices are preserved in [COPYRIGHT](COPYRIGHT) and [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md). Not affiliated with SoundCloud.
