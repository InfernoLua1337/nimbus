#[cfg(target_os = "windows")]
mod imp {
    use anyhow::{Result, anyhow};
    use std::ptr;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    };

    const ENTROPY: &[u8] = b"Nimbus.Windows.DPAPI.Session.v1";
    const LEGACY_RUSTSOUND_ENTROPY: &[u8] = b"Rustsound.Windows.DPAPI.Session.v1";
    const LEGACY_RUSTCLOUD_ENTROPY: &[u8] = b"RustCloud.Windows.DPAPI.Session.v1";

    pub fn protect_bytes(plain: &[u8]) -> Result<Vec<u8>> {
        if plain.is_empty() {
            return Ok(Vec::new());
        }
        let cb_data = u32::try_from(plain.len())
            .map_err(|_| anyhow!("DPAPI input exceeds maximum length"))?;
        let in_blob = CRYPT_INTEGER_BLOB {
            cbData: cb_data,
            pbData: plain.as_ptr() as *mut u8,
        };
        let entropy_blob = CRYPT_INTEGER_BLOB {
            cbData: ENTROPY.len() as u32,
            pbData: ENTROPY.as_ptr() as *mut u8,
        };
        let mut out_blob = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: ptr::null_mut(),
        };

        let ok = unsafe {
            CryptProtectData(
                &in_blob,
                ptr::null(),
                &entropy_blob,
                ptr::null_mut(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        };
        if ok == 0 || out_blob.pbData.is_null() {
            return Err(anyhow!("Windows DPAPI CryptProtectData failed"));
        }

        let protected = unsafe {
            let slice = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize);
            let vec = slice.to_vec();
            LocalFree(out_blob.pbData as _);
            vec
        };
        Ok(protected)
    }

    pub fn unprotect_bytes(cipher: &[u8]) -> Result<Vec<u8>> {
        if cipher.is_empty() {
            return Ok(Vec::new());
        }
        unprotect_with_entropy(cipher, ENTROPY)
            .or_else(|_| unprotect_with_entropy(cipher, LEGACY_RUSTSOUND_ENTROPY))
            .or_else(|_| unprotect_with_entropy(cipher, LEGACY_RUSTCLOUD_ENTROPY))
    }

    fn unprotect_with_entropy(cipher: &[u8], entropy: &[u8]) -> Result<Vec<u8>> {
        let cb_data = u32::try_from(cipher.len())
            .map_err(|_| anyhow!("DPAPI ciphertext exceeds maximum length"))?;
        let in_blob = CRYPT_INTEGER_BLOB {
            cbData: cb_data,
            pbData: cipher.as_ptr() as *mut u8,
        };
        let entropy_blob = CRYPT_INTEGER_BLOB {
            cbData: entropy.len() as u32,
            pbData: entropy.as_ptr() as *mut u8,
        };
        let mut out_blob = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: ptr::null_mut(),
        };

        let ok = unsafe {
            CryptUnprotectData(
                &in_blob,
                ptr::null_mut(),
                &entropy_blob,
                ptr::null_mut(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        };
        if ok == 0 || out_blob.pbData.is_null() {
            return Err(anyhow!("Windows DPAPI CryptUnprotectData failed"));
        }

        let plain = unsafe {
            let len = out_blob.cbData as usize;
            let slice = std::slice::from_raw_parts(out_blob.pbData, len);
            let vec = slice.to_vec();
            for i in 0..len {
                std::ptr::write_volatile(out_blob.pbData.add(i), 0);
            }
            std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
            LocalFree(out_blob.pbData as _);
            vec
        };
        Ok(plain)
    }
}

