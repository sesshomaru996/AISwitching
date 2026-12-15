use crate::{
    fsutil,
    providers::{Snapshot, decode_base64},
    store::{ImportSummary, Profile, Vault},
};
use aes_gcm::{
    Aes256Gcm, KeyInit, Nonce,
    aead::{Aead, Payload},
};
use anyhow::{Context, Result, anyhow, ensure};
use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::{
    fs,
    path::{Path, PathBuf},
};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::Controls::Dialogs::{
        GetOpenFileNameW, GetSaveFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR,
        OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    },
};
use zeroize::Zeroizing;

pub const EXPORT_MAGIC: &str = "AISWITCHING_VAULT_EXPORT";
pub const EXPORT_VERSION: u32 = 1;
pub const DEFAULT_KDF_ITERATIONS: u32 = 210_000;
pub const MIN_PASSPHRASE_LEN: usize = 8;

type HmacSha256 = Hmac<Sha256>;

#[derive(Clone, Serialize, Deserialize)]
pub struct ExportEntry {
    pub profile: Profile,
    pub snapshot: Snapshot,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct VaultExportBundle {
    pub version: u32,
    pub exported_at: DateTime<Utc>,
    pub entries: Vec<ExportEntry>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct EncryptedVaultEnvelope {
    pub magic: String,
    pub version: u32,
    pub kdf: String,
    pub iterations: u32,
    pub cipher: String,
    pub salt_b64: String,
    pub nonce_b64: String,
    pub ciphertext_b64: String,
}

fn envelope_aad(iterations: u32) -> String {
    format!("{EXPORT_MAGIC}:v{EXPORT_VERSION}:pbkdf2-hmac-sha256:aes-256-gcm:{iterations}")
}

/// RFC 2898 PBKDF2-HMAC-SHA256.
pub fn pbkdf2_hmac_sha256(password: &[u8], salt: &[u8], iterations: u32, out: &mut [u8]) {
    assert!(iterations > 0, "PBKDF2 iterations must be >= 1");
    let template =
        <HmacSha256 as Mac>::new_from_slice(password).expect("HMAC accepts any key length");
    let mut block_index = 1u32;
    let mut offset = 0usize;

    while offset < out.len() {
        let mut mac = template.clone();
        mac.update(salt);
        mac.update(&block_index.to_be_bytes());
        let mut u: [u8; 32] = mac.finalize().into_bytes().into();
        let mut t = u;

        for _ in 1..iterations {
            let mut next_mac = template.clone();
            next_mac.update(&u);
            u = next_mac.finalize().into_bytes().into();
            for (acc, &byte) in t.iter_mut().zip(u.iter()) {
                *acc ^= byte;
            }
        }

        let take = (out.len() - offset).min(32);
        out[offset..offset + take].copy_from_slice(&t[..take]);
        offset += take;
        block_index = block_index
            .checked_add(1)
            .expect("PBKDF2 output block count overflow");
    }
}

fn encode_b64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 0x3F) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 0x3F) as usize] as char
        } else {
            '='
        });
    }
    out
}

pub fn encrypt_bundle(bundle: &VaultExportBundle, passphrase: &str) -> Result<Vec<u8>> {
    encrypt_bundle_with_iterations(bundle, passphrase, DEFAULT_KDF_ITERATIONS)
}

