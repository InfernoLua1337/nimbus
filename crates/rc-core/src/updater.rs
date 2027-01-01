//! Signed GitHub release updates. The release repository and trust key are build-time
//! constants; a database setting or an unsigned server response cannot change them.
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use rc_net::NetClient;
use ring::{
    digest,
    rand::{SecureRandom, SystemRandom},
    signature,
};
use serde::{Deserialize, Serialize};
use std::{
    io::Read,
    path::{Path, PathBuf},
};

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const DEFAULT_RELEASES_URL: &str = "https://github.com/NimbusMusic/nimbus/releases/latest";
const REPO: &str = match option_env!("NIMBUS_RELEASE_REPO") {
    Some(s) => s,
    None => "",
};
const KEY: &str = match option_env!("NIMBUS_UPDATE_PUBLIC_KEY") {
    Some(s) => s,
    None => "",
};
const MAX_MANIFEST: usize = 64 * 1024;
const MAX_SETUP: u64 = 512 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateConfig {
    #[serde(default = "default_true")]
    pub auto_check: bool,
}
fn default_true() -> bool {
    true
}
impl Default for UpdateConfig {
    fn default() -> Self {
        Self { auto_check: true }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestPayload {
    pub format: u32,
    pub version: String,
    pub target: String,
    pub download_url: String,
    pub sha256: String,
    pub size: u64,
    pub changelog: Vec<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedEnvelope {
    pub payload: String,
    pub signature: String,
}

// Only the signature verifier can construct this value.
#[derive(Debug, Clone)]
pub struct UpdateManifest(ManifestPayload);
impl UpdateManifest {
    pub fn version(&self) -> &str {
        &self.0.version
    }
    pub fn changelog(&self) -> &[String] {
        &self.0.changelog
    }
}

pub fn valid_repo(repo: &str) -> bool {
    let mut parts = repo.split('/');
    let valid = |s: &str| {
        !s.is_empty()
            && s != "."
            && s != ".."
            && s.len() <= 100
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    matches!((parts.next(), parts.next(), parts.next()), (Some(a), Some(b), None) if valid(a) && valid(b))
}
fn trusted_key() -> Result<Vec<u8>> {
    ensure!(
        valid_repo(REPO),
        "{}",
        rc_net::loc(
            "Update repository is not configured in this build",
            "Репозиторий обновлений не настроен в сборке",
        )
    );
    let key = STANDARD.decode(KEY).context(rc_net::loc(
        "Invalid update public key",
        "Некорректный публичный ключ обновлений",
    ))?;
    ensure!(
        key.len() == 32,
        "{}",
        rc_net::loc(
            "Update public key is not configured",
            "Публичный ключ обновлений не настроен",
        )
    );
    Ok(key)
}
pub fn updates_configured() -> bool {
    trusted_key().is_ok() && cfg!(all(target_os = "windows", target_arch = "x86_64"))
}
pub fn release_manifest_url() -> String {
    if updates_configured() {
        format!("https://github.com/{REPO}/releases/latest/download/latest.json")
    } else {
        String::new()
    }
}
fn parse_version(s: &str) -> Result<semver::Version> {
    Ok(semver::Version::parse(s.strip_prefix('v').unwrap_or(s))?)
}
pub fn is_newer_version(current: &str, remote: &str) -> bool {
    match (parse_version(current), parse_version(remote)) {
        (Ok(c), Ok(r)) => r.cmp_precedence(&c).is_gt(),
        _ => false,
    }
}
pub fn asset_url(repo: &str, version: &str) -> Result<String> {
    ensure!(
        valid_repo(repo),
        "{}",
        rc_net::loc("Invalid GitHub owner/repo", "Неверный GitHub owner/repo")
    );
    let v = semver::Version::parse(version)?;
    ensure!(
        v.build.is_empty(),
        "Build metadata is not supported in release tags"
    );
    Ok(format!(
        "https://github.com/{repo}/releases/download/v{version}/Nimbus-Setup.exe"
    ))
}
fn verify_envelope(raw: &[u8], repo: &str, key: &[u8]) -> Result<UpdateManifest> {
    ensure!(
        raw.len() <= MAX_MANIFEST,
        "{}",
        rc_net::loc("Update manifest is too large", "Манифест слишком большой")
    );
    let env: SignedEnvelope = serde_json::from_slice(raw)?;
    let payload = STANDARD.decode(env.payload)?;
    let sig = STANDARD.decode(env.signature)?;
    signature::UnparsedPublicKey::new(&signature::ED25519, key)
        .verify(&payload, &sig)
        .map_err(|_| {
            anyhow::anyhow!(
                "{}",
                rc_net::loc(
                    "Update signature is invalid",
                    "Подпись обновления недействительна",
                )
            )
        })?;
    let manifest: ManifestPayload = serde_json::from_slice(&payload)?;
    ensure!(
        manifest.format == 1 && manifest.target == "windows-x86_64",
        "{}",
        rc_net::loc(
            "Incompatible update format",
            "Несовместимый формат обновления",
        )
    );
    ensure!(
        manifest.size > 0 && manifest.size <= MAX_SETUP,
        "{}",
        rc_net::loc("Invalid update file size", "Недопустимый размер обновления")
    );
    ensure!(
        manifest.sha256.len() == 64 && manifest.sha256.bytes().all(|b| b.is_ascii_hexdigit()),
        "{}",
        rc_net::loc("Invalid SHA-256 checksum", "Неверный SHA-256")
    );
    ensure!(
        manifest.download_url == asset_url(repo, &manifest.version)?,
        "{}",
        rc_net::loc("Untrusted installer URL", "Недоверенный адрес установщика")
    );
    ensure!(
        manifest.changelog.len() <= 50 && manifest.changelog.iter().all(|s| s.len() <= 2048),
        "{}",
        rc_net::loc(
            "Update changelog is too long",
            "Слишком длинное описание обновления",
        )
    );
    Ok(UpdateManifest(manifest))
}

pub async fn check_for_update(net: &NetClient) -> Result<Option<UpdateManifest>> {
    ensure!(
        updates_configured(),
        "{}",
        rc_net::loc(
            "Updates are not configured in this build",
            "Обновления не настроены в этой сборке",
        )
    );
    let key = trusted_key()?;
    let resp = net.get_bytes(&release_manifest_url(), &[]).await.map_err(|_| {
        anyhow::anyhow!(
            "{}",
            rc_net::loc(
                "Could not connect to GitHub",
                "Не удалось подключиться к GitHub",
            )
        )
    })?;
    if !resp.status.is_success() {
        if rc_net::is_russian() {
            bail!(
                "GitHub HTTP {} (проверь наличие стабильного релиза)",
                resp.status
            );
        } else {
            bail!(
                "GitHub HTTP {} (check that a stable release exists)",
                resp.status
            );
        }
    }
    let manifest = verify_envelope(&resp.body, REPO, &key)?;
    // latest is the stable channel; never automatically suggest a prerelease.
    let version = parse_version(manifest.version())?;
    ensure!(
        version.pre.is_empty(),
        "{}",
        rc_net::loc(
            "Pre-releases are excluded from the stable channel",
            "Предварительный релиз не входит в стабильный канал",
        )
    );
    Ok(is_newer_version(CURRENT_VERSION, manifest.version()).then_some(manifest))
}

pub fn file_hash(mut file: &std::fs::File) -> Result<String> {
    let mut ctx = digest::Context::new(&digest::SHA256);
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        ctx.update(&buf[..n]);
    }
    Ok(hex(ctx.finish().as_ref()))
}
fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join("")
}

struct TempUpdate {
    dir: PathBuf,
    keep: bool,
}
impl Drop for TempUpdate {
    fn drop(&mut self) {
        if !self.keep {
            let _ = std::fs::remove_file(self.dir.join("Nimbus-Setup.exe"));
            let _ = std::fs::remove_dir(&self.dir);
        }
    }
}

/// Download and validate before launching the interactive installer. No unsigned
/// bytes may be executed. Setup asks for final consent, then waits for app exit.
#[cfg(target_os = "windows")]
pub async fn download_and_launch_update(
    net: &NetClient,
    update: UpdateManifest,
    on_progress: impl FnMut(u64, u64) + Send,
) -> Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    ensure!(
        updates_configured(),
        "{}",
        rc_net::loc("Updates are disabled", "Обновления отключены")
    );
    ensure!(
        is_newer_version(CURRENT_VERSION, update.version()),
        "{}",
        rc_net::loc("Update is outdated", "Обновление устарело")
    );
    let exe = std::env::current_exe()?;
    ensure!(
        exe.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("nimbus.exe")),
        "{}",
        rc_net::loc("Unknown executable name", "Неизвестный исполняемый файл")
    );
    let install_dir = exe
        .parent()
        .context(rc_net::loc(
            "Application directory not found",
            "Папка приложения не найдена",
        ))?
        .to_path_buf();
    ensure!(
        !install_dir.join("portable.flag").is_file(),
        "{}",
        rc_net::loc(
            "Portable build updates by replacing Nimbus-Portable.zip",
            "Portable-версия обновляется заменой архива Nimbus-Portable.zip",
        )
    );
    let mut nonce = [0u8; 16];
    SystemRandom::new().fill(&mut nonce).map_err(|_| {
        anyhow::anyhow!(
            "{}",
            rc_net::loc(
                "Failed to generate random nonce",
                "Не удалось получить случайные данные",
            )
        )
    })?;
    let dir = std::env::temp_dir().join(format!("Nimbus-Update-{}", hex(&nonce)));
    std::fs::create_dir(&dir)?;
    let mut temp = TempUpdate { dir, keep: false };
    let dest = temp.dir.join("Nimbus-Setup.exe");
    let payload = update.0;
    net.download_to_file(&payload.download_url, &dest, on_progress)
        .await
        .map_err(|_| {
            anyhow::anyhow!(
                "{}",
                rc_net::loc(
                    "Installer download did not complete",
                    "Скачивание установщика не завершено",
                )
            )
        })?;
    tokio::task::spawn_blocking(move || -> Result<()> {
        // Deny writes/deletes while verifying and starting the exact file.
        let file = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&dest)?;
        ensure!(
            file.metadata()?.len() == payload.size,
            "{}",
            rc_net::loc(
                "Installer size does not match",
                "Размер установщика не совпадает",
            )
        );
        ensure!(
            file_hash(&file)?.eq_ignore_ascii_case(&payload.sha256),
            "{}",
            rc_net::loc(
                "Installer SHA-256 does not match",
                "SHA-256 установщика не совпадает",
            )
        );
        let dir_arg = format!("/DIR={}", install_dir.display());
        std::process::Command::new(&dest)
            .arg("/SP-")
            .arg("/CLOSEAPPLICATIONS")
            .arg(dir_arg)
            .spawn()
            .context(rc_net::loc(
                "Failed to launch verified Setup",
                "Не удалось запустить проверенный Setup",
            ))?;
        drop(file);
        temp.keep = true; // Windows locks the running Setup; TEMP may be cleaned later.
        drop(temp);
        Ok(())
    })
    .await??;
    Ok(())
}

