//! UI 与核心服务之间的命令/事件通道。
//! UI 只通过本模块与 core 通信，不直接接触传输协议。

pub mod dpapi;
pub mod media;
pub mod sound;
pub mod version;

use lanzone_core::{
    GuestSession, LanZoneService, ReceiveMode, ReceivePolicy, ServiceConfig, ServiceEvent,
    UpgradeManifest,
};
use lanzone_crypto::{DeviceIdentity, ZoneKey};
pub use lanzone_core::protocol::SharedItem;
use lanzone_transport::TransportMode;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::OnceLock;
use tokio::sync::mpsc;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    pub zone_name: String,
    pub zone_token: String,
    pub nickname: String,
    pub discovery_port: u16,
    pub transport_port: u16,
    pub mode: String,
    pub save_root: PathBuf,
    pub receive_mode: ReceiveMode,
    /// 传输限速（KB/s）；None 为不限速
    pub rate_limit_kbps: Option<u64>,
    /// node_id -> 归一化坐标 (0..1)
    #[serde(default)]
    pub orb_positions: HashMap<String, (f32, f32)>,
    /// 音视频设备选择（None 表示自动选择系统默认设备）
    #[serde(default)]
    pub audio_input: Option<String>,
    #[serde(default)]
    pub audio_output: Option<String>,
    #[serde(default)]
    pub camera_device: Option<String>,
    /// 自定义头像 PNG 路径（保存在 profile/avatar.png）
    #[serde(default)]
    pub avatar_path: Option<PathBuf>,
    /// 个性签名（飞秋风格）
    #[serde(default)]
    pub signature: String,
    /// 在线状态：online / busy / away / dnd
    #[serde(default = "default_online_status")]
    pub online_status: String,
    /// 主题：dark / light
    #[serde(default = "default_theme")]
    pub theme_mode: String,
    /// 指定用于 Zone 发现的网卡 IPv4 地址（None 表示自动扫描全部网卡）
    #[serde(default)]
    pub network_interface: Option<String>,
    /// 主题强调色：blue / teal / violet / green / orange
    #[serde(default = "default_accent")]
    pub accent_color: String,
    /// 黑名单 node_id 列表（飞秋式屏蔽）
    #[serde(default)]
    pub blacklist: Vec<String>,
    /// 邻居备注名（node_id -> 备注）
    #[serde(default)]
    pub peer_notes: HashMap<String, String>,
    /// 邻居分组（node_id -> 分组名）
    #[serde(default)]
    pub peer_groups: HashMap<String, String>,
    /// 自定义分组名列表
    #[serde(default)]
    pub custom_groups: Vec<String>,
    /// 本地 SQLite 加密口令（默认 LanZone，修改后重启生效）
    #[serde(default = "default_db_password")]
    pub db_password: String,
    /// 列表模式排序方式：smart / online / recent / name
    #[serde(default = "default_list_sort")]
    pub list_sort: String,
    /// 拖动邻居建立的指定成员群聊
    #[serde(default)]
    pub group_chats: Vec<GroupChatConfig>,
    /// 开机启动后直接最小化到托盘（无主窗口，省内存）
    #[serde(default)]
    pub start_minimized: bool,
    /// 屏幕共享预设：720p15 / 720p30 / 1080p15 / 1080p30 / 1440p30 / 2k30
    #[serde(default = "default_screen_preset")]
    pub screen_preset: String,
    /// 已阅读版本说明的版本号（新版本升级时提示）
    #[serde(default)]
    pub version_seen: String,
    /// 聊天消息顺序：true=下方最新（默认，QQ 式），false=上方最新
    #[serde(default = "default_chat_newest_at_bottom")]
    pub chat_newest_at_bottom: bool,
    /// 提示音总开关（来消息/来电/来视频/传输完成）
    #[serde(default = "default_sound_enabled")]
    pub sound_enabled: bool,
    /// 提示音音量 0.0..=1.0
    #[serde(default = "default_sound_volume")]
    pub sound_volume: f32,
    /// 详细日志：开启后核心/UI 日志级别提升为 debug，崩溃报告含更多上下文
    #[serde(default)]
    pub verbose_log: bool,
    /// mDNS 兜底发现（广播被禁但组播可用的网络）
    #[serde(default = "default_true")]
    pub enable_mdns: bool,
    /// 手动添加的邻居地址（IP 或 IP:发现端口）；广播被禁时的兜底发现
    #[serde(default)]
    pub manual_peers: Vec<String>,
}

fn default_sound_enabled() -> bool {
    true
}

fn default_true() -> bool {
    true
}

fn default_chat_newest_at_bottom() -> bool {
    true
}

pub fn default_screen_preset() -> String {
    "1080p30".into()
}

pub fn screen_config_for(preset: &str) -> lanzone_platform::screen::ScreenCaptureConfig {
    let idx = match preset {
        "720p15" => 0,
        "720p30" => 1,
        "1080p15" => 2,
        "1440p30" => 4,
        "2k30" => 5,
        _ => 3,
    };
    lanzone_platform::screen::SCREEN_PRESETS[idx].1
}

/// 指定成员群聊定义（持久化到 settings.json）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupChatConfig {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub members: Vec<String>,
}

/// 离线暂存消息：对方离线时写入 profile/pending.json，上线后自动补发。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingMessage {
    pub peer: String,
    pub text: String,
    pub ts: i64,
}

