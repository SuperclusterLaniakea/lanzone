//! 本地数据加密：聊天记录（含图片/文件等消息体）在 SQLite 中以 AES-256-GCM 密文落盘，
//! 默认口令 `LanZone`，可在设置中修改并重启生效。

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine as _;
use hkdf::Hkdf;
use sha2::{Digest as _, Sha256};

pub const DEFAULT_DB_PASSWORD: &str = "LanZone";

const TEXT_PREFIX: &str = "lze1:";
const FILE_MAGIC: &[u8; 4] = b"LZE1";
const HKDF_SALT: &[u8] = b"LanZone-local-sqlite-v1";

/// 由口令派生 32 字节 AES-256 密钥（4096 轮 SHA-256 拉伸 + HKDF-SHA256）。
pub fn derive_key(password: &str) -> [u8; 32] {
    let mut digest = Sha256::digest(password.as_bytes());
    for _ in 0..4096 {
        digest = Sha256::digest(&digest);
    }
    let hk = Hkdf::<Sha256>::new(Some(HKDF_SALT), &digest);
    let mut key = [0u8; 32];
    let _ = hk.expand(b"aes-256-gcm", &mut key);
    key
}

fn cipher(password: &str) -> Aes256Gcm {
    Aes256Gcm::new_from_slice(&derive_key(password)).expect("AES-256 key length is 32")
}

/// 加密文本字段，格式 `lze1:<base64(nonce || ciphertext)>`。
pub fn encrypt_text(password: &str, plain: &str) -> String {
    let nonce = lanzone_crypto::random_bytes::<12>();
    let ct = cipher(password)
        .encrypt(Nonce::from_slice(&nonce), plain.as_bytes())
        .expect("AES-256-GCM encryption");
    let mut raw = Vec::with_capacity(12 + ct.len());
    raw.extend_from_slice(&nonce);
    raw.extend_from_slice(&ct);
    format!(
        "{TEXT_PREFIX}{}",
        base64::engine::general_purpose::STANDARD.encode(raw)
    )
}

/// 解密文本字段；旧版明文记录无前缀时原样返回，实现平滑升级。
pub fn decrypt_text(password: &str, stored: &str) -> Result<String, String> {
    if !stored.starts_with(TEXT_PREFIX) {
        return Ok(stored.to_string());
    }
    let raw = base64::engine::general_purpose::STANDARD
        .decode(&stored[TEXT_PREFIX.len()..])
        .map_err(|e| format!("密文解码失败: {e}"))?;
    if raw.len() < 12 {
        return Err("密文长度非法".into());
    }
    let plain = cipher(password)
        .decrypt(Nonce::from_slice(&raw[..12]), &raw[12..])
        .map_err(|_| "解密失败：口令错误或数据损坏".to_string())?;
    String::from_utf8(plain).map_err(|e| e.to_string())
}

/// 加密图片/附件字节，格式 `LZE1 || nonce(12) || ciphertext`。
pub fn encrypt_bytes(password: &str, plain: &[u8]) -> Vec<u8> {
    let nonce = lanzone_crypto::random_bytes::<12>();
    let ct = cipher(password)
        .encrypt(Nonce::from_slice(&nonce), plain)
        .expect("AES-256-GCM encryption");
    let mut out = Vec::with_capacity(4 + 12 + ct.len());
    out.extend_from_slice(FILE_MAGIC);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    out
}

/// 解密图片/附件字节；未加密的原始数据原样返回。
pub fn decrypt_bytes(password: &str, stored: &[u8]) -> Result<Vec<u8>, String> {
    if stored.len() < 4 + 12 || &stored[..4] != FILE_MAGIC {
        return Ok(stored.to_vec());
    }
    cipher(password)
        .decrypt(Nonce::from_slice(&stored[4..16]), &stored[16..])
        .map_err(|_| "解密失败：口令错误或数据损坏".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_roundtrip_and_wrong_password() {
        let plain = r#"{"Text":{"text":"你好，图片 /chat/img.png"}}"#;
        let enc = encrypt_text(DEFAULT_DB_PASSWORD, plain);
        assert!(enc.starts_with(TEXT_PREFIX));
        assert!(!enc.contains("你好"));
        assert_eq!(decrypt_text(DEFAULT_DB_PASSWORD, &enc).unwrap(), plain);
        assert!(decrypt_text("wrong-password", &enc).is_err());
        // 旧明文兼容
        assert_eq!(decrypt_text(DEFAULT_DB_PASSWORD, plain).unwrap(), plain);
    }

    #[test]
    fn bytes_roundtrip_with_aad_like_header() {
        let png = b"\x89PNG\r\n\x1a\n-fake-image-data-";
        let enc = encrypt_bytes(DEFAULT_DB_PASSWORD, png);
        assert_eq!(&enc[..4], FILE_MAGIC);
        assert!(!enc.windows(png.len()).any(|w| w == png));
        assert_eq!(decrypt_bytes(DEFAULT_DB_PASSWORD, &enc).unwrap(), png);
        assert!(decrypt_bytes("bad", &enc).is_err());
        assert_eq!(decrypt_bytes(DEFAULT_DB_PASSWORD, png).unwrap(), png);
    }
}
