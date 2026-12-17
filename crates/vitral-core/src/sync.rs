use crate::clip::ClipboardEntry;
use crate::eng::{LangMode, OpenCcMode, SchemaKind};
use crate::error::VitralError;
use crate::imp::ImportedLexiconEntry;
use crate::ret::RetentionEngine;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{Key, XChaCha20Poly1305, XNonce};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::Cursor;

#[derive(Default)]
pub(crate) struct SyncEvents {
    seq: parking_lot::Mutex<u64>,
    changed: parking_lot::Condvar,
}

impl SyncEvents {
    pub fn notify(&self) {
        let mut seq = self.seq.lock();
        *seq = seq.wrapping_add(1);
        self.changed.notify_all();
    }

    pub fn current(&self) -> u64 {
        *self.seq.lock()
    }

    pub fn wait(&self, since: u64, timeout_ms: u64) -> u64 {
        let mut seq = self.seq.lock();
        self.changed.wait_while_for(
            &mut seq, |value| *value == since, std::time::Duration::from_millis(timeout_ms.min(5_000)),
        );
        *seq
    }
}

const ENVELOPE_MAGIC: &[u8; 5] = b"VTRL1";
pub(crate) const V2_MAGIC: &[u8; 8] = b"VITRAL2\0";
const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 24;
const DEFAULT_SYNC_PASSPHRASE: &[u8] = b"vitral-default-sync-key-v1";