fn load_pending(profile: &std::path::Path) -> Vec<PendingMessage> {
    std::fs::read(profile.join("pending.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save_pending(profile: &std::path::Path, items: &[PendingMessage]) {
    if let Ok(bytes) = serde_json::to_vec_pretty(items) {
        let _ = std::fs::write(profile.join("pending.json"), bytes);
    }
}

fn default_accent() -> String {
    "blue".into()
}

fn default_online_status() -> String {
    "online".into()
}

fn default_theme() -> String {
    "dark".into()
}

fn default_db_password() -> String {
    lanzone_core::secret::DEFAULT_DB_PASSWORD.into()
}

fn default_list_sort() -> String {
    "smart".into()
}

fn default_sound_volume() -> f32 {
    0.65
}

impl Default for AppSettings {
    fn default() -> Self {
        let base = Self::base_dir();
        Self {
            zone_name: "LanZone".into(),
            zone_token: "lanzone-default-token".into(),
            nickname: "我".into(),
            discovery_port: 45730,
            transport_port: 45731,
            mode: "quic".into(),
            save_root: base.join("received"),
            receive_mode: ReceiveMode::Ask,
            rate_limit_kbps: None,
            orb_positions: HashMap::new(),
            audio_input: None,
            audio_output: None,
            camera_device: None,
            avatar_path: None,
            signature: "用 LanZone 自由分享".into(),
            online_status: default_online_status(),
            theme_mode: default_theme(),
            network_interface: None,
            accent_color: default_accent(),
            blacklist: Vec::new(),
            peer_notes: HashMap::new(),
            peer_groups: HashMap::new(),
            custom_groups: Vec::new(),
            db_password: default_db_password(),
            list_sort: default_list_sort(),
            group_chats: Vec::new(),
            start_minimized: false,
            screen_preset: default_screen_preset(),
            version_seen: String::new(),
            chat_newest_at_bottom: true,
            sound_enabled: true,
            sound_volume: default_sound_volume(),
            verbose_log: false,
            enable_mdns: true,
            manual_peers: Vec::new(),
        }
    }
}

impl AppSettings {
    /// 程序数据目录：优先放在可执行文件同级的 `LanZoneData`（程序文件夹），
    /// 不可写时回退到 `%LOCALAPPDATA%/LanZone`。聊天 SQLite、接收文件均在此目录下。
    pub fn base_dir() -> PathBuf {
        static BASE_DIR: OnceLock<PathBuf> = OnceLock::new();
        BASE_DIR
            .get_or_init(|| {
                if let Ok(exe) = std::env::current_exe() {
                    if let Some(dir) = exe.parent() {
                        let candidate = dir.join("LanZoneData");
                        if std::fs::create_dir_all(&candidate).is_ok() {
                            let probe = candidate.join(".write-test");
                            if std::fs::write(&probe, b"ok").is_ok() {
                                let _ = std::fs::remove_file(&probe);
                                return candidate;
                            }
                        }
                    }
                }
                std::env::var_os("LOCALAPPDATA")
                    .map(PathBuf::from)
                    .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
                    .unwrap_or_else(std::env::temp_dir)
                    .join("LanZone")
            })
            .clone()
    }

    /// 旧版数据目录（%LOCALAPPDATA%/LanZone），用于升级时平滑迁移。
    pub fn legacy_base_dir() -> PathBuf {
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
            .unwrap_or_else(std::env::temp_dir)
            .join("LanZone")
    }

    pub fn settings_path() -> PathBuf {
        Self::base_dir().join("settings.json")
    }

    /// 将旧版设置、设备身份与加密 SQLite 迁移到程序文件夹 `LanZoneData`。
    /// 旧明文聊天记录保持兼容，新写入记录自动加密；接收目录尝试同盘整体移动。
    pub fn migrate_legacy_data(&mut self) {
        let legacy = Self::legacy_base_dir();
        let current = Self::base_dir();
        if legacy == current {
            return;
        }
        let old_settings = legacy.join("settings.json");
        let new_settings = current.join("settings.json");
        if !new_settings.exists() && old_settings.exists() {
            if let Ok(bytes) = std::fs::read(&old_settings) {
                let _ = std::fs::create_dir_all(&current);
                let _ = std::fs::write(&new_settings, &bytes);
                if let Ok(old) = serde_json::from_slice::<Self>(&bytes) {
                    *self = old;
                    self.save(&new_settings);
                }
            }
        }
        let zone_tag = self.profile_dir().file_name().map(|s| s.to_os_string());
        if let Some(tag) = zone_tag {
            let old_profile = legacy.join("profiles").join(&tag);
            let new_profile = current.join("profiles").join(&tag);
            if !new_profile.exists() && old_profile.exists() {
                Self::copy_dir(&old_profile, &new_profile);
            }
        }
        let old_recv = legacy.join("received");
        let new_recv = current.join("received");
        if self.save_root == old_recv && old_recv.exists() {
            if !new_recv.exists() && std::fs::rename(&old_recv, &new_recv).is_err() {
                Self::copy_dir(&old_recv, &new_recv);
            }
            if new_recv.exists() {
                self.save_root = new_recv;
                self.save(&new_settings);
            }
        }
    }

    fn copy_dir(from: &std::path::Path, to: &std::path::Path) {
        if std::fs::create_dir_all(to).is_err() {
            return;
        }
        let Ok(entries) = std::fs::read_dir(from) else {
            return;
        };
        for entry in entries.flatten() {
            let src = entry.path();
            let dst = to.join(entry.file_name());
            if src.is_dir() {
                Self::copy_dir(&src, &dst);
            } else {
                let _ = std::fs::copy(&src, &dst);
            }
        }
    }

    pub fn profile_dir(&self) -> PathBuf {
        let tag = hex::encode(lanzone_crypto::ZoneKey::derive(&self.zone_name, &self.zone_token).zone_id());
        Self::base_dir().join("profiles").join(tag)
    }

    pub fn avatar_file(&self) -> PathBuf {
        self.profile_dir().join("avatar.png")
    }

    pub fn load(path: &PathBuf) -> Self {
        let mut settings: Self = std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        settings.migrate_legacy_data();
        // 敏感字段解密（lzenc1: 前缀为 DPAPI 密文；解密失败按空值处理，避免明文残留）
        if dpapi::is_protected(&settings.zone_token) {
            settings.zone_token = dpapi::unprotect(&settings.zone_token)
                .unwrap_or_default();
        }
        if dpapi::is_protected(&settings.db_password) {
            settings.db_password = dpapi::unprotect(&settings.db_password)
                .unwrap_or_default();
        }
        settings
    }

    pub fn save(&self, path: &PathBuf) {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        // 落盘前加密敏感字段（不改动内存中的明文值）
        let mut out = self.clone();
        out.zone_token = dpapi::protect(&out.zone_token);
        out.db_password = dpapi::protect(&out.db_password);
        if let Ok(json) = serde_json::to_string_pretty(&out) {
            let _ = std::fs::write(path, json);
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaListItem {
    pub name: String,
    pub category: String,
    pub size: u64,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatHistoryItem {
    pub direction: String,
    pub text: String,
    pub ts: i64,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub attachment: Option<lanzone_core::protocol::ChatAttachment>,
}

#[derive(Debug, Clone)]
pub enum UiEvent {
    Ready { node_id: String, zone_id: String, shared_items: Vec<SharedItem> },
    PeerJoined { node_id: String, nickname: String, os: String },
    PeerLeft { node_id: String },
    TextReceived { from: String, nickname: String, text: String, ts: i64 },
    /// 收到图片/文件/文件夹聊天消息（图片内联 base64，可另存为）
    ChatAttachmentReceived {
        from: String,
        nickname: String,
        attachment: lanzone_core::protocol::ChatAttachment,
        ts: i64,
    },
    /// 本机发送图片/文件/文件夹后的即时回显
    ChatAttachmentSent {
        peer: String,
        attachment: lanzone_core::protocol::ChatAttachment,
        ts: i64,
    },
    /// 本地发出或收到消息时的会话活跃时间（用于列表排序）
    ChatActivity { peer: String, ts: i64 },
    IncomingOffer {
        transfer_id: String,
        from: String,
        nickname: String,
        file_count: usize,
        total_size: u64,
        first_name: String,
    },
    TransferProgress { transfer_id: String, received: u64, total: u64 },
    TransferCompleted { transfer_id: String, saved_paths: Vec<PathBuf> },
    TransferFailed { transfer_id: String, reason: String },
    /// 手动添加邻居已发出单播 HELLO（认证结果随后经 PeerJoined/失败提示反馈）
    PeerManualAdded { addr: String, message: String },
    MediaSignalReceived {
        from: String,
        nickname: String,
        signal: lanzone_media::MediaSignal,
    },
    MediaEvent(lanzone_media::MediaEvent),
    CallStarted {
        peer: String,
        session_id: String,
        video: bool,
        screen_share: bool,
    },
    CallInviteReceived {
        from: String,
        session_id: String,
        video: bool,
        screen_share: bool,
    },
    CallRejected {
        from: String,
        session_id: String,
        reason: String,
    },
    /// 本端主动拒绝来电后的本地清理事件：停铃、关闭来电窗口与页面提示，
    /// 不弹 Toast；对端会收到 CallRejected 并显示「对方拒绝」。
    CallDeclined {
        peer: String,
        session_id: String,
    },
    CallEnded {
        from: String,
        session_id: String,
    },
    MuteStateChanged {
        from: String,
        session_id: String,
        audio_muted: bool,
        video_muted: bool,
    },
    HandRaised {
        from: String,
        session_id: String,
        raised: bool,
    },
    RelayElected {
        session_id: String,
        relay_node_id: String,
    },
    ScreenFrameReceived {
        from: String,
        jpeg_b64: String,
    },
    ScreenShareStarted {
        from: String,
    },
    ScreenShareStopped {
        from: String,
    },
    CameraFrameReceived {
        from: String,
        jpeg_b64: String,
    },
    /// 被叫方已点击接听，通话窗口从「来电」切换到「通话」态
    CallAccepted {
        peer: String,
        session_id: String,
    },
    /// 通话窗口内的即时状态提示（设备降级、共享后端、白板、举手、静音等）
    CallStatus {
        peer: String,
        text: String,
    },
    /// 音频设备状态提示（无麦克风/扬声器时仍可发起通话）
    AudioNotice(String),
    /// 群聊消息（Zone 全员广播）
    GroupTextReceived {
        from: String,
        nickname: String,
        text: String,
        ts: i64,
    },
    /// 指定成员群聊消息（拖动邻居建群）
    GroupChatTextReceived {
        group_id: String,
        group_name: String,
        members: Vec<String>,
        from: String,
        nickname: String,
        text: String,
        ts: i64,
    },
    /// 邻居资料/头像更新
    PeerProfileUpdated {
        node_id: String,
        signature: String,
        status: String,
        avatar_path: Option<PathBuf>,
    },
    /// 历史聊天记录加载结果
    HistoryLoaded {
        peer: String,
        messages: Vec<ChatHistoryItem>,
    },
    /// 本机在线状态变化（用于托盘菜单勾选同步）
    StatusChanged { status: String },
    /// 邻居共享的媒体库清单
    ShareListReceived {
        from: String,
        nickname: String,
        items: Vec<SharedItem>,
    },
    /// 邻居共享目录浏览结果
    DirListingReceived {
        from: String,
        nickname: String,
        request_id: String,
        path: String,
        entries: Vec<SharedItem>,
        error: Option<String>,
    },
    /// 拉取式下载请求的处理结果
    FileRequestResultReceived {
        from: String,
        nickname: String,
        request_id: String,
        ok: bool,
        message: String,
    },
    UpgradeNoticeReceived {
        from: String,
        nickname: String,
        manifest: UpgradeManifest,
    },
    GuestUploaded {
        filename: String,
        path: PathBuf,
        size: u64,
        from_ip: String,
    },
    GuestChannelStarted {
        url: String,
        qr_url: String,
        qr_svg: String,
        ttl_secs: u64,
    },
    GuestChannelClosed,
    MediaLibraryUpdated {
        count: usize,
        items: Vec<MediaListItem>,
    },
    RateLimitChanged {
        bytes_per_sec: Option<u64>,
    },
    DiagnosticsReport {
        json: String,
    },
    RecordingStarted {
        path: PathBuf,
    },
    RecordingStopped {
        path: PathBuf,
    },
    /// 多人会议邀请
    MeetingInviteReceived {
        meeting_id: String,
        host: String,
        title: String,
        members: Vec<String>,
        video: bool,
    },
    /// 有人拒绝了会议邀请
    MeetingInviteDeclined {
        meeting_id: String,
        from: String,
        reason: String,
    },
    /// 会议成员/共享者/发言人变化
    MeetingStateChanged {
        meeting_id: String,
        host: String,
        title: String,
        members: Vec<String>,
        screen_sharer: Option<String>,
        active_speaker: String,
    },
    MeetingScreenFrame {
        meeting_id: String,
        from: String,
        jpeg_b64: String,
    },
    MeetingCameraFrame {
        meeting_id: String,
        from: String,
        jpeg_b64: String,
    },
    MeetingMuteChanged {
        meeting_id: String,
        from: String,
        muted: bool,
    },
    Error(String),
}

#[derive(Debug, Clone)]
pub enum UiCommand {
    SendText { peer: String, text: String },
    /// 发送图片消息（≤3MB 内联显示，超限自动回退为文件传输）
    SendImage { peer: String, path: PathBuf },
    SendPath { peer: String, path: PathBuf },
    /// 请求对端发送其共享列表中的文件/文件夹（拉取式下载）
    RequestFile { peer: String, path: String },
    /// 浏览对端共享文件夹的直接子项
    ListDir { peer: String, path: String },
    Decide { transfer_id: String, accept: bool, save_as: Option<PathBuf> },
    SetReceiveMode(ReceiveMode),
    StartCall { peer: String, video: bool, screen_share: bool },
    AcceptCall { peer: String, session_id: String },
    RejectCall { peer: String, session_id: String, reason: String },
    EndCall { peer: String, session_id: String },
    SetParticipants(Vec<String>),
    StartScreenShare { peer: String, session_id: String },
    StopScreenShare { peer: String, session_id: String },
    Shutdown,
    SendMediaSignal {
        peer: String,
        signal: lanzone_media::MediaSignal,
    },
    SetRateLimit(Option<u64>),
    SendGroupText {
        text: String,
    },
    UpdateProfile {
        signature: String,
        status: String,
        avatar_b64: Option<String>,
    },
    LoadHistory {
        peer: String,
    },
    StartCamera {
        peer: String,
        session_id: String,
    },
    /// 在多个摄像头之间循环切换（前/后摄像头或外接摄像头）
    SwitchCamera {
        peer: String,
        session_id: String,
    },
    StopCamera,
    UpdateShareList { items: Vec<SharedItem> },
    StartGuestChannel {
        ttl_secs: u64,
        max_bytes: u64,
    },
    StopGuestChannel,
    RescanMedia,
    OpenMedia {
        path: PathBuf,
    },
    Diagnostics,
    StartRecording {
        path: PathBuf,
    },
    StopRecording,
    PublishUpgrade {
        peer: String,
        manifest_path: PathBuf,
        package_path: PathBuf,
    },
    BlockPeer { node_id: String },
    UnblockPeer { node_id: String },
    SetBlacklist { ids: Vec<String> },
    CreateMeeting { title: String, members: Vec<String>, video: bool },
    JoinMeeting { meeting_id: String },
    DeclineMeeting { meeting_id: String, reason: String },
    LeaveMeeting { meeting_id: String },
    MeetingInviteMore { meeting_id: String, peers: Vec<String> },
    MeetingSetScreenShare { meeting_id: String, active: bool },
    MeetingSetCamera { meeting_id: String, active: bool },
    MeetingSetMute { meeting_id: String, muted: bool },
    MeetingSetSpeaker { meeting_id: String, speaker: String },
    MeetingFrame { meeting_id: String, kind: String, jpeg_b64: String },
    SetPeerNote { node_id: String, note: String },
    SetPeerGroup { node_id: String, group: String },
    SendGroupTextTo { peers: Vec<String>, text: String },
    SendGroupChatTo {
        group_id: String,
        group_name: String,
        members: Vec<String>,
        text: String,
    },
    CancelTransfer { transfer_id: String },
    PauseTransfer { transfer_id: String },
    ResumeTransfer { transfer_id: String },
    /// 手动添加邻居（IP 或 IP:发现端口），广播被禁时的兜底
    AddManualPeer { addr: String },
}

/// 仅在首次通话或收到媒体信令时初始化媒体协调器，避免空载常驻 HashMap 与录制对象。
#[allow(clippy::too_many_arguments)]
fn ensure_coordinator<'a>(
    slot: &'a mut Option<media::MediaCoordinator>,
    node_id: &str,
    media_evt_tx: &mpsc::Sender<lanzone_media::MediaEvent>,
    evt_tx: &mpsc::Sender<UiEvent>,
    sig_tx: &mpsc::Sender<(String, lanzone_media::MediaSignal)>,
    media_config: &lanzone_media::MediaConfig,
    recorder: &Option<lanzone_media::RecordingSink>,
    participants: &[String],
) -> &'a mut media::MediaCoordinator {
    if slot.is_none() {
        let mut coord = media::MediaCoordinator::new(
            node_id.to_string(),
            media_evt_tx.clone(),
            evt_tx.clone(),
            sig_tx.clone(),
        );
        coord.set_media_config(media_config.clone());
        if let Some(r) = recorder {
            coord.set_recorder(r.clone());
        }
        coord.set_participants(participants.to_vec());
        *slot = Some(coord);
    }
    slot.as_mut().expect("媒体协调器已初始化")
}

fn update_participants(
    slot: &mut Option<media::MediaCoordinator>,
    cached: &mut Vec<String>,
    ids: Vec<String>,
) {
    if let Some(c) = slot.as_mut() {
        c.set_participants(ids.clone());
    }
    *cached = ids;
}

/// 在独立 Tokio 运行时启动核心服务，返回与 UI 通信的双向通道。
/// 多人会议运行时状态（主持人维护成员/共享者/发言人并广播）。
#[derive(Debug, Clone)]
pub struct MeetingRuntime {
    pub id: String,
    pub host: String,
    pub title: String,
    pub members: Vec<String>,
    pub screen_sharer: Option<String>,
    pub active_speaker: String,
    pub video: bool,
    pub joined: bool,
}

impl MeetingRuntime {
    pub fn state_event(&self) -> UiEvent {
        UiEvent::MeetingStateChanged {
            meeting_id: self.id.clone(),
            host: self.host.clone(),
            title: self.title.clone(),
            members: self.members.clone(),
            screen_sharer: self.screen_sharer.clone(),
            active_speaker: self.active_speaker.clone(),
        }
    }

    pub fn signal(&self) -> lanzone_media::MediaSignal {
        lanzone_media::MediaSignal::MeetingState {
            meeting_id: self.id.clone(),
            host: self.host.clone(),
            title: self.title.clone(),
            members: self.members.clone(),
            screen_sharer: self.screen_sharer.clone(),
            active_speaker: self.active_speaker.clone(),
        }
    }
}

pub fn start_controller(mut settings: AppSettings) -> (mpsc::Sender<UiCommand>, mpsc::Receiver<UiEvent>) {
    settings.migrate_legacy_data();
    let (cmd_tx, mut cmd_rx) = mpsc::channel::<UiCommand>(128);
    let (evt_tx, evt_rx) = mpsc::channel::<UiEvent>(128);
    let thread_cmd_tx = cmd_tx.clone();

    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("创建 Tokio 运行时失败");
        rt.block_on(async move {
            let profile = settings.profile_dir();
        let identity = match DeviceIdentity::load_or_create(&profile.join("identity.json"), &settings.nickname) {
            Ok(id) => id,
            Err(e) => {
                let _ = evt_tx.send(UiEvent::Error(format!("身份加载失败: {e}"))).await;
                return;
            }
        };
        let zone_key = ZoneKey::derive(&settings.zone_name, &settings.zone_token);
        let node_id = hex::encode(identity.node_id());
        let zone_id = hex::encode(zone_key.zone_id());
        let mode = match settings.mode.as_str() {
            "tcp" => TransportMode::Tcp,
            _ => TransportMode::Quic,
        };
        let cfg = ServiceConfig {
            zone_name: settings.zone_name.clone(),
            zone_key: zone_key.clone(),
            identity,
            discovery_port: settings.discovery_port,
            transport_port: settings.transport_port,
            mode,
            save_root: settings.save_root.clone(),
            policy: ReceivePolicy {
                default_mode: settings.receive_mode,
                ..Default::default()
            },
            history_path: profile.join("history.sqlite"),
            db_password: settings.db_password.clone(),
            interface_ip: settings
                .network_interface
                .as_deref()
                .and_then(|s| s.trim().parse::<std::net::Ipv4Addr>().ok()),
            invisible: settings.online_status == "invisible",
            enable_mdns: Some(settings.enable_mdns),
        };
        let Ok((service, mut events)) = LanZoneService::start(cfg).await else {
            let _ = evt_tx.send(UiEvent::Error("核心服务启动失败".into())).await;
            return;
        };
        service.set_blacklist(settings.blacklist.clone());
        // 启动时向手动添加的邻居逐个单播 HELLO（广播被禁时的兜底发现）
        for addr in settings.manual_peers.clone() {
            let _ = service.add_manual_peer(addr.trim());
        }
        let mut pending_messages = load_pending(&profile);
        if let Some(kbps) = settings.rate_limit_kbps {
            service.set_rate_limit(Some(kbps.saturating_mul(1024))).await;
        }
        let share_path = profile.join("shared.json");
        let mut my_shares: Vec<SharedItem> = std::fs::read(&share_path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        service.set_shared_items(my_shares.clone()).await;
        if !my_shares.is_empty() {
            let _ = service.send_share_list(my_shares.clone()).await;
        }
        let _ = evt_tx.send(UiEvent::Ready {
            node_id: node_id.clone(),
            zone_id,
            shared_items: my_shares.clone(),
        }).await;

        let (media_evt_tx, mut media_evt_rx) = mpsc::channel::<lanzone_media::MediaEvent>(64);
        let (sig_tx, mut sig_rx) = mpsc::channel::<(String, lanzone_media::MediaSignal)>(64);
        let mut coordinator: Option<media::MediaCoordinator> = None;
        let mut recorder: Option<lanzone_media::RecordingSink> = None;
        let media_config = lanzone_media::MediaConfig {
            audio_input: settings.audio_input.clone(),
            audio_output: settings.audio_output.clone(),
            camera_device: settings.camera_device.clone(),
            audio_disabled: false,
        };
        let mut participants: Vec<String> = Vec::new();
        let mut my_profile = (
            settings.signature.clone(),
            settings.online_status.clone(),
            settings.avatar_path.clone().and_then(|p| std::fs::read(&p).ok())
                .map(|bytes| {
                    use base64::Engine as _;
                    base64::engine::general_purpose::STANDARD.encode(bytes)
                }),
        );
        let mut known_peers: std::collections::HashSet<String> = std::collections::HashSet::new();
        let (frame_tx, mut frame_rx) = mpsc::channel::<(String, lanzone_media::MediaSignal)>(32);
        // 摄像头采集 JPEG → 通话会话视频轨（RTP/H264）。与信令 frame_tx 分流。
        let (camera_jpeg_tx, mut camera_jpeg_rx) = mpsc::channel::<(String, Vec<u8>)>(8);
        let mut screen_capture: Option<lanzone_platform::screen::ScreenCapture> = None;
        let mut camera_capture: Option<lanzone_platform::camera::CameraCapture> = None;
        let screen_seq = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let mut guest_session: Option<GuestSession> = None;
        let mut meetings: HashMap<String, MeetingRuntime> = HashMap::new();
        let mut meeting_screen_capture: Option<lanzone_platform::screen::ScreenCapture> = None;
        let mut meeting_camera_capture: Option<lanzone_platform::camera::CameraCapture> = None;
        let meeting_seq = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let mut meeting_frame_seq: HashMap<(String, String), u64> = HashMap::new();
        let frame_cmd_tx = thread_cmd_tx.clone();

        loop {
            tokio::select! {
                Some(ev) = events.recv() => {
                    let ui_ev = match ev {
                        ServiceEvent::PeerJoined(p) => {
                            known_peers.insert(p.node_id.clone());
                            let mut ids: Vec<String> = known_peers.iter().cloned().collect();
                            ids.push(node_id.clone());
                            ids.sort();
                            update_participants(&mut coordinator, &mut participants, ids);
                            let _ = service.send_profile(
                                &p.node_id, &my_profile.0, &my_profile.1, my_profile.2.clone(),
                            ).await;
                            if !my_shares.is_empty() {
                                let _ = service.send_share_list(my_shares.clone()).await;
                            }
                            // 飞秋式离线消息：对方上线后自动补发暂存文本
                            let mut delivered = Vec::new();
                            for item in pending_messages.iter().filter(|m| m.peer == p.node_id) {
                                if service.send_text(&item.peer, &item.text).await.is_ok() {
                                    delivered.push(item.ts);
                                }
                            }
                            if !delivered.is_empty() {
                                pending_messages.retain(|m| !(m.peer == p.node_id && delivered.contains(&m.ts)));
                                save_pending(&profile, &pending_messages);
                            }
                            UiEvent::PeerJoined {
                                node_id: p.node_id, nickname: p.nickname, os: p.os,
                            }
                        }
                        ServiceEvent::PeerLeft(id) => {
                            known_peers.remove(&id);
                            let mut ids: Vec<String> = known_peers.iter().cloned().collect();
                            ids.push(node_id.clone());
                            ids.sort();
                            update_participants(&mut coordinator, &mut participants, ids);
                            UiEvent::PeerLeft { node_id: id }
                        }
                        ServiceEvent::TextReceived { from, nickname, text, ts } =>
                            UiEvent::TextReceived { from, nickname, text, ts },
                        ServiceEvent::ChatAttachmentReceived { from, nickname, attachment, ts } =>
                            UiEvent::ChatAttachmentReceived { from, nickname, attachment, ts },
                        ServiceEvent::IncomingOffer { from, nickname, offer, .. } =>
                            UiEvent::IncomingOffer {
                                transfer_id: offer.transfer_id,
                                from,
                                nickname,
                                file_count: offer.files.len(),
                                total_size: offer.total_size,
                                first_name: offer.files.first().map(|f| f.rel_path.clone()).unwrap_or_default(),
                            },
                        ServiceEvent::TransferStarted { .. } => continue,
                        ServiceEvent::TransferProgress { transfer_id, received, total } =>
                            UiEvent::TransferProgress { transfer_id, received, total },
                        ServiceEvent::TransferCompleted { transfer_id, saved_paths, .. } =>
                            UiEvent::TransferCompleted { transfer_id, saved_paths },
                        ServiceEvent::TransferFailed { transfer_id, reason } =>
                            UiEvent::TransferFailed { transfer_id, reason },
                        ServiceEvent::MediaSignalReceived { from, nickname, signal } => {
                            // 会议语音：会议成员之间的来电自动接听，不弹出普通来电窗
                            let auto_accept = matches!(&signal, lanzone_media::MediaSignal::CallInvite { .. })
                                && meetings.values().any(|m| m.members.contains(&from));
                            let coord = ensure_coordinator(
                                &mut coordinator, &node_id, &media_evt_tx, &evt_tx,
                                &sig_tx, &media_config, &recorder, &participants,
                            );
                            if let Err(e) = coord.on_signal(&from, signal.clone()).await {
                                let _ = evt_tx.send(UiEvent::Error(format!("媒体信令处理失败: {e}"))).await;
                            }
                            // 会议自带语音：必须在 on_signal 登记 incoming_invites 之后再接受邀请，
                            // 否则 accept_call 因找不到待接听来电而失败，会议成员之间永远建立不起媒体会话。
                            if auto_accept {
                                if let lanzone_media::MediaSignal::CallInvite { session_id, .. } = &signal {
                                    let _ = coord.accept_call(&from, session_id).await;
                                }
                            }
                            // 会议自带语音：会议成员间的媒体信令不弹独立通话窗
                            let meeting_peers: Vec<String> = meetings.values()
                                .flat_map(|m| m.members.iter().cloned())
                                .collect();
                            coord.set_meeting_peers(meeting_peers);
                            // 维护会议成员/共享者状态；主持人负责广播最新状态
                            let mut state_broadcast: Option<lanzone_media::MediaSignal> = None;
                            match &signal {
                                lanzone_media::MediaSignal::MeetingInvite { meeting_id, host, title, members, video } => {
                                    meetings.entry(meeting_id.clone()).or_insert_with(|| MeetingRuntime {
                                        id: meeting_id.clone(),
                                        host: host.clone(),
                                        title: title.clone(),
                                        members: members.clone(),
                                        screen_sharer: None,
                                        active_speaker: host.clone(),
                                        video: *video,
                                        joined: false,
                                    });
                                }
                                lanzone_media::MediaSignal::MeetingState { meeting_id, host, title, members, screen_sharer, active_speaker } => {
                                    let runtime = meetings.entry(meeting_id.clone()).or_insert_with(|| MeetingRuntime {
                                        id: meeting_id.clone(),
                                        host: host.clone(),
                                        title: title.clone(),
                                        members: members.clone(),
                                        screen_sharer: screen_sharer.clone(),
                                        active_speaker: active_speaker.clone(),
                                        video: false,
                                        joined: false,
                                    });
                                    runtime.host = host.clone();
                                    runtime.title = title.clone();
                                    runtime.members = members.clone();
                                    runtime.screen_sharer = screen_sharer.clone();
                                    runtime.active_speaker = active_speaker.clone();
                                    coord.set_meeting_members(runtime.members.clone());
                                    coord.maybe_announce_relay(meeting_id).await;
                                }
                                lanzone_media::MediaSignal::MeetingJoin { meeting_id, peer } => {
                                    if let Some(m) = meetings.get_mut(meeting_id) {
                                        if !m.members.contains(peer) {
                                            m.members.push(peer.clone());
                                        }
                                        // 对方同意加入后才建立加密媒体会话，避免未同意就弹来电
                                        if m.joined {
                                            coord.set_meeting_peers(m.members.iter().cloned());
                                            // 中继拓扑（>4 人）：只有中继与新成员握手，非中继成员不直连
                                            if coord.should_connect_to(peer) {
                                                let _ = coord.invite(peer, m.video, false).await;
                                            }
                                        }
                                        coord.set_meeting_members(m.members.clone());
                                        coord.maybe_announce_relay(meeting_id).await;
                                        if m.host == node_id {
                                            state_broadcast = Some(m.signal());
                                        }
                                    }
                                }
                                lanzone_media::MediaSignal::MeetingDecline { meeting_id, peer, .. } => {
                                    if let Some(m) = meetings.get_mut(meeting_id) {
                                        m.members.retain(|x| x != peer);
                                        coord.set_meeting_members(m.members.clone());
                                        coord.maybe_announce_relay(meeting_id).await;
                                        if m.host == node_id {
                                            state_broadcast = Some(m.signal());
                                        }
                                    }
                                }
                                lanzone_media::MediaSignal::MeetingLeave { meeting_id, peer } => {
                                    if let Some(m) = meetings.get_mut(meeting_id) {
                                        m.members.retain(|x| x != peer);
                                        if m.screen_sharer.as_deref() == Some(peer.as_str()) {
                                            m.screen_sharer = None;
                                        }
                                        coord.set_meeting_members(m.members.clone());
                                        coord.maybe_announce_relay(meeting_id).await;
                                        if m.host == node_id {
                                            state_broadcast = Some(m.signal());
                                        }
                                    }
                                }
                                lanzone_media::MediaSignal::MeetingScreenShare { meeting_id, from: sharer, active } => {
                                    if let Some(m) = meetings.get_mut(meeting_id) {
                                        m.screen_sharer = if *active { Some(sharer.clone()) } else { None };
                                        if m.host == node_id {
                                            state_broadcast = Some(m.signal());
                                        }
                                    }
                                }
                                _ => {}
                            }
                            if let Some(sig) = state_broadcast {
                                let targets: Vec<String> = meetings.values()
                                    .flat_map(|m| m.members.iter().cloned())
                                    .filter(|p| p != &node_id)
                                    .collect::<std::collections::HashSet<_>>().into_iter().collect();
                                for p in targets {
                                    let _ = service.send_media_signal(&p, sig.clone()).await;
                                }
                            }
                            if auto_accept
                                && matches!(signal, lanzone_media::MediaSignal::CallInvite { .. })
                            {
                                continue;
                            }
                            let ui_ev = match signal {
                                lanzone_media::MediaSignal::ScreenFrame { jpeg_b64, .. } =>
                                    Some(UiEvent::ScreenFrameReceived { from, jpeg_b64 }),
                                lanzone_media::MediaSignal::ScreenShareStart { .. } =>
                                    Some(UiEvent::ScreenShareStarted { from }),
                                lanzone_media::MediaSignal::ScreenShareStop { .. } =>
                                    Some(UiEvent::ScreenShareStopped { from }),
                                lanzone_media::MediaSignal::CameraFrame { jpeg_b64, .. } =>
                                    Some(UiEvent::CameraFrameReceived { from, jpeg_b64 }),
                                lanzone_media::MediaSignal::MeetingInvite { meeting_id, host, title, members, video } =>
                                    Some(UiEvent::MeetingInviteReceived { meeting_id, host, title, members, video }),
                                lanzone_media::MediaSignal::MeetingDecline { meeting_id, reason, .. } =>
                                    Some(UiEvent::MeetingInviteDeclined { meeting_id, from, reason }),
                                lanzone_media::MediaSignal::MeetingState { meeting_id, host, title, members, screen_sharer, active_speaker } =>
                                    Some(UiEvent::MeetingStateChanged { meeting_id, host, title, members, screen_sharer, active_speaker }),
                                lanzone_media::MediaSignal::MeetingScreenFrame { meeting_id, from: sharer, seq, jpeg_b64 } => {
                                    let key = (meeting_id.clone(), sharer.clone());
                                    if meeting_frame_seq.get(&key).is_some_and(|last| *last >= seq) {
                                        None
                                    } else {
                                        meeting_frame_seq.insert(key, seq);
                                        Some(UiEvent::MeetingScreenFrame { meeting_id, from: sharer.clone(), jpeg_b64 })
                                    }
                                }
                                lanzone_media::MediaSignal::MeetingCameraFrame { meeting_id, from: sharer, seq, jpeg_b64 } => {
                                    let key = (meeting_id.clone(), sharer.clone());
                                    if meeting_frame_seq.get(&key).is_some_and(|last| *last >= seq) {
                                        None
                                    } else {
                                        meeting_frame_seq.insert(key, seq);
                                        Some(UiEvent::MeetingCameraFrame { meeting_id, from: sharer.clone(), jpeg_b64 })
                                    }
                                }
                                lanzone_media::MediaSignal::MeetingMute { meeting_id, muted, .. } =>
                                    Some(UiEvent::MeetingMuteChanged { meeting_id, from, muted }),
                                other => Some(UiEvent::MediaSignalReceived { from, nickname, signal: other }),
                            };
                            if let Some(ev) = ui_ev {
                                let _ = evt_tx.send(ev).await;
                            }
                            continue;
                        }
                        ServiceEvent::UpgradeNoticeReceived { from, nickname, manifest } =>
                            UiEvent::UpgradeNoticeReceived { from, nickname, manifest },
                        ServiceEvent::GroupTextReceived { from, nickname, text, ts } =>
                            UiEvent::GroupTextReceived { from, nickname, text, ts },
                        ServiceEvent::GroupChatTextReceived { group_id, group_name, members, from, nickname, text, ts } =>
                            UiEvent::GroupChatTextReceived { group_id, group_name, members, from, nickname, text, ts },
                        ServiceEvent::ProfileReceived { from, signature, status, avatar_b64 } => {
                            let avatar_path = avatar_b64.and_then(|b64| {
                                use base64::Engine as _;
                                let bytes = base64::engine::general_purpose::STANDARD.decode(b64).ok()?;
                                if bytes.len() > 256 * 1024 {
                                    return None;
                                }
                                let dir = profile.join("avatars");
                                std::fs::create_dir_all(&dir).ok()?;
                                let path = dir.join(format!("{from}.png"));
                                std::fs::write(&path, bytes).ok()?;
                                Some(path)
                            });
                            UiEvent::PeerProfileUpdated {
                                node_id: from, signature, status, avatar_path,
                            }
                        }
                        ServiceEvent::ShareListReceived { from, nickname, items } =>
                            UiEvent::ShareListReceived { from, nickname, items },
                        ServiceEvent::DirListingReceived { from, nickname, request_id, path, entries, error } =>
                            UiEvent::DirListingReceived { from, nickname, request_id, path, entries, error },
                        ServiceEvent::FileRequestResultReceived { from, nickname, request_id, ok, message } =>
                            UiEvent::FileRequestResultReceived { from, nickname, request_id, ok, message },
                        ServiceEvent::GuestUploaded(ev) =>
                            UiEvent::GuestUploaded {
                                filename: ev.filename,
                                path: ev.path,
                                size: ev.size,
                                from_ip: ev.from_ip,
                            },
                    };
                    if evt_tx.send(ui_ev).await.is_err() {
                        break;
                    }
                }
                Some(mev) = media_evt_rx.recv() => {
                    let notice = match &mev {
                        lanzone_media::MediaEvent::AudioStatus(text) =>
                            Some(UiEvent::AudioNotice(text.clone())),
                        _ => None,
                    };
                    // 当选中继：把成员音频帧转发给会议内其他成员的会话
                    if let lanzone_media::MediaEvent::RelayAudio { from, bytes } = &mev {
                        if let Some(coord) = coordinator.as_ref() {
                            coord.relay_audio(from, bytes);
                        }
                    }
                    // 远端视频帧（RTP/H264）：解码为 JPEG 复用现有通话画面显示路径
                    if let lanzone_media::MediaEvent::VideoFrame { from, bytes } = &mev {
                        if let Some(coord) = coordinator.as_mut() {
                            if let Some(jpeg) = coord.decode_video_frame(from, bytes) {
                                let _ = evt_tx.send(UiEvent::CameraFrameReceived {
                                    from: from.clone(),
                                    jpeg_b64: lanzone_platform::screen::encode_frame_jpeg_b64(&jpeg),
                                }).await;
                            }
                        }
                    }
                    if let Some(n) = notice {
                        let _ = evt_tx.send(n).await;
                    }
                    if evt_tx.send(UiEvent::MediaEvent(mev)).await.is_err() {
                        break;
                    }
                }
                // 摄像头采集帧：送进对应通话会话的视频轨（内部转 H264/RTP）
                Some((peer, jpeg)) = camera_jpeg_rx.recv() => {
                    if let Some(coord) = coordinator.as_ref() {
                        coord.send_video_frame(&peer, &jpeg);
                    }
                }
                Some((peer, signal)) = sig_rx.recv() => {
                    if let Err(e) = service.send_media_signal(&peer, signal).await {
                        let _ = evt_tx.send(UiEvent::Error(format!("媒体信令发送失败: {e}"))).await;
                    }
                }
                Some((peer, mut signal)) = frame_rx.recv() => {
                    // 帧合并：高分辨率高帧率下若发送落后于采集，丢弃过期帧只发最新一帧，
                    // 避免 CONTROL 帧队列积压造成画面滞后与闪烁。
                    while let Ok((p, next)) = frame_rx.try_recv() {
                        if p == peer {
                            signal = next;
                        } else {
                            let _ = frame_tx.try_send((p, next));
                            break;
                        }
                    }
                    if let Err(e) = service.send_media_signal(&peer, signal).await {
                        let _ = evt_tx.send(UiEvent::Error(format!("屏幕帧发送失败: {e}"))).await;
                    }
                }
                Some(cmd) = cmd_rx.recv() => {
                    match cmd {
                        UiCommand::SendText { peer, text } => {
                            match service.send_text(&peer, &text).await {
                                Ok(ts) => {
                                    let _ = evt_tx.send(UiEvent::ChatActivity { peer, ts }).await;
                                }
                                Err(e) => {
                                    if service.is_blacklisted(&peer) {
                                        let _ = evt_tx.send(UiEvent::Error(format!("发送失败: {e}"))).await;
                                    } else {
                                        // 对方离线时暂存本地，待其上线自动补发（飞秋离线消息）
                                        pending_messages.push(PendingMessage {
                                            peer: peer.clone(),
                                            text: text.clone(),
                                            ts: chrono::Utc::now().timestamp_millis(),
                                        });
                                        save_pending(&profile, &pending_messages);
                                        let _ = evt_tx.send(UiEvent::Error(
                                            "对方离线，消息已暂存，上线后自动发送".into(),
                                        )).await;
                                    }
                                }
                            }
                        }
                        UiCommand::SendImage { peer, path } => {
                            if let Some(att) = inline_image_attachment(&path) {
                                match service.send_chat_attachment(&peer, att.clone()).await {
                                    Ok(ts) => {
                                        let _ = evt_tx.send(UiEvent::ChatAttachmentSent {
                                            peer: peer.clone(), attachment: att, ts,
                                        }).await;
                                        let _ = evt_tx.send(UiEvent::ChatActivity { peer, ts }).await;
                                    }
                                    Err(e) => {
                                        let _ = evt_tx.send(UiEvent::Error(format!("发送图片失败: {e}"))).await;
                                    }
                                }
                            } else if let Err(e) = service.send_path(&peer, &path).await {
                                let _ = evt_tx.send(UiEvent::Error(format!("发送图片失败: {e}"))).await;
                            }
                        }
                        UiCommand::SendPath { peer, path } => {
                            // 图片/截图在对话框内联显示（与 QQ 一致），仅非图片或超限才走文件卡片。
                            if let Some(att) = inline_image_attachment(&path) {
                                match service.send_chat_attachment(&peer, att.clone()).await {
                                    Ok(ts) => {
                                        let _ = evt_tx.send(UiEvent::ChatAttachmentSent {
                                            peer: peer.clone(), attachment: att, ts,
                                        }).await;
                                        let _ = evt_tx.send(UiEvent::ChatActivity { peer, ts }).await;
                                    }
                                    Err(e) => {
                                        let _ = evt_tx.send(UiEvent::Error(format!("发送图片失败: {e}"))).await;
                                    }
                                }
                                continue;
                            }
                            let card = file_chat_attachment(&path, None);
                            // 先发聊天卡片，再走加密分片传输；卡片也进入加密历史
                            let card_ts = match service.send_chat_attachment(&peer, card.clone()).await {
                                Ok(ts) => {
                                    let _ = evt_tx.send(UiEvent::ChatAttachmentSent {
                                        peer: peer.clone(), attachment: card, ts,
                                    }).await;
                                    Some(ts)
                                }
                                Err(_) => None,
                            };
                            if let Err(e) = service.send_path(&peer, &path).await {
                                let _ = evt_tx.send(UiEvent::Error(format!("发送文件失败: {e}"))).await;
                            } else if let Some(ts) = card_ts {
                                let _ = evt_tx.send(UiEvent::ChatActivity { peer, ts }).await;
                            }
                        }
                        UiCommand::RequestFile { peer, path } => {
                            if let Err(e) = service.request_file(&peer, &path).await {
                                let _ = evt_tx.send(UiEvent::Error(format!("请求下载失败: {e}"))).await;
                            }
                        }
                        UiCommand::ListDir { peer, path } => {
                            if let Err(e) = service.list_dir(&peer, &path).await {
                                let _ = evt_tx.send(UiEvent::Error(format!("浏览共享目录失败: {e}"))).await;
                            }
                        }
                        UiCommand::Decide { transfer_id, accept, save_as } => {
                            if let Err(e) = service.decide(&transfer_id, accept, save_as).await {
                                let _ = evt_tx.send(UiEvent::Error(format!("决策失败: {e}"))).await;
                            }
                        }
                        UiCommand::SetReceiveMode(mode) => {
                            service.set_receive_mode(mode);
                        }
                        UiCommand::StartCall { peer, video, screen_share } => {
                            let coord = ensure_coordinator(
                                &mut coordinator, &node_id, &media_evt_tx, &evt_tx,
                                &sig_tx, &media_config, &recorder, &participants,
                            );
                            match coord.invite(&peer, video, screen_share).await {
                                Ok(session_id) => {
                                    let _ = evt_tx.send(UiEvent::CallStarted {
                                        peer,
                                        session_id,
                                        video,
                                        screen_share,
                                    }).await;
                                }
                                Err(e) => {
                                    let msg = format!("发起通话失败: {e}");
                                    let _ = evt_tx.send(UiEvent::CallStatus {
                                        peer: peer.clone(),
                                        text: msg.clone(),
                                    }).await;
                                    let _ = evt_tx.send(UiEvent::Error(msg)).await;
                                }
                            }
                        }
                        UiCommand::AcceptCall { peer, session_id } => {
                            let coord = ensure_coordinator(
                                &mut coordinator, &node_id, &media_evt_tx, &evt_tx,
                                &sig_tx, &media_config, &recorder, &participants,
                            );
                            match coord.accept_call(&peer, &session_id).await {
                                Ok(()) => {
                                    let _ = evt_tx.send(UiEvent::CallAccepted {
                                        peer: peer.clone(),
                                        session_id: session_id.clone(),
                                    }).await;
                                }
                                Err(e) => {
                                    let msg = format!("接听失败: {e}");
                                    let _ = evt_tx.send(UiEvent::CallStatus {
                                        peer: peer.clone(),
                                        text: msg.clone(),
                                    }).await;
                                    let _ = evt_tx.send(UiEvent::Error(msg)).await;
                                }
                            }
                        }
                        UiCommand::RejectCall { peer, session_id, reason } => {
                            // 拒接即彻底停止本地媒体采集，避免关窗后屏幕共享/摄像头仍在后台运行。
                            if screen_capture.is_some() {
                                let _ = service.send_media_signal(
                                    &peer,
                                    lanzone_media::MediaSignal::ScreenShareStop { session_id: session_id.clone() },
                                ).await;
                            }
                            drop(screen_capture.take());
                            drop(camera_capture.take());
                            if let Some(coord) = coordinator.as_mut() {
                                coord.reject_call(&peer, &session_id, &reason).await;
                            }
                            // 统一触发停铃与本地来电提示清理（不弹 Toast）
                            let _ = evt_tx.send(UiEvent::CallDeclined { peer, session_id }).await;
                        }
                        UiCommand::EndCall { peer, session_id } => {
                            // 按 QQ 逻辑：关闭通话窗口 = 挂断并终止语音/视频/屏幕共享，
                            // 不依赖 UI 层是否记得逐一发送停止命令。
                            if screen_capture.is_some() {
                                let _ = service.send_media_signal(
                                    &peer,
                                    lanzone_media::MediaSignal::ScreenShareStop { session_id: session_id.clone() },
                                ).await;
                            }
                            drop(screen_capture.take());
                            drop(camera_capture.take());
                            if let Some(coord) = coordinator.as_mut() {
                                coord.end_call(&peer, &session_id).await;
                            }
                        }
                        UiCommand::SetParticipants(ids) => {
                            update_participants(&mut coordinator, &mut participants, ids);
                        }
                        UiCommand::Shutdown => break,
                        UiCommand::StartScreenShare { peer, session_id } => {
                            drop(screen_capture.take());
                            screen_seq.store(0, std::sync::atomic::Ordering::SeqCst);
                            let sink_tx = frame_tx.clone();
                            let sink_peer = peer.clone();
                            let sink_sid = session_id.clone();
                            let seq = screen_seq.clone();
                            let cfg = screen_config_for(&settings.screen_preset);
                            match lanzone_platform::screen::start_capture_with(move |jpeg| {
                                let n = seq.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                                let _ = sink_tx.try_send((
                                    sink_peer.clone(),
                                    lanzone_media::MediaSignal::ScreenFrame {
                                        session_id: sink_sid.clone(),
                                        seq: n,
                                        jpeg_b64: lanzone_platform::screen::encode_frame_jpeg_b64(&jpeg),
                                    },
                                ));
                            }, cfg) {
                                Ok(cap) => {
                                    let backend = cap.backend;
                                    let label = cap.config.label();
                                    screen_capture = Some(cap);
                                    let _ = evt_tx.send(UiEvent::CallStatus {
                                        peer: peer.clone(),
                                        text: format!("屏幕共享已启动（{backend} · {label}）"),
                                    }).await;
                                    let _ = service.send_media_signal(
                                        &peer,
                                        lanzone_media::MediaSignal::ScreenShareStart { session_id },
                                    ).await;
                                }
                                Err(e) => {
                                    let msg = format!("屏幕共享启动失败: {e}");
                                    let _ = evt_tx.send(UiEvent::CallStatus {
                                        peer: peer.clone(),
                                        text: msg.clone(),
                                    }).await;
                                    let _ = evt_tx.send(UiEvent::Error(msg)).await;
                                }
                            }
                        }
                        UiCommand::StopScreenShare { peer, session_id } => {
                            drop(screen_capture.take());
                            let _ = evt_tx.send(UiEvent::CallStatus {
                                peer: peer.clone(),
                                text: "已停止屏幕共享".into(),
                            }).await;
                            let _ = service.send_media_signal(
                                &peer,
                                lanzone_media::MediaSignal::ScreenShareStop { session_id },
                            ).await;
                        }
                        UiCommand::StartCamera { peer, session_id } => {
                            drop(camera_capture.take());
                            let sink_tx = camera_jpeg_tx.clone();
                            let sink_peer = peer.clone();
                            let _sink_sid = session_id.clone();
                            match lanzone_platform::camera::start_capture(
                                settings.camera_device.as_deref(),
                                move |jpeg| {
                                    // 视频走会话 RTP/H264 轨道；信令层不再传 JPEG b64
                                    let _ = sink_tx.try_send((sink_peer.clone(), jpeg.to_vec()));
                                },
                            ) {
                                Ok(cap) => {
                                    camera_capture = Some(cap);
                                    let _ = evt_tx.send(UiEvent::CallStatus {
                                        peer: peer.clone(),
                                        text: "摄像头已开启，对端可见画面".into(),
                                    }).await;
                                }
                                Err(e) => {
                                    let msg = format!("摄像头开启失败: {e}");
                                    let _ = evt_tx.send(UiEvent::CallStatus {
                                        peer: peer.clone(),
                                        text: msg.clone(),
                                    }).await;
                                    let _ = evt_tx.send(UiEvent::Error(msg)).await;
                                }
                            }
                        }
                        UiCommand::SwitchCamera { peer, session_id: _ } => {
                            let cams = lanzone_platform::camera::list_cameras();
                            if cams.len() < 2 {
                                let _ = evt_tx.send(UiEvent::CallStatus {
                                    peer,
                                    text: "仅检测到一个摄像头，无需切换".into(),
                                }).await;
                                continue;
                            }
                            let next = match settings.camera_device.as_deref() {
                                Some(cur) => {
                                    let idx = cams.iter().position(|c| c == cur).unwrap_or(0);
                                    cams[(idx + 1) % cams.len()].clone()
                                }
                                None => cams[0].clone(),
                            };
                            settings.camera_device = Some(next.clone());
                            settings.save(&AppSettings::settings_path());
                            drop(camera_capture.take());
                            let sink_peer = peer.clone();
                            let sink_tx = camera_jpeg_tx.clone();
                            match lanzone_platform::camera::start_capture(
                                Some(&next),
                                move |jpeg| {
                                    // 视频走会话 RTP/H264 轨道；信令层不再传 JPEG b64
                                    let _ = sink_tx.try_send((sink_peer.clone(), jpeg.to_vec()));
                                },
                            ) {
                                Ok(cap) => {
                                    camera_capture = Some(cap);
                                    let _ = evt_tx.send(UiEvent::CallStatus {
                                        peer: peer.clone(),
                                        text: format!("已切换摄像头：{next}"),
                                    }).await;
                                }
                                Err(e) => {
                                    let _ = evt_tx.send(UiEvent::Error(format!("切换摄像头失败: {e}"))).await;
                                }
                            }
                        }
                        UiCommand::StopCamera => {
                            drop(camera_capture.take());
                        }
                        UiCommand::UpdateShareList { items } => {
                            my_shares = items.clone();
                            if let Ok(json) = serde_json::to_vec_pretty(&my_shares) {
                                let _ = std::fs::write(&share_path, json);
                            }
                            service.set_shared_items(my_shares.clone()).await;
                            let _ = service.send_share_list(my_shares.clone()).await;
                        }
                        UiCommand::SendMediaSignal { peer, signal } => {
                            // 统一走加密 CONTROL 帧；避免同时投递 DataChannel 造成对端重复渲染
                            if let Err(e) = service.send_media_signal(&peer, signal).await {
                                let _ = evt_tx.send(UiEvent::Error(format!("信令发送失败: {e}"))).await;
                            }
                        }
                        UiCommand::SendGroupText { text } => {
                            match service.send_group_text(&text).await {
                                Ok(n) if n > 0 => {
                                    let _ = evt_tx.send(UiEvent::GroupTextReceived {
                                        from: node_id.clone(),
                                        nickname: settings.nickname.clone(),
                                        text,
                                        ts: chrono::Utc::now().timestamp_millis(),
                                    }).await;
                                }
                                _ => {
                                    let _ = evt_tx.send(UiEvent::Error("群聊发送失败：当前没有在线邻居".into())).await;
                                }
                            }
                        }
                        UiCommand::UpdateProfile { signature, status, avatar_b64 } => {
                            settings.signature = signature.clone();
                            settings.online_status = status.clone();
                            if let Some(b64) = &avatar_b64 {
                                use base64::Engine as _;
                                if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64) {
                                    let p = settings.avatar_file();
                                    if let Some(parent) = p.parent() {
                                        let _ = std::fs::create_dir_all(parent);
                                    }
                                    if std::fs::write(&p, bytes).is_ok() {
                                        settings.avatar_path = Some(p);
                                    }
                                }
                            }
                            settings.save(&AppSettings::settings_path());
                            my_profile = (signature.clone(), status.clone(), avatar_b64.clone());
                            // 隐身即时生效：不广播 HELLO、不回应 CHALLENGE、拒绝入站连接，
                            // 但仍监听他人 HELLO 并主动认证/建连。
                            let invisible = status == "invisible";
                            service.set_invisible(invisible).await;
                            if !invisible {
                                let _ = service.broadcast_profile(&signature, &status, avatar_b64).await;
                            }
                            let _ = evt_tx.send(UiEvent::StatusChanged { status: status.clone() }).await;
                        }
                        UiCommand::LoadHistory { peer } => {
                            let mut items = Vec::new();
                            if let Ok(records) = service.history(&peer, 200) {
                                for rec in records {
                                    if let Ok(body) = serde_json::from_str::<serde_json::Value>(&rec.body) {
                                        if body.get("type").and_then(|v| v.as_str()) == Some("chat_attachment") {
                                            if let Ok(att) = serde_json::from_value::<lanzone_core::protocol::ChatAttachment>(body) {
                                                items.push(ChatHistoryItem {
                                                    direction: rec.direction,
                                                    text: att.display_text(),
                                                    ts: rec.ts,
                                                    kind: att.kind.clone(),
                                                    attachment: Some(att),
                                                });
                                            }
                                        } else if let Some(text) = body.get("text").and_then(|v| v.as_str()) {
                                            items.push(ChatHistoryItem {
                                                direction: rec.direction,
                                                text: text.to_string(),
                                                ts: rec.ts,
                                                kind: "text".into(),
                                                attachment: None,
                                            });
                                        }
                                    }
                                }
                            }
                            let _ = evt_tx.send(UiEvent::HistoryLoaded { peer, messages: items }).await;
                        }
                        UiCommand::SetRateLimit(bytes_per_sec) => {
                            service.set_rate_limit(bytes_per_sec).await;
                            let _ = evt_tx.send(UiEvent::RateLimitChanged { bytes_per_sec }).await;
                        }
                        UiCommand::StartGuestChannel { ttl_secs, max_bytes } => {
                            match service.start_guest_channel(
                                std::time::Duration::from_secs(ttl_secs),
                                max_bytes,
                            ).await {
                                Ok(session) => {
                                    let _ = evt_tx.send(UiEvent::GuestChannelStarted {
                                        url: session.url.clone(),
                                        qr_url: session.qr_url.clone(),
                                        qr_svg: session.qr_svg.clone(),
                                        ttl_secs,
                                    }).await;
                                    guest_session = Some(session);
                                }
                                Err(e) => {
                                    let _ = evt_tx.send(UiEvent::Error(format!("访客通道开启失败: {e}"))).await;
                                }
                            }
                        }
                        UiCommand::StopGuestChannel => {
                            if let Some(session) = guest_session.take() {
                                session.stop();
                            }
                            let _ = evt_tx.send(UiEvent::GuestChannelClosed).await;
                        }
                        UiCommand::RescanMedia => {
                            match service.rescan_media().and_then(|count| {
                                let items = service.media_list(None, "", 100)?
                                    .into_iter()
                                    .map(|it| MediaListItem {
                                        name: it.name,
                                        category: it.category.label().to_string(),
                                        size: it.size,
                                        path: it.path,
                                    })
                                    .collect();
                                Ok((count, items))
                            }) {
                                Ok((count, items)) => {
                                    let _ = evt_tx.send(UiEvent::MediaLibraryUpdated { count, items }).await;
                                }
                                Err(e) => {
                                    let _ = evt_tx.send(UiEvent::Error(format!("媒体库扫描失败: {e}"))).await;
                                }
                            }
                        }
                        UiCommand::OpenMedia { path } => {
                            if let Err(e) = service.open_media(&path) {
                                let _ = evt_tx.send(UiEvent::Error(e.to_string())).await;
                            }
                        }
                        UiCommand::Diagnostics => {
                            match service.diagnostics().await {
                                Ok(report) => {
                                    let json = serde_json::to_string_pretty(&report).unwrap_or_default();
                                    let _ = evt_tx.send(UiEvent::DiagnosticsReport { json }).await;
                                }
                                Err(e) => {
                                    let _ = evt_tx.send(UiEvent::Error(format!("诊断失败: {e}"))).await;
                                }
                            }
                        }
                        UiCommand::StartRecording { path } => {
                            let rec = recorder.get_or_insert_with(lanzone_media::RecordingSink::new);
                            if let Some(coord) = coordinator.as_mut() {
                                coord.set_recorder(rec.clone());
                            }
                            match rec.start(path.clone()) {
                                Ok(()) => {
                                    let _ = evt_tx.send(UiEvent::RecordingStarted { path }).await;
                                }
                                Err(e) => {
                                    let _ = evt_tx.send(UiEvent::Error(format!("录制启动失败: {e}"))).await;
                                }
                            }
                        }
                        UiCommand::StopRecording => {
                            if let Some(path) = recorder.as_ref().and_then(|r| r.stop()) {
                                let _ = evt_tx.send(UiEvent::RecordingStopped { path }).await;
                            }
                        }
                        UiCommand::PublishUpgrade { peer, manifest_path, package_path } => {
                            match UpgradeManifest::load(&manifest_path) {
                                Ok(manifest) => {
                                    if let Err(e) = lanzone_core::upgrade::publish_upgrade(
                                        &service, &peer, &manifest, &package_path,
                                    ).await {
                                        let _ = evt_tx.send(UiEvent::Error(format!("升级包分发失败: {e}"))).await;
                                    }
                                }
                                Err(e) => {
                                    let _ = evt_tx.send(UiEvent::Error(e)).await;
                                }
                            }
                        }
                        UiCommand::BlockPeer { node_id } => {
                            if !settings.blacklist.contains(&node_id) {
                                settings.blacklist.push(node_id.clone());
                                settings.save(&AppSettings::settings_path());
                            }
                            service.set_blacklist(settings.blacklist.clone());
                            // 拉黑同时终止与该用户的通话/视频/屏幕共享，并停止来电铃声
                            drop(screen_capture.take());
                            drop(camera_capture.take());
                            if let Some(coord) = coordinator.as_mut() {
                                coord.end_call(&node_id, "").await;
                            }
                            let _ = evt_tx.send(UiEvent::CallDeclined {
                                peer: node_id.clone(),
                                session_id: String::new(),
                            }).await;
                            let _ = evt_tx.send(UiEvent::Error(format!("已将 {node_id} 加入黑名单"))).await;
                        }
                        UiCommand::UnblockPeer { node_id } => {
                            settings.blacklist.retain(|id| id != &node_id);
                            settings.save(&AppSettings::settings_path());
                            service.set_blacklist(settings.blacklist.clone());
                            let _ = evt_tx.send(UiEvent::Error(format!("已将 {node_id} 移出黑名单"))).await;
                        }
                        UiCommand::SetBlacklist { ids } => {
                            settings.blacklist = ids.clone();
                            settings.save(&AppSettings::settings_path());
                            service.set_blacklist(ids);
                        }
                        UiCommand::SetPeerNote { node_id, note } => {
                            if note.trim().is_empty() {
                                settings.peer_notes.remove(&node_id);
                            } else {
                                settings.peer_notes.insert(node_id, note);
                            }
                            settings.save(&AppSettings::settings_path());
                        }
                        UiCommand::SetPeerGroup { node_id, group } => {
                            if group.trim().is_empty() {
                                settings.peer_groups.remove(&node_id);
                            } else {
                                if !settings.custom_groups.contains(&group)
                                    && group != "我的好友"
                                {
                                    settings.custom_groups.push(group.clone());
                                }
                                settings.peer_groups.insert(node_id, group);
                            }
                            settings.save(&AppSettings::settings_path());
                        }
                        UiCommand::SendGroupTextTo { peers, text } => {
                            let mut sent = 0usize;
                            for peer in peers {
                                if service.send_text(&peer, &text).await.is_ok() {
                                    sent += 1;
                                }
                            }
                            if sent == 0 {
                                let _ = evt_tx.send(UiEvent::Error("分组内暂无在线成员".into())).await;
                            }
                        }
                        UiCommand::SendGroupChatTo { group_id, group_name, members, text } => {
                            match service.send_group_chat_to(&group_id, &group_name, &members, &text).await {
                                Ok(0) => {
                                    let _ = evt_tx.send(UiEvent::Error("群内暂无在线成员".into())).await;
                                }
                                Ok(_) => {}
                                Err(e) => {
                                    let _ = evt_tx.send(UiEvent::Error(format!("群消息发送失败: {e}"))).await;
                                }
                            }
                        }
                        UiCommand::CreateMeeting { title, members, video } => {
                            // 参会成员可能只完成 UDP 发现，先主动建立加密传输通道再发会议邀请。
                            let _ = service.connected_peers().await;
                            let meeting_id = format!("mtg-{}", hex::encode(lanzone_crypto::random_bytes::<6>()));
                            let mut all = vec![node_id.clone()];
                            for p in members {
                                if p != node_id && !all.contains(&p) && !service.is_blacklisted(&p) {
                                    all.push(p);
                                }
                            }
                            let runtime = MeetingRuntime {
                                id: meeting_id.clone(),
                                host: node_id.clone(),
                                title: if title.trim().is_empty() { "多人会议".into() } else { title },
                                members: all.clone(),
                                screen_sharer: None,
                                active_speaker: node_id.clone(),
                                video,
                                joined: true,
                            };
                            let invite = lanzone_media::MediaSignal::MeetingInvite {
                                meeting_id: meeting_id.clone(),
                                host: runtime.host.clone(),
                                title: runtime.title.clone(),
                                members: all.clone(),
                                video,
                            };
                            for p in &all {
                                if p != &node_id {
                                    let _ = service.send_media_signal(p, invite.clone()).await;
                                }
                            }
                            let state = runtime.signal();
                            for p in &all {
                                if p != &node_id {
                                    let _ = service.send_media_signal(p, state.clone()).await;
                                }
                            }
                            let state_evt = runtime.state_event();
                            meetings.insert(meeting_id.clone(), runtime);
                            // 会议默认自带语音，但必须先等对方同意邀请再建立媒体会话，
                            // 避免未同意时对方收到来电或自动拉起媒体。
                            let coord = ensure_coordinator(
                                &mut coordinator, &node_id, &media_evt_tx, &evt_tx,
                                &sig_tx, &media_config, &recorder, &participants,
                            );
                            coord.set_meeting_peers(all.iter().cloned());
                            coord.set_meeting_members(all.clone());
                            coord.maybe_announce_relay(&meeting_id).await;
                            let _ = evt_tx.send(state_evt).await;
                        }
                        UiCommand::DeclineMeeting { meeting_id, reason } => {
                            let host = meetings.get(&meeting_id).map(|m| m.host.clone());
                            if let Some(m) = meetings.remove(&meeting_id) {
                                let _ = service.send_media_signal(&m.host,
                                    lanzone_media::MediaSignal::MeetingDecline {
                                        meeting_id: meeting_id.clone(),
                                        peer: node_id.clone(),
                                        reason,
                                    }).await;
                                let _ = evt_tx.send(UiEvent::MeetingStateChanged {
                                    meeting_id,
                                    host: m.host,
                                    title: m.title,
                                    members: Vec::new(),
                                    screen_sharer: None,
                                    active_speaker: m.active_speaker,
                                }).await;
                            } else if let Some(host) = host {
                                let _ = service.send_media_signal(&host,
                                    lanzone_media::MediaSignal::MeetingDecline {
                                        meeting_id,
                                        peer: node_id.clone(),
                                        reason,
                                    }).await;
                            }
                        }
                        UiCommand::JoinMeeting { meeting_id } => {
                            let mut join_info: Option<(String, Vec<String>, bool)> = None;
                            if let Some(m) = meetings.get_mut(&meeting_id) {
                                m.joined = true;
                                if !m.members.contains(&node_id) {
                                    m.members.push(node_id.clone());
                                }
                                let _ = service.send_media_signal(&m.host,
                                    lanzone_media::MediaSignal::MeetingJoin {
                                        meeting_id: meeting_id.clone(),
                                        peer: node_id.clone(),
                                    }).await;
                                join_info = Some((m.host.clone(), m.members.clone(), m.video));
                                let _ = evt_tx.send(m.state_event()).await;
                            }
                            if let Some((_host, members, video)) = join_info {
                                let coord = ensure_coordinator(
                                    &mut coordinator, &node_id, &media_evt_tx, &evt_tx,
                                    &sig_tx, &media_config, &recorder, &participants,
                                );
                                coord.set_meeting_peers(members.iter().cloned());
                                coord.set_meeting_members(members.clone());
                                for p in &members {
                                    // 中继拓扑（>4 人）：非中继成员只与中继直连
                                    if p != &node_id && coord.should_connect_to(p) {
                                        let _ = coord.invite(p, video, false).await;
                                    }
                                }
                            }
                        }
                        UiCommand::LeaveMeeting { meeting_id } => {
                            if let Some(m) = meetings.remove(&meeting_id) {
                                if let Some(coord) = coordinator.as_mut() {
                                    coord.set_meeting_peers(Vec::<String>::new());
                                    coord.set_meeting_members(Vec::new());
                                    for p in &m.members {
                                        let _ = coord.end_call(p, "").await;
                                    }
                                }
                                // 关窗离会：无条件停掉会议屏幕共享与摄像头，并广播停止信令，
                                // 避免 UI 状态不同步时共享仍在后台持续。
                                drop(meeting_screen_capture.take());
                                drop(meeting_camera_capture.take());
                                let stop_share = lanzone_media::MediaSignal::MeetingScreenShare {
                                    meeting_id: meeting_id.clone(),
                                    from: node_id.clone(),
                                    active: false,
                                };
                                for p in &m.members {
                                    if p != &node_id {
                                        let _ = service.send_media_signal(p, stop_share.clone()).await;
                                    }
                                }
                                let _ = service.send_media_signal(&m.host,
                                    lanzone_media::MediaSignal::MeetingLeave {
                                        meeting_id: meeting_id.clone(),
                                        peer: node_id.clone(),
                                    }).await;
                                let mut members = m.members;
                                members.retain(|p| p != &node_id);
                                let _ = evt_tx.send(UiEvent::MeetingStateChanged {
                                    meeting_id,
                                    host: m.host,
                                    title: m.title,
                                    members,
                                    screen_sharer: if m.screen_sharer.as_deref() == Some(node_id.as_str()) { None } else { m.screen_sharer },
                                    active_speaker: m.active_speaker,
                                }).await;
                            }
                        }
                        UiCommand::MeetingInviteMore { meeting_id, peers } => {
                            let _ = service.connected_peers().await;
                            if let Some(m) = meetings.get_mut(&meeting_id) {
                                for p in peers {
                                    if p != node_id && !m.members.contains(&p) {
                                        m.members.push(p.clone());
                                        let _ = service.send_media_signal(&p,
                                            lanzone_media::MediaSignal::MeetingInvite {
                                                meeting_id: meeting_id.clone(),
                                                host: m.host.clone(),
                                                title: m.title.clone(),
                                                members: m.members.clone(),
                                                video: m.video,
                                            }).await;
                                    }
                                }
                                let sig = m.signal();
                                for p in &m.members {
                                    if p != &node_id {
                                        let _ = service.send_media_signal(p, sig.clone()).await;
                                    }
                                }
                                let _ = evt_tx.send(m.state_event()).await;
                            }
                        }
                        UiCommand::MeetingSetSpeaker { meeting_id, speaker } => {
                            if let Some(m) = meetings.get_mut(&meeting_id) {
                                if m.host == node_id {
                                    m.active_speaker = speaker;
                                    let sig = m.signal();
                                    for p in &m.members {
                                        if p != &node_id {
                                            let _ = service.send_media_signal(p, sig.clone()).await;
                                        }
                                    }
                                    let _ = evt_tx.send(m.state_event()).await;
                                }
                            }
                        }
                        UiCommand::MeetingSetMute { meeting_id, muted } => {
                            if let Some(coord) = coordinator.as_mut() {
                                coord.set_mute(muted).await;
                            }
                            if let Some(m) = meetings.get(&meeting_id) {
                                let sig = lanzone_media::MediaSignal::MeetingMute {
                                    meeting_id: meeting_id.clone(),
                                    from: node_id.clone(),
                                    muted,
                                };
                                for p in &m.members {
                                    if p != &node_id {
                                        let _ = service.send_media_signal(p, sig.clone()).await;
                                    }
                                }
                            }
                        }
                        UiCommand::MeetingSetScreenShare { meeting_id, active } => {
                            if let Some(m) = meetings.get_mut(&meeting_id) {
                                if active {
                                    drop(meeting_screen_capture.take());
                                    let sink_tx = frame_cmd_tx.clone();
                                    let mid = meeting_id.clone();
                                    let seq = meeting_seq.clone();
                                    let cfg = screen_config_for(&settings.screen_preset);
                                    match lanzone_platform::screen::start_capture_with(move |jpeg| {
                                        let _ = seq.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                                        let _ = sink_tx.try_send(UiCommand::MeetingFrame {
                                            meeting_id: mid.clone(),
                                            kind: "screen".into(),
                                            jpeg_b64: lanzone_platform::screen::encode_frame_jpeg_b64(&jpeg),
                                        });
                                    }, cfg) {
                                        Ok(cap) => {
                                            tracing::info!("会议屏幕共享已启动: {} · {}", cap.backend, cap.config.label());
                                            meeting_screen_capture = Some(cap);
                                            m.screen_sharer = Some(node_id.clone());
                                        }
                                        Err(e) => {
                                            let _ = evt_tx.send(UiEvent::Error(format!("会议屏幕共享启动失败: {e}"))).await;
                                        }
                                    }
                                } else {
                                    drop(meeting_screen_capture.take());
                                    if m.screen_sharer.as_deref() == Some(node_id.as_str()) {
                                        m.screen_sharer = None;
                                    }
                                }
                                let sig = lanzone_media::MediaSignal::MeetingScreenShare {
                                    meeting_id: meeting_id.clone(),
                                    from: node_id.clone(),
                                    active,
                                };
                                for p in &m.members {
                                    if p != &node_id {
                                        let _ = service.send_media_signal(p, sig.clone()).await;
                                    }
                                }
                                if m.host == node_id {
                                    let state = m.signal();
                                    for p in &m.members {
                                        if p != &node_id {
                                            let _ = service.send_media_signal(p, state.clone()).await;
                                        }
                                    }
                                }
                                let _ = evt_tx.send(m.state_event()).await;
                            }
                        }
                        UiCommand::MeetingSetCamera { meeting_id, active } => {
                            if active {
                                drop(meeting_camera_capture.take());
                                let sink_tx = frame_cmd_tx.clone();
                                let mid = meeting_id.clone();
                                match lanzone_platform::camera::start_capture(
                                    settings.camera_device.as_deref(),
                                    move |jpeg| {
                                        let _ = sink_tx.try_send(UiCommand::MeetingFrame {
                                            meeting_id: mid.clone(),
                                            kind: "camera".into(),
                                            jpeg_b64: lanzone_platform::screen::encode_frame_jpeg_b64(&jpeg),
                                        });
                                    },
                                ) {
                                    Ok(cap) => meeting_camera_capture = Some(cap),
                                    Err(e) => {
                                        let _ = evt_tx.send(UiEvent::Error(format!("会议摄像头开启失败: {e}"))).await;
                                    }
                                }
                            } else {
                                drop(meeting_camera_capture.take());
                            }
                        }
                        UiCommand::MeetingFrame { meeting_id, kind, jpeg_b64 } => {
                            if let Some(m) = meetings.get(&meeting_id) {
                                let sig = if kind == "screen" {
                                    let n = meeting_seq.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                                    lanzone_media::MediaSignal::MeetingScreenFrame {
                                        meeting_id: meeting_id.clone(),
                                        from: node_id.clone(),
                                        seq: n,
                                        jpeg_b64: jpeg_b64.clone(),
                                    }
                                } else {
                                    let n = meeting_seq.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                                    lanzone_media::MediaSignal::MeetingCameraFrame {
                                        meeting_id: meeting_id.clone(),
                                        from: node_id.clone(),
                                        seq: n,
                                        jpeg_b64: jpeg_b64.clone(),
                                    }
                                };
                                // 本地回灌：开启摄像头时自己的头像/网格也显示实时画面
                                if kind == "camera" {
                                    let _ = evt_tx.send(UiEvent::MeetingCameraFrame {
                                        meeting_id: meeting_id.clone(),
                                        from: node_id.clone(),
                                        jpeg_b64: jpeg_b64.clone(),
                                    }).await;
                                }
                                for p in &m.members {
                                    if p != &node_id {
                                        let _ = service.send_media_signal(p, sig.clone()).await;
                                    }
                                }
                            }
                        }
                        UiCommand::CancelTransfer { transfer_id } => {
                            if let Err(e) = service.cancel_transfer(&transfer_id).await {
                                let _ = evt_tx.send(UiEvent::Error(format!("取消传输失败: {e}"))).await;
                            }
                        }
                        UiCommand::PauseTransfer { transfer_id } => {
                            if let Err(e) = service.pause_transfer(&transfer_id).await {
                                let _ = evt_tx.send(UiEvent::Error(format!("暂停传输失败: {e}"))).await;
                            }
                        }
                        UiCommand::ResumeTransfer { transfer_id } => {
                            if let Err(e) = service.resume_transfer(&transfer_id).await {
                                let _ = evt_tx.send(UiEvent::Error(format!("恢复传输失败: {e}"))).await;
                            }
                        }
                        UiCommand::AddManualPeer { addr } => {
                            match service.add_manual_peer(&addr) {
                                Ok(msg) => {
                                    let _ = evt_tx.send(UiEvent::PeerManualAdded { addr, message: msg }).await;
                                }
                                Err(e) => {
                                    let _ = evt_tx.send(UiEvent::Error(format!("添加邻居失败: {e}"))).await;
                                }
                            }
                        }
                    }
                }
                else => break,
            }
        }
        service.shutdown();
        });
    });

    (cmd_tx, evt_rx)
}

fn image_mime(path: &std::path::Path) -> Option<String> {
    match path.extension().and_then(|s| s.to_str()).map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("png") => Some("image/png".into()),
        Some("jpg" | "jpeg") => Some("image/jpeg".into()),
        Some("gif") => Some("image/gif".into()),
        Some("webp") => Some("image/webp".into()),
        Some("bmp") => Some("image/bmp".into()),
        _ => None,
    }
}

/// 将本地图片（按魔数识别、超 3MB 自动压缩）转为聊天内联图片附件。
/// 非图片或读取失败返回 None，调用方回退到普通文件卡片 + 分片传输。
fn inline_image_attachment(path: &std::path::Path) -> Option<lanzone_core::protocol::ChatAttachment> {
    if !path.is_file() {
        return None;
    }
    let raw = std::fs::read(path).ok()?;
    let (bytes, mime) = lanzone_platform::prepare_chat_image(&raw, 3 * 1024 * 1024).ok()?;
    let stem = path.file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "image".into());
    let ext = match mime.as_str() {
        "image/png" => "png",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/bmp" => "bmp",
        _ => "jpg",
    };
    use base64::Engine as _;
    Some(lanzone_core::protocol::ChatAttachment {
        kind: "image".into(),
        name: format!("{stem}.{ext}"),
        size: bytes.len() as u64,
        mime: Some(mime),
        data_b64: Some(base64::engine::general_purpose::STANDARD.encode(&bytes)),
        remote_path: None,
    })
}

