//! 应用层消息与文件分片帧格式。

use chrono::Utc;
use serde::{Deserialize, Serialize};

pub const CHUNK_SIZE: usize = 256 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppMessage {
    pub id: String,
    pub from: String,
    pub from_nick: String,
    pub ts: i64,
    pub body: MessageBody,
}

impl AppMessage {
    pub fn new(from: &str, from_nick: &str, body: MessageBody) -> Self {
        Self {
            id: hex::encode(lanzone_crypto::random_bytes::<8>()),
            from: from.to_string(),
            from_nick: from_nick.to_string(),
            ts: Utc::now().timestamp_millis(),
            body,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MessageBody {
    Text { text: String },
    /// QQ 式聊天附件：图片内联显示并可另存为；文件/文件夹显示卡片，实体仍走 FileOffer 加密分片
    ChatAttachment(ChatAttachment),
    FileOffer(FileOffer),
    Decision(Decision),
    TransferDone { transfer_id: String },
    MediaSignal(lanzone_media::MediaSignal),
    UpgradeNotice(crate::upgrade::UpgradeManifest),
    /// Zone 内全员广播消息（对应飞秋的群聊/广播）
    GroupText { text: String },
    /// 指定成员群聊（拖动邻居建群），仅投递给 members 中的在线邻居
    GroupChatText {
        group_id: String,
        group_name: String,
        members: Vec<String>,
        text: String,
    },
    /// 个性签名、在线状态与头像同步
    Profile {
        signature: String,
        status: String,
        avatar_b64: Option<String>,
    },
    /// 媒体库共享清单（path 为共享方本机路径，用于按需发起加密文件传输）
    ShareList { items: Vec<SharedItem> },
    /// 拉取式下载：请求对端发送其共享列表中的指定文件或文件夹
    RequestFile { request_id: String, path: String },
    /// 浏览对端共享文件夹的直接子项
    ListDir { request_id: String, path: String },
    /// 目录浏览响应
    DirListing {
        request_id: String,
        path: String,
        entries: Vec<SharedItem>,
        error: Option<String>,
    },
    /// 拉取请求处理结果（路径失效、文件被删等失败原因反馈给请求方）
    FileRequestResult {
        request_id: String,
        ok: bool,
        message: String,
    },
    /// 取消正在进行的传输（飞秋式任务管理）
    CancelTransfer { transfer_id: String },
}

/// 聊天窗口中的图片/文件/文件夹消息体。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatAttachment {
    /// "image" | "file" | "folder"
    pub kind: String,
    pub name: String,
    pub size: u64,
    #[serde(default)]
    pub mime: Option<String>,
    /// 图片内联 base64 数据（≤3MB）；文件/文件夹为 None
    #[serde(default)]
    pub data_b64: Option<String>,
    /// 发送方本机路径，仅用于卡片展示，不得当作接收方本地路径
    #[serde(default)]
    pub remote_path: Option<String>,
}

impl ChatAttachment {
    pub fn is_image(&self) -> bool {
        self.kind == "image"
    }

    pub fn display_text(&self) -> String {
        match self.kind.as_str() {
            "image" => format!("[图片] {}", self.name),
            "folder" => format!("[文件夹] {}", self.name),
            _ => format!("[文件] {}", self.name),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SharedItem {
    pub name: String,
    pub path: String,
    pub size: u64,
    pub category: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileEntry {
    pub rel_path: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileOffer {
    pub transfer_id: String,
    pub files: Vec<FileEntry>,
    pub total_size: u64,
    pub sender_nick: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Decision {
    pub transfer_id: String,
    pub accept: bool,
    pub save_as: Option<String>,
    pub resume_offset: u64,
    pub reason: Option<String>,
}

/// 编码文件分片帧：
/// [transfer_id 16B][rel_path_len u16 LE][rel_path UTF-8][offset u64 LE][data...]
pub fn encode_chunk(transfer_id: &[u8; 16], rel_path: &str, offset: u64, data: &[u8]) -> Vec<u8> {
    let path_bytes = rel_path.as_bytes();
    let path_len = u16::try_from(path_bytes.len()).expect("相对路径过长");
    let mut out = Vec::with_capacity(16 + 2 + path_bytes.len() + 8 + data.len());
    out.extend_from_slice(transfer_id);
    out.extend_from_slice(&path_len.to_le_bytes());
    out.extend_from_slice(path_bytes);
    out.extend_from_slice(&offset.to_le_bytes());
    out.extend_from_slice(data);
    out
}

/// 解码文件分片帧头，返回 (transfer_id, rel_path, offset, data)。
pub fn decode_chunk(buf: &[u8]) -> Option<([u8; 16], String, u64, &[u8])> {
    if buf.len() < 16 + 2 + 8 {
        return None;
    }
    let mut id = [0u8; 16];
    id.copy_from_slice(&buf[0..16]);
    let path_len = u16::from_le_bytes([buf[16], buf[17]]) as usize;
    let data_start = 16 + 2 + path_len + 8;
    if buf.len() < data_start {
        return None;
    }
    let rel_path = std::str::from_utf8(&buf[18..18 + path_len]).ok()?.to_string();
    let offset = u64::from_le_bytes([
        buf[18 + path_len],
        buf[19 + path_len],
        buf[20 + path_len],
        buf[21 + path_len],
        buf[22 + path_len],
        buf[23 + path_len],
        buf[24 + path_len],
        buf[25 + path_len],
    ]);
    Some((id, rel_path, offset, &buf[data_start..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attachment_wire_and_history_format() {
        let att = ChatAttachment {
            kind: "image".into(),
            name: "photo.png".into(),
            size: 1234,
            mime: Some("image/png".into()),
            data_b64: Some("aGVsbG8=".into()),
            remote_path: None,
        };
        let body = MessageBody::ChatAttachment(att.clone());
        let json = serde_json::to_value(&body).unwrap();
        assert_eq!(json["type"], "chat_attachment");
        assert_eq!(json["kind"], "image");
        assert_eq!(json["name"], "photo.png");
        let decoded: MessageBody = serde_json::from_value(json).unwrap();
        match decoded {
            MessageBody::ChatAttachment(got) => {
                assert_eq!(got.name, att.name);
                assert_eq!(got.data_b64, att.data_b64);
                assert!(got.is_image());
                assert_eq!(got.display_text(), "[图片] photo.png");
            }
            _ => panic!("附件消息反序列化失败"),
        }
    }

    #[test]
    fn chunk_roundtrip() {
        let id = [0x42; 16];
        let data = b"hello chunk payload";
        let buf = encode_chunk(&id, "docs/a/中文.txt", 4096, data);
        let (got_id, path, offset, got_data) = decode_chunk(&buf).unwrap();
        assert_eq!(got_id, id);
        assert_eq!(path, "docs/a/中文.txt");
        assert_eq!(offset, 4096);
        assert_eq!(got_data, data);
    }
}
