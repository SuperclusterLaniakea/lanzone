//! Zone 密钥派生、设备身份与挑战-响应认证。
//!
//! 安全约束：
//! - networktoken 永不明文传输，仅通过 HKDF-SHA256 派生 zone_key；
//! - zone_key 仅用于 HMAC 挑战认证，不直接作为传输加密密钥；
//! - 挑战 MAC 绑定双方 node_id，防反射与跨 zone 重放。

use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;

type HmacSha256 = Hmac<Sha256>;

pub const ZONE_KEY_LEN: usize = 32;
pub const NODE_ID_LEN: usize = 16;
pub const NONCE_LEN: usize = 24;
pub const PUBKEY_LEN: usize = 32;
const HKDF_INFO: &[u8] = b"lanzone-v1";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("无法读取身份文件: {0}")]
    Io(#[from] std::io::Error),
    #[error("无法解析身份文件: {0}")]
    Json(#[from] serde_json::Error),
    #[error("身份文件中的密钥无效")]
    InvalidKey,
    #[error("密钥长度错误: 期望 {expected}, 实际 {actual}")]
    BadLength { expected: usize, actual: usize },
}

/// 由 networkname + networktoken 派生的 zone 密钥。
#[derive(Clone)]
pub struct ZoneKey([u8; ZONE_KEY_LEN]);

impl ZoneKey {
    pub fn derive(network_name: &str, network_token: &str) -> Self {
        let salt = Sha256::digest(network_name.as_bytes());
        let hk = Hkdf::<Sha256>::new(Some(&salt), network_token.as_bytes());
        let mut okm = [0u8; ZONE_KEY_LEN];
        hk.expand(HKDF_INFO, &mut okm)
            .expect("32 bytes is a valid HKDF-SHA256 output length");
        Self(okm)
    }

    pub fn as_bytes(&self) -> &[u8; ZONE_KEY_LEN] {
        &self.0
    }

    /// zone_id 仅用于日志与展示，不参与认证。
    pub fn zone_id(&self) -> [u8; NODE_ID_LEN] {
        let digest = Sha256::digest(self.0);
        let mut out = [0u8; NODE_ID_LEN];
        out.copy_from_slice(&digest[..NODE_ID_LEN]);
        out
    }

    /// B -> A 的挑战 MAC：绑定 nonce_A、nonce_B、node_id_B、node_id_A。
    pub fn challenge_mac(
        &self,
        nonce_a: &[u8],
        nonce_b: &[u8],
        node_b: &[u8],
        node_a: &[u8],
    ) -> [u8; 32] {
        self.mac(b"challenge", &[nonce_a, nonce_b, node_b, node_a])
    }

    /// A -> B 的确认 MAC：绑定 nonce_A、nonce_B、node_id_A、node_id_B。
    pub fn ack_mac(
        &self,
        nonce_a: &[u8],
        nonce_b: &[u8],
        node_a: &[u8],
        node_b: &[u8],
    ) -> [u8; 32] {
        self.mac(b"ack", &[nonce_a, nonce_b, node_a, node_b])
    }

    pub fn verify_challenge(
        &self,
        mac: &[u8],
        nonce_a: &[u8],
        nonce_b: &[u8],
        node_b: &[u8],
        node_a: &[u8],
    ) -> bool {
        self.verify(b"challenge", mac, &[nonce_a, nonce_b, node_b, node_a])
    }

    pub fn verify_ack(
        &self,
        mac: &[u8],
        nonce_a: &[u8],
        nonce_b: &[u8],
        node_a: &[u8],
        node_b: &[u8],
    ) -> bool {
        self.verify(b"ack", mac, &[nonce_a, nonce_b, node_a, node_b])
    }

    fn mac(&self, domain: &[u8], parts: &[&[u8]]) -> [u8; 32] {
        let mut h = HmacSha256::new_from_slice(&self.0).expect("HMAC accepts any key length");
        h.update(domain);
        for p in parts {
            h.update(p);
        }
        let out = h.finalize().into_bytes();
        let mut arr = [0u8; 32];
        arr.copy_from_slice(&out);
        arr
    }

    fn verify(&self, domain: &[u8], mac: &[u8], parts: &[&[u8]]) -> bool {
        let mut h = HmacSha256::new_from_slice(&self.0).expect("HMAC accepts any key length");
        h.update(domain);
        for p in parts {
            h.update(p);
        }
        h.verify_slice(mac).is_ok()
    }
}

#[derive(Serialize, Deserialize)]
struct IdentityFile {
    seed_hex: String,
    nickname: String,
    /// 绑定身份所属机器的硬件/系统标识；随安装包复制到另一台机器时自动重新生成身份。
    #[serde(default)]
    machine_tag: Option<String>,
}

/// 获取本机唯一的机器标识，用于防止设备身份随程序目录复制到其他机器。
pub fn machine_tag() -> String {
    #[cfg(windows)]
    let raw = std::process::Command::new("reg")
        .args(["query", r"HKLM\SOFTWARE\Microsoft\Cryptography", "/v", "MachineGuid"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| {
            String::from_utf8(o.stdout).ok().and_then(|s| {
                s.lines()
                    .find(|l| l.contains("MachineGuid"))
                    .and_then(|l| l.split_whitespace().last().map(|v| v.to_string()))
            })
        });
    #[cfg(target_os = "linux")]
    let raw = std::fs::read_to_string("/etc/machine-id")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    #[cfg(target_os = "macos")]
    let raw = std::process::Command::new("sysctl")
        .args(["-n", "kern.hostuuid"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok().map(|s| s.trim().to_string()))
        .filter(|s| !s.is_empty());
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    let raw: Option<String> = None;

    if let Some(id) = raw.filter(|s| !s.is_empty()) {
        return format!("machine:{id}");
    }
    let host = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "unknown-host".into());
    let user = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .unwrap_or_default();
    format!("fallback:{host}:{user}")
}

/// 本机设备身份：Ed25519 密钥对持久化，node_id 由公钥哈希导出。
#[derive(Clone)]
pub struct DeviceIdentity {
    signing_key: ed25519_dalek::SigningKey,
    node_id: [u8; NODE_ID_LEN],
    nickname: String,
}

impl DeviceIdentity {
    pub fn generate(nickname: impl Into<String>) -> Self {
        let mut seed = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut seed);
        Self::from_seed(seed, nickname.into())
    }

    fn from_seed(seed: [u8; 32], nickname: String) -> Self {
        let signing_key = ed25519_dalek::SigningKey::from_bytes(&seed);
        let pubkey = signing_key.verifying_key().to_bytes();
        let digest = Sha256::digest(pubkey);
        let mut node_id = [0u8; NODE_ID_LEN];
        node_id.copy_from_slice(&digest[..NODE_ID_LEN]);
        Self {
            signing_key,
            node_id,
            nickname,
        }
    }

    pub fn load_or_create(path: &Path, nickname: &str) -> Result<Self, Error> {
        let current_tag = machine_tag();
        if path.exists() {
            let raw = std::fs::read_to_string(path)?;
            let file: IdentityFile = serde_json::from_str(&raw)?;
            // 无 machine_tag 的旧身份或属于其他机器的身份一律重新生成：
            // 设备身份被复制到另一台机器时，两边 node_id 相同会在 on_hello 中
            // 被误判为“自己”而直接丢弃，导致整个 Zone 互相发现不到。
            if file.machine_tag.as_deref() != Some(current_tag.as_str()) {
                let kept_nick = if nickname.is_empty() { file.nickname } else { nickname.to_string() };
                let identity = Self::generate(kept_nick);
                identity.save_with_tag(path, &current_tag)?;
                return Ok(identity);
            }
            let seed_vec = hex::decode(&file.seed_hex).map_err(|_| Error::InvalidKey)?;
            let seed: [u8; 32] = seed_vec
                .try_into()
                .map_err(|v: Vec<u8>| Error::BadLength {
                    expected: 32,
                    actual: v.len(),
                })?;
            let mut identity = Self::from_seed(seed, file.nickname);
            // 命令行显式传入昵称时覆盖持久化的昵称
            if !nickname.is_empty() {
                identity.set_nickname(nickname);
            }
            Ok(identity)
        } else {
            let identity = Self::generate(nickname);
            identity.save_with_tag(path, &current_tag)?;
            Ok(identity)
        }
    }

    /// 手动重置设备身份（保留昵称），用于身份冲突或隐私场景。
    pub fn regenerate(path: &Path, nickname: &str) -> Result<Self, Error> {
        let identity = Self::generate(nickname);
        identity.save_with_tag(path, &machine_tag())?;
        Ok(identity)
    }

    pub fn save(&self, path: &Path) -> Result<(), Error> {
        self.save_with_tag(path, &machine_tag())
    }

    fn save_with_tag(&self, path: &Path, tag: &str) -> Result<(), Error> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = IdentityFile {
            seed_hex: hex::encode(self.signing_key.to_bytes()),
            nickname: self.nickname.clone(),
            machine_tag: Some(tag.to_string()),
        };
        std::fs::write(path, serde_json::to_string_pretty(&file)?)?;
        Ok(())
    }

    pub fn node_id(&self) -> &[u8; NODE_ID_LEN] {
        &self.node_id
    }

    pub fn pubkey(&self) -> [u8; PUBKEY_LEN] {
        self.signing_key.verifying_key().to_bytes()
    }

    pub fn nickname(&self) -> &str {
        &self.nickname
    }

    pub fn set_nickname(&mut self, nickname: impl Into<String>) {
        self.nickname = nickname.into();
    }

    /// PKCS#8 v1 Ed25519 私钥 DER，供生成自签 TLS 证书使用。
    pub fn seed_der(&self) -> Vec<u8> {
        const PKCS8_ED25519_PREFIX: [u8; 16] = [
            0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22,
            0x04, 0x20,
        ];
        let mut out = Vec::with_capacity(48);
        out.extend_from_slice(&PKCS8_ED25519_PREFIX);
        out.extend_from_slice(&self.signing_key.to_bytes());
        out
    }

    pub fn sign(&self, message: &[u8]) -> [u8; 64] {
        use ed25519_dalek::Signer;
        self.signing_key.sign(message).to_bytes()
    }

    pub fn verify(pubkey: &[u8; PUBKEY_LEN], message: &[u8], signature: &[u8; 64]) -> bool {
        let Ok(verifying_key) = ed25519_dalek::VerifyingKey::from_bytes(pubkey) else {
            return false;
        };
        let sig = ed25519_dalek::Signature::from_bytes(signature);
        ed25519_dalek::Verifier::verify(&verifying_key, message, &sig).is_ok()
    }
}

