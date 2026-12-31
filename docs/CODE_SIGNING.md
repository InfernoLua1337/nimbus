# Code Signing & Signed Updates (Nimbus)

В Nimbus предусмотрены два уровня доверия (сейчас активно работает первый):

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

## 2. Подпись Windows `.exe` (Authenticode)

Authenticode-подпись Windows-бинарников пока не настроена, поэтому при первом запуске Windows SmartScreen может показывать предупреждение «Неизвестный издатель». Для проверки целостности сборок используйте `SHA256SUMS.txt` и Ed25519-подпись манифеста `latest.json` (см. раздел выше).
