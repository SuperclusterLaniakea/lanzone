//! 接收策略引擎：全局默认 + 按对端/类型/大小覆盖。

use crate::protocol::FileOffer;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ReceiveMode {
    /// 直接接收，自动落盘
    AutoAccept,
    /// 弹出确认卡片（接受 / 另存为 / 拒绝）
    #[default]
    Ask,
    /// 直接弹出另存为对话框
    SaveAsDialog,
    /// 拒绝全部
    RejectAll,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReceivePolicy {
    #[serde(default)]
    pub default_mode: ReceiveMode,
    /// 单文件/总大小上限（字节）
    pub max_bytes: Option<u64>,
    /// 允许扩展名白名单（不含点，小写）；None 表示不限制
    pub allow_extensions: Option<Vec<String>>,
    pub deny_extensions: Vec<String>,
    /// 按对端 node_id 覆盖
    #[serde(default)]
    pub per_peer: HashMap<String, ReceiveMode>,
}

impl Default for ReceivePolicy {
    fn default() -> Self {
        Self {
            default_mode: ReceiveMode::Ask,
            max_bytes: None,
            allow_extensions: None,
            deny_extensions: Vec::new(),
            per_peer: HashMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyDecision {
    AutoAccept,
    Ask,
    SaveAsDialog,
    Reject(String),
}

impl ReceivePolicy {
    pub fn decide(&self, peer_id: &str, offer: &FileOffer) -> PolicyDecision {
        if let Some(limit) = self.max_bytes {
            if offer.total_size > limit {
                return PolicyDecision::Reject(format!(
                    "总大小 {} 字节超过上限 {} 字节",
                    offer.total_size, limit
                ));
            }
            for entry in &offer.files {
                if entry.size > limit {
                    return PolicyDecision::Reject(format!(
                        "文件 {} 大小超过上限",
                        entry.rel_path
                    ));
                }
            }
        }
        for entry in &offer.files {
            let ext = Path::new(&entry.rel_path)
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if !ext.is_empty() && self.deny_extensions.iter().any(|d| d == &ext) {
                return PolicyDecision::Reject(format!("扩展名 .{ext} 被禁止"));
            }
            if let Some(allow) = &self.allow_extensions {
                if !ext.is_empty() && !allow.iter().any(|a| a == &ext) {
                    return PolicyDecision::Reject(format!("扩展名 .{ext} 不在白名单中"));
                }
            }
        }
        match self.per_peer.get(peer_id) {
            Some(ReceiveMode::AutoAccept) => PolicyDecision::AutoAccept,
            Some(ReceiveMode::Ask) => PolicyDecision::Ask,
            Some(ReceiveMode::SaveAsDialog) => PolicyDecision::SaveAsDialog,
            Some(ReceiveMode::RejectAll) => PolicyDecision::Reject("该对端被设置为拒收".into()),
            None => match self.default_mode {
                ReceiveMode::AutoAccept => PolicyDecision::AutoAccept,
                ReceiveMode::Ask => PolicyDecision::Ask,
                ReceiveMode::SaveAsDialog => PolicyDecision::SaveAsDialog,
                ReceiveMode::RejectAll => PolicyDecision::Reject("当前设置为拒收全部".into()),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::FileEntry;

    fn offer(name: &str, size: u64) -> FileOffer {
        FileOffer {
            transfer_id: "t".into(),
            files: vec![FileEntry {
                rel_path: name.into(),
                size,
                sha256: String::new(),
            }],
            total_size: size,
            sender_nick: "Bob".into(),
        }
    }

    #[test]
    fn policy_precedence_and_filters() {
        let mut policy = ReceivePolicy::default();
        assert_eq!(policy.decide("A", &offer("a.txt", 10)), PolicyDecision::Ask);
        policy.default_mode = ReceiveMode::AutoAccept;
        assert_eq!(policy.decide("A", &offer("a.txt", 10)), PolicyDecision::AutoAccept);
        policy.per_peer.insert("A".into(), ReceiveMode::RejectAll);
        assert!(matches!(policy.decide("A", &offer("a.txt", 10)), PolicyDecision::Reject(_)));
        policy.per_peer.clear();
        policy.max_bytes = Some(100);
        assert!(matches!(policy.decide("B", &offer("big.bin", 101)), PolicyDecision::Reject(_)));
        policy.max_bytes = None;
        policy.deny_extensions.push("exe".into());
        assert!(matches!(policy.decide("B", &offer("x.exe", 10)), PolicyDecision::Reject(_)));
    }
}