#[cfg(not(target_os = "windows"))]
pub async fn download_and_launch_update(
    _: &NetClient,
    _: UpdateManifest,
    _: impl FnMut(u64, u64) + Send,
) -> Result<()> {
    bail!(
        "{}",
        rc_net::loc(
            "In-app updates are supported on Windows only",
            "Обновление поддерживается только на Windows",
        )
    )
}

/// Validates that an informational release link is a clean `https://` URL on port 443
/// with no embedded credentials, then opens it in the user's default browser.
pub fn is_safe_release_url(url: &str) -> bool {
    let trimmed = url.trim();
    if trimmed.is_empty()
        || trimmed.len() > 512
        || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return false;
    }
    let Ok(parsed) = url::Url::parse(trimmed) else {
        return false;
    };
    parsed.scheme() == "https"
        && parsed.port_or_known_default() == Some(443)
        && parsed.username().is_empty()
        && parsed.password().is_none()
        && parsed.host_str().is_some_and(|h| !h.is_empty())
}

pub fn open_release_url(url: &str) -> bool {
    let target = if url.trim().is_empty() {
        DEFAULT_RELEASES_URL
    } else {
        url.trim()
    };
    if !is_safe_release_url(target) {
        return false;
    }
    #[cfg(target_os = "windows")]
    {
        use std::ffi::c_void;

        #[link(name = "shell32")]
        unsafe extern "system" {
            fn ShellExecuteW(
                hwnd: *mut c_void,
                lpoperation: *const u16,
                lpfile: *const u16,
                lpparameters: *const u16,
                lpdirectory: *const u16,
                nshowcmd: i32,
            ) -> isize;
        }

        let op: Vec<u16> = "open\0".encode_utf16().collect();
        let file: Vec<u16> = target.encode_utf16().chain(std::iter::once(0)).collect();
        let rc = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                op.as_ptr(),
                file.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                5, // SW_SHOW
            )
        };
        rc > 32
    }
    #[cfg(target_os = "linux")]
    {
        std::process::Command::new("xdg-open")
            .arg(target)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .is_ok()
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        let _ = target;
        false
    }
}