pub(crate) fn encrypt_bundle_with_iterations(
    bundle: &VaultExportBundle,
    passphrase: &str,
    iterations: u32,
) -> Result<Vec<u8>> {
    ensure!(
        passphrase.chars().count() >= MIN_PASSPHRASE_LEN,
        tr!("vault_crypto.length", minimum = MIN_PASSPHRASE_LEN)
    );
    ensure!(
        (1_000..=2_000_000).contains(&iterations),
        crate::i18n::t("vault_crypto.iterations")
    );

    let mut salt = [0u8; 16];
    let mut nonce_bytes = [0u8; 12];
    rand::rngs::OsRng.fill_bytes(&mut salt);
    rand::rngs::OsRng.fill_bytes(&mut nonce_bytes);

    let mut key = Zeroizing::new([0u8; 32]);
    pbkdf2_hmac_sha256(passphrase.as_bytes(), &salt, iterations, &mut *key);

    let plaintext = Zeroizing::new(serde_json::to_vec(bundle)?);
    let cipher = Aes256Gcm::new_from_slice(&*key).map_err(|_| anyhow!(crate::i18n::t("vault_crypto.init")))?;
    let aad = envelope_aad(iterations);
    let ciphertext = cipher
        .encrypt(
            Nonce::from_slice(&nonce_bytes),
            Payload {
                msg: &plaintext,
                aad: aad.as_bytes(),
            },
        )
        .map_err(|_| anyhow!(crate::i18n::t("vault_crypto.encrypt")))?;

    let envelope = EncryptedVaultEnvelope {
        magic: EXPORT_MAGIC.to_owned(),
        version: EXPORT_VERSION,
        kdf: "pbkdf2-hmac-sha256".to_owned(),
        iterations,
        cipher: "aes-256-gcm".to_owned(),
        salt_b64: encode_b64(&salt),
        nonce_b64: encode_b64(&nonce_bytes),
        ciphertext_b64: encode_b64(&ciphertext),
    };
    Ok(serde_json::to_vec_pretty(&envelope)?)
}

