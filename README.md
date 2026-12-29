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
  <a href="https://github.com/InfernoLua1337/nimbus/releases/latest">Скачать</a>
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

Скачать можно с [официального сайта](https://allah-agency.lol) или напрямую из [GitHub Releases](https://github.com/InfernoLua1337/nimbus/releases/latest) (Windows 10 и 11 x64). Новости и свежие сборки публикуются в [Telegram-канале](https://t.me/nimbusclient).

- **Установщик:** `Nimbus-Setup.exe` (ставит приложение и создаёт ярлыки).
- **Portable:** `Nimbus-Portable.zip` (внутри `nimbus.exe` и пустой `portable.flag`, настройки и кэш хранятся рядом в этой же папке).
- **Контрольные суммы:** `SHA256SUMS.txt`.

## Сколько жрёт

Ниже сравнение с вкладкой SoundCloud в Chrome/Edge и с Rustsound (на старом `egui/wgpu`).

<p align="center">
  <img src="docs/images/resources.png" alt="Сравнение памяти и CPU: Nimbus, Rustsound и браузер" width="100%">
</p>

| | Nimbus | Rustsound | SoundCloud в браузере |
| --- | --- | --- | --- |
| Оперативка | **126-185 МБ** (Private 177-251 МБ) | 210-320 МБ | **350 МБ - 1.5 ГБ** |
| CPU в простое | **~0.6%** (в трее почти 0%) | 1.5-4.0% | 2-8% |
| Размер | один `nimbus.exe` (~46.7 МБ) | отдельный `.exe` | весь браузер |

## Что есть внутри

- **Моя волна** с живым фоном под бит, настройкой настроения, характера и языка. Есть фильтр «Анти-мусор» - выкидывает `sped up`, `type beat`, `8d`, `remix`, `nightcore`, `bass boosted` и любые свои слова.
- **Лента, Рилсы, Медиатека и Итоги.** В рилсах треки включаются сразу с дропа (~32%) и показывают живой спектр. В медиатеке - лайки (карточками или списком), плейлисты, история, локальные файлы и офлайн-кэш. В итогах - радар вкусов и экспорт `Wrapped` в PNG и CSV.
- **Друзья и Jam.** Видно, кто онлайн и что слушает, плюс можно слушать треки синхронно в одной комнате. Для своего сервера есть `crates/rc-jam-server` (адрес меняется через `NIMBUS_JAM_SERVER_URL`).
- **Караоке (`F11`).** Полноэкранный режим с синхронными текстами и поддержкой эдлибов. Если текста по таймингам нет, можно выровнять локально через `rc-asr`.
- **Цитаты и видео-сниппеты.** Из текста прямо в плеере можно собрать PNG-карточку (`1080px`) в буфер обмена для Telegram или Discord, либо отрендерить короткий ролик в MP4 `60 fps` (`9:16` или `1:1`, нужен установленный `ffmpeg`).
- **Звук и сеть.** Эквалайзер на 10, 15 или 31 полосу, DSP-пресеты, кнопки Windows (SMTC), статус в Discord, оверлей для OBS (выключен по умолчанию) и встроенный обход блокировок без сторонних утилит.
- **Dynamic Island.** Маленькая пилюля поверх окон с текущим треком и уведомлениями - клики не уводят фокус из игры или редактора.
- **Portable-режим.** Положите пустой файл `portable.flag` рядом с `nimbus.exe`, и настройки с кэшем будут лежать в той же папке.

<p align="center">
  <img src="docs/images/island.png" alt="Dynamic Island в Nimbus" width="100%">
</p>

## Скриншоты

<p align="center">
  <img src="docs/images/feed.png" alt="Nimbus - Лента" width="100%">
</p>

<p align="center">
  <img src="docs/images/reels.png" alt="Nimbus - Рилсы" width="100%">
</p>

<table>
  <tr>
    <td width="50%"><img src="docs/images/wave.png" alt="Моя волна"><br><sub>Моя волна с лава-лампой под бит</sub></td>
    <td width="50%"><img src="docs/images/wave-settings.png" alt="Настройка волны и Анти-мусор"><br><sub>Настройка волны и фильтр «Анти-мусор»</sub></td>
  </tr>
  <tr>
    <td width="50%"><img src="docs/images/search.png" alt="Поиск"><br><sub>Поиск по трекам, артистам и плейлистам</sub></td>
    <td width="50%"><img src="docs/images/karaoke.png" alt="Полноэкранное караоке F11"><br><sub>Караоке (<code>F11</code>) с цитатами и экспортом видео</sub></td>
  </tr>
</table>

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

Готовый файл появится в `target/release/nimbus.exe`. Компактная сборка с LTO и установщиком запускается через `BUILD.cmd`. Сервер Jam собирается отдельно: `cargo build --release -p rc-jam-server --locked`.

## Что где лежит

| Папка | Что внутри |
| --- | --- |
| `crates/rc-app` | `nimbus.exe`, трей, шрифты и иконки |
| `crates/rc-gpui` | весь интерфейс, Dynamic Island, караоке и карточки цитат |
| `crates/rc-ui-core` | состояние, кэш, темы и локализация |
| `crates/rc-core` | API SoundCloud, SQLite, DPAPI, Jam-клиент и вход |
| `crates/rc-audio` | плеер, эквалайзер, DSP, Discord RPC, OBS и экспорт MP4 |
| `crates/rc-net` | DoH, TLS SNI Desync, CloudFront Edge и локальный bridge |
| `crates/rc-asr` | локальное выравнивание текста по вокалу |
| `crates/rc-jam-server` | WebSocket-сервер для друзей и комнат Jam |
| `crates/rc-installer` | установщик для Windows |
| `vendor/gpui_renderer_d3d11` | рендерер GPUI и шейдеры |

## Лицензия

Код открыт под **[GPL-3.0-only](LICENSE)**. В основе лежит код [Rustsound](https://github.com/xqeiks1337/rustsound) (`GPL-3.0-only`), все исходные уведомления сохранены в [COPYRIGHT](COPYRIGHT) и [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md). Проект не связан с SoundCloud.

---

<a id="english"></a>
## English

Lightweight SoundCloud desktop client for Windows 10 and 11, built with Rust and GPUI. Runs at **126-185 MB** RAM and **~0.6%** idle CPU (vs 350 MB - 1.5 GB in a browser). Includes My Wave with anti-spam filters, Reels, Library, Stats/Wrapped, Jam rooms, Dynamic Island, `F11` karaoke, quote cards, `60 fps` MP4 snippet export (FFmpeg), EQ/DSP, Discord RPC, built-in network bypass, DPAPI-encrypted local login, and portable mode (`portable.flag`).

Build: `cargo build --release -p rc-app --locked` (`BUILD.cmd` for thin-LTO + installer). Website: [allah-agency.lol](https://allah-agency.lol). Telegram: [t.me/nimbusclient](https://t.me/nimbusclient). Licensed under **[GPL-3.0-only](LICENSE)** (based on [Rustsound](https://github.com/xqeiks1337/rustsound)). Not affiliated with SoundCloud.
