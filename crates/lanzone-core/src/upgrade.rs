//! Zone 内升级包分发：清单签名哈希校验与 P2P 分发。

use crate::fsutil::sha256_file;
use crate::protocol::{AppMessage, MessageBody};
use crate::service::LanZoneService;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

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

/// 生成自更新脚本（进程退出后替换可执行文件并重启）。
/// Windows 用 cmd，其他平台用 sh。返回 (脚本内容, 需写入的脚本路径)。
pub fn build_update_script(current_exe: &Path, new_exe: &Path) -> (String, PathBuf) {
    #[cfg(windows)]
    {
        let pid = std::process::id();
        let script = format!(
            "@echo off\r\n:wait\r\ntasklist /FI \"PID eq {pid}\" | find \"{pid}\" >nul\r\nif not errorlevel 1 (\r\n  timeout /t 1 /nobreak >nul\r\n  goto wait\r\n)\r\nmove /y \"{new}\" \"{cur}\"\r\nstart \"\" \"{cur}\"\r\ndel \"%~f0\"\r\n",
            new = new_exe.display(),
            cur = current_exe.display(),
        );
        let path = std::env::temp_dir().join("lanzone-update.bat");
        (script, path)
    }
    #[cfg(not(windows))]
    {
        let pid = std::process::id();
        let script = format!(
            "#!/bin/sh\nwhile kill -0 {pid} 2>/dev/null; do sleep 1; done\nmv -f '{new}' '{cur}'\nnohup '{cur}' >/dev/null 2>&1 &\nrm -f \"$0\"\n",
            new = new_exe.display(),
            cur = current_exe.display(),
        );
        let path = std::env::temp_dir().join("lanzone-update.sh");
        (script, path)
    }
}

/// 应用升级：校验已落盘的升级包，复制为 `<exe>.new`，启动替换脚本后由调用方退出进程。
pub fn apply_upgrade(manifest: &UpgradeManifest, package: &Path) -> Result<String, String> {
    manifest.verify(package)?;
    let current_exe = std::env::current_exe().map_err(|e| format!("获取当前程序路径失败: {e}"))?;
    let mut new_exe = current_exe.clone().into_os_string();
    new_exe.push(".new");
    let new_exe = std::path::PathBuf::from(new_exe);
    std::fs::copy(package, &new_exe).map_err(|e| format!("写入新版本失败: {e}"))?;
    let (script, script_path) = build_update_script(&current_exe, &new_exe);
    std::fs::write(&script_path, script).map_err(|e| format!("写更新脚本失败: {e}"))?;

    // 分离进程执行脚本（不随当前进程退出被杀）
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        std::process::Command::new("cmd")
            .args(["/c", &script_path.to_string_lossy()])
            .creation_flags(0x0000_0008) // DETACHED_PROCESS
            .spawn()
            .map_err(|e| format!("启动更新脚本失败: {e}"))?;
    }
    #[cfg(not(windows))]
    {
        std::process::Command::new("sh")
            .arg(&script_path)
            .spawn()
            .map_err(|e| format!("启动更新脚本失败: {e}"))?;
    }
    Ok(format!("新版本 {} 已就绪，即将重启应用", manifest.version))
}

#[cfg(test)]
mod apply_tests {
    use super::*;

    #[test]
    fn update_script_references_paths_and_pid() {
        let cur = Path::new("C:/apps/lanzone.exe");
        let new = Path::new("C:/apps/lanzone.exe.new");
        let (script, _path) = build_update_script(cur, new);
        assert!(script.contains("lanzone.exe.new"));
        assert!(script.contains("lanzone.exe"));
        assert!(script.contains(&std::process::id().to_string()));
    }

    #[test]
    fn apply_upgrade_rejects_tampered_package() {
        let dir = std::env::temp_dir().join(format!("lz-apply-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pkg = dir.join("pkg.exe");
        std::fs::write(&pkg, b"package-bytes").unwrap();
        let manifest = UpgradeManifest::from_file(&pkg, "9.9.9", "test").unwrap();
        std::fs::write(&pkg, b"tampered!").unwrap();
        assert!(apply_upgrade(&manifest, &pkg).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }
}