/// Setup keeps a previous EXE; only a successfully rendered app marks it healthy.
/// Recovery is performed by Setup --restore-previous, never by overwriting a running EXE.
pub fn mark_startup_ok(exe_dir: &Path) {
    let backup = exe_dir.join("nimbus.exe.setup-backup");
    if let Ok(meta) = std::fs::symlink_metadata(&backup) {
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 {
                return;
            }
        }
        if meta.is_file() {
            let _ = std::fs::remove_file(backup);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};
    #[test]
    fn version_order() {
        assert!(is_newer_version("0.2.0-rc.1", "0.2.0"));
        assert!(!is_newer_version("0.2.0", "0.2.0-rc.2"));
        assert!(!is_newer_version("0.2.0", "9.bad.1"));
        assert!(!is_newer_version("0.2.0", "0.2.0+build"));
        assert!(is_newer_version("0.1.9", "v0.2.0"));
    }
    #[test]
    fn signed_manifest_rejects_tampering_and_wrong_repo() {
        let doc = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        let pair = Ed25519KeyPair::from_pkcs8(doc.as_ref()).unwrap();
        let m = ManifestPayload {
            format: 1,
            version: "0.2.0".into(),
            target: "windows-x86_64".into(),
            download_url: asset_url("owner/Nimbus", "0.2.0").unwrap(),
            sha256: "a".repeat(64),
            size: 10,
            changelog: vec![],
        };
        let payload = serde_json::to_vec(&m).unwrap();
        let mut env = SignedEnvelope {
            payload: STANDARD.encode(&payload),
            signature: STANDARD.encode(pair.sign(&payload).as_ref()),
        };
        let raw = serde_json::to_vec(&env).unwrap();
        assert!(verify_envelope(&raw, "owner/Nimbus", pair.public_key().as_ref()).is_ok());
        assert!(verify_envelope(&raw, "other/Nimbus", pair.public_key().as_ref()).is_err());
        assert!(verify_envelope(&raw, "owner/Nimbus", &[0; 32]).is_err());
        let mut m = m;
        m.size += 1;
        env.payload = STANDARD.encode(serde_json::to_vec(&m).unwrap());
        assert!(
            verify_envelope(
                &serde_json::to_vec(&env).unwrap(),
                "owner/Nimbus",
                pair.public_key().as_ref()
            )
            .is_err()
        );
    }
    #[test]
    fn known_sha256_vector() {
        assert_eq!(
            hex(digest::digest(&digest::SHA256, b"abc").as_ref()),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
    #[test]
    fn bad_repo_rejected() {
        for s in ["", "../a", "a/b/c", "a/b?x", "a//b", "a/b%20"] {
            assert!(!valid_repo(s));
        }
    }
}
