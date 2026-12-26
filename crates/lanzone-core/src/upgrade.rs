//! Zone 内升级包分发：清单签名哈希校验与 P2P 分发。

use crate::fsutil::sha256_file;
use crate::protocol::{AppMessage, MessageBody};
use crate::service::LanZoneService;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpgradeManifest {
    pub version: String,
    pub filename: String,
    pub sha256: String,
    pub size: u64,
    pub notes: String,
    pub published_at: i64,
}

impl UpgradeManifest {
    /// 从升级包文件生成清单。
    pub fn from_file(path: &Path, version: impl Into<String>, notes: impl Into<String>) -> Result<Self, String> {
        let sha256 = sha256_file(path).map_err(|e| e.to_string())?;
        let size = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
        let filename = path
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "upgrade.bin".into());
        Ok(Self {
            version: version.into(),
            filename,
            sha256,
            size,
            notes: notes.into(),
            published_at: Utc::now().timestamp_millis(),
        })
    }

    pub fn verify(&self, path: &Path) -> Result<(), String> {
        let size = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
        if size != self.size {
            return Err(format!("升级包大小不匹配: 期望 {}, 实际 {}", self.size, size));
        }
        let actual = sha256_file(path).map_err(|e| e.to_string())?;
        if !actual.eq_ignore_ascii_case(&self.sha256) {
            return Err(format!("升级包 SHA-256 不匹配: 期望 {}, 实际 {}", self.sha256, actual));
        }
        Ok(())
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let data = std::fs::read(path).map_err(|e| e.to_string())?;
        serde_json::from_slice(&data).map_err(|e| format!("升级清单解析失败: {e}"))
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(path, serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())
    }
}

/// 向 zone 内单个 peer 广播升级通知，然后 P2P 发送升级包。
pub async fn publish_upgrade(
    service: &LanZoneService,
    peer_id: &str,
    manifest: &UpgradeManifest,
    package_path: &Path,
) -> Result<String, crate::service::Error> {
    manifest
        .verify(package_path)
        .map_err(crate::service::Error::PolicyRejected)?;
    let from = hex::encode(service.node_id());
    let nick = service.nickname();
    let msg = AppMessage::new(
        &from,
        &nick,
        MessageBody::UpgradeNotice(manifest.clone()),
    );
    crate::service::send_app_message_public(service, peer_id, &msg).await?;
    service.send_path(peer_id, package_path).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_roundtrip_and_verify() {
        let dir = std::env::temp_dir().join(format!("lanzone-upgrade-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pkg = dir.join("LanZone-0.5.0-setup.exe");
        std::fs::write(&pkg, b"fake-installer-bytes").unwrap();
        let manifest = UpgradeManifest::from_file(&pkg, "0.5.0", "性能提升").unwrap();
        assert_eq!(manifest.size, 20);
        manifest.verify(&pkg).unwrap();
        let mf_path = dir.join("manifest.json");
        manifest.save(&mf_path).unwrap();
        let loaded = UpgradeManifest::load(&mf_path).unwrap();
        assert_eq!(loaded.sha256, manifest.sha256);
        std::fs::write(&pkg, b"tampered").unwrap();
        assert!(loaded.verify(&pkg).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }
}