fn file_chat_attachment(path: &std::path::Path, data_b64: Option<String>) -> lanzone_core::protocol::ChatAttachment {
    let is_dir = path.is_dir();
    lanzone_core::protocol::ChatAttachment {
        kind: if is_dir { "folder".into() } else { "file".into() },
        name: path.file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| path.to_string_lossy().to_string()),
        size: if is_dir { 0 } else { std::fs::metadata(path).map(|m| m.len()).unwrap_or(0) },
        mime: image_mime(path),
        data_b64,
        remote_path: Some(path.to_string_lossy().to_string()),
    }
}

#[cfg(test)]
mod inline_image_tests {
    use super::*;

    #[test]
    fn image_file_becomes_inline_attachment() {
        let dir = std::env::temp_dir().join(format!("lanzone-inline-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("shot_no_ext");
        // 1x1 PNG
        let png: &[u8] = &[
            0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A,
            0, 0, 0, 13, b'I', b'H', b'D', b'R',
            0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0, 0, 0, 0x90, 0x77, 0x53, 0xDE,
            0, 0, 0, 12, b'I', b'D', b'A', b'T', 0x78, 0x9C, 0x63, 0xF8, 0xCF, 0xC0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00,
            0x18, 0xDD, 0x8D, 0xB0, 0, 0, 0, 0, b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82,
        ];
        std::fs::write(&p, png).unwrap();
        let att = inline_image_attachment(&p).expect("PNG 应识别为内联图片");
        assert_eq!(att.kind, "image");
        assert_eq!(att.name, "shot_no_ext.png");
        assert!(att.data_b64.unwrap().len() > 20);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