pub fn random_nonce() -> [u8; NONCE_LEN] {
    random_bytes()
}

pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut out = [0u8; N];
    rand::thread_rng().fill_bytes(&mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zone_key_isolation() {
        let a = ZoneKey::derive("office", "secret-a");
        let b = ZoneKey::derive("office", "secret-b");
        let c = ZoneKey::derive("home", "secret-a");
        assert_ne!(a.zone_id(), b.zone_id());
        assert_ne!(a.zone_id(), c.zone_id());
        assert_eq!(a.zone_id(), ZoneKey::derive("office", "secret-a").zone_id());
    }

    #[test]
    fn challenge_and_ack_mac() {
        let key = ZoneKey::derive("office", "token");
        let na = random_nonce();
        let nb = random_nonce();
        let id_a = [1u8; 16];
        let id_b = [2u8; 16];
        let mac = key.challenge_mac(&na, &nb, &id_b, &id_a);
        assert!(key.verify_challenge(&mac, &na, &nb, &id_b, &id_a));
        assert!(!key.verify_challenge(&mac, &na, &nb, &id_a, &id_b));
        assert!(!ZoneKey::derive("office", "wrong")
            .verify_challenge(&mac, &na, &nb, &id_b, &id_a));

        let ack = key.ack_mac(&na, &nb, &id_a, &id_b);
        assert!(key.verify_ack(&ack, &na, &nb, &id_a, &id_b));
        assert!(!key.verify_ack(&ack, &na, &nb, &id_b, &id_a));
    }

    #[test]
    fn identity_persistence_and_signing() {
        let dir = std::env::temp_dir().join(format!("lanzone-crypto-test-{}", rand::random::<u64>()));
        let path = dir.join("identity.json");
        let id = DeviceIdentity::generate("小王");
        let saved_id = *id.node_id();
        id.save(&path).unwrap();
        let loaded = DeviceIdentity::load_or_create(&path, "").unwrap();
        assert_eq!(*loaded.node_id(), saved_id);
        assert_eq!(loaded.nickname(), "小王");
        let sig = loaded.sign(b"hello");
        assert!(DeviceIdentity::verify(&loaded.pubkey(), b"hello", &sig));
        assert!(!DeviceIdentity::verify(&loaded.pubkey(), b"world", &sig));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn identity_is_regenerated_when_copied_to_another_machine() {
        let dir = std::env::temp_dir().join(format!("lanzone-crypto-test-{}", rand::random::<u64>()));
        let path = dir.join("identity.json");
        let a = DeviceIdentity::load_or_create(&path, "Alice").unwrap();
        let mut file: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            file.get("machine_tag").and_then(|v| v.as_str()),
            Some(machine_tag().as_str())
        );
        // 模拟把整个程序目录连同 LanZoneData 复制到另一台机器
        file["machine_tag"] = serde_json::json!("machine:another-computer");
        std::fs::write(&path, serde_json::to_string_pretty(&file).unwrap()).unwrap();
        let b = DeviceIdentity::load_or_create(&path, "").unwrap();
        assert_ne!(a.node_id(), b.node_id());
        assert_eq!(b.nickname(), "Alice");
        // 同一台机器再次加载应保持身份稳定
        let c = DeviceIdentity::load_or_create(&path, "").unwrap();
        assert_eq!(b.node_id(), c.node_id());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