/// Cross-platform authenticated encryption fallback for Linux/Unix using `ring`
/// ChaCha20-Poly1305 with a per-user 256-bit key stored in `<config_dir>/Nimbus/.secret_key`
/// with strict `0600` file permissions.
#[cfg(not(target_os = "windows"))]
mod imp {
    use anyhow::{Context, Result, anyhow};
    use ring::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, Nonce, UnboundKey};
    use ring::rand::{SecureRandom, SystemRandom};
    use std::io::Write;
    use std::path::PathBuf;

    const MAGIC: &[u8; 5] = b"NMBK1";
    const NONCE_LEN: usize = 12;
    const KEY_LEN: usize = 32;
    const AAD_BYTES: &[u8] = b"Nimbus.Local.Secret.v1";

    fn key_path() -> Result<PathBuf> {
        let base = dirs::config_dir()
            .ok_or_else(|| anyhow!("unable to resolve user config directory for secret key"))?;
        Ok(base.join("Nimbus").join(".secret_key"))
    }

    fn load_or_create_key() -> Result<[u8; KEY_LEN]> {
        let path = key_path()?;
        if let Ok(bytes) = std::fs::read(&path) {
            if bytes.len() == KEY_LEN {
                let mut key = [0u8; KEY_LEN];
                key.copy_from_slice(&bytes);
                return Ok(key);
            }
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("failed to create config dir {}", parent.display()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
            }
        }
        let mut key = [0u8; KEY_LEN];
        SystemRandom::new()
            .fill(&mut key)
            .map_err(|_| anyhow!("CSPRNG failed generating secret key"))?;
        let mut opts = std::fs::OpenOptions::new();
        opts.create(true).write(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts
            .open(&path)
            .with_context(|| format!("failed to create secret key {}", path.display()))?;
        file.write_all(&key)?;
        file.sync_all()?;
        Ok(key)
    }

    pub fn protect_bytes_with_key(key_bytes: &[u8; KEY_LEN], plain: &[u8]) -> Result<Vec<u8>> {
        if plain.is_empty() {
            return Ok(Vec::new());
        }
        let unbound = UnboundKey::new(&CHACHA20_POLY1305, key_bytes)
            .map_err(|_| anyhow!("invalid secret key"))?;
        let key = LessSafeKey::new(unbound);
        let mut nonce_bytes = [0u8; NONCE_LEN];
        SystemRandom::new()
            .fill(&mut nonce_bytes)
            .map_err(|_| anyhow!("CSPRNG failed generating nonce"))?;
        let nonce = Nonce::assume_unique_for_key(nonce_bytes);
        let mut in_out = plain.to_vec();
        key.seal_in_place_append_tag(nonce, Aad::from(AAD_BYTES), &mut in_out)
            .map_err(|_| anyhow!("secret encryption failed"))?;
        let mut out = Vec::with_capacity(MAGIC.len() + NONCE_LEN + in_out.len());
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&nonce_bytes);
        out.extend_from_slice(&in_out);
        Ok(out)
    }

    pub fn unprotect_bytes_with_key(key_bytes: &[u8; KEY_LEN], cipher: &[u8]) -> Result<Vec<u8>> {
        if cipher.is_empty() {
            return Ok(Vec::new());
        }
        let rest = cipher
            .strip_prefix(MAGIC)
            .ok_or_else(|| anyhow!("invalid secret ciphertext header"))?;
        if rest.len() < NONCE_LEN + CHACHA20_POLY1305.tag_len() {
            return Err(anyhow!("secret ciphertext is truncated"));
        }
        let (nonce_slice, ct) = rest.split_at(NONCE_LEN);
        let mut nonce_bytes = [0u8; NONCE_LEN];
        nonce_bytes.copy_from_slice(nonce_slice);
        let unbound = UnboundKey::new(&CHACHA20_POLY1305, key_bytes)
            .map_err(|_| anyhow!("invalid secret key"))?;
        let key = LessSafeKey::new(unbound);
        let nonce = Nonce::assume_unique_for_key(nonce_bytes);
        let mut buf = ct.to_vec();
        let plain = key
            .open_in_place(nonce, Aad::from(AAD_BYTES), &mut buf)
            .map_err(|_| anyhow!("secret decryption failed"))?;
        Ok(plain.to_vec())
    }

    pub fn protect_bytes(plain: &[u8]) -> Result<Vec<u8>> {
        if plain.is_empty() {
            return Ok(Vec::new());
        }
        let key = load_or_create_key()?;
        protect_bytes_with_key(&key, plain)
    }

    pub fn unprotect_bytes(cipher: &[u8]) -> Result<Vec<u8>> {
        if cipher.is_empty() {
            return Ok(Vec::new());
        }
        let key = load_or_create_key()?;
        unprotect_bytes_with_key(&key, cipher)
    }
}

/// Шифрует произвольные байты (например `oauth_token`) с привязкой к текущему пользователю
/// (нативный Windows DPAPI на Windows, ChaCha20-Poly1305 + `0600` ключ на Linux/Unix).
pub fn protect_bytes(plain: &[u8]) -> anyhow::Result<Vec<u8>> {
    imp::protect_bytes(plain)
}

/// Расшифровывает байты, ранее защищённые через `protect_bytes` (с поддержкой legacy entropy на Windows).
pub fn unprotect_bytes(cipher: &[u8]) -> anyhow::Result<Vec<u8>> {
    imp::unprotect_bytes(cipher)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dpapi_roundtrip_encrypts_and_decrypts_token() {
        let secret = b"2-298471-123456789-AbCdEfGhIjKlMn";
        #[cfg(target_os = "windows")]
        {
            let enc = protect_bytes(secret).expect("protect_bytes must succeed");
            assert_ne!(enc.as_slice(), secret);
            let dec = unprotect_bytes(&enc).expect("unprotect_bytes must succeed");
            assert_eq!(dec.as_slice(), secret);
        }
        #[cfg(not(target_os = "windows"))]
        {
            let key = [0x42u8; 32];
            let enc = imp::protect_bytes_with_key(&key, secret).expect("encrypt must succeed");
            assert_ne!(enc.as_slice(), secret);
            let dec = imp::unprotect_bytes_with_key(&key, &enc).expect("decrypt must succeed");
            assert_eq!(dec.as_slice(), secret);
        }
    }
}