pub(crate) fn merge_alias(v: &mut serde_json::Value, key: &str, alias: &str) -> Result<(), VitralError> {
    if let Some(fields) = v.as_object_mut() {
        if let Some(legacy) = fields.remove(alias) {
            if fields.get(key).is_some_and(|current| current != &legacy) {
                return Err(VitralError::InvalidArgument(format!("conflicting {key} and {alias}")));
            }
            fields.entry(key).or_insert(legacy);
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeviceTier {
    Lan = 0,
    Wan = 1,
    Offline = 2,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelayDevice {
    #[serde(alias = "id")]
    pub device_id: String,
    pub device_name: String,
    pub tier: DeviceTier,
    #[serde(default, alias = "transfer_count")]
    pub usage_count: u64,
    #[serde(default)]
    pub last_used_ms: u64,
    #[serde(default)]
    pub lan_online: Option<bool>,
    #[serde(default)]
    pub wan_online: Option<bool>,
    #[serde(default)]
    pub localsend_url: Option<String>,
}

impl RelayDevice {
    // The configured fields are independent overrides. Discovery can still
    // supply a missing address for a device with a manually assigned name.
    pub(crate) fn merge_discovery(&mut self, name: String, lan_url: Option<String>, manual: Option<&Self>) {
        if manual.is_none_or(|d| d.device_name.trim().is_empty()) {
            self.device_name = name;
        }
        if let Some(url) = lan_url {
            if manual.and_then(|d| d.localsend_url.as_deref()).is_none_or(|url| url.trim().is_empty()) {
                self.localsend_url = Some(url);
            }
            self.lan_online = Some(true);
        } else {
            self.wan_online = Some(true);
            if self.lan_online.is_none() && self.tier != DeviceTier::Lan {
                self.lan_online = Some(false);
            }
        }
        self.tier = self.effective_tier();
    }

    pub fn effective_tier(&self) -> DeviceTier {
        match (self.lan_online, self.wan_online) {
            (Some(true), _) => DeviceTier::Lan,
            (Some(false), Some(true)) => DeviceTier::Wan,
            (Some(false), _) => DeviceTier::Offline,
            _ => self.tier,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelaySendResult {
    pub transfer_id: String,
    pub device_id: String,
    pub transport: String,
    pub sha256: String,
    pub status: String,
    pub transfer_status: crate::TransferStatus,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayReceivedItem {
    pub transfer_id: String,
    pub raw_bytes: Vec<u8>,
    pub is_file: bool,
    pub file_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedRelayFile {
    pub transfer_id: String,
    #[serde(default)]
    pub protocol_id: String,
    #[serde(default)]
    pub is_file: bool,
    pub file_name: String,
    pub local_path: String,
    pub size_bytes: u64,
    pub sha256: String,
    pub sender_device: String,
    pub received_at_ms: u64,
    pub source: String,
}

impl StagedRelayFile {
    /// The remote name is display metadata only. Never let it select a local path.
    pub(crate) fn stage(
        dir: &std::path::Path,
        delivery: &crate::relay::Delivery<'_>,
        mut index: impl FnMut(Option<&Self>) -> Result<(), VitralError>,
    ) -> Result<Self, VitralError> {
        use std::fs::{self, File};
        use std::io::Write;
        let io = |e: std::io::Error| VitralError::Io(format!("relay staging: {e}"));
        let mut random = [0u8; 16];
        getrandom::getrandom(&mut random)
            .map_err(|e| VitralError::Internal(format!("relay staging CSPRNG: {e}")))?;
        let name = format!("{:032x}", u128::from_be_bytes(random));
        let temp = dir.join(format!(".{name}.tmp"));
        let path = dir.join(&name);
        let local_path = path.to_str().ok_or_else(|| {
            VitralError::InvalidArgument("staging path must be UTF-8".into())
        })?;
        let data = delivery.data;
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
            options.mode(0o600);
            builder.mode(0o700);
        }
        builder.recursive(true).create(dir).map_err(io)?;
        if !fs::symlink_metadata(dir).map_err(io)?.is_dir() {
            return Err(VitralError::InvalidArgument("invalid relay staging directory".into()));
        }
        let mut file = options.open(&temp).map_err(io)?;
        let mut published = false;
        let mut indexed = false;
        let result = (|| {
            file.write_all(data).map_err(io)?;
            file.sync_all().map_err(io)?;
            drop(file);
            let mut stored = File::open(&temp).map_err(io)?;
            let mut hash = Sha256::new();
            let size = std::io::copy(&mut stored, &mut hash).map_err(io)?;
            if size != data.len() as u64 || format!("{:x}", hash.finalize()) != delivery.sha256 {
                return Err(VitralError::Integrity("staged relay verification failed".into()));
            }
            drop(stored);
            let staged = Self {
                transfer_id: name,
                protocol_id: delivery.protocol_id.into(),
                is_file: delivery.is_file,
                file_name: delivery.file_name.rsplit(['/', '\\']).next()
                    .filter(|s| !matches!(*s, "" | "." | "..") && !s.contains('\0'))
                    .unwrap_or("payload.bin").into(),
                local_path: local_path.into(),
                size_bytes: size,
                sha256: delivery.sha256.into(),
                sender_device: delivery.sender.into(),
                received_at_ms: RetentionEngine::now_epoch_ms(),
                source: if delivery.webdav_sha256.is_some() { "webdav" } else { "lan" }.into(),
            };
            // A crash can leave an index entry without a file (ignored on load),
            // but never a visible file without its protocol ID.
            index(Some(&staged))?;
            indexed = true;
            fs::rename(&temp, &path).map_err(io)?;
            published = true;
            #[cfg(unix)]
            File::open(dir).and_then(|d| d.sync_all()).map_err(io)?;
            Ok(staged)
        })();
        if result.is_err() {
            let _ = fs::remove_file(if published { path } else { temp });
            if indexed {
                index(None)?;
            }
        }
        result
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelayPollResult {
    pub received: Vec<String>,
    pub deleted_count: usize,
    #[serde(default)]
    pub received_items: Vec<RelayReceivedItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CleanupResult {
    pub purged_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RestoreResult {
    pub restored: bool,
    pub cloud_root: String,
    pub snapshots_applied: usize,
}

pub fn sort_devices_mru(devices: &mut [RelayDevice]) {
    devices.sort_by(|a, b| {
        a.effective_tier()
            .cmp(&b.effective_tier())
            .then_with(|| b.last_used_ms.cmp(&a.last_used_ms))
            .then_with(|| b.usage_count.cmp(&a.usage_count))
            .then_with(|| a.device_id.cmp(&b.device_id))
    });
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfileBackup {
    #[serde(default = "crate::shortcuts::defaults")]
    pub shortcuts: Vec<crate::shortcuts::ShortcutBinding>,
    pub schema_version: u32,
    pub schema: SchemaKind,
    pub opencc_mode: OpenCcMode,
    pub clipboard_ring_capacity: usize,
    pub frecency_half_life_sec: f64,
    pub app_lang_memory: HashMap<String, LangMode>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LexiconSnapshotPayload {
    pub schema_version: u32,
    pub retention: RetentionEngine,
    pub imported_entries: Vec<ImportedLexiconEntry>,
}

pub fn sha256_hex(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn key_material(sync_key: Option<&str>) -> &[u8] {
    match sync_key.map(str::trim) {
        Some(k) if !k.is_empty() => k.as_bytes(),
        _ => DEFAULT_SYNC_PASSPHRASE,
    }
}

fn derive_key(sync_key: Option<&str>) -> [u8; 32] {
    Sha256::digest(key_material(sync_key)).into()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EncryptionSecurityLevel {
    UserKeyV2,
    DefaultFallbackKey,
}

pub fn encryption_security_level(key: Option<&str>) -> EncryptionSecurityLevel {
    if key_material(key) == DEFAULT_SYNC_PASSPHRASE {
        EncryptionSecurityLevel::DefaultFallbackKey
    } else {
        EncryptionSecurityLevel::UserKeyV2
    }
}

/// RFC 5869 HKDF-SHA256. Callers should provide high-entropy key material.
pub fn hkdf_sha256(
    ikm: &[u8],
    salt: &[u8],
    info: &[u8],
    out_len: usize,
) -> Result<Vec<u8>, VitralError> {
    fn hmac(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
        let mut block = [0u8; 64];
        if key.len() > block.len() {
            block[..32].copy_from_slice(&Sha256::digest(key));
        } else {
            block[..key.len()].copy_from_slice(key);
        }
        let mut inner = Sha256::new().chain_update(block.map(|b| b ^ 0x36));
        for part in parts {
            inner.update(part);
        }
        Sha256::new()
            .chain_update(block.map(|b| b ^ 0x5c))
            .chain_update(inner.finalize())
            .finalize()
            .into()
    }
    if out_len > 255 * 32 {
        return Err(VitralError::InvalidArgument("HKDF output too long".into()));
    }
    let prk = hmac(salt, &[ikm]);
    let mut output = Vec::with_capacity(out_len);
    for counter in 1..=out_len.div_ceil(32) {
        let previous = &output[output.len().saturating_sub(32)..];
        let next = hmac(&prk, &[previous, info, &[counter as u8]]);
        output.extend_from_slice(&next[..32.min(out_len - output.len())]);
    }
    Ok(output)
}

fn v2_cipher(
    passphrase: Option<&str>,
    salt: &[u8],
    purpose: &str,
    context: &str,
) -> Result<(XChaCha20Poly1305, Vec<u8>), VitralError> {
    if purpose.is_empty() {
        return Err(VitralError::InvalidArgument("empty envelope purpose".into()));
    }
    // A length prefix keeps (purpose, context) unambiguous even with embedded NULs.
    let mut aad = V2_MAGIC.to_vec();
    aad.extend_from_slice(&(purpose.len() as u64).to_be_bytes());
    aad.extend_from_slice(purpose.as_bytes());
    let key = hkdf_sha256(key_material(passphrase), salt, &aad, 32)?;
    aad.extend_from_slice(context.as_bytes());
    let cipher = XChaCha20Poly1305::new_from_slice(&key)
        .map_err(|_| VitralError::Internal("invalid derived key length".into()))?;
    Ok((cipher, aad))
}

pub fn encrypt_envelope_v2(
    plaintext: &[u8],
    passphrase: Option<&str>,
    purpose: &str,
    aad_context: &str,
) -> Result<Vec<u8>, VitralError> {
    let mut random = [0u8; SALT_LEN + NONCE_LEN];
    getrandom::getrandom(&mut random)
        .map_err(|e| VitralError::Internal(format!("CSPRNG failed: {e}")))?;
    let (salt, nonce) = random.split_at(SALT_LEN);
    let (cipher, aad) = v2_cipher(passphrase, salt, purpose, aad_context)?;
    let nonce: [u8; NONCE_LEN] = nonce.try_into().expect("fixed nonce length");
    let ciphertext = cipher
        .encrypt(&XNonce::from(nonce), Payload { msg: plaintext, aad: &aad })
        .map_err(|_| VitralError::Integrity("v2 encryption failed".into()))?;
    Ok([V2_MAGIC.as_slice(), &random, &ciphertext].concat())
}

/// Use only for objects that historically allowed v1. New protocols require v2.
pub fn decrypt_envelope_auto(
    blob: &[u8],
    passphrase: Option<&str>,
    purpose: &str,
    aad_context: &str,
) -> Result<Vec<u8>, VitralError> {
    let Some(body) = blob.strip_prefix(V2_MAGIC) else {
        return decrypt_envelope(blob, passphrase);
    };
    if body.len() < SALT_LEN + NONCE_LEN + 16 {
        return Err(VitralError::Integrity("truncated v2 envelope".into()));
    }
    let (salt, rest) = body.split_at(SALT_LEN);
    let (nonce, msg) = rest.split_at(NONCE_LEN);
    let nonce: [u8; NONCE_LEN] = nonce.try_into().expect("fixed nonce length");
    let (cipher, aad) = v2_cipher(passphrase, salt, purpose, aad_context)?;
    cipher
        .decrypt(&XNonce::from(nonce), Payload { msg, aad: &aad })
        .map_err(|_| VitralError::Integrity("v2 authentication failed".into()))
}

pub(crate) fn is_envelope(blob: &[u8]) -> bool {
    blob.starts_with(V2_MAGIC) || blob.starts_with(ENVELOPE_MAGIC)
}

pub fn encrypt_envelope(plaintext: &[u8], sync_key: Option<&str>) -> Result<Vec<u8>, VitralError> {
    let key_bytes = derive_key(sync_key);
    let cipher = XChaCha20Poly1305::new(&Key::from(key_bytes));
    let mut nonce_bytes = [0u8; NONCE_LEN];
    getrandom::getrandom(&mut nonce_bytes)
        .map_err(|e| VitralError::Internal(format!("CSPRNG nonce failed: {e}")))?;
    let ciphertext = cipher
        .encrypt(&XNonce::from(nonce_bytes), plaintext)
        .map_err(|e| VitralError::Integrity(format!("XChaCha20Poly1305 encrypt failed: {e}")))?;

    let mut out = Vec::with_capacity(ENVELOPE_MAGIC.len() + NONCE_LEN + ciphertext.len());
    out.extend_from_slice(ENVELOPE_MAGIC);
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

pub fn decrypt_envelope(data: &[u8], sync_key: Option<&str>) -> Result<Vec<u8>, VitralError> {
    if data.len() < ENVELOPE_MAGIC.len() + NONCE_LEN + 16 || &data[..5] != ENVELOPE_MAGIC {
        return Err(VitralError::Integrity(
            "invalid or corrupt encrypted envelope header".into(),
        ));
    }
    let key_bytes = derive_key(sync_key);
    let cipher = XChaCha20Poly1305::new(&Key::from(key_bytes));
    let mut nonce_bytes = [0u8; NONCE_LEN];
    nonce_bytes.copy_from_slice(&data[5..5 + NONCE_LEN]);
    let ct = &data[5 + NONCE_LEN..];
    cipher
        .decrypt(&XNonce::from(nonce_bytes), ct)
        .map_err(|_| VitralError::Integrity("XChaCha20Poly1305 authentication failed".into()))
}

pub fn zstd_compress(data: &[u8]) -> Result<Vec<u8>, VitralError> {
    zstd::bulk::compress(data, 3)
        .map_err(|e| VitralError::Internal(format!("zstd compress failed: {e}")))
}

pub fn zstd_decompress(data: &[u8]) -> Result<Vec<u8>, VitralError> {
    zstd::stream::decode_all(Cursor::new(data))
        .map_err(|e| VitralError::Integrity(format!("zstd decompress failed: {e}")))
}

pub fn encode_clipboard_ring_jsonl(entries: &[ClipboardEntry]) -> Result<Vec<u8>, VitralError> {
    let mut buf = Vec::new();
    for entry in entries {
        let line = serde_json::to_vec(entry)
            .map_err(|e| VitralError::Internal(format!("clipboard JSONL encode failed: {e}")))?;
        buf.extend_from_slice(&line);
        buf.push(b'\n');
    }
    Ok(buf)
}

pub fn decode_clipboard_ring_jsonl(bytes: &[u8]) -> Result<Vec<ClipboardEntry>, VitralError> {
    decode_clipboard_history(bytes).map(|(entries, _)| entries)
}

/// Also decode the short-lived legacy inline record during migration.
#[derive(Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub(crate) struct HistoryDeletions {
    pub deleted_tombstones: std::collections::BTreeMap<String, u64>,
}

pub(crate) fn decode_clipboard_history(
    bytes: &[u8],
) -> Result<(Vec<ClipboardEntry>, HistoryDeletions), VitralError> {
    let text = std::str::from_utf8(bytes)
        .map_err(|e| VitralError::Integrity(format!("clipboard JSONL invalid UTF-8: {e}")))?;
    let mut out = Vec::new();
    let mut deletions = HistoryDeletions::default();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        match serde_json::from_str::<ClipboardEntry>(trimmed) {
            Ok(entry) => out.push(entry),
            Err(error) => {
                let record: HistoryDeletions = serde_json::from_str(trimmed).map_err(|_| {
                    VitralError::Integrity(format!("clipboard JSONL parse failed: {error}"))
                })?;
                deletions.deleted_tombstones.extend(record.deleted_tombstones);
            }
        }
    }
    out.retain(|e| !deletions.deleted_tombstones.contains_key(&e.id));
    Ok((out, deletions))
}

const B64_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn base64_encode(input: &[u8]) -> String {
    if input.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64_ALPHABET[((n >> 18) & 0x3F) as usize] as char);
        out.push(B64_ALPHABET[((n >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(B64_ALPHABET[((n >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(B64_ALPHABET[(n & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

pub fn base64_decode(input: &str) -> Result<Vec<u8>, VitralError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() % 4 != 0 {
        return Err(VitralError::Integrity(
            "invalid base64 length".to_string(),
        ));
    }
    let mut out = Vec::with_capacity((bytes.len() / 4) * 3);
    for (idx, chunk) in bytes.chunks_exact(4).enumerate() {
        let is_last = idx + 1 == bytes.len() / 4;
        let mut vals = [0u8; 4];
        let mut pad = 0usize;
        for (j, &b) in chunk.iter().enumerate() {
            if b == b'=' {
                if !is_last || j < 2 || (j == 2 && chunk[3] != b'=') {
                    return Err(VitralError::Integrity(
                        "invalid base64 padding".to_string(),
                    ));
                }
                pad += 1;
                vals[j] = 0;
            } else {
                vals[j] = match b {
                    b'A'..=b'Z' => b - b'A',
                    b'a'..=b'z' => b - b'a' + 26,
                    b'0'..=b'9' => b - b'0' + 52,
                    b'+' => 62,
                    b'/' => 63,
                    _ => {
                        return Err(VitralError::Integrity(format!(
                            "invalid base64 byte 0x{b:02x}"
                        )))
                    }
                };
            }
        }
        let n = ((vals[0] as u32) << 18)
            | ((vals[1] as u32) << 12)
            | ((vals[2] as u32) << 6)
            | (vals[3] as u32);
        out.push(((n >> 16) & 0xFF) as u8);
        if pad < 2 {
            out.push(((n >> 8) & 0xFF) as u8);
        }
        if pad == 0 {
            out.push((n & 0xFF) as u8);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hkdf_rfc5869_sha256_vectors_and_bounds() {
        let hex = |bytes: Vec<u8>| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let range = |a, b| (a..=b).collect::<Vec<u8>>();
        assert_eq!(
            hex(hkdf_sha256(&[11; 22], &range(0, 12), &range(240, 249), 42).unwrap()),
            "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865"
        );
        assert_eq!(
            hex(hkdf_sha256(&range(0,79), &range(96,175), &range(176,255), 82).unwrap()),
            concat!("b11e398dc80327a1c8e7f78c596a49344f012eda2d4efad8a050cc4c19afa97c",
                    "59045a99cac7827271cb41c65e590e09da3275600c2f09b8367793a9aca3db71",
                    "cc30c58179ec3e87c14c01d5c1f3434f1d87")
        );
        assert_eq!(
            hex(hkdf_sha256(&[11; 22], &[], &[], 42).unwrap()),
            "8da4e775a563c18f715f802a063c5a31b8a11f5c5ee1879ec3454e5f3c738d2d9d201395faa4b61a96c8"
        );
        assert_eq!(hkdf_sha256(&[], &[], &[], 8160).unwrap().len(), 8160);
        assert!(hkdf_sha256(&[], &[], &[], 8161).is_err());
    }

    #[test]
    fn v2_authenticates_purpose_context_and_header_and_reads_legacy_data() {
        let key = Some("shared");
        let blob = encrypt_envelope_v2(b"data", key, "ab", "c").unwrap();
        assert!(blob.starts_with(V2_MAGIC));
        assert_ne!(blob, encrypt_envelope_v2(b"data", key, "ab", "c").unwrap());
        assert_eq!(decrypt_envelope_auto(&blob, key, "ab", "c").unwrap(), b"data");
        for (pass, purpose, ctx) in [(key, "a", "bc"), (key, "ab", "d"), (None, "ab", "c")] {
            assert!(decrypt_envelope_auto(&blob, pass, purpose, ctx).is_err());
        }
        for index in [0, 8, 24, 48, blob.len() - 1] {
            let mut bad = blob.clone();
            bad[index] ^= 1;
            assert!(decrypt_envelope_auto(&bad, key, "ab", "c").is_err());
            assert!(decrypt_envelope_auto(&blob[..index], key, "ab", "c").is_err());
        }
        assert_eq!(encryption_security_level(key), EncryptionSecurityLevel::UserKeyV2);
        for pass in [None, Some("  "), Some("vitral-default-sync-key-v1")] {
            assert_eq!(encryption_security_level(pass), EncryptionSecurityLevel::DefaultFallbackKey);
            let legacy = encrypt_envelope(b"old", pass).unwrap();
            assert_eq!(decrypt_envelope_auto(&legacy, None, "history", "id").unwrap(), b"old");
        }
    }
}