pub fn decrypt_bundle(bytes: &[u8], passphrase: &str) -> Result<VaultExportBundle> {
    ensure!(!passphrase.is_empty(), crate::i18n::t("vault_crypto.required"));
    let envelope: EncryptedVaultEnvelope =
        serde_json::from_slice(bytes).context(crate::i18n::t("vault_crypto.format"))?;
    ensure!(
        envelope.magic == EXPORT_MAGIC,
        crate::i18n::t("vault_crypto.export")
    );
    ensure!(
        envelope.version == EXPORT_VERSION,
        tr!("vault_crypto.version", version = envelope.version)
    );
    ensure!(
        envelope.kdf == "pbkdf2-hmac-sha256" && envelope.cipher == "aes-256-gcm",
        crate::i18n::t("vault_crypto.algorithm")
    );
    ensure!(
        (1_000..=2_000_000).contains(&envelope.iterations),
        crate::i18n::t("vault_crypto.kdf")
    );

    let salt = decode_base64(&envelope.salt_b64, false).context(crate::i18n::t("vault_crypto.salt"))?;
    let nonce_bytes =
        decode_base64(&envelope.nonce_b64, false).context(crate::i18n::t("vault_crypto.nonce"))?;
    let ciphertext =
        decode_base64(&envelope.ciphertext_b64, false).context(crate::i18n::t("vault_crypto.ciphertext"))?;
    ensure!(salt.len() == 16, crate::i18n::t("vault_crypto.salt_length"));
    ensure!(nonce_bytes.len() == 12, crate::i18n::t("vault_crypto.nonce_length"));

    let mut key = Zeroizing::new([0u8; 32]);
    pbkdf2_hmac_sha256(passphrase.as_bytes(), &salt, envelope.iterations, &mut *key);

    let cipher = Aes256Gcm::new_from_slice(&*key).map_err(|_| anyhow!(crate::i18n::t("vault_crypto.init")))?;
    let aad = envelope_aad(envelope.iterations);
    let plaintext = Zeroizing::new(
        cipher
            .decrypt(
                Nonce::from_slice(&nonce_bytes),
                Payload {
                    msg: &ciphertext,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| anyhow!(crate::i18n::t("vault_crypto.incorrect")))?,
    );

    let bundle: VaultExportBundle =
        serde_json::from_slice(&plaintext).context(crate::i18n::t("vault_crypto.contents"))?;
    ensure!(
        bundle.version == EXPORT_VERSION,
        crate::i18n::t("vault_crypto.data_version")
    );
    Ok(bundle)
}

pub fn export_vault_to_file(vault: &Vault, path: &Path, passphrase: &str) -> Result<usize> {
    let mut entries = Vec::with_capacity(vault.profiles().len());
    for profile in vault.profiles() {
        let snapshot = vault
            .snapshot(profile.id)
            .with_context(|| tr!("vault_crypto.snapshot", name = profile.name))?;
        entries.push(ExportEntry {
            profile: profile.clone(),
            snapshot,
        });
    }
    let count = entries.len();
    let bundle = VaultExportBundle {
        version: EXPORT_VERSION,
        exported_at: Utc::now(),
        entries,
    };
    let encrypted = encrypt_bundle(&bundle, passphrase)?;
    fsutil::atomic_write(path, &encrypted)?;
    Ok(count)
}

pub fn import_vault_from_file(
    vault: &mut Vault,
    path: &Path,
    passphrase: &str,
    overwrite_duplicates: bool,
) -> Result<ImportSummary> {
    let bytes = fs::read(path).context(crate::i18n::t("vault_crypto.read"))?;
    let bundle = decrypt_bundle(&bytes, passphrase)?;
    let pairs: Vec<(Profile, Snapshot)> = bundle
        .entries
        .into_iter()
        .map(|entry| (entry.profile, entry.snapshot))
        .collect();
    vault.import_entries(pairs, overwrite_duplicates)
}

pub fn pick_export_file_path(owner_hwnd: isize) -> Option<PathBuf> {
    open_file_dialog(owner_hwnd, true)
}

pub fn pick_import_file_path(owner_hwnd: isize) -> Option<PathBuf> {
    open_file_dialog(owner_hwnd, false)
}

fn open_file_dialog(owner_hwnd: isize, save: bool) -> Option<PathBuf> {
    let mut filter: Vec<u16> = format!(
        "{} (*.aiswitch)\0*.aiswitch\0{} (*.*)\0*.*\0\0",
        crate::i18n::t("vault_crypto.vault"),
        crate::i18n::t("vault_crypto.all_files"),
    )
        .encode_utf16()
        .collect();
    let mut def_ext: Vec<u16> = "aiswitch".encode_utf16().collect();
    let mut title: Vec<u16> = if save {
        crate::i18n::t("vault_crypto.save")
    } else {
        crate::i18n::t("vault_crypto.open")
    }
    .encode_utf16()
    .collect();
    title.push(0);

    let mut file_buf = vec![0u16; 1024];
    if save {
        let default_name: Vec<u16> = "aiswitching-vault.aiswitch".encode_utf16().collect();
        let copy_len = default_name.len().min(file_buf.len() - 1);
        file_buf[..copy_len].copy_from_slice(&default_name[..copy_len]);
    }

    let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = owner_hwnd as HWND;
    ofn.lpstrFilter = filter.as_mut_ptr();
    ofn.lpstrFile = file_buf.as_mut_ptr();
    ofn.nMaxFile = file_buf.len() as u32;
    ofn.lpstrTitle = title.as_ptr();
    ofn.lpstrDefExt = def_ext.as_mut_ptr();
    ofn.Flags = if save {
        OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR
    } else {
        OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR
    };

    let ok = unsafe {
        if save {
            GetSaveFileNameW(&mut ofn)
        } else {
            GetOpenFileNameW(&mut ofn)
        }
    };
    if ok == 0 {
        return None;
    }
    let end = file_buf.iter().position(|&c| c == 0).unwrap_or(file_buf.len());
    if end == 0 {
        return None;
    }
    Some(PathBuf::from(String::from_utf16_lossy(&file_buf[..end])))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        fsutil::TestDir,
        providers::{Codex, Provider, ProviderId},
        store::ColorTag,
    };

    #[test]
    fn pbkdf2_hmac_sha256_matches_rfc6070_vectors() {
        // RFC 7914 / Test vector: P="password", S="salt", c=1, dkLen=32
        let mut out1 = [0u8; 32];
        pbkdf2_hmac_sha256(b"password", b"salt", 1, &mut out1);
        assert_eq!(
            out1.iter().map(|b| format!("{b:02x}")).collect::<String>(),
            "120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b"
        );

        // P="password", S="salt", c=4096, dkLen=32
        let mut out2 = [0u8; 32];
        pbkdf2_hmac_sha256(b"password", b"salt", 4096, &mut out2);
        assert_eq!(
            out2.iter().map(|b| format!("{b:02x}")).collect::<String>(),
            "c5e478d59288c841aa530db6845c4c8d962893a001ce4e11a4963873aa98134a"
        );
    }

    #[test]
    fn encrypted_export_import_roundtrip_wrong_passphrase_and_tamper() {
        let src_vault_dir = TestDir::new();
        let dst_vault_dir = TestDir::new();
        let codex_dir = TestDir::new();
        let export_dir = TestDir::new();
        let codex = Codex(codex_dir.0.clone());

        // {"email":"alice@example.com"} -> eyJlbWFpbCI6ImFsaWNlQGV4YW1wbGUuY29tIn0
        let auth_a = br#"{"auth_mode":"chatgpt","tokens":{"id_token":"e30.eyJlbWFpbCI6ImFsaWNlQGV4YW1wbGUuY29tIn0.sig","access_token":"secret-access-alice","refresh_token":"secret-refresh-alice","account_id":"acc-alice"}}"#;
        std::fs::write(codex_dir.0.join("auth.json"), auth_a).unwrap();

        let mut src_vault = Vault::load(src_vault_dir.0.clone()).unwrap();
        let snap_a = codex.capture().unwrap();
        let id_a = src_vault
            .save(&codex, None, "Alice Work", snap_a.clone())
            .unwrap();
        src_vault
            .update_metadata(id_a, "Alice Work", Some("Private note".into()), ColorTag::Purple)
            .unwrap();

        // Short passphrase rejected
        let export_path = export_dir.0.join("backup.aiswitch");
        assert!(export_vault_to_file(&src_vault, &export_path, "short").is_err());

        // Export with valid passphrase (use fast helper for tamper test, and real export_vault_to_file once)
        let exported_count =
            export_vault_to_file(&src_vault, &export_path, "correct-horse-battery").unwrap();
        assert_eq!(exported_count, 1);

        let raw_export = fs::read_to_string(&export_path).unwrap();
        assert!(!raw_export.contains("secret-access-alice"));
        assert!(!raw_export.contains("secret-refresh-alice"));
        assert!(!raw_export.contains("alice@example.com"));
        assert!(raw_export.contains(EXPORT_MAGIC));

        // Wrong passphrase fails
        let mut dst_vault = Vault::load(dst_vault_dir.0.clone()).unwrap();
        assert!(
            import_vault_from_file(&mut dst_vault, &export_path, "wrong-passphrase", false).is_err()
        );

        // Tampered ciphertext fails
        let mut tampered: EncryptedVaultEnvelope = serde_json::from_str(&raw_export).unwrap();
        tampered.iterations = tampered.iterations.saturating_add(1);
        let tampered_path = export_dir.0.join("tampered.aiswitch");
        fs::write(&tampered_path, serde_json::to_vec(&tampered).unwrap()).unwrap();
        assert!(
            import_vault_from_file(
                &mut dst_vault,
                &tampered_path,
                "correct-horse-battery",
                false
            )
            .is_err()
        );

        // Successful import into clean destination vault preserves metadata & never changes active
        let summary = import_vault_from_file(
            &mut dst_vault,
            &export_path,
            "correct-horse-battery",
            false,
        )
        .unwrap();
        assert_eq!(
            summary,
            ImportSummary {
                imported: 1,
                updated: 0,
                skipped: 0
            }
        );
        assert_eq!(dst_vault.active(ProviderId::Codex), None);
        assert_eq!(dst_vault.profiles().len(), 1);
        let imported_profile = &dst_vault.profiles()[0];
        assert_eq!(imported_profile.name, "Alice Work");
        assert_eq!(imported_profile.note.as_deref(), Some("Private note"));
        assert_eq!(imported_profile.color_tag, ColorTag::Purple);
        assert_eq!(dst_vault.snapshot(imported_profile.id).unwrap(), snap_a);

        // Re-importing with overwrite=false skips duplicate; overwrite=true updates
        let skip_summary = import_vault_from_file(
            &mut dst_vault,
            &export_path,
            "correct-horse-battery",
            false,
        )
        .unwrap();
        assert_eq!(
            skip_summary,
            ImportSummary {
                imported: 0,
                updated: 0,
                skipped: 1
            }
        );

        let update_summary = import_vault_from_file(
            &mut dst_vault,
            &export_path,
            "correct-horse-battery",
            true,
        )
        .unwrap();
        assert_eq!(
            update_summary,
            ImportSummary {
                imported: 0,
                updated: 1,
                skipped: 0
            }
        );
        assert_eq!(dst_vault.profiles().len(), 1);
    }
}
