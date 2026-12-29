# Code Signing & Signed Updates (Nimbus)

В Nimbus уже реализованы два независимых уровня доверия:

## 1. Подписанные автообновления (Ed25519 + SHA-256)

Встроенный механизм обновлений (`crates/rc-core/src/updater.rs` + `crates/rc-core/src/bin/release-sign.rs`) проверяет **Ed25519-подпись** манифеста `latest.json`, точный `download_url`, размер и **SHA-256** файла `Nimbus-Setup.exe` до запуска. (По уровню защиты это аналог `minisign`, но на уже встроенном `ring::signature::ED25519`.)

### Первичная генерация ключей (один раз, хранить вне репо!)
```powershell
cargo run --release -p rc-core --bin release-sign -- keygen C:\secrets\nimbus-release.pk8
```
Команда выведет **публичный ключ в base64**. Его нужно прописать в GitHub Secrets / переменные сборки:
- `NIMBUS_RELEASE_REPO = NimbusMusic/nimbus`
- `NIMBUS_UPDATE_PUBLIC_KEY = <публичный ключ base64>`
- `NIMBUS_RELEASE_PRIVATE_KEY_B64 = <base64 содержимого nimbus-release.pk8>` (только в секретах CI или офлайн!)

### Подпись релиза `latest.json`
```powershell
cargo run --release -p rc-core --bin release-sign -- sign `
  C:\secrets\nimbus-release.pk8 `
  NimbusMusic/nimbus `
  "<PUBLIC_KEY_BASE64>" `
  dist\Nimbus-Setup.exe `
  dist\latest.json `
  notes.txt
```
После этого прикрепи `dist\Nimbus-Setup.exe` и `dist\latest.json` к GitHub Release `vX.Y.Z`.

---

## 2. Бесплатная подпись Windows `.exe` (SignPath Foundation)

Чтобы Windows SmartScreen не показывал предупреждение «Неизвестный издатель», open-source проекты могут получить бесплатный сертификат через [SignPath Foundation](https://signpath.org/).

### Что нужно сделать вручную
1. Зарегистрироваться на `https://signpath.io/` и подать заявку в **SignPath Foundation** для репозитория `https://github.com/NimbusMusic/nimbus` (GPL-3.0-only, публичный репо, активные релизы).
2. Добавить в `README.md` раздел **Code signing policy** (обязательное требование SignPath):
   ```markdown
   ## Code signing policy

   Free code signing provided by [SignPath.io](https://about.signpath.io), certificate by [SignPath Foundation](https://signpath.org).

   - Committers and reviewers: [NimbusMusic](https://github.com/NimbusMusic)
   - Approvers: [NimbusMusic](https://github.com/NimbusMusic)

   Windows builds (installer and portable) are built and submitted for signing from GitHub Actions. Every signing request is approved manually.
   ```
3. После одобрения заявки создать в SignPath проект, Signing Policy (`release-signing`), Artifact Configuration и добавить в GitHub Secrets:
   - `SIGNPATH_API_TOKEN`
   - `SIGNPATH_ORGANIZATION_ID`
4. Раскомментировать шаг `SignPath submit-signing-request` в `.github/workflows/release-windows.yml`.
