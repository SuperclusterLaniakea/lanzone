//! LanZone 主界面：侧边导航 + 浮动邻居小球 + 列表视图 + 群聊 + 设备/头像设置 + 接收决策。

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui::{
    Animation, AnimationExt as _, App, AppContext, Bounds, Context, Div, DragMoveEvent, ElementId,
    Entity, ExternalPaths, FontWeight, InteractiveElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, SharedString, Stateful, StatefulInteractiveElement, Styled,
    TitlebarOptions, Window, WindowBounds, WindowControlArea, WindowHandle, WindowOptions, div,
    ease_in_out, point,
    prelude::*, px, rgb, size, svg,
};
use tokio::sync::mpsc;

use lanzone_core::ReceiveMode;
use lanzone_ui_api::{AppSettings, GroupChatConfig, MediaListItem, SharedItem, UiCommand, UiEvent};

use crate::{
    call::CallWindow,
    chat::{ChatMessage, ChatMessageKind},
    meeting::MeetingWindow,
    chat::ChatWindow,
    panel::ExtrasPanel,
    text_input::TextInput,
    theme,
    whiteboard::Stroke,
};

const ORB_SIZE: f32 = 86.0;
/// 画布相对于窗口左上角的偏移：左侧栏宽度 / 顶栏高度 / 底部状态栏高度。
const SIDEBAR_W: f32 = 300.0; // 68px 图标导航 + 232px 会话列表
const TOPBAR_H: f32 = 58.0;
const STATUSBAR_H: f32 = 32.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrbAlert {
    None,
    Message,
    Call,
}

#[derive(Debug, Clone)]
pub struct MeetingInviteState {
    pub meeting_id: String,
    pub host: String,
    pub title: String,
    pub members: Vec<String>,
    pub video: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewMode {
    Orbs,
    List,
}

/// 列表模式排序方式
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListSort {
    /// 在线优先 → 最后聊天时间倒序 → 名称
    Smart,
    /// 在线优先 → 名称
    Online,
    /// 最后聊天时间倒序 → 在线优先 → 名称
    Recent,
    /// 名称 → 在线优先
    Name,
}

impl ListSort {
    pub fn parse(s: &str) -> Self {
        match s {
            "online" => Self::Online,
            "recent" => Self::Recent,
            "name" => Self::Name,
            _ => Self::Smart,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Smart => "smart",
            Self::Online => "online",
            Self::Recent => "recent",
            Self::Name => "name",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Smart => "智能",
            Self::Online => "在线",
            Self::Recent => "最近",
            Self::Name => "名称",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Smart => Self::Online,
            Self::Online => Self::Recent,
            Self::Recent => Self::Name,
            Self::Name => Self::Smart,
        }
    }
}

fn status_rank(status: &str) -> u8 {
    match status {
        "online" => 0,
        "away" => 1,
        "busy" => 2,
        "dnd" => 3,
        _ => 4,
    }
}

/// 按在线状态、最后聊天时间与显示名对列表视图的邻居排序。
pub fn sort_peers(
    peers: &mut [PeerOrb],
    mode: ListSort,
    chats: &HashMap<String, i64>,
    notes: &HashMap<String, String>,
) {
    let display_name = |p: &PeerOrb| -> String {
        notes
            .get(&p.node_id)
            .filter(|s| !s.trim().is_empty())
            .cloned()
            .unwrap_or_else(|| p.nickname.clone())
    };
    let last_ts = |p: &PeerOrb| -> i64 {
        chats.get(&p.node_id).copied().unwrap_or(0).max(p.last_chat_ts)
    };
    match mode {
        ListSort::Smart => peers.sort_by(|a, b| {
            status_rank(&a.status)
                .cmp(&status_rank(&b.status))
                .then_with(|| last_ts(b).cmp(&last_ts(a)))
                .then_with(|| display_name(a).cmp(&display_name(b)))
        }),
        ListSort::Online => peers.sort_by(|a, b| {
            status_rank(&a.status)
                .cmp(&status_rank(&b.status))
                .then_with(|| display_name(a).cmp(&display_name(b)))
        }),
        ListSort::Recent => peers.sort_by(|a, b| {
            last_ts(b)
                .cmp(&last_ts(a))
                .then_with(|| status_rank(&a.status).cmp(&status_rank(&b.status)))
                .then_with(|| display_name(a).cmp(&display_name(b)))
        }),
        ListSort::Name => peers.sort_by(|a, b| {
            display_name(a)
                .cmp(&display_name(b))
                .then_with(|| status_rank(&a.status).cmp(&status_rank(&b.status)))
                .then_with(|| last_ts(b).cmp(&last_ts(a)))
        }),
    }
}

#[derive(Debug, Clone)]
pub struct PeerOrb {
    pub node_id: String,
    pub nickname: String,
    pub os: String,
    pub color: u32,
    pub progress: Option<(u64, u64)>,
    pub signature: String,
    pub status: String,
    pub avatar_path: Option<PathBuf>,
    pub unread: usize,
    pub alert: OrbAlert,
    pub last_chat_ts: i64,
}

#[derive(Debug, Clone)]
pub struct IncomingCard {
    pub transfer_id: String,
    pub nickname: String,
    pub first_name: String,
    pub file_count: usize,
    pub total_size: u64,
    pub status: String,
}

#[derive(Debug, Clone)]
pub struct ToastState {
    pub text: String,
    pub tone: ToastTone,
}

/// 邻居气泡右键菜单状态（坐标为相对中央画布的左上角位置）。
#[derive(Debug, Clone)]
pub struct ContextMenuState {
    pub peer_id: String,
    pub nickname: String,
    pub x: Pixels,
    pub y: Pixels,
}

/// 左上角「我的状态」弹出菜单
#[derive(Debug, Clone, Copy)]
pub struct ProfileMenuState {
    pub x: Pixels,
    pub y: Pixels,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastTone {
    Info,
    Success,
    Warn,
    Error,
}

#[derive(Clone)]
pub struct SettingsInputs {
    pub zone_name: Entity<TextInput>,
    pub zone_token: Entity<TextInput>,
    pub nickname: Entity<TextInput>,
    pub save_root: Entity<TextInput>,
    pub transport_mode: Entity<TextInput>,
    pub signature: Entity<TextInput>,
    pub audio_input: Entity<TextInput>,
    pub audio_output: Entity<TextInput>,
    pub camera_device: Entity<TextInput>,
    pub db_password: Entity<TextInput>,
    pub manual_peer: Entity<TextInput>,
    pub audio_inputs: Vec<String>,
    pub audio_outputs: Vec<String>,
    pub cameras: Vec<String>,
    pub interfaces: Vec<lanzone_discovery::InterfaceInfo>,
}

/// 拖动邻居建立的指定成员群聊会话
#[derive(Debug, Clone)]
pub struct GroupChatState {
    pub id: String,
    pub name: String,
    pub members: Vec<String>,
    pub messages: Vec<ChatMessage>,
    pub unread: usize,
}

pub struct OrbBoard {
    pub settings: AppSettings,
    pub cmd_tx: mpsc::Sender<UiCommand>,
    pub my_id: String,
    pub zone_id: String,
    pub peers: Vec<PeerOrb>,
    pub chats: HashMap<String, Vec<ChatMessage>>,
    /// node_id -> 最后聊天时间（毫秒时间戳），驱动列表排序
    pub last_chat: HashMap<String, i64>,
    pub chat_windows: HashMap<String, WindowHandle<ChatWindow>>,
    /// 内嵌在各邻居聊天窗口中的通话面板句柄（与 ChatWindow::call 指向同一 Entity）
    pub call_windows: HashMap<String, Entity<CallWindow>>,
    /// 聊天窗口尚未创建完成时暂存的通话附着参数：(session_id, video, screen_share, incoming)
    pub pending_calls: HashMap<String, (String, bool, bool, bool)>,
    /// 已结束/拒接的会话，防止异步开窗回调把已销毁的通话窗重新插回界面。
    pub call_declined: HashSet<String>,
    pub meeting_windows: HashMap<String, WindowHandle<MeetingWindow>>,
    /// 待用户确认的会议邀请（同意/拒绝）
    pub meeting_invites: HashMap<String, MeetingInviteState>,
    /// 已同意加入的会议，未同意的会议状态广播不会自动开窗
    pub joined_meetings: HashSet<String>,
    /// 已请求打开但窗口句柄尚未返回的会议，避免邀请与状态事件重复开窗。
    pub meeting_opening: HashSet<String>,
    /// 用户已主动关闭的会议：忽略后续状态广播，防止关窗后会议窗口被重新打开。
    pub meeting_closed: HashSet<String>,
    pub incoming: Vec<IncomingCard>,
    pub toast: Option<ToastState>,
    pub dragging: Option<(String, Point<Pixels>)>,
    /// 开始拖动时小球的原始归一化坐标，拖入群聊投放区时用于还原。
    pub drag_origin: Option<(f32, f32)>,
    /// 按下但未达到拖动阈值：此时不渲染全屏遮罩，避免吞掉双击的第二次点击。
    pub pending_drag: Option<(String, Point<Pixels>, Point<Pixels>)>,
    /// 自维护的双击检测（窗口坐标），不依赖系统的小容差双击判定。
    pub last_orb_click: Option<(String, Instant, Point<Pixels>)>,
    pub drop_target: Option<String>,
    pub show_settings: bool,
    pub show_version: bool,
    pub show_meetings: bool,
    pub meeting_members: Vec<String>,
    pub meeting_title: Entity<TextInput>,
    pub settings_inputs: Option<SettingsInputs>,
    pub settings_path: PathBuf,
    pub show_panel: Option<ExtrasPanel>,
    pub guest: Option<(String, String)>,
    pub media_items: Vec<MediaListItem>,
    pub diagnostics: Option<String>,
    pub upgrade_notices: Vec<(String, lanzone_core::upgrade::UpgradeManifest)>,
    pub recording_path: Option<String>,
    pub group_messages: Vec<ChatMessage>,
    pub group_input: Entity<TextInput>,
    pub group_chats: Vec<GroupChatState>,
    /// None = 全员广播；Some("__new__") = 尚未建群，拖入第一个邻居时自动创建
    pub active_group: Option<String>,
    pub group_name_input: Entity<TextInput>,
    pub group_drop_hover: bool,
    pub search_input: Entity<TextInput>,
    pub view_mode: ViewMode,
    pub audio_notice: Option<String>,
    pub attention: bool,
    pub context_menu: Option<ContextMenuState>,
    pub profile_menu: Option<ProfileMenuState>,
    pub shared_items: Vec<SharedItem>,
    pub neighbor_shares: HashMap<String, (String, Vec<SharedItem>)>,
    /// 正在浏览的邻居共享目录：(peer, 当前路径, 直接子项)
    pub neighbor_browse: Option<(String, String, Vec<SharedItem>)>,
    pub browse_history: Vec<(String, String)>,
    pub show_share_editor: bool,
    pub group_unread: usize,
    pub show_peer_editor: Option<String>,
    pub active_transfer: Option<(String, u64, u64)>,
    /// 发送端已暂停的传输（本机视角）；再次点击恢复
    pub paused_transfers: HashSet<String>,
    pub peer_note_input: Entity<TextInput>,
    pub peer_group_input: Entity<TextInput>,
}

impl OrbBoard {
    pub fn new(
        settings: AppSettings,
        settings_path: PathBuf,
        cmd_tx: mpsc::Sender<UiCommand>,
        cx: &mut Context<Self>,
    ) -> Self {
        theme::set_accent(&settings.accent_color);
        let group_input = cx.new(|cx| TextInput::new("输入全员广播消息，回车发送...", cx));
        let group_name_input = cx.new(|cx| TextInput::new("群聊名称", cx));
        let meeting_title = cx.new(|cx| TextInput::new("会议主题（如：项目周会）", cx));
        let search_input = cx.new(|cx| TextInput::new("搜索邻居...", cx));
        let peer_note_input = cx.new(|cx| TextInput::new("备注名（留空恢复昵称）", cx));
        let peer_group_input = cx.new(|cx| TextInput::new("分组名（如：研发部）", cx));
        let this = cx.entity();
        group_input.update(cx, |input, _cx| {
            let board = this.clone();
            input.set_on_enter(move |text, window: &mut Window, cx: &mut App| {
                let _ = board.update(cx, |b, cx| {
                    if b.active_group.is_none() {
                        b.send_group_text(window, text, cx);
                    } else {
                        b.send_group_chat(window, text, cx);
                    }
                });
            });
        });
        let group_chats: Vec<GroupChatState> = settings.group_chats.iter().map(|g| GroupChatState {
            id: g.id.clone(),
            name: g.name.clone(),
            members: g.members.clone(),
            messages: Vec::new(),
            unread: 0,
        }).collect();
        Self {
            settings,
            cmd_tx,
            my_id: "…".into(),
            zone_id: "…".into(),
            peers: Vec::new(),
            chats: HashMap::new(),
            last_chat: HashMap::new(),
            chat_windows: HashMap::new(),
            call_windows: HashMap::new(),
            pending_calls: HashMap::new(),
            call_declined: HashSet::new(),
            meeting_windows: HashMap::new(),
            meeting_invites: HashMap::new(),
            joined_meetings: HashSet::new(),
            meeting_opening: HashSet::new(),
            meeting_closed: HashSet::new(),
            incoming: Vec::new(),
            toast: None,
            dragging: None,
            drag_origin: None,
            pending_drag: None,
            last_orb_click: None,
            drop_target: None,
            show_settings: false,
            show_version: false,
            show_meetings: false,
            meeting_members: Vec::new(),
            meeting_title,
            settings_inputs: None,
            settings_path,
            show_panel: None,
            guest: None,
            media_items: Vec::new(),
            diagnostics: None,
            upgrade_notices: Vec::new(),
            recording_path: None,
            group_messages: Vec::new(),
            group_input,
            group_chats,
            active_group: Some("__new__".into()),
            group_name_input,
            group_drop_hover: false,
            search_input,
            view_mode: ViewMode::Orbs,
            audio_notice: None,
            attention: false,
            context_menu: None,
            profile_menu: None,
            shared_items: Vec::new(),
            neighbor_shares: HashMap::new(),
            neighbor_browse: None,
            browse_history: Vec::new(),
            show_share_editor: false,
            group_unread: 0,
            show_peer_editor: None,
            active_transfer: None,
            paused_transfers: HashSet::new(),
            peer_note_input,
            peer_group_input,
        }
    }

    pub fn notify(&mut self, text: impl Into<String>, tone: ToastTone) {
        self.toast = Some(ToastState { text: text.into(), tone });
    }

    fn ensure_settings_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let s = self.settings.clone();
        let make = |placeholder: &'static str, value: String, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| {
                let mut input = crate::text_input::TextInput::new(placeholder, cx);
                input.set_text(value, window, cx);
                input
            })
        };
        self.settings_inputs = Some(SettingsInputs {
            zone_name: make("Zone 名称", s.zone_name, window, cx),
            zone_token: make("Zone Token", s.zone_token, window, cx),
            nickname: make("昵称", s.nickname, window, cx),
            save_root: make("接收目录", s.save_root.to_string_lossy().into_owned(), window, cx),
            transport_mode: make("quic / tcp", s.mode, window, cx),
            signature: make("个性签名", s.signature, window, cx),
            audio_input: make("自动选择麦克风", s.audio_input.clone().unwrap_or_default(), window, cx),
            audio_output: make("自动选择扬声器", s.audio_output.clone().unwrap_or_default(), window, cx),
            camera_device: make("自动选择摄像头", s.camera_device.clone().unwrap_or_default(), window, cx),
            db_password: make("SQLite 加密口令（默认 LanZone）", s.db_password.clone(), window, cx),
            manual_peer: make("IP 或 IP:端口", String::new(), window, cx),
            audio_inputs: lanzone_media::audio::input_devices(),
            audio_outputs: lanzone_media::audio::output_devices(),
            cameras: lanzone_platform::camera::list_cameras(),
            interfaces: lanzone_discovery::network_interfaces(),
        });
    }

    /// 在接收目录两级深度内查找升级包（发送方按昵称建子目录存放）
    fn locate_upgrade_package(&self, filename: &str) -> Option<std::path::PathBuf> {
        fn walk(dir: &std::path::Path, filename: &str, depth: u8) -> Option<std::path::PathBuf> {
            if depth > 2 {
                return None;
            }
            for entry in std::fs::read_dir(dir).ok()?.flatten() {
                let path = entry.path();
                if path.is_file() && path.file_name().is_some_and(|n| n == filename) {
                    return Some(path);
                } else if path.is_dir() {
                    if let Some(found) = walk(&path, filename, depth + 1) {
                        return Some(found);
                    }
                }
            }
            None
        }
        walk(&self.settings.save_root, filename, 0)
    }

    fn save_settings_and_restart(&mut self, cx: &mut Context<Self>) {
        if let Some(inputs) = self.settings_inputs.as_ref() {
            let zone_name = inputs.zone_name.read(cx).text().trim().to_string();
            let zone_token = inputs.zone_token.read(cx).text().trim().to_string();
            let nickname = inputs.nickname.read(cx).text().trim().to_string();
            let save_root = PathBuf::from(inputs.save_root.read(cx).text().trim());
            let mode = inputs.transport_mode.read(cx).text().trim().to_lowercase();
            let signature = inputs.signature.read(cx).text().trim().to_string();
            let audio_input = inputs.audio_input.read(cx).text().trim().to_string();
            let audio_output = inputs.audio_output.read(cx).text().trim().to_string();
            let camera_device = inputs.camera_device.read(cx).text().trim().to_string();
            let db_password = inputs.db_password.read(cx).text().trim().to_string();
            if !zone_name.is_empty() && !zone_token.is_empty() {
                self.settings.zone_name = zone_name;
                self.settings.zone_token = zone_token;
            }
            if !nickname.is_empty() {
                self.settings.nickname = nickname;
            }
            if !signature.is_empty() {
                self.settings.signature = signature;
            }
            self.settings.save_root = if save_root.as_os_str().is_empty() {
                AppSettings::default().save_root
            } else {
                save_root
            };
            self.settings.mode = if mode == "tcp" { "tcp" } else { "quic" }.into();
            self.settings.audio_input = if audio_input.is_empty() { None } else { Some(audio_input.to_string()) };
            self.settings.audio_output = if audio_output.is_empty() { None } else { Some(audio_output.to_string()) };
            self.settings.camera_device = if camera_device.is_empty() { None } else { Some(camera_device.to_string()) };
            self.settings.db_password = if db_password.is_empty() {
                lanzone_core::secret::DEFAULT_DB_PASSWORD.into()
            } else {
                db_password
            };
        }
        self.settings.save(&self.settings_path);
        cx.restart();
    }

    /// 立即同步个人资料（头像/签名/状态），无需重启。
    fn publish_profile(&mut self) {
        let avatar_b64 = self.settings.avatar_path.as_ref().and_then(|p| std::fs::read(p).ok())
            .map(|bytes| {
                use base64::Engine as _;
                base64::engine::general_purpose::STANDARD.encode(bytes)
            });
        let _ = self.cmd_tx.try_send(UiCommand::UpdateProfile {
            signature: self.settings.signature.clone(),
            status: self.settings.online_status.clone(),
            avatar_b64,
        });
    }

    /// 托盘切换状态时同步主界面状态，不重复广播资料（由核心控制器统一处理）。
    pub fn apply_status(&mut self, status: &str, cx: &mut Context<Self>) {
        self.settings.online_status = status.to_string();
        cx.notify();
    }

    pub fn publish_shares(&mut self) {
        let _ = self.cmd_tx.try_send(UiCommand::UpdateShareList {
            items: self.shared_items.clone(),
        });
    }

    fn choose_avatar(&mut self, cx: &mut Context<Self>) {
        // 原生文件对话框与图片解码都放到独立线程，避免阻塞 GPUI 主线程或
        // 解码异常（超大图/损坏文件）导致整个程序崩溃。
        let settings_path = self.settings_path.clone();
        cx.spawn(async move |this, cx| {
            let (tx, rx) = tokio::sync::oneshot::channel::<Result<Vec<u8>, String>>();
            std::thread::spawn(move || {
                let Some(src) = lanzone_platform::pick_avatar_image() else {
                    return;
                };
                let result = std::panic::catch_unwind(|| -> Result<Vec<u8>, String> {
                    let meta = std::fs::metadata(&src)
                        .map_err(|e| format!("读取图片失败: {e}"))?;
                    if meta.len() > 20 * 1024 * 1024 {
                        return Err("图片超过 20 MB，请压缩后重试".into());
                    }
                    lanzone_platform::normalize_avatar_png(&src, 128)
                })
                .unwrap_or_else(|_| Err("图片解码失败，请更换 PNG/JPG/WebP 图片".into()));
                let _ = tx.send(result);
            });
            if let Ok(result) = rx.await {
                let _ = this.update(cx, |b, cx| {
                    match result {
                        Ok(png) => {
                            let path = b.settings.avatar_file();
                            if let Some(parent) = path.parent() {
                                let _ = std::fs::create_dir_all(parent);
                            }
                            if std::fs::write(&path, png).is_ok() {
                                b.settings.avatar_path = Some(path);
                                b.settings.save(&settings_path);
                                b.publish_profile();
                                b.notify("头像已更新并同步给邻居", ToastTone::Success);
                            } else {
                                b.notify("保存头像失败", ToastTone::Error);
                            }
                        }
                        Err(e) => b.notify(format!("头像处理失败: {e}"), ToastTone::Error),
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub fn send_group_text(&mut self, window: &mut Window, text: String, cx: &mut Context<Self>) {
        let text = text.trim().to_string();
        if text.is_empty() {
            return;
        }
        self.group_input.update(cx, |input, cx| input.reset(window, cx));
        let _ = self.cmd_tx.try_send(UiCommand::SendGroupText { text });
        cx.notify();
    }

    pub fn send_group(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.group_input.read(cx).text().trim().to_string();
        if text.is_empty() {
            return;
        }
        if self.active_group.is_none() {
            self.send_group_text(window, text, cx);
        } else {
            self.send_group_chat(window, text, cx);
        }
    }

    /// 画布左下角的「拖入邻居建群」投放区（画布坐标）。
    pub fn group_drop_bounds(&self, canvas: (Pixels, Pixels)) -> Option<Bounds<Pixels>> {
        if self.show_panel != Some(ExtrasPanel::GroupChat) {
            return None;
        }
        let w = px(320.);
        let h = px(118.);
        let top = (canvas.1 - h - px(18.)).max(px(0.));
        Some(Bounds {
            origin: point(px(18.), top),
            size: size(w, h),
        })
    }

    /// 取得或创建当前目标群（__new__ 时生成新群）。
    pub fn ensure_active_group(&mut self, cx: &mut Context<Self>) -> Option<String> {
        let name = self.group_name_input.read(cx).text().trim().to_string();
        let existing = self.active_group.as_deref().filter(|id| *id != "__new__")
            .and_then(|id| self.group_chats.iter().position(|g| g.id == id));
        if let Some(idx) = existing {
            if !name.is_empty() && self.group_chats[idx].name != name {
                self.group_chats[idx].name = name.clone();
                self.persist_groups();
            }
            return Some(self.group_chats[idx].id.clone());
        }
        let id = format!("g{:x}", chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0) & 0xffff_ffff_ffff);
        let group = GroupChatState {
            id: id.clone(),
            name: if name.is_empty() { "新群聊".into() } else { name },
            members: vec![self.my_id.clone()],
            messages: Vec::new(),
            unread: 0,
        };
        self.group_chats.push(group);
        self.active_group = Some(id.clone());
        self.persist_groups();
        Some(id)
    }

    fn persist_groups(&mut self) {
        self.settings.group_chats = self.group_chats.iter().map(|g| GroupChatConfig {
            id: g.id.clone(),
            name: g.name.clone(),
            members: g.members.clone(),
        }).collect();
        self.settings.save(&self.settings_path);
    }

    /// 把邻居加入当前群聊（拖小球到投放区时调用）。
    pub fn add_peer_to_group(&mut self, peer_id: &str, cx: &mut Context<Self>) {
        let Some(nick) = self.peers.iter().find(|p| p.node_id == peer_id).map(|p| p.nickname.clone()) else {
            return;
        };
        let Some(id) = self.ensure_active_group(cx) else { return };
        let already = self.group_chats.iter().find(|g| g.id == id)
            .is_some_and(|g| g.members.iter().any(|m| m == peer_id));
        if already {
            self.notify(format!("{nick} 已在群聊中"), ToastTone::Info);
        } else {
            if let Some(group) = self.group_chats.iter_mut().find(|g| g.id == id) {
                group.members.push(peer_id.to_string());
            }
            let name = self.group_chats.iter().find(|g| g.id == id)
                .map(|g| g.name.clone())
                .unwrap_or_default();
            self.persist_groups();
            self.notify(format!("已将 {nick} 加入「{name}」"), ToastTone::Success);
        }
        cx.notify();
    }

    pub fn remove_peer_from_group(&mut self, peer_id: &str) {
        let Some(id) = self.active_group.clone() else { return };
        if let Some(group) = self.group_chats.iter_mut().find(|g| g.id == id) {
            group.members.retain(|m| m != peer_id || m == &self.my_id);
            self.persist_groups();
        }
    }

    pub fn delete_active_group(&mut self) {
        let Some(id) = self.active_group.clone() else { return };
        self.group_chats.retain(|g| g.id != id);
        self.active_group = Some("__new__".into());
        self.persist_groups();
    }

    pub fn send_group_chat(&mut self, window: &mut Window, text: String, cx: &mut Context<Self>) {
        let text = text.trim().to_string();
        if text.is_empty() {
            return;
        }
        let Some(id) = self.ensure_active_group(cx) else { return };
        let Some(group) = self.group_chats.iter().find(|g| g.id == id).cloned() else { return };
        let ts = chrono::Utc::now().timestamp_millis();
        self.group_input.update(cx, |input, cx| input.reset(window, cx));
        if let Some(g) = self.group_chats.iter_mut().find(|g| g.id == id) {
            g.messages.push(ChatMessage {
                from: self.my_id.clone(),
                nickname: "我".into(),
                text: text.clone(),
                ts,
                outgoing: true,
                kind: ChatMessageKind::Text,
            });
        }
        let _ = self.cmd_tx.try_send(UiCommand::SendGroupChatTo {
            group_id: id,
            group_name: group.name.clone(),
            members: group.members.clone(),
            text,
        });
        cx.notify();
    }

    pub fn on_ui_event(&mut self, ev: UiEvent, cx: &mut Context<Self>) {
        match lanzone_ui_api::sound::sound_cue_for_event(&ev) {
            Some(lanzone_ui_api::sound::SoundCue::Play(kind)) if self.settings.sound_enabled =>
                lanzone_platform::sound::play(kind, self.settings.sound_volume),
            Some(lanzone_ui_api::sound::SoundCue::StopRingtone) =>
                lanzone_platform::sound::stop_ringtone(),
            _ => {}
        }
        match ev {
            UiEvent::Ready { node_id, zone_id, shared_items } => {
                self.my_id = node_id;
                self.zone_id = zone_id;
                self.shared_items = shared_items;
                self.notify("已加入 Zone，等待邻居上线…", ToastTone::Info);
                self.publish_profile();
            }
            UiEvent::PeerJoined { node_id, nickname, os } => {
                if self.settings.blacklist.contains(&node_id) {
                    return;
                }
                let display = self.display_nick(&node_id, &nickname);
                if !self.peers.iter().any(|p| p.node_id == node_id) {
                    let color = theme::orb_color(self.peers.len());
                    if !self.settings.orb_positions.contains_key(&node_id) {
                        let n = self.peers.len();
                        let angle = (n as f32) * 2.39996;
                        let r = 0.22 + 0.04 * (n as f32).sqrt();
                        let x = (0.5 + r * angle.cos()).clamp(0.05, 0.9);
                        let y = (0.5 + r * angle.sin()).clamp(0.05, 0.85);
                        self.settings.orb_positions.insert(node_id.clone(), (x, y));
                    }
                    self.peers.push(PeerOrb {
                        node_id: node_id.clone(),
                        nickname: display.clone(),
                        os,
                        color,
                        progress: None,
                        signature: String::new(),
                        status: "online".into(),
                        avatar_path: None,
                        unread: 0,
                        alert: OrbAlert::None,
                        last_chat_ts: self.last_chat.get(&node_id).copied().unwrap_or(0),
                    });
                    self.notify(format!("{display} 已加入 Zone"), ToastTone::Success);
                }
            }
            UiEvent::PeerLeft { node_id } => {
                self.peers.retain(|p| p.node_id != node_id);
                self.chat_windows.remove(&node_id);
                self.call_windows.remove(&node_id);
                self.neighbor_shares.remove(&node_id);
                if self.neighbor_browse.as_ref().is_some_and(|(p, _, _)| p == &node_id) {
                    self.neighbor_browse = None;
                    self.browse_history.clear();
                }
                self.notify("有邻居离线", ToastTone::Info);
            }
            UiEvent::PeerProfileUpdated { node_id, signature, status, avatar_path } => {
                if let Some(peer) = self.peers.iter_mut().find(|p| p.node_id == node_id) {
                    peer.signature = signature.clone();
                    peer.status = status.clone();
                    peer.avatar_path = avatar_path.clone();
                }
                if let Some(handle) = self.chat_windows.get(&node_id) {
                    let _ = handle.update(cx, |chat, _, cx| {
                        chat.signature = signature;
                        chat.status = status;
                        chat.avatar_path = avatar_path;
                        cx.notify();
                    });
                }
            }
            UiEvent::TextReceived { from, nickname, text, ts } => {
                self.last_chat.insert(from.clone(), ts);
                if let Some(peer) = self.peers.iter_mut().find(|p| p.node_id == from) {
                    peer.last_chat_ts = ts;
                }
                let msg = ChatMessage {
                    from: from.clone(),
                    nickname: nickname.clone(),
                    text,
                    ts,
                    outgoing: false,
                    kind: ChatMessageKind::Text,
                };
                if let Some(handle) = self.chat_windows.get(&from) {
                    let _ = handle.update(cx, |chat, _, cx| chat.push_message(msg, cx));
                } else {
                    self.chats.entry(from.clone()).or_default().push(msg);
                    if let Some(peer) = self.peers.iter_mut().find(|p| p.node_id == from) {
                        peer.unread += 1;
                        if peer.alert == OrbAlert::None {
                            peer.alert = OrbAlert::Message;
                        }
                    }
                }
                self.attention = true;
                self.notify(format!("收到 {nickname} 的消息"), ToastTone::Info);
            }
            UiEvent::ChatAttachmentReceived { from, nickname, attachment, ts } => {
                self.last_chat.insert(from.clone(), ts);
                if let Some(peer) = self.peers.iter_mut().find(|p| p.node_id == from) {
                    peer.last_chat_ts = ts;
                }
                let msg = ChatMessage {
                    from: from.clone(),
                    nickname: nickname.clone(),
                    text: attachment.display_text(),
                    ts,
                    outgoing: false,
                    kind: ChatMessageKind::text_from_attachment(&attachment),
                };
                if let Some(handle) = self.chat_windows.get(&from) {
                    let _ = handle.update(cx, |chat, _, cx| chat.push_message(msg, cx));
                } else {
                    self.chats.entry(from.clone()).or_default().push(msg);
                    if let Some(peer) = self.peers.iter_mut().find(|p| p.node_id == from) {
                        peer.unread += 1;
                        if peer.alert == OrbAlert::None {
                            peer.alert = OrbAlert::Message;
                        }
                    }
                }
                self.attention = true;
                self.notify(format!("收到 {nickname} 的{}", attachment.display_text()), ToastTone::Info);
            }
            UiEvent::ChatAttachmentSent { peer, attachment, ts } => {
                self.last_chat.insert(peer.clone(), ts);
                if let Some(p) = self.peers.iter_mut().find(|p| p.node_id == peer) {
                    p.last_chat_ts = p.last_chat_ts.max(ts);
                }
                let msg = ChatMessage {
                    from: self.my_id.clone(),
                    nickname: "我".into(),
                    text: attachment.display_text(),
                    ts,
                    outgoing: true,
                    kind: ChatMessageKind::text_from_attachment(&attachment),
                };
                if let Some(handle) = self.chat_windows.get(&peer) {
                    let _ = handle.update(cx, |chat, _, cx| chat.push_message(msg, cx));
                } else {
                    self.chats.entry(peer.clone()).or_default().push(msg);
                }
            }
            UiEvent::ChatActivity { peer, ts } => {
                let entry = self.last_chat.entry(peer.clone()).or_default();
                *entry = (*entry).max(ts);
                if let Some(p) = self.peers.iter_mut().find(|p| p.node_id == peer) {
                    p.last_chat_ts = p.last_chat_ts.max(ts);
                }
                cx.notify();
            }
            UiEvent::GroupTextReceived { from, nickname, text, ts } => {
                self.group_messages.push(ChatMessage {
                    from: from.clone(),
                    nickname: nickname.clone(),
                    text: text.clone(),
                    ts,
                    outgoing: from == self.my_id,
                    kind: ChatMessageKind::Text,
                });
                if from != self.my_id {
                    if self.show_panel != Some(ExtrasPanel::GroupChat) {
                        self.group_unread += 1;
                    }
                    self.attention = true;
                    self.notify(format!("群聊 · {nickname}: {}", text.chars().take(30).collect::<String>()), ToastTone::Info);
                }
            }
            UiEvent::GroupChatTextReceived { group_id, group_name, members, from, nickname, text, ts } => {
                let is_self = from == self.my_id;
                let idx = if let Some(i) = self.group_chats.iter().position(|g| g.id == group_id) {
                    i
                } else {
                    let mut all = members.clone();
                    if !all.contains(&self.my_id) {
                        all.push(self.my_id.clone());
                    }
                    self.group_chats.push(GroupChatState {
                        id: group_id.clone(),
                        name: group_name.clone(),
                        members: all,
                        messages: Vec::new(),
                        unread: 0,
                    });
                    self.group_chats.len() - 1
                };
                {
                    let g = &mut self.group_chats[idx];
                    if !group_name.is_empty() {
                        g.name = group_name.clone();
                    }
                    for m in &members {
                        if !g.members.contains(m) {
                            g.members.push(m.clone());
                        }
                    }
                    g.messages.push(ChatMessage {
                        from: from.clone(),
                        nickname: nickname.clone(),
                        text: text.clone(),
                        ts,
                        outgoing: is_self,
                        kind: ChatMessageKind::Text,
                    });
                }
                self.persist_groups();
                let viewing = self.show_panel == Some(ExtrasPanel::GroupChat)
                    && self.active_group.as_deref() == Some(group_id.as_str());
                if !is_self {
                    if !viewing {
                        self.group_chats[idx].unread += 1;
                    }
                    self.attention = true;
                    self.notify(
                        format!("群聊「{}」· {nickname}: {}", group_name, text.chars().take(26).collect::<String>()),
                        ToastTone::Info,
                    );
                }
                cx.notify();
            }
            UiEvent::ShareListReceived { from, nickname, items } => {
                self.neighbor_shares.insert(from, (nickname.clone(), items.clone()));
                self.notify(format!("{nickname} 共享了 {} 项内容", items.len()), ToastTone::Info);
            }
            UiEvent::DirListingReceived { from, path, entries, error, .. } => {
                if let Some(err) = error {
                    self.notify(format!("浏览共享目录失败: {err}"), ToastTone::Error);
                } else {
                    self.neighbor_browse = Some((from, path, entries));
                    self.notify("已载入共享目录", ToastTone::Info);
                }
                cx.notify();
            }
            UiEvent::FileRequestResultReceived { nickname, ok, message, .. } => {
                if !ok {
                    self.notify(format!("{nickname} 下载请求失败: {message}"), ToastTone::Error);
                }
            }
            UiEvent::HistoryLoaded { peer, messages } => {
                if let Some(ts) = messages.iter().map(|m| m.ts).max() {
                    let entry = self.last_chat.entry(peer.clone()).or_default();
                    *entry = (*entry).max(ts);
                    if let Some(p) = self.peers.iter_mut().find(|p| p.node_id == peer) {
                        p.last_chat_ts = p.last_chat_ts.max(ts);
                    }
                }
                if let Some(handle) = self.chat_windows.get(&peer) {
                    let _ = handle.update(cx, |chat, _, cx| {
                        for item in messages {
                            chat.push_message(ChatMessage {
                                from: peer.clone(),
                                nickname: if item.direction == "out" { "我".into() } else { chat.nickname.clone() },
                                text: item.text,
                                ts: item.ts,
                                outgoing: item.direction == "out",
                                kind: item.attachment.as_ref()
                                    .map(ChatMessageKind::text_from_attachment)
                                    .unwrap_or(ChatMessageKind::Text),
                            }, cx);
                        }
                        if chat.messages.is_empty() {
                            chat.set_notice("暂无聊天记录，可直接输入文字或拖入文件", cx);
                        }
                    });
                }
            }
            UiEvent::IncomingOffer {
                transfer_id,
                from: _,
                nickname,
                file_count,
                total_size,
                first_name,
            } => {
                self.incoming.push(IncomingCard {
                    transfer_id,
                    nickname: nickname.clone(),
                    first_name,
                    file_count,
                    total_size,
                    status: "等待确认".into(),
                });
                self.attention = true;
                self.notify(format!("{nickname} 发来 {file_count} 个文件"), ToastTone::Warn);
            }
            UiEvent::TransferProgress { transfer_id, received, total } => {
                self.active_transfer = Some((transfer_id.clone(), received, total));
                if let Some(card) = self.incoming.iter_mut().find(|c| c.transfer_id == transfer_id) {
                    let pct = if total > 0 { received * 100 / total } else { 0 };
                    card.status = format!("接收中 {pct}%");
                }
                for peer in &mut self.peers {
                    if let Some((_, t)) = peer.progress {
                        if t == total {
                            peer.progress = Some((received, total));
                        }
                    }
                }
            }
            UiEvent::TransferCompleted { transfer_id, saved_paths } => {
                self.active_transfer = None;
                self.paused_transfers.remove(&transfer_id);
                if let Some(card) = self.incoming.iter().find(|c| c.transfer_id == transfer_id) {
                    self.notify(format!("已接收 {}", card.first_name), ToastTone::Success);
                }
                self.incoming.retain(|c| c.transfer_id != transfer_id);
                self.notify(format!("接收完成：{} 个文件", saved_paths.len()), ToastTone::Success);
                for peer in &mut self.peers {
                    peer.progress = None;
                }
            }
            UiEvent::TransferFailed { transfer_id, reason } => {
                self.active_transfer = None;
                self.paused_transfers.remove(&transfer_id);
                if let Some(card) = self.incoming.iter_mut().find(|c| c.transfer_id == transfer_id) {
                    card.status = format!("失败: {reason}");
                }
                self.notify(format!("传输失败: {reason}"), ToastTone::Error);
            }
            UiEvent::PeerManualAdded { addr, message } => {
                self.notify(format!("手动邻居 {addr}：{message}"), ToastTone::Info);
            }
            UiEvent::MediaSignalReceived { from, nickname, signal } => {
                match signal {
                    lanzone_media::MediaSignal::WhiteboardStroke {
                        session_id, from_x, from_y, to_x, to_y, color, width, ..
                    } => {
                        let stroke = Stroke { from_x, from_y, to_x, to_y, color, width };
                        if let Some(handle) = self.meeting_windows.get(&session_id) {
                            let _ = handle.update(cx, |m, _, cx| m.push_stroke(stroke, cx));
                        } else if let Some(handle) = self.call_windows.get(&from) {
                            let _ = handle.update(cx, |call, cx| call.push_stroke(stroke, cx));
                        }
                        return;
                    }
                    lanzone_media::MediaSignal::WhiteboardClear { session_id } => {
                        if let Some(handle) = self.meeting_windows.get(&session_id) {
                            let _ = handle.update(cx, |m, _, cx| m.clear_whiteboard(cx));
                        } else if let Some(handle) = self.call_windows.get(&from) {
                            let _ = handle.update(cx, |call, cx| call.clear_whiteboard(cx));
                        }
                        self.notify(format!("{nickname} 清空了白板"), ToastTone::Info);
                    }
                    lanzone_media::MediaSignal::MuteState { audio_muted, .. } => {
                        if let Some(handle) = self.call_windows.get(&from) {
                            let _ = handle.update(cx, |call, cx| call.set_remote_mute(audio_muted, cx));
                        }
                        self.notify(format!("{nickname} {}", if audio_muted { "已静音" } else { "取消静音" }), ToastTone::Info);
                    }
                    lanzone_media::MediaSignal::HandRaise { raised, .. } => {
                        if let Some(handle) = self.call_windows.get(&from) {
                            let _ = handle.update(cx, |call, cx| call.set_remote_hand_raised(raised, cx));
                        }
                        self.notify(format!("✋ {nickname} {}", if raised { "举手了" } else { "放下手" }), ToastTone::Warn);
                    }
                    lanzone_media::MediaSignal::RemoteControlRequest { .. } => {
                        if let Some(handle) = self.call_windows.get(&from) {
                            let _ = handle.update(cx, |call, cx| call.set_remote_request(cx));
                        }
                        self.attention = true;
                        self.notify(format!("⚠️ {nickname} 请求远程协助，请在通话窗口授权"), ToastTone::Warn);
                    }
                    lanzone_media::MediaSignal::RemoteControlAuthorize { allowed, .. } => {
                        if let Some(handle) = self.call_windows.get(&from) {
                            let _ = handle.update(cx, |call, cx| {
                                if allowed {
                                    call.set_remote_authorized(true, cx);
                                } else {
                                    call.set_banner("对方拒绝了远程协助请求", cx);
                                }
                            });
                        }
                        self.notify(
                            if allowed { format!("{nickname} 已授权远程协助") } else { format!("{nickname} 拒绝了远程协助") },
                            if allowed { ToastTone::Success } else { ToastTone::Info },
                        );
                    }
                    lanzone_media::MediaSignal::RemoteControlInput { payload, .. } => {
                        if let Some(handle) = self.call_windows.get(&from) {
                            let _ = handle.update(cx, |call, cx| call.apply_remote_input(&payload, cx));
                        }
                        return;
                    }
                    lanzone_media::MediaSignal::RemoteControlStop { .. } => {
                        if let Some(handle) = self.call_windows.get(&from) {
                            let _ = handle.update(cx, |call, cx| call.set_remote_stopped(cx));
                        }
                        self.notify("远程协助已结束", ToastTone::Info);
                    }
                    _ => return,
                }
            }
            UiEvent::CallStarted { peer, session_id, video, screen_share } => {
                self.clear_call_alert(&peer);
                let nick = self.nickname_of(&peer);
                self.open_call(&peer, &nick, &session_id, video, screen_share, false, cx);
                if video {
                    let _ = self.cmd_tx.try_send(UiCommand::StartCamera {
                        peer: peer.clone(),
                        session_id: session_id.clone(),
                    });
                }
                if let Some(handle) = self.chat_windows.get(&peer) {
                    let _ = handle.update(cx, |chat, _, cx| {
                        chat.set_session_id(Some(session_id), cx);
                    });
                }
                self.notify(format!("正在呼叫 {nick}…"), ToastTone::Info);
            }
            UiEvent::CallInviteReceived { from, session_id, video, screen_share } => {
                if self.settings.blacklist.contains(&from) {
                    return;
                }
                self.call_declined.remove(&format!("{from}::{session_id}"));
                let nick = self.nickname_of(&from);
                self.open_call(&from, &nick, &session_id, video, screen_share, true, cx);
                // 不在聊天记录里插入「来电，请在通话窗口接听」这类会残留的提示；
                // 来电只由通话窗口 + 小球提醒 + Toast 表达，拒接后即可彻底消失。
                if let Some(handle) = self.chat_windows.get(&from) {
                    let _ = handle.update(cx, |chat, _, cx| {
                        chat.set_session_id(Some(session_id.clone()), cx);
                    });
                }
                if let Some(peer) = self.peers.iter_mut().find(|p| p.node_id == from) {
                    peer.alert = OrbAlert::Call;
                }
                self.attention = true;
                self.notify(format!("☎️ {nick} 来电，请接听"), ToastTone::Warn);
            }
            UiEvent::CallDeclined { peer, session_id } => {
                // 本端点了「拒绝」：停铃（sound_cue）+ 销毁来电窗口 + 清除所有页面提示，
                // 不再弹 Toast；对方会收到 CallRejected 并看到「对方拒绝」。
                self.call_declined.insert(format!("{peer}::{session_id}"));
                self.call_windows.remove(&peer);
                self.pending_calls.remove(&peer);
                self.clear_call_alert(&peer);
                if let Some(handle) = self.chat_windows.get(&peer) {
                    let _ = handle.update(cx, |chat, _, cx| {
                        chat.set_session_id(None, cx);
                        chat.set_notice(String::new(), cx);
                    });
                }
            }
            UiEvent::CallRejected { from, session_id, reason } => {
                // 对方拒接后必须真正销毁通话窗口，而不只是从 HashMap 移除，
                // 否则界面上仍停留「正在呼叫」对话框，用户无法再次发起通话。
                self.call_declined.insert(format!("{from}::{session_id}"));
                self.call_windows.remove(&from);
                self.pending_calls.remove(&from);
                self.clear_call_alert(&from);
                let nick = self.nickname_of(&from);
                let tip = format!("{nick} 拒绝了通话{}", if reason.is_empty() { String::new() } else { format!("：{reason}") });
                if let Some(handle) = self.chat_windows.get(&from) {
                    let _ = handle.update(cx, |chat, _, cx| {
                        chat.set_session_id(None, cx);
                        chat.push_message(ChatMessage {
                            from: from.clone(),
                            nickname: "系统".into(),
                            text: tip.clone(),
                            ts: chrono::Utc::now().timestamp(),
                            outgoing: false,
                            kind: ChatMessageKind::Text,
                        }, cx);
                    });
                }
                self.notify(tip, ToastTone::Error);
            }
            UiEvent::CallEnded { from, session_id } => {
                self.call_declined.insert(format!("{from}::{session_id}"));
                self.call_windows.remove(&from);
                self.pending_calls.remove(&from);
                self.clear_call_alert(&from);
                let tip = format!("{} 已挂断通话", self.nickname_of(&from));
                if let Some(handle) = self.chat_windows.get(&from) {
                    let _ = handle.update(cx, |chat, _, cx| {
                        chat.set_session_id(None, cx);
                        chat.set_notice(tip.clone(), cx);
                        chat.push_message(ChatMessage {
                            from: from.clone(),
                            nickname: "系统".into(),
                            text: tip.clone(),
                            ts: chrono::Utc::now().timestamp(),
                            outgoing: false,
                            kind: ChatMessageKind::Text,
                        }, cx);
                    });
                }
                self.notify(tip, ToastTone::Info);
            }
            UiEvent::MuteStateChanged { from, audio_muted, .. } => {
                if let Some(handle) = self.call_windows.get(&from) {
                    let _ = handle.update(cx, |call, cx| call.set_remote_mute(audio_muted, cx));
                }
            }
            UiEvent::HandRaised { from, raised, .. } => {
                if let Some(handle) = self.call_windows.get(&from) {
                    let _ = handle.update(cx, |call, cx| call.set_remote_hand_raised(raised, cx));
                }
            }
            UiEvent::RelayElected { relay_node_id, .. } => {
                self.notify(format!("会议中继节点: {}", &relay_node_id[..relay_node_id.len().min(8)]), ToastTone::Info);
            }
            UiEvent::ScreenFrameReceived { from, jpeg_b64 } => {
                if let Some(handle) = self.call_windows.get(&from) {
                    let _ = handle.update(cx, |call, cx| call.set_screen_frame(jpeg_b64, cx));
                }
            }
            UiEvent::CameraFrameReceived { from, jpeg_b64 } => {
                if let Some(handle) = self.call_windows.get(&from) {
                    let _ = handle.update(cx, |call, cx| call.set_camera_frame(jpeg_b64, cx));
                }
            }
            UiEvent::CallAccepted { peer, session_id } => {
                self.clear_call_alert(&peer);
                let cmd = self.cmd_tx.clone();
                if let Some(handle) = self.call_windows.get(&peer) {
                    let _ = handle.update(cx, |call, cx| {
                        call.set_accepted(cx);
                        if call.video {
                            let _ = cmd.try_send(UiCommand::StartCamera {
                                peer: peer.clone(),
                                session_id: session_id.clone(),
                            });
                        }
                    });
                }
                self.notify("已接听，正在建立加密连接…", ToastTone::Success);
            }
            UiEvent::CallStatus { peer, text } => {
                if let Some(handle) = self.call_windows.get(&peer) {
                    let _ = handle.update(cx, |call, cx| call.set_banner(text.clone(), cx));
                } else if let Some(handle) = self.chat_windows.get(&peer) {
                    let _ = handle.update(cx, |chat, _, cx| chat.set_notice(text.clone(), cx));
                }
                self.notify(text, ToastTone::Info);
            }
            UiEvent::AudioNotice(text) => {
                self.audio_notice = Some(text.clone());
                if let Some(handle) = self.call_windows.values().next() {
                    let _ = handle.update(cx, |call, cx| call.set_banner(text.clone(), cx));
                }
                self.notify(text, ToastTone::Warn);
            }
            UiEvent::ScreenShareStarted { from } => {
                if let Some(handle) = self.call_windows.get(&from) {
                    let _ = handle.update(cx, |call, cx| {
                        call.set_remote_sharing(true, cx);
                        call.set_banner("对方正在共享屏幕", cx);
                    });
                }
                self.notify(format!("{} 开始共享屏幕", self.nickname_of(&from)), ToastTone::Info);
            }
            UiEvent::ScreenShareStopped { from } => {
                if let Some(handle) = self.call_windows.get(&from) {
                    let _ = handle.update(cx, |call, cx| call.set_remote_sharing(false, cx));
                }
                self.notify("对方已停止屏幕共享", ToastTone::Info);
            }
            UiEvent::MediaEvent(event) => match event {
                lanzone_media::MediaEvent::Connected { peer_id, session_id } => {
                    if let Some(handle) = self.call_windows.get(&peer_id) {
                        let _ = handle.update(cx, |call, cx| {
                            if call.session_id == session_id {
                                call.set_connected(true, cx);
                            }
                        });
                    }
                }
                lanzone_media::MediaEvent::AudioStatus(text) => {
                    self.audio_notice = Some(text.clone());
                }
                lanzone_media::MediaEvent::Disconnected { peer_id, .. } => {
                    if let Some(handle) = self.call_windows.get(&peer_id) {
                        let _ = handle.update(cx, |call, cx| call.set_connected(false, cx));
                    }
                }
                lanzone_media::MediaEvent::Error(e) => {
                    self.notify(format!("媒体错误: {e}"), ToastTone::Error);
                }
                _ => return,
            },
            UiEvent::UpgradeNoticeReceived { nickname, manifest, .. } => {
                self.upgrade_notices.push((nickname, manifest));
                self.notify("收到 Zone 内升级通知，可在设置中校验并应用", ToastTone::Info);
            }
            UiEvent::GuestUploaded { filename, size, .. } => {
                self.notify(format!("访客上传: {} ({})", filename, theme::format_bytes(size)), ToastTone::Success);
                let _ = self.cmd_tx.try_send(UiCommand::RescanMedia);
            }
            UiEvent::GuestChannelStarted { qr_url, qr_svg, ttl_secs, .. } => {
                self.guest = Some((qr_url, qr_svg));
                self.show_panel = Some(ExtrasPanel::Guest);
                self.notify(format!("访客通道已开启（{ttl_secs} 秒）"), ToastTone::Success);
            }
            UiEvent::GuestChannelClosed => {
                self.guest = None;
                self.notify("访客通道已关闭", ToastTone::Info);
            }
            UiEvent::MediaLibraryUpdated { count, items } => {
                self.media_items = items;
                self.notify(format!("媒体库已更新，共索引 {count} 项"), ToastTone::Success);
            }
            UiEvent::StatusChanged { .. } => {}
            UiEvent::RateLimitChanged { bytes_per_sec } => {
                self.settings.rate_limit_kbps = bytes_per_sec.map(|b| b / 1024);
                self.settings.save(&self.settings_path);
                self.notify(match bytes_per_sec {
                    Some(0) => "传输已暂停".into(),
                    Some(b) => format!("限速: {} KB/s", b / 1024),
                    None => "已取消限速".into(),
                }, ToastTone::Info);
            }
            UiEvent::DiagnosticsReport { json } => {
                self.diagnostics = Some(json);
                self.show_panel = Some(ExtrasPanel::Diagnostics);
            }
            UiEvent::RecordingStarted { path } => {
                self.recording_path = Some(path.to_string_lossy().into_owned());
                self.notify("会议录制已开始", ToastTone::Success);
            }
            UiEvent::RecordingStopped { path } => {
                self.recording_path = None;
                self.notify(format!("录制已保存: {}", path.display()), ToastTone::Success);
            }
            UiEvent::MeetingInviteReceived { meeting_id, host, title, members, video } => {
                if self.settings.blacklist.contains(&host) {
                    return;
                }
                // 会议邀请统一需要用户「同意 / 拒绝」，不自动加入、不自动开窗
                self.meeting_invites.insert(meeting_id.clone(), MeetingInviteState {
                    meeting_id: meeting_id.clone(),
                    host: host.clone(),
                    title: title.clone(),
                    members: members.clone(),
                    video,
                });
                self.attention = true;
                self.notify(format!("📞 {} 邀请你加入会议「{}」（{}人），请同意或拒绝", self.nickname_of(&host), title, members.len()), ToastTone::Warn);
            }
            UiEvent::MeetingInviteDeclined { from, .. } => {
                self.notify(format!("{} 拒绝了会议邀请", self.nickname_of(&from)), ToastTone::Info);
            }
            UiEvent::MeetingStateChanged { meeting_id, host, title, members, screen_sharer, active_speaker } => {
                if let Some(handle) = self.meeting_windows.get(&meeting_id) {
                    let names = self.peer_names();
                    let _ = handle.update(cx, |m, _, cx| {
                        m.set_names(names, cx);
                        m.update_state(title, host, members, screen_sharer, active_speaker, cx);
                    });
                } else if self.joined_meetings.contains(&meeting_id) {
                    self.open_meeting(&meeting_id, &title, &host, members, screen_sharer, &active_speaker, cx);
                }
            }
            UiEvent::MeetingScreenFrame { meeting_id, from, jpeg_b64 } => {
                use base64::Engine as _;
                if let Some(bytes) = base64::engine::general_purpose::STANDARD.decode(jpeg_b64).ok() {
                    if let Some(handle) = self.meeting_windows.get(&meeting_id) {
                        let _ = handle.update(cx, |m, _, cx| m.set_screen_frame(&from, bytes, cx));
                    }
                }
            }
            UiEvent::MeetingCameraFrame { meeting_id, from, jpeg_b64 } => {
                use base64::Engine as _;
                if let Some(bytes) = base64::engine::general_purpose::STANDARD.decode(jpeg_b64).ok() {
                    if let Some(handle) = self.meeting_windows.get(&meeting_id) {
                        let _ = handle.update(cx, |m, _, cx| m.set_camera_frame(&from, bytes, cx));
                    }
                }
            }
            UiEvent::MeetingMuteChanged { meeting_id, from, muted } => {
                if let Some(handle) = self.meeting_windows.get(&meeting_id) {
                    let _ = handle.update(cx, |m, _, cx| m.set_mute(&from, muted, cx));
                }
            }
            UiEvent::Error(msg) => {
                self.notify(format!("错误: {msg}"), ToastTone::Error);
            }
        }
        cx.notify();
    }

    /// 清理某个邻居的来电提醒状态（拒接/接听/挂断后必须调用，避免提示残留）。
    fn clear_call_alert(&mut self, peer_id: &str) {
        if let Some(peer) = self.peers.iter_mut().find(|p| p.node_id == peer_id) {
            if peer.alert == OrbAlert::Call {
                peer.alert = OrbAlert::None;
            }
        }
        self.attention = self.peers.iter().any(|p| p.alert != OrbAlert::None);
    }

    pub fn display_nick(&self, peer_id: &str, raw: &str) -> String {
        self.settings
            .peer_notes
            .get(peer_id)
            .filter(|s| !s.trim().is_empty())
            .cloned()
            .unwrap_or_else(|| raw.to_string())
    }

    fn nickname_of(&self, peer_id: &str) -> String {
        self.peers
            .iter()
            .find(|p| p.node_id == peer_id)
            .map(|p| self.display_nick(peer_id, &p.nickname))
            .unwrap_or_else(|| peer_id[..peer_id.len().min(8)].to_string())
    }

    fn peer_info(&self, peer_id: &str) -> (Option<PathBuf>, u32, String, String) {
        self.peers.iter().find(|p| p.node_id == peer_id)
            .map(|p| (p.avatar_path.clone(), p.color, p.status.clone(), p.signature.clone()))
            .unwrap_or((None, theme::ACCENT, "online".into(), String::new()))
    }

    /// 新开或激活窗口并强制置顶（修复双击邻居窗口不到最前的问题）。
    fn bring_front(&self, handle: &WindowHandle<impl gpui::Render>, cx: &mut Context<Self>) {
        let _ = handle.update(cx, |_, window, _| {
            window.activate_window();
            window.request_attention();
        });
        cx.activate(true);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn peer_names(&self) -> HashMap<String, String> {
        let mut names = HashMap::new();
        names.insert(self.my_id.clone(), self.settings.nickname.clone());
        for p in &self.peers {
            names.insert(p.node_id.clone(), self.display_nick(&p.node_id, &p.nickname));
        }
        names
    }

    #[allow(clippy::too_many_arguments)]
    pub fn open_meeting(
        &mut self,
        meeting_id: &str,
        title: &str,
        host: &str,
        members: Vec<String>,
        screen_sharer: Option<String>,
        active_speaker: &str,
        cx: &mut Context<Self>,
    ) -> Option<WindowHandle<MeetingWindow>> {
        if self.meeting_closed.contains(meeting_id) {
            return None;
        }
        if let Some(handle) = self.meeting_windows.get(meeting_id) {
            self.bring_front(handle, cx);
            return None;
        }
        if !self.meeting_opening.insert(meeting_id.to_string()) {
            return None;
        }
        let id = meeting_id.to_string();
        let title = title.to_string();
        let host = host.to_string();
        let active_speaker = active_speaker.to_string();
        let window_title = format!("LanZone · 会议 {title}");
        let cmd_tx = self.cmd_tx.clone();
        let names = self.peer_names();
        let my_id = self.my_id.clone();
        let dark = self.settings.theme_mode != "light";
        let bounds = Bounds::centered(None, size(px(920.0), px(620.0)), cx);
        let close_id = id.clone();
        let board = cx.entity();
        let opening = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some(window_title.into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            move |_, cx| {
                let close_id = close_id.clone();
                cx.new(|cx| MeetingWindow::new(
                    id.clone(),
                    title.clone(),
                    host.clone(),
                    members.clone(),
                    screen_sharer.clone(),
                    active_speaker.clone(),
                    names.clone(),
                    my_id.clone(),
                    dark,
                    cmd_tx.clone(),
                    move |app| {
                        let _ = board.update(app, |b, _| {
                            b.meeting_windows.remove(&close_id);
                            b.meeting_opening.remove(&close_id);
                            b.meeting_closed.insert(close_id.clone());
                            b.joined_meetings.remove(&close_id);
                            b.meeting_invites.remove(&close_id);
                        });
                    },
                    cx,
                ))
            },
        );
        let key = meeting_id.to_string();
        cx.spawn(async move |this, cx| {
            if let Ok(handle) = opening.await {
                let _ = handle.update(cx, |_, window, _| {
                    window.activate_window();
                    window.request_attention();
                });
                let _ = cx.update(|app| app.activate(true));
                let _ = this.update(cx, |board, cx| {
                    board.meeting_opening.remove(&key);
                    board.meeting_windows.insert(key, handle);
                    cx.notify();
                });
            } else {
                let _ = this.update(cx, |board, _| {
                    board.meeting_opening.remove(&key);
                });
            }
        })
        .detach();
        None
    }

    /// 将通话面板附着到同一邻居的聊天窗口（QQ / 飞秋式同窗，不再弹独立通话窗）。
    fn open_call(
        &mut self,
        peer_id: &str,
        _nickname: &str,
        session_id: &str,
        video: bool,
        screen_share: bool,
        incoming: bool,
        cx: &mut Context<Self>,
    ) {
        self.call_declined.remove(&format!("{peer_id}::{session_id}"));
        if let Some(handle) = self.chat_windows.get(peer_id).cloned() {
            let local_seed = self.my_id.bytes().fold(0u32, |a, b| a.wrapping_mul(31).wrapping_add(b as u32));
            let dark = self.settings.theme_mode != "light";
            let call = handle.update(cx, |chat, _, cx| {
                chat.attach_call(session_id.to_string(), video, screen_share, incoming, dark, local_seed, cx)
            }).ok();
            if let Some(call) = call {
                self.call_windows.insert(peer_id.to_string(), call);
                self.pending_calls.remove(peer_id);
                self.bring_front(&handle, cx);
                return;
            }
        }
        // 聊天窗口尚未异步创建完成：记录待附着通话，窗口创建回调中立即附着
        self.pending_calls.insert(
            peer_id.to_string(),
            (session_id.to_string(), video, screen_share, incoming),
        );
        self.open_chat(peer_id, cx);
    }

    pub fn open_chat(&mut self, peer_id: &str, cx: &mut Context<Self>) -> Option<WindowHandle<ChatWindow>> {
        if let Some(handle) = self.chat_windows.get(peer_id).cloned() {
            // 窗口可能已被用户关闭（Alt+F4 等），失效的 handle 必须清理后重建，
            // 否则再次双击只会静默失败。
            if handle
                .update(cx, |_, window, _| {
                    window.activate_window();
                    window.request_attention();
                })
                .is_ok()
            {
                cx.activate(true);
                return Some(handle);
            }
            self.chat_windows.remove(peer_id);
        }
        let nick = self.nickname_of(peer_id);
        let (avatar_path, color, status, signature) = self.peer_info(peer_id);
        let dark = self.settings.theme_mode != "light";
        let newest_at_bottom = self.settings.chat_newest_at_bottom;
        let peer = peer_id.to_string();
        let cmd_tx = self.cmd_tx.clone();
        let board = cx.entity();
        let close_peer = peer_id.to_string();
        let bounds = Bounds::centered(None, size(px(660.0), px(560.0)), cx);
        let opening = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some(format!("LanZone · 与 {nick} 对话").into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            move |_, cx| {
                let close_peer = close_peer.clone();
                let board = board.clone();
                cx.new(|cx| ChatWindow::new(
                    peer.clone(), nick.clone(), avatar_path, color, status, signature, dark,
                    cmd_tx.clone(),
                    move |app| {
                        let _ = board.update(app, |b, _| {
                            b.chat_windows.remove(&close_peer);
                            b.call_windows.remove(&close_peer);
                            b.pending_calls.remove(&close_peer);
                        });
                    },
                    cx,
                ))
            },
        );
        let seed = self.chats.get(peer_id).cloned().unwrap_or_default();
        let peer_key = peer_id.to_string();
        let local_seed = self.my_id.bytes().fold(0u32, |a, b| a.wrapping_mul(31).wrapping_add(b as u32));
        let pending_dark = self.settings.theme_mode != "light";
        let _ = self.cmd_tx.try_send(UiCommand::LoadHistory { peer: peer_id.to_string() });
        if let Some(p) = self.peers.iter_mut().find(|p| p.node_id == peer_id) {
            p.unread = 0;
            p.alert = OrbAlert::None;
        }
        cx.spawn(async move |this, cx| {
            if let Ok(handle) = opening.await {
                let _ = handle.update(cx, |chat, window, cx| {
                    chat.set_chat_order(newest_at_bottom, cx);
                    for msg in seed {
                        chat.push_message(msg, cx);
                    }
                    window.activate_window();
                    window.request_attention();
                    cx.activate(true);
                });
                let _ = this.update(cx, |board, cx| {
                    board.chat_windows.insert(peer_key.clone(), handle.clone());
                    if let Some((sid, video, screen_share, incoming)) = board.pending_calls.remove(&peer_key) {
                        if !board.call_declined.contains(&format!("{peer_key}::{sid}")) {
                            let call = handle.update(cx, |chat, _, cx| {
                                chat.attach_call(sid, video, screen_share, incoming, pending_dark, local_seed, cx)
                            }).ok();
                            if let Some(call) = call {
                                board.call_windows.insert(peer_key.clone(), call);
                            }
                        }
                    }
                    cx.notify();
                });
            }
        })
        .detach();
        None
    }

    fn send_path_to(&self, peer: &str, path: PathBuf) {
        let _ = self.cmd_tx.try_send(UiCommand::SendPath {
            peer: peer.to_string(),
            path,
        });
    }

    fn canvas_size(window: &Window) -> (Pixels, Pixels) {
        let s = window.viewport_size();
        (s.width - px(SIDEBAR_W), s.height - px(TOPBAR_H) - px(STATUSBAR_H))
    }

    /// GPUI 鼠标事件 `position` 是窗口坐标，而小球布局使用画布坐标。
    /// 统一做一次换算，避免拖动起点的抓取偏移引入 (SIDEBAR_W, TOPBAR_H) 的跳变。
    fn canvas_mouse_pos(ev_position: Point<Pixels>) -> Point<Pixels> {
        point(ev_position.x - px(SIDEBAR_W), ev_position.y - px(TOPBAR_H))
    }

    /// 自维护双击判定：同一邻居、550ms 内、位置偏差 14px 内视为双击。
    /// 系统双击容差（SM_CXDOUBLECLK 默认 4px）过严，且平台事件偶尔丢失 click_count，
    /// 因此这里做宽松判定，保证双击小球/列表行稳定打开对话。
    fn is_double_click_at(&mut self, node_id: &str, pos: Point<Pixels>) -> bool {
        let now = Instant::now();
        let hit = Self::double_click_hit(self.last_orb_click.as_ref(), node_id, pos, now);
        self.last_orb_click = if hit {
            None
        } else {
            Some((node_id.to_string(), now, pos))
        };
        hit
    }

    fn double_click_hit(
        last: Option<&(String, Instant, Point<Pixels>)>,
        node_id: &str,
        pos: Point<Pixels>,
        now: Instant,
    ) -> bool {
        last.is_some_and(|(id, at, last_pos)| {
            id == node_id
                && now.duration_since(*at) <= Duration::from_millis(550)
                && (pos.x - last_pos.x).abs() <= px(14.0)
                && (pos.y - last_pos.y).abs() <= px(14.0)
        })
    }

    /// 抓取偏移（画布坐标），保证按下瞬间小球不跳位。
    fn drag_grab(mouse_window: Point<Pixels>, origin: Point<Pixels>) -> Point<Pixels> {
        Self::canvas_mouse_pos(mouse_window) - origin
    }

    /// 拖动时的归一化目标位置（0..1），与 `orb_origin()` 严格互逆。
    fn drag_normalized(
        mouse_window: Point<Pixels>,
        grab: Point<Pixels>,
        canvas: (Pixels, Pixels),
    ) -> (f32, f32) {
        let mouse = Self::canvas_mouse_pos(mouse_window);
        let (cw, ch) = canvas;
        let x = ((mouse.x - grab.x) / (cw - px(ORB_SIZE)).max(px(1.0))).clamp(0.0, 1.0);
        let y = ((mouse.y - grab.y) / (ch - px(ORB_SIZE + 30.0)).max(px(1.0))).clamp(0.0, 1.0);
        (x, y)
    }

    fn orb_origin(&self, node_id: &str, canvas: (Pixels, Pixels)) -> Point<Pixels> {
        let (cw, ch) = canvas;
        let (nx, ny) = self.settings.orb_positions.get(node_id).copied().unwrap_or((0.5, 0.5));
        let avail_w = (cw - px(ORB_SIZE)).max(px(0.0)) / px(1.0);
        let avail_h = (ch - px(ORB_SIZE + 30.0)).max(px(0.0)) / px(1.0);
        point(px(nx * avail_w), px(ny * avail_h))
    }

    fn render_orb(&self, peer: &PeerOrb, canvas: (Pixels, Pixels), cx: &mut Context<Self>) -> Stateful<Div> {
        let origin = self.orb_origin(&peer.node_id, canvas);
        let color = peer.color;
        let id = peer.node_id.clone();
        let menu_id = peer.node_id.clone();
        let menu_nick = peer.nickname.clone();
        let drop_id = peer.node_id.clone();
        let drag_drop_id = drop_id.clone();
        let p = theme::palette(self.settings.theme_mode != "light");
        let dark = self.settings.theme_mode != "light";
        let alert_pulse = Animation::new(Duration::from_millis(1100))
            .repeat()
            .with_easing(ease_in_out)
            .with_max_fps(30.0);
        let highlight = self.drop_target.as_deref() == Some(peer.node_id.as_str());
        let progress_pct = peer.progress.map(|(r, t)| {
            if t > 0 { (r * 100 / t).min(100) } else { 0 }
        });
        let alert = peer.alert;
        let halo_color = match alert {
            OrbAlert::Call => p.amber,
            OrbAlert::Message => p.accent,
            OrbAlert::None => color,
        };
        let has_alert = alert != OrbAlert::None;
        let avatar_path = peer.avatar_path.clone();
        let status_color = theme::status_color(&peer.status);
        let status = peer.status.clone();
        let unread = peer.unread;
        let nick = peer.nickname.clone();
        let os = peer.os.clone();

        div()
            .id(SharedString::from(format!("orb-{}", peer.node_id)))
            .absolute()
            .left(origin.x)
            .top(origin.y)
            .w(px(ORB_SIZE))
            .flex()
            .flex_col()
            .items_center()
            .gap_1()
            .cursor_pointer()
            .on_drag_move::<ExternalPaths>(cx.listener(move |this, ev: &DragMoveEvent<ExternalPaths>, _, cx| {
                let over = ev.bounds.contains(&ev.event.position);
                if over {
                    this.drop_target = Some(drag_drop_id.clone());
                } else if this.drop_target.as_deref() == Some(drag_drop_id.as_str()) {
                    this.drop_target = None;
                }
                cx.notify();
            }))
            .on_drop::<ExternalPaths>(cx.listener(move |this, paths: &ExternalPaths, _, cx| {
                this.drop_target = None;
                if let Some(peer) = this.peers.iter().find(|p| p.node_id == drop_id).cloned() {
                    for path in paths.paths() {
                        this.send_path_to(&peer.node_id, path.clone());
                    }
                    this.notify(format!("正在向 {} 发送文件…", peer.nickname), ToastTone::Info);
                }
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    if ev.click_count >= 2 || this.is_double_click_at(&id, ev.position) {
                        this.dragging = None;
                        this.pending_drag = None;
                        this.open_chat(&id, cx);
                        return;
                    }
                    let origin = this.orb_origin(&id, canvas);
                    this.pending_drag = Some((
                        id.clone(),
                        ev.position,
                        Self::drag_grab(ev.position, origin),
                    ));
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, window, cx| {
                if let Some((id, down, grab)) = this.pending_drag.clone() {
                    if ev.pressed_button != Some(MouseButton::Left) {
                        this.pending_drag = None;
                        return;
                    }
                    let moved = (ev.position.x - down.x)
                        .abs()
                        .max((ev.position.y - down.y).abs());
                    if moved > px(3.0) {
                        // 确认是拖动而非双击：再挂全屏遮罩，避免遮罩拦截双击的第二次按下。
                        this.last_orb_click = None;
                        this.drag_origin = this.settings.orb_positions.get(&id).copied();
                        this.dragging = Some((id.clone(), grab));
                        this.pending_drag = None;
                        let canvas = Self::canvas_size(window);
                        let (x, y) = Self::drag_normalized(ev.position, grab, canvas);
                        this.settings.orb_positions.insert(id, (x, y));
                        cx.notify();
                    }
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, _| {
                this.pending_drag = None;
            }))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, _| {
                this.pending_drag = None;
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    this.context_menu = Some(ContextMenuState {
                        peer_id: menu_id.clone(),
                        nickname: menu_nick.clone(),
                        x: (Self::canvas_mouse_pos(ev.position).x + px(ORB_SIZE * 0.75)).max(px(0.0)),
                        y: Self::canvas_mouse_pos(ev.position).y.max(px(0.0)),
                    });
                    cx.notify();
                }),
            )
            .child(
                div()
                    .relative()
                    .size(px(ORB_SIZE))
                    .flex()
                    .items_center()
                    .justify_center()
                    // 呼吸光环仅在有未读消息/来电时启用；空闲时保持静态，避免后台持续重绘。
                    .child(
                        if has_alert {
                            div()
                                .absolute()
                                .size(px(ORB_SIZE + 8.0))
                                .rounded_full()
                                .bg(theme::rgba_from_rgb(halo_color, 0.42))
                                .with_animation(
                                    ElementId::Name(SharedString::from(format!("pulse-{}", peer.node_id))),
                                    alert_pulse,
                                    move |d, t| {
                                        let wave = (t * std::f32::consts::PI * 2.0).sin().abs();
                                        d.opacity(0.22 + 0.65 * wave)
                                            .size(px(ORB_SIZE + 4.0 + 26.0 * wave))
                                    },
                                )
                                .into_any_element()
                        } else {
                            div()
                                .absolute()
                                .size(px(ORB_SIZE + 8.0))
                                .rounded_full()
                                .bg(theme::rgba_from_rgb(halo_color, 0.22))
                                .into_any_element()
                        },
                    )
                    .child(
                        div()
                            .size(px(ORB_SIZE))
                            .rounded_full()
                            .bg(theme::rgba_from_rgb(color, 0.95))
                            .border_2()
                            .border_color(rgb(if highlight {
                                p.amber
                            } else if has_alert {
                                halo_color
                            } else {
                                p.text
                            }))
                            .shadow_lg()
                            .overflow_hidden()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(theme::avatar(avatar_path.as_deref(), &nick, color, ORB_SIZE - 4.0, dark))
                            .when_some(progress_pct, |d, pct| {
                                d.child(
                                    div()
                                        .absolute()
                                        .bottom(px(2.0))
                                        .left(px(4.0))
                                        .w(px(ORB_SIZE - 8.0) * (pct as f32 / 100.0))
                                        .h(px(4.0))
                                        .rounded_full()
                                        .bg(rgb(p.green)),
                                )
                            }),
                    )
                    .child(
                        div()
                            .absolute()
                            .right(px(-2.0))
                            .bottom(px(-2.0))
                            .size(px(14.0))
                            .rounded_full()
                            .bg(rgb(status_color))
                            .border_2()
                            .border_color(rgb(p.canvas)),
                    )
                    .when(unread > 0, |d| {
                        d.child(
                            div()
                                .absolute()
                                .right(px(-6.0))
                                .top(px(-4.0))
                                .min_w(px(22.0))
                                .h(px(22.0))
                                .px_1()
                                .rounded_full()
                                .bg(rgb(p.red))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_xs()
                                .font_weight(FontWeight::BOLD)
                                .text_color(rgb(0xffffff))
                                .child(if unread > 99 { "99+".into() } else { unread.to_string() }),
                        )
                    })
                    .when(alert == OrbAlert::Call, |d| {
                        d.child(
                            div()
                                .absolute()
                                .left(px(-8.0))
                                .top(px(-8.0))
                                .px_1p5()
                                .py_0p5()
                                .rounded_full()
                                .bg(rgb(p.amber))
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(0xffffff))
                                .child("来电"),
                        )
                    }),
            )
            .child(
                div()
                    .max_w(px(130.))
                    .truncate()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .text_center()
                    .text_color(rgb(p.text))
                    .child(nick),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(p.muted))
                    .child(format!("{status} · {os}", status = theme::status_label(&status))),
            )
    }

    fn render_peer_row(&self, peer: &PeerOrb, idx: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let p = theme::palette(self.settings.theme_mode != "light");
        let dark = self.settings.theme_mode != "light";
        let id = peer.node_id.clone();
        let menu_id = peer.node_id.clone();
        let menu_nick = peer.nickname.clone();
        let nick = peer.nickname.clone();
        let os = peer.os.clone();
        let status = peer.status.clone();
        let signature = peer.signature.clone();
        let color = peer.color;
        let avatar = peer.avatar_path.clone();
        let unread = peer.unread;
        let alert = peer.alert;
        div()
            .id(SharedString::from(format!("row-{}", peer.node_id)))
            .flex_none()
            .px_3()
            .py_2()
            .rounded_xl()
            .bg(rgb(p.panel))
            .border_1()
            .border_color(if alert != OrbAlert::None { rgb(p.accent) } else { rgb(p.border) })
            .hover(|s| s.bg(rgb(p.hover)))
            .cursor_pointer()
            .flex()
            .items_center()
            .gap_3()
            .on_mouse_down(MouseButton::Left, {
                let click_id = id.clone();
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    if ev.click_count >= 2 || this.is_double_click_at(&click_id, ev.position) {
                        this.open_chat(&click_id, cx);
                    }
                })
            })
            .on_mouse_down(MouseButton::Right, {
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    this.context_menu = Some(ContextMenuState {
                        peer_id: menu_id.clone(),
                        nickname: menu_nick.clone(),
                        x: Self::canvas_mouse_pos(ev.position).x.max(px(0.0)),
                        y: Self::canvas_mouse_pos(ev.position).y.max(px(0.0)),
                    });
                    cx.notify();
                })
            })
            .child(theme::avatar(avatar.as_deref(), &nick, color, 42.0, dark))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(nick.clone())
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(theme::status_color(&status)))
                                    .child(theme::status_label(&status)),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .truncate()
                            .text_color(rgb(p.muted))
                            .child(if signature.is_empty() { os } else { signature }),
                    ),
            )
            .when(alert == OrbAlert::Call, |d| {
                d.child(div().text_xs().text_color(rgb(p.amber)).child("☎️ 来电"))
            })
            .when(unread > 0, |d| {
                d.child(
                    div()
                        .min_w(px(20.))
                        .h(px(20.))
                        .px_1()
                        .rounded_full()
                        .bg(rgb(p.red))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_xs()
                        .text_color(rgb(0xffffff))
                        .child(unread.to_string()),
                )
            })
            .child(
                theme::btn(&format!("row-chat-{idx}"), "对话", theme::ButtonKind::Secondary, dark, {
                    let this = cx.entity();
                    let id = id.clone();
                    move |_, cx| {
                        let _ = this.update(cx, |b, cx| b.open_chat(&id, cx));
                    }
                }),
            )
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> Div {
        crate::sidebar::render(self, cx)
    }

    fn render_settings(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        if !self.show_settings {
            return None;
        }
        let p = theme::palette(self.settings.theme_mode != "light");
        let dark = self.settings.theme_mode != "light";
        let inputs = self.settings_inputs.clone()?;
        let this = cx.entity();
        let cmd = self.cmd_tx.clone();
        let mode = self.settings.receive_mode;
        let avatar_path = self.settings.avatar_path.clone();
        let audio_in = self.settings.audio_input.clone();
        let audio_out = self.settings.audio_output.clone();
        let cam = self.settings.camera_device.clone();

        Some(
            div()
                .id("settings-panel")
                .absolute()
                .right(px(18.))
                .top(px(16.))
                .w(px(460.))
                .max_h(px(640.))
                .overflow_y_scroll()
                .p_5()
                .rounded_2xl()
                .bg(rgb(p.panel))
                .border_1()
                .border_color(rgb(p.border))
                .shadow_xl()
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child("⚙️ 设置"))
                        .child(theme::btn("settings-close", "✕", theme::ButtonKind::Ghost, dark, {
                            let this = this.clone();
                            move |_, cx| {
                                let _ = this.update(cx, |b, cx| { b.show_settings = false; cx.notify(); });
                            }
                        })),
                )
                // 加密 SQLite / 数据目录 / 列表排序
                .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child("🔐 数据与排序"))
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(p.muted))
                        .child(format!(
                            "数据目录：{}",
                            AppSettings::base_dir().display()
                        )),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(p.muted))
                        .child("聊天记录以 AES-256-GCM 加密存入 SQLite；接收的文件/图片/视频按对方昵称文件夹保存"),
                )
                .child(div().text_xs().text_color(rgb(p.muted)).child("列表排序（智能 = 在线优先 → 最后聊天 → 名称）"))
                .child(
                    div().flex().flex_wrap().gap_1()
                        .children([
                            (ListSort::Smart, "智能"),
                            (ListSort::Online, "在线"),
                            (ListSort::Recent, "最近聊天"),
                            (ListSort::Name, "名称"),
                        ].into_iter().map(|(sort, label)| {
                            let active = ListSort::parse(&self.settings.list_sort) == sort;
                            let this = this.clone();
                            theme::btn(&format!("set-list-sort-{}", sort.as_str()), label,
                                if active { theme::ButtonKind::Active } else { theme::ButtonKind::Ghost },
                                dark,
                                move |_, cx| {
                                    let _ = this.update(cx, |b, cx| {
                                        b.settings.list_sort = sort.as_str().into();
                                        b.settings.save(&b.settings_path);
                                        cx.notify();
                                    });
                                })
                        })),
                )
                .child(div().text_xs().text_color(rgb(p.muted)).child("SQLite 加密口令（默认 LanZone，保存设置后重启生效）"))
                .child(inputs.db_password.clone())
                .when(
                    self.settings.db_password == lanzone_core::secret::DEFAULT_DB_PASSWORD,
                    |d| {
                        d.child(
                            div().flex().items_center().justify_between().gap_2()
                                .child(div().text_xs().text_color(rgb(p.red))
                                    .child("⚠ 仍在使用默认口令，聊天记录可被任何拿到程序目录的人解密"))
                                .child(theme::btn(
                                    "set-random-db-password",
                                    "🔑 一键改用随机口令（迁移历史记录）",
                                    theme::ButtonKind::Danger,
                                    dark, {
                                        let this = this.clone();
                                        move |_, cx| {
                                            let _ = this.update(cx, |b, cx| {
                                                let new_pw = hex::encode(
                                                    lanzone_crypto::random_bytes::<16>()
                                                );
                                                let db = b.settings.profile_dir().join("history.sqlite");
                                                let store = lanzone_core::history::HistoryStore::open(&db, &b.settings.db_password);
                                                match store {
                                                    Ok(store) => match store.rekey(&new_pw) {
                                                        Ok(n) => {
                                                            b.settings.db_password = new_pw.clone();
                                                            inputs.db_password.update(cx, |input, cx| {
                                                                input.set_text_silent(&new_pw, cx);
                                                            });
                                                            b.settings.save(&b.settings_path);
                                                            b.save_settings_and_restart(cx);
                                                            b.notify(
                                                                format!("已改用随机口令并迁移 {n} 条记录，服务重启中"),
                                                                ToastTone::Success,
                                                            );
                                                        }
                                                        Err(e) => b.notify(
                                                            format!("口令迁移失败: {e}"),
                                                            ToastTone::Error,
                                                        ),
                                                    },
                                                    Err(e) => b.notify(
                                                        format!("打开聊天库失败: {e}"),
                                                        ToastTone::Error,
                                                    ),
                                                }
                                                cx.notify();
                                            });
                                        }
                                    })),
                            )
                        },
                )
                // 聊天消息顺序
                .child(div().text_xs().text_color(rgb(p.muted)).child("聊天消息顺序"))
                .child(
                    div().flex().gap_1()
                        .child({
                            let this = this.clone();
                            theme::btn("set-chat-order-bottom", "⬇️ 下方最新（QQ 式）",
                                if self.settings.chat_newest_at_bottom { theme::ButtonKind::Active } else { theme::ButtonKind::Ghost },
                                dark, move |_, cx| {
                                    let _ = this.update(cx, |b, cx| {
                                        b.settings.chat_newest_at_bottom = true;
                                        b.settings.save(&b.settings_path);
                                        for handle in b.chat_windows.values() {
                                            let _ = handle.update(cx, |chat, _, cx| chat.set_chat_order(true, cx));
                                        }
                                        cx.notify();
                                    });
                                })
                        })
                        .child({
                            let this = this.clone();
                            theme::btn("set-chat-order-top", "⬆️ 上方最新",
                                if !self.settings.chat_newest_at_bottom { theme::ButtonKind::Active } else { theme::ButtonKind::Ghost },
                                dark, move |_, cx| {
                                    let _ = this.update(cx, |b, cx| {
                                        b.settings.chat_newest_at_bottom = false;
                                        b.settings.save(&b.settings_path);
                                        for handle in b.chat_windows.values() {
                                            let _ = handle.update(cx, |chat, _, cx| chat.set_chat_order(false, cx));
                                        }
                                        cx.notify();
                                    });
                                })
                        }),
                )
                // 提示音开关与音量
                .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child("🔊 提示音"))
                .child(div().text_xs().text_color(rgb(p.muted)).child("来消息、来电、来视频、传输/下载完成时的音效"))
                .child(theme::btn(
                    "set-sound-enabled",
                    if self.settings.sound_enabled { "🔔 提示音: 已开启（点击静音）" } else { "🔇 提示音: 已静音（点击开启）" },
                    if self.settings.sound_enabled { theme::ButtonKind::Active } else { theme::ButtonKind::Secondary },
                    dark, {
                        let this = this.clone();
                        move |_, cx| {
                            let _ = this.update(cx, |b, cx| {
                                b.settings.sound_enabled = !b.settings.sound_enabled;
                                b.settings.save(&b.settings_path);
                                if b.settings.sound_enabled {
                                    lanzone_platform::sound::play(
                                        lanzone_platform::sound::SoundKind::Message,
                                        b.settings.sound_volume,
                                    );
                                }
                                cx.notify();
                            });
                        }
                    }))
                .child(
                    div().flex().flex_wrap().gap_1()
                        .children([
                            ("🔇 静音", 0.0f32), ("🌱 轻柔", 0.30), ("🔔 标准", 0.65), ("📢 响亮", 1.0),
                        ].into_iter().enumerate().map(|(idx, (label, vol))| {
                            let active = if vol == 0.0 {
                                !self.settings.sound_enabled
                            } else {
                                self.settings.sound_enabled && (self.settings.sound_volume - vol).abs() < 0.05
                            };
                            let this = this.clone();
                            theme::btn(&format!("set-sound-vol-{idx}"), label,
                                if active { theme::ButtonKind::Active } else { theme::ButtonKind::Ghost },
                                dark, move |_, cx| {
                                    let _ = this.update(cx, |b, cx| {
                                        b.settings.sound_enabled = vol > 0.0;
                                        b.settings.sound_volume = if vol > 0.0 { vol } else { b.settings.sound_volume };
                                        b.settings.save(&b.settings_path);
                                        if vol > 0.0 {
                                            lanzone_platform::sound::play(
                                                lanzone_platform::sound::SoundKind::Message, vol,
                                            );
                                        } else {
                                            lanzone_platform::sound::stop_ringtone();
                                        }
                                        cx.notify();
                                    });
                                })
                        })),
                )
                // 外观与开机启动
                .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child("🎨 外观与启动"))
                .child(div().text_xs().text_color(rgb(p.muted)).child("主题模式"))
                .child(
                    div().flex().gap_1()
                        .child(theme::btn("set-theme-dark", "🌙 深色",
                            if self.settings.theme_mode != "light" { theme::ButtonKind::Active } else { theme::ButtonKind::Ghost },
                            dark, {
                            let this = this.clone();
                            move |_, cx| {
                                let _ = this.update(cx, |b, cx| {
                                    b.settings.theme_mode = "dark".into();
                                    b.settings.save(&b.settings_path);
                                    cx.notify();
                                });
                            }
                        }))
                        .child(theme::btn("set-theme-light", "☀️ 浅色",
                            if self.settings.theme_mode == "light" { theme::ButtonKind::Active } else { theme::ButtonKind::Ghost },
                            dark, {
                            let this = this.clone();
                            move |_, cx| {
                                let _ = this.update(cx, |b, cx| {
                                    b.settings.theme_mode = "light".into();
                                    b.settings.save(&b.settings_path);
                                    cx.notify();
                                });
                            }
                        })),
                )
                // 详细日志与崩溃报告开关
                .child(div().text_xs().text_color(rgb(p.muted)).child("诊断"))
                .child(theme::btn(
                    "set-verbose-log",
                    if self.settings.verbose_log { "🐞 详细日志: 已开启" } else { "🐞 详细日志: 已关闭" },
                    if self.settings.verbose_log { theme::ButtonKind::Active } else { theme::ButtonKind::Secondary },
                    dark, {
                        let this = this.clone();
                        move |_, cx| {
                            let _ = this.update(cx, |b, cx| {
                                b.settings.verbose_log = !b.settings.verbose_log;
                                b.settings.save(&b.settings_path);
                                b.notify(
                                    "重启后生效；崩溃报告保存在接收目录 logs/ 下",
                                    ToastTone::Info,
                                );
                                cx.notify();
                            });
                        }
                    }),
                )
                .child(div().text_xs().text_color(rgb(p.muted)).child("主题色"))
                .child(
                    div().flex().flex_wrap().gap_1()
                        .children([
                            ("blue", "🔵 星海蓝"),
                            ("teal", "🟢 青碧"),
                            ("violet", "🟣 星云紫"),
                            ("green", "🟩 森绿"),
                            ("orange", "🟠 暖橙"),
                        ]
                        .into_iter()
                        .enumerate()
                        .map(|(idx, (key, label))| {
                            let active = self.settings.accent_color == key;
                            let this = this.clone();
                            theme::btn(&format!("set-accent-{idx}"), label,
                                if active { theme::ButtonKind::Active } else { theme::ButtonKind::Ghost },
                                dark, move |_, cx| {
                                    let _ = this.update(cx, |b, cx| {
                                        theme::set_accent(key);
                                        b.settings.accent_color = key.into();
                                        b.settings.save(&b.settings_path);
                                        cx.notify();
                                    });
                                })
                        })),
                )
                .child(theme::btn("set-autostart",
                    if lanzone_platform::system::is_autostart() { "🚀 开机自启: 已开启（点击关闭）" } else { "🚀 开机自启: 已关闭（点击开启）" },
                    if lanzone_platform::system::is_autostart() { theme::ButtonKind::Active } else { theme::ButtonKind::Secondary },
                    dark, {
                    let this = this.clone();
                    move |_, cx| {
                        let next = !lanzone_platform::system::is_autostart();
                        let msg = match lanzone_platform::system::set_autostart(next) {
                            Ok(()) => format!("开机自启已{}", if next { "开启" } else { "关闭" }),
                            Err(e) => format!("自启设置失败: {e}"),
                        };
                        let _ = this.update(cx, |b, cx| { b.notify(msg, ToastTone::Info); cx.notify(); });
                    }
                }))
                .child(theme::btn("set-start-minimized",
                    if self.settings.start_minimized { "📥 开机启动后最小化到托盘: 已开启" } else { "📥 开机启动后最小化到托盘: 已关闭" },
                    if self.settings.start_minimized { theme::ButtonKind::Active } else { theme::ButtonKind::Secondary },
                    dark, {
                    let this = this.clone();
                    move |_, cx| {
                        let _ = this.update(cx, |b, cx| {
                            b.settings.start_minimized = !b.settings.start_minimized;
                            b.settings.save(&b.settings_path);
                            b.notify(if b.settings.start_minimized {
                                "下次开机启动将直接最小化到托盘"
                            } else {
                                "下次开机启动将显示主窗口"
                            }, ToastTone::Info);
                            cx.notify();
                        });
                    }
                }))
                // 屏幕共享分辨率与帧率
                .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child("🖥️ 屏幕共享画质"))
                .child(div().text_xs().text_color(rgb(p.muted))
                    .child("常见分辨率与帧率预设（默认 1080P 30帧；高分辨率占用更多带宽）"))
                .child(
                    div().flex().flex_wrap().gap_1()
                        .children(lanzone_platform::screen::SCREEN_PRESETS.iter().enumerate().map(|(idx, (label, cfg))| {
                            let key = match idx {
                                0 => "720p15", 1 => "720p30", 2 => "1080p15",
                                3 => "1080p30", 4 => "1440p30", _ => "2k30",
                            };
                            let active = self.settings.screen_preset == key;
                            let this = this.clone();
                            let tip = format!("已选 {label}（{}）", cfg.label());
                            theme::btn(&format!("set-screen-preset-{idx}"), label,
                                if active { theme::ButtonKind::Active } else { theme::ButtonKind::Ghost },
                                dark, move |_, cx| {
                                    let _ = this.update(cx, |b, cx| {
                                        b.settings.screen_preset = key.into();
                                        b.settings.save(&b.settings_path);
                                        b.notify(tip.clone(), ToastTone::Success);
                                        cx.notify();
                                    });
                                })
                        })),
                )
                // 版本说明与版次管理
                .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child("ℹ️ 版本与版次"))
                .child(
                    div().flex().items_center().justify_between()
                        .child(div().text_xs().text_color(rgb(p.muted))
                            .child(format!("当前版本 v{} · build {}", lanzone_ui_api::version::APP_VERSION, lanzone_ui_api::version::BUILD_CODE)))
                        .child(theme::btn("open-version", "查看版本说明", theme::ButtonKind::Secondary, dark, {
                            let this = this.clone();
                            move |_, cx| {
                                let _ = this.update(cx, |b, cx| {
                                    b.show_version = true;
                                    b.show_settings = false;
                                    b.settings.version_seen = lanzone_ui_api::version::APP_VERSION.into();
                                    b.settings.save(&b.settings_path);
                                    cx.notify();
                                });
                            }
                        })),
                )
                .when(!self.upgrade_notices.is_empty(), |d| {
                    d.children(self.upgrade_notices.iter().enumerate().map(|(idx, (nick, mf))| {
                        let this = this.clone();
                        let nick = nick.clone();
                        let mf = mf.clone();
                        div().flex().items_center().justify_between().gap_2()
                            .child(div().text_xs().text_color(rgb(p.amber))
                                .child(format!("⬆ {} 推送了新版本 v{}（{}）", nick, mf.version, mf.filename)))
                            .child(theme::btn(
                                &format!("apply-upgrade-{idx}"),
                                "校验并应用",
                                theme::ButtonKind::Active,
                                dark, move |_, cx| {
                                    let _ = this.update(cx, |b, cx| {
                                        match b.locate_upgrade_package(&mf.filename) {
                                            Some(pkg) => match lanzone_core::upgrade::apply_upgrade(&mf, &pkg) {
                                                Ok(msg) => {
                                                    b.notify(msg, ToastTone::Success);
                                                    let _ = b.settings.save(&b.settings_path);
                                                    cx.notify();
                                                    // 给 toast 留一拍，然后交给更新脚本重启
                                                    std::thread::sleep(std::time::Duration::from_millis(600));
                                                    std::process::exit(0);
                                                }
                                                Err(e) => b.notify(format!("升级校验失败: {e}"), ToastTone::Error),
                                            },
                                            None => b.notify(
                                                format!("未找到升级包 {}（请先接收对方发送的文件）", mf.filename),
                                                ToastTone::Warn,
                                            ),
                                        }
                                    });
                                }),
                            )
                    }))
                })
                // 个人资料与头像
                .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child("个人名片与头像"))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(theme::avatar(avatar_path.as_deref(), &self.settings.nickname, p.accent, 56.0, dark))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1p5()
                                .child(theme::btn("avatar-pick", "选择头像图片…", theme::ButtonKind::Primary, dark, {
                                    let this = this.clone();
                                    move |_, cx| {
                                        let _ = this.update(cx, |b, cx| b.choose_avatar(cx));
                                    }
                                }))
                                .child(theme::btn("avatar-reset", "恢复默认", theme::ButtonKind::Ghost, dark, {
                                    let this = this.clone();
                                    move |_, cx| {
                                        let _ = this.update(cx, |b, cx| {
                                            b.settings.avatar_path = None;
                                            let _ = std::fs::remove_file(b.settings.avatar_file());
                                            b.settings.save(&b.settings_path);
                                            b.publish_profile();
                                            b.notify("已恢复默认头像", ToastTone::Success);
                                            cx.notify();
                                        });
                                    }
                                })),
                        ),
                )
                .child(div().text_xs().text_color(rgb(p.muted)).child("我的昵称"))
                .child(inputs.nickname.clone())
                .child(div().text_xs().text_color(rgb(p.muted)).child("个性签名"))
                .child(inputs.signature.clone())
                .child(theme::btn("profile-apply", "立即同步名片", theme::ButtonKind::Active, dark, {
                    let this = this.clone();
                    move |window, cx| {
                        let _ = this.update(cx, |b, cx| {
                            if let Some(inp) = b.settings_inputs.as_ref() {
                                let nick = inp.nickname.read(cx).text().trim().to_string();
                                let sig = inp.signature.read(cx).text().trim().to_string();
                                if !nick.is_empty() { b.settings.nickname = nick; }
                                b.settings.signature = sig;
                                b.settings.save(&b.settings_path);
                                b.publish_profile();
                                b.notify("名片已同步给在线邻居", ToastTone::Success);
                            }
                            let _ = window;
                            cx.notify();
                        });
                    }
                }))
                // 音视频设备
                .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child("🎙️ 语音与摄像头设备"))
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(p.muted))
                        .child("点击设备标签即刻切换（下次通话生效）；无音频设备时不会导致通话失败。"),
                )
                .child(div().text_xs().text_color(rgb(p.muted)).child("麦克风"))
                .child(inputs.audio_input.clone())
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_1()
                        .child({
                            let this = this.clone();
                            theme::btn("mic-auto", "自动", if audio_in.is_none() { theme::ButtonKind::Active } else { theme::ButtonKind::Ghost }, dark, move |_, cx| {
                                let _ = this.update(cx, |b, cx| { b.settings.audio_input = None; b.settings.save(&b.settings_path); cx.notify(); });
                            })
                        })
                        .children(inputs.audio_inputs.iter().enumerate().map(|(idx, name)| {
                            let active = audio_in.as_deref() == Some(name.as_str());
                            let this = this.clone();
                            let n = name.clone();
                            theme::btn(&format!("mic-{idx}"), name,
                                if active { theme::ButtonKind::Active } else { theme::ButtonKind::Ghost }, dark,
                                move |_, cx| {
                                    let _ = this.update(cx, |b, cx| { b.settings.audio_input = Some(n.clone()); b.settings.save(&b.settings_path); cx.notify(); });
                                })
                        })),
                )
                .child(div().text_xs().text_color(rgb(p.muted)).child("扬声器"))
                .child(inputs.audio_output.clone())
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_1()
                        .child({
                            let this = this.clone();
                            theme::btn("spk-auto", "自动", if audio_out.is_none() { theme::ButtonKind::Active } else { theme::ButtonKind::Ghost }, dark, move |_, cx| {
                                let _ = this.update(cx, |b, cx| { b.settings.audio_output = None; b.settings.save(&b.settings_path); cx.notify(); });
                            })
                        })
                        .children(inputs.audio_outputs.iter().enumerate().map(|(idx, name)| {
                            let active = audio_out.as_deref() == Some(name.as_str());
                            let this = this.clone();
                            let n = name.clone();
                            theme::btn(&format!("spk-{idx}"), name,
                                if active { theme::ButtonKind::Active } else { theme::ButtonKind::Ghost }, dark,
                                move |_, cx| {
                                    let _ = this.update(cx, |b, cx| { b.settings.audio_output = Some(n.clone()); b.settings.save(&b.settings_path); cx.notify(); });
                                })
                        })),
                )
                .child(div().text_xs().text_color(rgb(p.muted)).child("摄像头"))
                .child(inputs.camera_device.clone())
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_1()
                        .child({
                            let this = this.clone();
                            theme::btn("cam-auto", "自动", if cam.is_none() { theme::ButtonKind::Active } else { theme::ButtonKind::Ghost }, dark, move |_, cx| {
                                let _ = this.update(cx, |b, cx| { b.settings.camera_device = None; b.settings.save(&b.settings_path); cx.notify(); });
                            })
                        })
                        .children(inputs.cameras.iter().enumerate().map(|(idx, name)| {
                            let active = cam.as_deref() == Some(name.as_str());
                            let this = this.clone();
                            let n = name.clone();
                            theme::btn(&format!("cam-{idx}"), name,
                                if active { theme::ButtonKind::Active } else { theme::ButtonKind::Ghost }, dark,
                                move |_, cx| {
                                    let _ = this.update(cx, |b, cx| { b.settings.camera_device = Some(n.clone()); b.settings.save(&b.settings_path); cx.notify(); });
                                })
                        })),
                )
                .when_some(self.audio_notice.clone(), |d, notice| {
                    d.child(
                        div()
                            .text_xs()
                            .text_color(rgb(p.amber))
                            .child(notice),
                    )
                })
                // Zone 与存储
                .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child("Zone 与传输"))
                .child(div().text_xs().text_color(rgb(p.muted))
                    .child("发现网络（多网卡时指定局域网，避免广播走虚拟网卡；需重启生效）"))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_1()
                        .child({
                            let this = this.clone();
                            theme::btn("net-auto", "自动（全部网卡）",
                                if self.settings.network_interface.is_none() { theme::ButtonKind::Active } else { theme::ButtonKind::Ghost },
                                dark, move |_, cx| {
                                    let _ = this.update(cx, |b, cx| {
                                        b.settings.network_interface = None;
                                        b.settings.save(&b.settings_path);
                                        b.notify("发现网络已设为自动（全部网卡），点击「保存并重启生效」应用", ToastTone::Info);
                                        cx.notify();
                                    });
                                })
                        })
                        .children(inputs.interfaces.iter().enumerate().map(|(idx, iface)| {
                            let ip = iface.ip.to_string();
                            let active = self.settings.network_interface.as_deref() == Some(ip.as_str());
                            let label = if iface.name.is_empty() {
                                ip.clone()
                            } else {
                                format!("{} · {}", iface.name, ip)
                            };
                            let hint = iface.label();
                            let this = this.clone();
                            theme::btn(&format!("net-{idx}"), &label,
                                if active { theme::ButtonKind::Active } else { theme::ButtonKind::Ghost },
                                dark, move |_, cx| {
                                    let _ = this.update(cx, |b, cx| {
                                        b.settings.network_interface = Some(ip.clone());
                                        b.settings.save(&b.settings_path);
                                        b.notify(format!("已选 {hint}；点击「保存并重启生效」应用"), ToastTone::Info);
                                        cx.notify();
                                    });
                                })
                        })),
                )
                .child(div().text_xs().text_color(rgb(p.muted)).child("Zone 名称（需重启生效）"))
                .child(inputs.zone_name.clone())
                .child(theme::btn(
                    "set-mdns",
                    if self.settings.enable_mdns { "📡 mDNS 兜底发现: 已开启" } else { "📡 mDNS 兜底发现: 已关闭" },
                    if self.settings.enable_mdns { theme::ButtonKind::Active } else { theme::ButtonKind::Secondary },
                    dark, {
                        let this = this.clone();
                        move |_, cx| {
                            let _ = this.update(cx, |b, cx| {
                                b.settings.enable_mdns = !b.settings.enable_mdns;
                                b.settings.save(&b.settings_path);
                                b.notify("广播被禁但组播可用的网络可走 mDNS 发现；点击「保存并重启生效」应用", ToastTone::Info);
                                cx.notify();
                            });
                        }
                    })
                )
                .child(div().text_xs().text_color(rgb(p.muted)).child("Zone Token（永不明文传输，需重启生效）"))
                .child(inputs.zone_token.clone())
                .child(div().text_xs().text_color(rgb(p.muted)).child("接收保存目录"))
                .child(inputs.save_root.clone())
                .child(div().text_xs().text_color(rgb(p.muted)).child("传输模式：quic / tcp（需重启生效）"))
                .child(inputs.transport_mode.clone())
                .child(theme::btn("settings-save-restart", "保存并重启生效", theme::ButtonKind::Primary, dark, {
                    let this = this.clone();
                    move |_, cx| {
                        let _ = this.update(cx, |b, cx| b.save_settings_and_restart(cx));
                    }
                }))
                .when(!self.settings.blacklist.is_empty(), |d| {
                    d.child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child("🚫 黑名单"))
                     .child(
                        div().flex().flex_wrap().gap_1()
                            .children(self.settings.blacklist.clone().into_iter().enumerate().map(|(idx, id)| {
                                let this = this.clone();
                                let label = format!("解除 {}", &id[..id.len().min(8)]);
                                theme::btn(&format!("unblock-{idx}"), &label, theme::ButtonKind::Secondary, dark, move |_, cx| {
                                    let _ = this.update(cx, |b, cx| {
                                        let _ = b.cmd_tx.try_send(UiCommand::UnblockPeer { node_id: id.clone() });
                                        b.settings.blacklist.retain(|x| x != &id);
                                        b.notify("已解除拉黑", ToastTone::Success);
                                        cx.notify();
                                    });
                                })
                            })),
                    )
                })
                // 手动添加邻居：广播被路由器/防火墙抑制时的兜底发现
                .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child("🛰 手动添加邻居（广播被禁时兜底）"))
                .child(inputs.manual_peer.clone())
                .child(
                    div().flex().flex_wrap().gap_1()
                        .child(theme::btn("manual-peer-add", "➕ 添加", theme::ButtonKind::Primary, dark, {
                            let this = this.clone();
                            let cmd = cmd.clone();
                            move |_, cx| {
                                let _ = this.update(cx, |b, cx| {
                                    let Some(inputs) = b.settings_inputs.as_ref() else { return };
                                    let addr = inputs.manual_peer.read(cx).text().trim().to_string();
                                    if addr.is_empty() {
                                        b.notify("请输入邻居地址（IP 或 IP:端口）", ToastTone::Warn);
                                        cx.notify();
                                        return;
                                    }
                                    let _ = cmd.try_send(UiCommand::AddManualPeer { addr: addr.clone() });
                                    if !b.settings.manual_peers.contains(&addr) {
                                        b.settings.manual_peers.push(addr.clone());
                                        b.settings.save(&b.settings_path);
                                    }
                                    b.notify(format!("已向 {addr} 单播 HELLO，等待 Zone 认证"), ToastTone::Info);
                                    cx.notify();
                                });
                            }
                        }))
                        .children(self.settings.manual_peers.clone().into_iter().enumerate().map(|(idx, addr)| {
                            let this = this.clone();
                            theme::btn(&format!("manual-peer-del-{idx}"), &format!("移除 {addr}"), theme::ButtonKind::Secondary, dark, move |_, cx| {
                                let _ = this.update(cx, |b, cx| {
                                    b.settings.manual_peers.retain(|x| x != &addr);
                                    b.settings.save(&b.settings_path);
                                    b.notify("已移除手动邻居（重启后不再单播）", ToastTone::Info);
                                    cx.notify();
                                });
                            })
                        })),
                )
                .child(div().text_xs().text_color(rgb(p.muted)).child("添加立即生效；列表随服务启动自动单播，移除项重启后不再单播"))
                .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child("接收策略"))
                .children([
                    ("直接接收", ReceiveMode::AutoAccept),
                    ("询问确认", ReceiveMode::Ask),
                    ("另存为", ReceiveMode::SaveAsDialog),
                    ("拒绝全部", ReceiveMode::RejectAll),
                ]
                .into_iter()
                .enumerate()
                .map(|(idx, (label, value))| {
                    let active = mode == value;
                    let cmd = cmd.clone();
                    let this = this.clone();
                    theme::btn(&format!("recv-{idx}"), label,
                        if active { theme::ButtonKind::Active } else { theme::ButtonKind::Secondary }, dark,
                        move |_, cx| {
                            let _ = cmd.try_send(UiCommand::SetReceiveMode(value));
                            let _ = this.update(cx, |b, cx| {
                                b.settings.receive_mode = value;
                                b.settings.save(&b.settings_path);
                                cx.notify();
                            });
                        })
                }))
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(p.muted))
                        .child(format!("我的 ID: {}", &self.my_id)),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(p.muted))
                        .child(format!("Zone ID: {}", &self.zone_id)),
                ),
        )
    }

    /// 程序内版本说明与版次管理面板。
    fn render_version(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        if !self.show_version {
            return None;
        }
        let p = theme::palette(self.settings.theme_mode != "light");
        let dark = self.settings.theme_mode != "light";
        let this = cx.entity();
        let history = lanzone_ui_api::version::release_history();
        let current = lanzone_ui_api::version::APP_VERSION;
        let build = lanzone_ui_api::version::BUILD_CODE;
        let seen = self.settings.version_seen == current;
        Some(
            div()
                .id("version-panel")
                .absolute()
                .left(px(20.))
                .top(px(16.))
                .w(px(520.))
                .max_h(px(620.))
                .overflow_y_scroll()
                .p_5()
                .rounded_2xl()
                .bg(rgb(p.panel))
                .border_1()
                .border_color(rgb(p.border))
                .shadow_xl()
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    div().flex().items_center().justify_between()
                        .child(div().text_lg().font_weight(FontWeight::SEMIBOLD)
                            .child("ℹ️ 版本说明与版次管理"))
                        .child(theme::btn("version-close", "✕", theme::ButtonKind::Ghost, dark, {
                            let this = this.clone();
                            move |_, cx| {
                                let _ = this.update(cx, |b, cx| {
                                    b.show_version = false;
                                    b.settings.version_seen = lanzone_ui_api::version::APP_VERSION.into();
                                    b.settings.save(&b.settings_path);
                                    cx.notify();
                                });
                            }
                        })),
                )
                .child(
                    div().p_3().rounded_xl().bg(rgb(p.canvas))
                        .flex().flex_col().gap_1()
                        .child(div().text_base().font_weight(FontWeight::SEMIBOLD)
                            .child(format!("LanZone v{current} · build {build}")))
                        .child(div().text_xs().text_color(rgb(p.muted))
                            .child("无服务器全 P2P 局域网文件分享与协作软件 · 支持 Windows / Linux / Android"))
                        .child(div().text_xs().text_color(rgb(if seen { p.green } else { p.accent }))
                            .child(if seen { "✅ 已阅读当前版本说明" } else { "🆕 新版本说明，请查看下方更新内容" })),
                )
                .children(history.iter().map(|note| {
                    div().p_3().rounded_xl().bg(rgb(p.canvas))
                        .border_1().border_color(rgb(p.border))
                        .flex().flex_col().gap_1()
                        .child(
                            div().flex().items_center().justify_between()
                                .child(div().text_sm().font_weight(FontWeight::SEMIBOLD)
                                    .child(format!("v{} · {}", note.version, note.date)))
                                .when(note.version == current, |d| {
                                    d.child(div().px_2().py_0p5().rounded_full()
                                        .bg(theme::rgba_from_rgb(p.accent, 0.18))
                                        .text_xs().text_color(rgb(p.accent))
                                        .child("当前版本"))
                                }),
                        )
                        .child(div().text_sm().text_color(rgb(p.accent)).child(note.title.clone()))
                        .children(note.changes.iter().map(|c| {
                            div().text_xs().text_color(rgb(p.text)).child(format!("• {c}"))
                        }))
                }))
                .child(
                    div().flex().gap_2()
                        .child(theme::btn("version-export", "导出版本说明到 LanZoneData", theme::ButtonKind::Secondary, dark, {
                            let this = this.clone();
                            move |_, cx| {
                                let _ = this.update(cx, |b, cx| {
                                    let text = lanzone_ui_api::version::version_notes_text();
                                    let path = AppSettings::base_dir().join("VERSIONS.txt");
                                    match std::fs::write(&path, text) {
                                        Ok(()) => b.notify(format!("已导出到 {}", path.display()), ToastTone::Success),
                                        Err(e) => b.notify(format!("导出失败: {e}"), ToastTone::Error),
                                    }
                                    cx.notify();
                                });
                            }
                        }))
                        .child(theme::btn("version-ack", "标记已读", theme::ButtonKind::Primary, dark, {
                            let this = this.clone();
                            move |_, cx| {
                                let _ = this.update(cx, |b, cx| {
                                    b.settings.version_seen = lanzone_ui_api::version::APP_VERSION.into();
                                    b.settings.save(&b.settings_path);
                                    b.show_version = false;
                                    cx.notify();
                                });
                            }
                        })),
                ),
        )
    }

    fn render_profile_menu(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let menu = self.profile_menu?;
        let p = theme::palette(self.settings.theme_mode != "light");
        let dark = self.settings.theme_mode != "light";
        let this = cx.entity();
        let close = {
            let this = this.clone();
            move |_: &MouseDownEvent, _: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |b, cx| { b.profile_menu = None; cx.notify(); });
            }
        };
        let close_right = {
            let this = this.clone();
            move |_: &MouseDownEvent, _: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |b, cx| { b.profile_menu = None; cx.notify(); });
            }
        };
        fn item(
            id: &str,
            label: &str,
            kind: theme::ButtonKind,
            dark: bool,
            board: Entity<OrbBoard>,
            action: impl Fn(&mut OrbBoard, &mut Context<OrbBoard>) + 'static,
        ) -> Stateful<Div> {
            theme::btn(id, label, kind, dark, move |_, cx| {
                let _ = board.update(cx, |b, cx| {
                    b.profile_menu = None;
                    action(b, cx);
                });
            })
        }

        Some(
            div()
                .id("profile-menu-overlay")
                .absolute()
                .left(px(0.))
                .top(px(0.))
                .size_full()
                .on_mouse_down(MouseButton::Left, close)
                .on_mouse_down(MouseButton::Right, close_right)
                .child(
                    div()
                        .id("profile-menu")
                        .absolute()
                        .left(menu.x)
                        .top(menu.y)
                        .w(px(220.))
                        .p_1p5()
                        .rounded_xl()
                        .bg(rgb(p.panel))
                        .border_1()
                        .border_color(rgb(p.accent))
                        .shadow_xl()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(
                            div()
                                .px_2p5()
                                .py_1()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(p.accent))
                                .child("👤 我的状态与名片"),
                        )
                        .children([
                            ("online", "🟢 在线"),
                            ("away", "🟡 离开"),
                            ("busy", "🔴 忙碌"),
                            ("dnd", "🟣 勿扰"),
                            ("invisible", "👻 隐身（别人看不到我）"),
                        ]
                        .into_iter()
                        .enumerate()
                        .map(|(idx, (status, label))| {
                            let active = self.settings.online_status == status;
                            item(&format!("prof-status-{idx}"), label,
                                if active { theme::ButtonKind::Active } else { theme::ButtonKind::Ghost },
                                dark, this.clone(), move |b, cx| {
                                    b.settings.online_status = status.into();
                                    b.settings.save(&b.settings_path);
                                    b.publish_profile();
                                    b.notify(format!("状态已切换为 {}", label), ToastTone::Success);
                                    cx.notify();
                                })
                        }))
                        .child(item("prof-avatar", "🖼️ 更换头像", theme::ButtonKind::Secondary, dark, this.clone(), |b, cx| {
                            b.choose_avatar(cx);
                        }))
                        .child(item("prof-settings", "⚙️ 昵称 / 签名 / 全部设置", theme::ButtonKind::Secondary, dark, this.clone(), |b, cx| {
                            b.show_settings = true;
                            b.show_panel = None;
                            cx.notify();
                        })),
                ),
        )
    }

    fn render_context_menu(
        &self,
        canvas: (Pixels, Pixels),
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let menu = self.context_menu.clone()?;
        let p = theme::palette(self.settings.theme_mode != "light");
        let dark = self.settings.theme_mode != "light";
        let this = cx.entity();
        let cmd = self.cmd_tx.clone();
        let peer = menu.peer_id.clone();
        let nick = menu.nickname.clone();
        let menu_w = px(206.);
        let menu_h = px(400.);
        let left = menu.x.min((canvas.0 - menu_w).max(px(0.)));
        let top = menu.y.min((canvas.1 - menu_h).max(px(0.)));

        let close = {
            let this = this.clone();
            move |_: &MouseDownEvent, _: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |b, cx| { b.context_menu = None; cx.notify(); });
            }
        };
        let close_right = {
            let this = this.clone();
            move |_: &MouseDownEvent, _: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |b, cx| { b.context_menu = None; cx.notify(); });
            }
        };

        Some(
            div()
                .id("ctx-menu-overlay")
                .absolute()
                .left(px(0.))
                .top(px(0.))
                .size_full()
                .on_mouse_down(MouseButton::Left, close)
                .on_mouse_down(MouseButton::Right, close_right)
                .child(
                    div()
                        .id("ctx-menu")
                        .absolute()
                        .left(left)
                        .top(top)
                        .w(menu_w)
                        .p_1p5()
                        .rounded_xl()
                        .bg(rgb(p.panel))
                        .border_1()
                        .border_color(rgb(p.accent))
                        .shadow_xl()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(
                            div()
                                .px_2p5()
                                .py_1()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(p.accent))
                                        .child(format!("⚡ {nick}")),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(p.muted))
                                        .child("快捷操作"),
                                ),
                        )
                        .child(menu_item("ctx-chat", "💬 打开对话", dark, this.clone(), {
                            let peer = peer.clone();
                            move |b, cx| { b.open_chat(&peer, cx); }
                        }))
                        .child(menu_item("ctx-file", "📁 发送文件…", dark, this.clone(), {
                            let peer = peer.clone();
                            let cmd = cmd.clone();
                            move |b, cx| {
                                if let Some(path) = lanzone_platform::pick_file() {
                                    let _ = cmd.try_send(UiCommand::SendPath {
                                        peer: peer.clone(),
                                        path,
                                    });
                                    b.notify(format!("正在向 {} 发送文件…", b.nickname_of(&peer)), ToastTone::Info);
                                }
                                cx.notify();
                            }
                        }))
                        .child(menu_item("ctx-folder", "📂 发送文件夹…", dark, this.clone(), {
                            let peer = peer.clone();
                            let cmd = cmd.clone();
                            move |b, cx| {
                                if let Some(path) = lanzone_platform::pick_folder() {
                                    let _ = cmd.try_send(UiCommand::SendPath {
                                        peer: peer.clone(),
                                        path,
                                    });
                                    b.notify(format!("正在向 {} 发送文件夹…", b.nickname_of(&peer)), ToastTone::Info);
                                }
                                cx.notify();
                            }
                        }))
                        .child(menu_item("ctx-shot", "📷 截图发送", dark, this.clone(), {
                            let peer = peer.clone();
                            let cmd = cmd.clone();
                            move |b, cx| {
                                let dir = AppSettings::base_dir().join("screenshots");
                                match lanzone_platform::screen::capture_screenshot_file(&dir) {
                                    Ok(path) => {
                                        let _ = cmd.try_send(UiCommand::SendPath {
                                            peer: peer.clone(),
                                            path,
                                        });
                                        b.notify("已截图，正在发送…", ToastTone::Info);
                                    }
                                    Err(e) => b.notify(format!("截图失败: {e}"), ToastTone::Error),
                                }
                                cx.notify();
                            }
                        }))
                        .child(menu_item("ctx-audio", "🎙️ 语音通话", dark, this.clone(), {
                            let peer = peer.clone();
                            let cmd = cmd.clone();
                            move |b, cx| {
                                let _ = cmd.try_send(UiCommand::StartCall {
                                    peer: peer.clone(),
                                    video: false,
                                    screen_share: false,
                                });
                                b.notify(format!("正在呼叫 {}…", b.nickname_of(&peer)), ToastTone::Info);
                                cx.notify();
                            }
                        }))
                        .child(menu_item("ctx-video", "🎥 视频通话", dark, this.clone(), {
                            let peer = peer.clone();
                            let cmd = cmd.clone();
                            move |b, cx| {
                                let _ = cmd.try_send(UiCommand::StartCall {
                                    peer: peer.clone(),
                                    video: true,
                                    screen_share: false,
                                });
                                b.notify(format!("正在呼叫 {}（视频）…", b.nickname_of(&peer)), ToastTone::Info);
                                cx.notify();
                            }
                        }))
                        .child(menu_item("ctx-screen", "🖥️ 共享屏幕", dark, this.clone(), {
                            let peer = peer.clone();
                            let cmd = cmd.clone();
                            move |b, cx| {
                                let _ = cmd.try_send(UiCommand::StartCall {
                                    peer: peer.clone(),
                                    video: false,
                                    screen_share: true,
                                });
                                b.notify(format!("正在与 {} 建立屏幕共享…", b.nickname_of(&peer)), ToastTone::Info);
                                cx.notify();
                            }
                        }))
                        .child(menu_item("ctx-hand", "✋ 举手 / 白板", dark, this.clone(), {
                            let peer = peer.clone();
                            let cmd = cmd.clone();
                            move |b, cx| {
                                if let Some(handle) = b.call_windows.get(&peer).cloned() {
                                    let _ = handle.update(cx, |call, cx| call.show_whiteboard(true, cx));
                                    if let Some(chat) = b.chat_windows.get(&peer).cloned() {
                                        b.bring_front(&chat, cx);
                                    }
                                    b.notify("已在本对话窗口打开白板，可直接书写", ToastTone::Info);
                                } else {
                                    let _ = cmd.try_send(UiCommand::StartCall {
                                        peer: peer.clone(),
                                        video: false,
                                        screen_share: false,
                                    });
                                    b.notify("正在发起通话，可在通话窗口举手 / 使用白板", ToastTone::Info);
                                }
                                cx.notify();
                            }
                        }))
                        .child(menu_item("ctx-peer-edit", "✏️ 备注 / 分组", dark, this.clone(), {
                            let peer = peer.clone();
                            move |b, cx| {
                                let note = b.settings.peer_notes.get(&peer).cloned().unwrap_or_default();
                                let group = b.settings.peer_groups.get(&peer).cloned().unwrap_or_default();
                                b.show_peer_editor = Some(peer.clone());
                                let note_input = b.peer_note_input.clone();
                                let group_input = b.peer_group_input.clone();
                                let _ = note_input.update(cx, |inp, cx| inp.set_text_silent(note, cx));
                                let _ = group_input.update(cx, |inp, cx| inp.set_text_silent(group, cx));
                            }
                        }))
                        .child({
                            let blocked = self.settings.blacklist.contains(&peer);
                            let cmd = cmd.clone();
                            menu_item("ctx-block",
                                if blocked { "✅ 解除拉黑" } else { "🚫 拉入黑名单" },
                                dark, this.clone(), move |b, cx| {
                                if blocked {
                                    let _ = cmd.try_send(UiCommand::UnblockPeer { node_id: peer.clone() });
                                    b.settings.blacklist.retain(|id| id != &peer);
                                    b.notify("已解除拉黑", ToastTone::Success);
                                } else {
                                    let _ = cmd.try_send(UiCommand::BlockPeer { node_id: peer.clone() });
                                    b.settings.blacklist.push(peer.clone());
                                    b.peers.retain(|p| p.node_id != peer);
                                    b.chat_windows.remove(&peer);
                                    b.call_windows.remove(&peer);
                                    b.notify("已拉入黑名单，不再接收其消息与文件", ToastTone::Warn);
                                }
                                b.settings.save(&b.settings_path);
                                cx.notify();
                            })
                        }),
                ),
        )
    }

    /// 会议邀请确认条：必须显式点击「同意加入」或「拒绝」，不自动入会。
    fn render_meeting_invites(&self, cx: &mut Context<Self>) -> Option<Div> {
        let invite = self.meeting_invites.values().next()?.clone();
        let p = theme::palette(self.settings.theme_mode != "light");
        let dark = self.settings.theme_mode != "light";
        let this = cx.entity();
        let cmd = self.cmd_tx.clone();
        let title = invite.title.clone();
        let host_nick = self.nickname_of(&invite.host);
        let count = invite.members.len();
        let mid = invite.meeting_id.clone();
        let mid_decline = mid.clone();
        let host = invite.host.clone();
        let members = invite.members.clone();
        Some(
            div()
                .absolute()
                .left(px(18.))
                .top(px(TOPBAR_H + 12.0))
                .w(px(380.))
                .p_4()
                .rounded_2xl()
                .bg(rgb(p.panel))
                .border_1()
                .border_color(rgb(p.accent))
                .shadow_xl()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!("📞 {host_nick} 邀请你加入会议「{title}」")),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(p.muted))
                        .child(format!("{count} 位成员 · 会议默认自带语音与白板")),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .justify_end()
                        .child(theme::btn("mtg-invite-decline", "拒绝", theme::ButtonKind::Danger, dark, {
                            let this = this.clone();
                            let cmd = cmd.clone();
                            move |_, cx| {
                                let _ = this.update(cx, |b, _| { b.meeting_invites.remove(&mid_decline); });
                                let _ = cmd.try_send(UiCommand::DeclineMeeting {
                                    meeting_id: mid_decline.clone(),
                                    reason: "用户拒绝".into(),
                                });
                            }
                        }))
                        .child(theme::btn("mtg-invite-accept", "同意加入", theme::ButtonKind::Primary, dark, {
                            move |_, cx| {
                                let _ = cmd.try_send(UiCommand::JoinMeeting { meeting_id: mid.clone() });
                                let _ = this.update(cx, |b, cx| {
                                    b.meeting_invites.remove(&mid);
                                    b.joined_meetings.insert(mid.clone());
                                    b.meeting_closed.remove(&mid);
                                    b.open_meeting(&mid, &title, &host, members.clone(), None, &host, cx);
                                });
                            }
                        })),
                ),
        )
    }

    fn render_toast(&self, cx: &mut Context<Self>) -> Option<gpui::AnimationElement<Stateful<Div>>> {
        let toast = self.toast.clone()?;
        let p = theme::palette(self.settings.theme_mode != "light");
        let color = match toast.tone {
            ToastTone::Info => p.accent,
            ToastTone::Success => p.green,
            ToastTone::Warn => p.amber,
            ToastTone::Error => p.red,
        };
        let this = cx.entity();
        let pulse = Animation::new(Duration::from_millis(1500))
            .repeat()
            .with_easing(ease_in_out)
            .with_max_fps(24.0);
        Some(
            div()
                .id("toast-banner")
                .absolute()
                .left(px(248.))
                .bottom(px(44.))
                .max_w(px(520.))
                .px_4()
                .py_2p5()
                .rounded_xl()
                .bg(rgb(p.panel))
                .border_1()
                .border_color(rgb(color))
                .shadow_lg()
                .flex()
                .items_center()
                .gap_2()
                .with_animation(
                    ElementId::Name(SharedString::from("toast-pulse")),
                    pulse,
                    move |d, t| {
                        let w = (t * std::f32::consts::PI * 2.0).sin().abs();
                        d.border_color(theme::rgba_from_rgb(color, 0.45 + 0.55 * w))
                    },
                )
                .child(div().size(px(8.)).rounded_full().bg(rgb(color)))
                .child(div().text_sm().text_color(rgb(p.text)).child(toast.text.clone()))
                .child(theme::btn("toast-dismiss", "✕", theme::ButtonKind::Ghost, self.settings.theme_mode != "light", {
                    move |_, cx| {
                        let _ = this.update(cx, |b, cx| { b.toast = None; cx.notify(); });
                    }
                })),
        )
    }
}

fn content_title(board: &OrbBoard) -> &'static str {
    if board.show_version {
        "版本说明"
    } else if board.show_settings {
        "设置"
    } else if board.show_meetings {
        "多人会议"
    } else {
        match board.show_panel {
            Some(ExtrasPanel::GroupChat) => "群聊管理",
            Some(ExtrasPanel::Broadcast) => "全员广播",
            Some(ExtrasPanel::Media) => "媒体库",
            Some(ExtrasPanel::Guest) => "访客二维码",
            Some(ExtrasPanel::Diagnostics) => "诊断与限速",
            None => "邻居广场",
        }
    }
}

impl Render for OrbBoard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.show_settings && self.settings_inputs.is_none() {
            self.ensure_settings_inputs(window, cx);
        }
        let p = theme::palette(self.settings.theme_mode != "light");
        let dark = self.settings.theme_mode != "light";
        let canvas = Self::canvas_size(window);
        let this = cx.entity();
        let cmd = self.cmd_tx.clone();
        let mode = self.settings.receive_mode;
        let view_mode = self.view_mode;
        let search = self.search_input.read(cx).text().to_lowercase();
        let mut peers: Vec<PeerOrb> = self.peers.iter()
            .filter(|p| search.is_empty() || p.nickname.to_lowercase().contains(&search) || p.os.to_lowercase().contains(&search))
            .cloned()
            .collect();
        for p in &mut peers {
            p.last_chat_ts = self.last_chat.get(&p.node_id).copied().unwrap_or(0).max(p.last_chat_ts);
        }
        sort_peers(
            &mut peers,
            ListSort::parse(&self.settings.list_sort),
            &self.last_chat,
            &self.settings.peer_notes,
        );
        // 按自定义分组展示邻居列表（飞秋式分组管理）
        let mut group_names: Vec<String> = vec!["我的好友".into()];
        for p in &peers {
            let g = self.settings.peer_groups.get(&p.node_id)
                .filter(|s| !s.trim().is_empty())
                .cloned()
                .unwrap_or_else(|| "我的好友".into());
            if !group_names.contains(&g) {
                group_names.push(g);
            }
        }
        for g in &self.settings.custom_groups {
            if !group_names.contains(g) {
                group_names.push(g.clone());
            }
        }
        let mut grouped_rows: Vec<gpui::AnyElement> = Vec::new();
        for g in &group_names {
            let members: Vec<&PeerOrb> = peers.iter().filter(|p| {
                self.settings.peer_groups.get(&p.node_id)
                    .filter(|s| !s.trim().is_empty())
                    .cloned()
                    .unwrap_or_else(|| "我的好友".into()) == *g
            }).collect();
            if members.is_empty() {
                continue;
            }
            grouped_rows.push(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_2()
                    .pt_1()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(p.accent))
                    .child(format!("▾ {g} ({})", members.len()))
                    .into_any_element(),
            );
            for (idx, peer) in members.iter().enumerate() {
                grouped_rows.push(self.render_peer_row(peer, idx, cx).into_any_element());
            }
        }
        let attention = self.attention;
        let win_ctrl = |area: WindowControlArea, symbol: &'static str, danger: bool| {
            let hover_bg = if danger { rgb(p.red) } else { rgb(p.hover) };
            div()
                .w(px(40.))
                .h(px(58.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(rgb(p.muted))
                .cursor_pointer()
                .window_control_area(area)
                .hover(move |s| s.bg(hover_bg).text_color(rgb(0xffffff)))
                .child(symbol)
        };

        let root = div()
            .size_full()
            .flex()
            .bg(rgb(p.bg))
            .text_color(rgb(p.text))
            .child(self.render_sidebar(cx))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .min_w(px(0.))
                    .child(
                        div()
                            .h(px(58.))
                            .flex_none()
                            .pl_5()
                            .flex()
                            .items_center()
                            .bg(rgb(p.panel))
                            .border_b_1()
                            .border_color(rgb(p.border))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .window_control_area(WindowControlArea::Drag)
                                    .child(
                                        theme::bitmap(
                                            include_bytes!("../../../assets/icon/tray-32.png").to_vec(),
                                            gpui::ImageFormat::Png,
                                        )
                                        .size(px(22.)),
                                    )
                                    .child(
                                        div()
                                            .text_base()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(format!("{} · {}", self.settings.zone_name, content_title(self))),
                                    )
                                    .child(
                                        div()
                                            .px_2()
                                            .py_0p5()
                                            .rounded_full()
                                            .bg(theme::rgba_from_rgb(p.green, 0.16))
                                            .text_xs()
                                            .text_color(rgb(p.green))
                                            .child(format!("{} 在线", self.peers.len())),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .h_full()
                                    .window_control_area(WindowControlArea::Drag),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .w(px(170.))
                                            .child(self.search_input.clone()),
                                    )
                                    .child(theme::btn("view-orbs", "● 小球",
                                        if view_mode == ViewMode::Orbs { theme::ButtonKind::Active } else { theme::ButtonKind::Ghost }, dark, {
                                            let this = this.clone();
                                            move |_, cx| {
                                                let _ = this.update(cx, |b, cx| { b.view_mode = ViewMode::Orbs; cx.notify(); });
                                            }
                                        }))
                                    .child(theme::btn("view-list", "☰ 列表",
                                        if view_mode == ViewMode::List { theme::ButtonKind::Active } else { theme::ButtonKind::Ghost }, dark, {
                                            let this = this.clone();
                                            move |_, cx| {
                                                let _ = this.update(cx, |b, cx| { b.view_mode = ViewMode::List; cx.notify(); });
                                            }
                                        }))
                                    .when(view_mode == ViewMode::List, |d| {
                                        d.child(theme::btn(
                                            "list-sort",
                                            &format!("⇅ {}", ListSort::parse(&self.settings.list_sort).label()),
                                            theme::ButtonKind::Secondary,
                                            dark,
                                            {
                                                let this = this.clone();
                                                move |_, cx| {
                                                    let _ = this.update(cx, |b, cx| {
                                                        let next = ListSort::parse(&b.settings.list_sort).next();
                                                        b.settings.list_sort = next.as_str().into();
                                                        b.settings.save(&b.settings_path);
                                                        cx.notify();
                                                    });
                                                }
                                            },
                                        ))
                                    })
                                    .child(div().w(px(8.)))
                                    .child(win_ctrl(WindowControlArea::Min, "─", false))
                                    .child(win_ctrl(WindowControlArea::Max, "□", false))
                                    .child(win_ctrl(WindowControlArea::Close, "✕", true)),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .relative()
                            .overflow_hidden()
                            .bg(rgb(p.canvas))
                            .on_file_drop_exit(cx.listener(|this, _, _, cx| {
                                this.drop_target = None;
                                cx.notify();
                            }))
                            .child(theme::ambient_glows(p, canvas.0 / px(1.0), canvas.1 / px(1.0)))
                            .when(view_mode == ViewMode::Orbs, |d| {
                                d.children(peers.iter().map(|peer| self.render_orb(peer, canvas, cx)))
                            })
                            .when(view_mode == ViewMode::List, |d| {
                                d.child(
                                    div()
                                        .id("peer-list")
                                        .absolute()
                                        .left(px(0.))
                                        .top(px(0.))
                                        .size_full()
                                        .p_5()
                                        .flex()
                                        .flex_col()
                                        .gap_2()
                                        .overflow_y_scroll()
                                        .children(grouped_rows),
                                )
                            })
                            .when(peers.is_empty(), |d| {
                                d.flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        theme::card(p)
                                            .p_6()
                                            .flex()
                                            .flex_col()
                                            .items_center()
                                            .gap_2()
                                            .child(
                                                svg()
                                                    .data(include_bytes!("../../../assets/icon/lanzone.svg"))
                                                    .w(px(64.))
                                                    .h(px(64.)),
                                            )
                                            .child(
                                                div()
                                                    .text_base()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .child("同一 Zone 内的邻居会自动出现在这里"),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(rgb(p.muted))
                                                    .child(format!("Zone ID: {}", &self.zone_id)),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(rgb(p.muted))
                                                    .child("提示：双击小球打开对话，拖文件到小球即可发送"),
                                            ),
                                    )
                            })
                            .children(self.render_group_drop_zone(canvas))
                            .children(self.render_extras_panel(cx))
                            .children(self.render_settings(cx))
                            .children(self.render_version(cx))
                            .children(self.render_meeting_invites(cx))
                            .children(self.render_toast(cx))
                            .children(self.render_context_menu(canvas, cx))
                            .children(self.render_profile_menu(cx))
                            .children(self.render_share_editor(cx))
                            .children(self.render_peer_editor(cx))
                            .children(self.render_transfer_bar(cx))
                            .when(!self.incoming.is_empty(), |d| {
                                d.child(
                                    div()
                                        .absolute()
                                        .right(px(18.))
                                        .bottom(px(44.))
                                        .w(px(320.))
                                        .p_4()
                                        .rounded_2xl()
                                        .bg(rgb(p.panel))
                                        .border_1()
                                        .border_color(rgb(p.accent))
                                        .shadow_xl()
                                        .flex()
                                        .flex_col()
                                        .gap_2()
                                        .children(self.incoming.iter().enumerate().map(|(idx, card)| {
                                            let tid = card.transfer_id.clone();
                                            let cmd = cmd.clone();
                                            let name = card.first_name.clone();
                                            div()
                                                .id(SharedString::from(format!("incoming-{idx}")))
                                                .flex()
                                                .flex_col()
                                                .gap_1p5()
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .child(format!("📥 {} 发来 {} 个文件", card.nickname, card.file_count)),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(rgb(p.muted))
                                                        .child(format!(
                                                            "{} · {} · {}",
                                                            name,
                                                            theme::format_bytes(card.total_size),
                                                            card.status
                                                        )),
                                                )
                                                .child(
                                                    div()
                                                        .flex()
                                                        .gap_1p5()
                                                        .child(theme::btn(&format!("inc-accept-{idx}"), "接收", theme::ButtonKind::Primary, dark, {
                                                            let tid = tid.clone();
                                                            let cmd = cmd.clone();
                                                            move |_, _| {
                                                                let _ = cmd.try_send(UiCommand::Decide {
                                                                    transfer_id: tid.clone(),
                                                                    accept: true,
                                                                    save_as: None,
                                                                });
                                                            }
                                                        }))
                                                        .child(theme::btn(&format!("inc-saveas-{idx}"), "另存为", theme::ButtonKind::Secondary, dark, {
                                                            let tid = tid.clone();
                                                            let cmd = cmd.clone();
                                                            move |_, _| {
                                                                if let Some(dir) = lanzone_platform::pick_save_dir() {
                                                                    let _ = cmd.try_send(UiCommand::Decide {
                                                                        transfer_id: tid.clone(),
                                                                        accept: true,
                                                                        save_as: Some(dir),
                                                                    });
                                                                }
                                                            }
                                                        }))
                                                        .child(theme::btn(&format!("inc-reject-{idx}"), "拒绝", theme::ButtonKind::Danger, dark, move |_, _| {
                                                            let _ = cmd.try_send(UiCommand::Decide {
                                                                transfer_id: tid.clone(),
                                                                accept: false,
                                                                save_as: None,
                                                            });
                                                        })),
                                                )
                                        })),
                                )
                            }),
                    )
                    .children(self.render_drag_overlay(cx))
                    .child(
                        div()
                            .h(px(32.))
                            .flex_none()
                            .px_5()
                            .flex()
                            .items_center()
                            .justify_between()
                            .bg(rgb(p.panel))
                            .border_t_1()
                            .border_color(rgb(p.border))
                            .text_xs()
                            .text_color(rgb(p.muted))
                            .child(format!(
                                "Zone {} · {} · 发现网络 {}",
                                &self.zone_id[..self.zone_id.len().min(8)],
                                mode_label(mode),
                                self.settings.network_interface.as_deref().unwrap_or("自动")
                            ))
                            .child("双击小球对话 · 右键小球快捷功能 · 拖文件到小球发送 · 单击右下角托盘唤出"),
                    ),
            )
            ;
        if attention {
            root.with_animation(
                ElementId::Name(SharedString::from("window-attention")),
                Animation::new(Duration::from_millis(1600))
                    .repeat()
                    .with_easing(ease_in_out)
                    .with_max_fps(20.0),
                move |el, t| {
                    let w = (t * std::f32::consts::PI * 2.0).sin().abs();
                    el.border_2().border_color(theme::rgba_from_rgb(p.accent, 0.15 + 0.75 * w))
                },
            )
            .into_any_element()
        } else {
            root.into_any_element()
        }
    }
}

/// 右键菜单项：点击时先收起菜单，再执行操作。
fn menu_item(
    id: &'static str,
    label: &'static str,
    dark: bool,
    board: Entity<OrbBoard>,
    action: impl Fn(&mut OrbBoard, &mut Context<OrbBoard>) + 'static,
) -> Stateful<Div> {
    theme::btn(id, label, theme::ButtonKind::Ghost, dark, move |_, cx| {
        let _ = board.update(cx, |b, cx| {
            b.context_menu = None;
            action(b, cx);
        });
    })
}

impl OrbBoard {
    /// 邻居备注名与分组编辑窗（飞秋式联系人管理）。
    fn render_peer_editor(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let peer = self.show_peer_editor.clone()?;
        let p = theme::palette(self.settings.theme_mode != "light");
        let dark = self.settings.theme_mode != "light";
        let this = cx.entity();
        let nick = self.nickname_of(&peer);
        let groups = self.settings.custom_groups.clone();
        let note_input = self.peer_note_input.clone();
        let group_input = self.peer_group_input.clone();

        Some(
            div()
                .id("peer-editor")
                .absolute()
                .right(px(18.))
                .top(px(16.))
                .w(px(340.))
                .p_4()
                .rounded_2xl()
                .bg(rgb(p.panel))
                .border_1()
                .border_color(rgb(p.accent))
                .shadow_xl()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(div().text_base().font_weight(FontWeight::SEMIBOLD).child(format!("✏️ 备注与分组 · {nick}")))
                        .child(theme::btn("peer-editor-close", "✕", theme::ButtonKind::Ghost, dark, {
                            let this = this.clone();
                            move |_, cx| {
                                let _ = this.update(cx, |b, cx| { b.show_peer_editor = None; cx.notify(); });
                            }
                        })),
                )
                .child(div().text_xs().text_color(rgb(p.muted)).child("备注名与分组仅保存在本机，不上传服务器。"))
                .child(div().text_xs().font_weight(FontWeight::SEMIBOLD).child("备注名"))
                .child(note_input.clone())
                .child(div().text_xs().font_weight(FontWeight::SEMIBOLD).child("分组名"))
                .child(group_input.clone())
                .when(!groups.is_empty(), |d| {
                    d.child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_1()
                            .children(groups.into_iter().map(|g| {
                                let this = this.clone();
                                let gi = group_input.clone();
                                let label = g.clone();
                                let val = g.clone();
                                theme::btn(&format!("peer-group-{g}"), &label, theme::ButtonKind::Ghost, dark, move |_, cx| {
                                    let gi = gi.clone();
                                    let val = val.clone();
                                    let _ = this.update(cx, |_, cx| {
                                        let _ = gi.update(cx, |inp, cx| inp.set_text_silent(val, cx));
                                    });
                                })
                            })),
                    )
                })
                .child(
                    div().flex().justify_end().gap_2()
                        .child(theme::btn("peer-editor-save", "保存", theme::ButtonKind::Primary, dark, {
                            let this = this.clone();
                            let peer = peer.clone();
                            let note_input = note_input.clone();
                            let group_input = group_input.clone();
                            move |_, cx| {
                                let note = note_input.read(cx).text().trim().to_string();
                                let group = group_input.read(cx).text().trim().to_string();
                                let _ = this.update(cx, |b, cx| {
                                    let _ = b.cmd_tx.try_send(UiCommand::SetPeerNote {
                                        node_id: peer.clone(), note: note.clone(),
                                    });
                                    let _ = b.cmd_tx.try_send(UiCommand::SetPeerGroup {
                                        node_id: peer.clone(), group: group.clone(),
                                    });
                                    if !note.is_empty() {
                                        if let Some(p) = b.peers.iter_mut().find(|p| p.node_id == peer) {
                                            p.nickname = note;
                                        }
                                    }
                                    if !group.is_empty() && !b.settings.custom_groups.contains(&group) {
                                        b.settings.custom_groups.push(group);
                                    }
                                    b.show_peer_editor = None;
                                    b.notify("备注与分组已保存", ToastTone::Success);
                                    cx.notify();
                                });
                            }
                        })),
                ),
        )
    }

    /// 传输进度条与「取消」按钮（飞秋式任务管理）。
    /// 画布左下角「拖入邻居建群」投放区，仅在群聊面板打开时显示。
    fn render_group_drop_zone(&self, canvas: (Pixels, Pixels)) -> Option<Stateful<Div>> {
        let bounds = self.group_drop_bounds(canvas)?;
        let p = theme::palette(self.settings.theme_mode != "light");
        let hover = self.group_drop_hover;
        let border = if hover { p.accent } else { p.border };
        let bg = if hover { theme::rgba_from_rgb(p.accent, 0.20) } else { rgb(p.panel) };
        let member_count = self.group_chats.iter()
            .find(|g| Some(g.id.as_str()) == self.active_group.as_deref())
            .map(|g| g.members.len())
            .unwrap_or(0);
        Some(
            div()
                .id("group-drop-zone")
                .absolute()
                .left(bounds.origin.x)
                .top(bounds.origin.y)
                .w(bounds.size.width)
                .h(bounds.size.height)
                .rounded_2xl()
                .p_4()
                .bg(bg)
                .border_1()
                .border_color(rgb(border))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_1()
                .child(
                    div()
                        .text_base()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(if hover { p.accent } else { p.text }))
                        .child(if hover { "松开鼠标，加入群聊" } else { "👥 拖邻居小球到这里建群" }),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(p.muted))
                        .child(format!("当前群 {member_count} 人 · 可连续拖入多个邻居")),
                ),
        )
    }

    /// 小球拖动期间的全屏透明遮罩：落在群聊投放区时加入群聊并还原小球位置。
    fn render_drag_overlay(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let (id, grab) = self.dragging.clone()?;
        Some(
            div()
                .id("orb-drag-overlay")
                .absolute()
                .left(px(0.))
                .top(px(0.))
                .size_full()
                .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, window, cx| {
                    let c = Self::canvas_size(window);
                    let canvas_pos = Self::canvas_mouse_pos(ev.position);
                    let in_drop = this
                        .group_drop_bounds(c)
                        .is_some_and(|b| b.contains(&canvas_pos));
                    if in_drop != this.group_drop_hover {
                        this.group_drop_hover = in_drop;
                    }
                    let (x, y) = Self::drag_normalized(ev.position, grab, c);
                    this.settings.orb_positions.insert(id.clone(), (x, y));
                    cx.notify();
                }))
                .on_mouse_up(MouseButton::Left, cx.listener(|this, ev: &MouseUpEvent, window, cx| {
                    let Some((dragged, _)) = this.dragging.take() else { return };
                    this.pending_drag = None;
                    let canvas_pos = Self::canvas_mouse_pos(ev.position);
                    let in_drop = this.group_drop_bounds(Self::canvas_size(window))
                        .is_some_and(|b| b.contains(&canvas_pos));
                    this.group_drop_hover = false;
                    if in_drop {
                        if let Some(origin) = this.drag_origin.take() {
                            this.settings.orb_positions.insert(dragged.clone(), origin);
                        }
                        this.add_peer_to_group(&dragged, cx);
                    } else {
                        this.drag_origin = None;
                        this.settings.save(&this.settings_path);
                    }
                    window.refresh();
                    cx.notify();
                }))
                .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, window, cx| {
                    let Some((dragged, _)) = this.dragging.take() else { return };
                    this.pending_drag = None;
                    let in_drop = this.group_drop_hover;
                    this.group_drop_hover = false;
                    if in_drop {
                        if let Some(origin) = this.drag_origin.take() {
                            this.settings.orb_positions.insert(dragged.clone(), origin);
                        }
                        this.add_peer_to_group(&dragged, cx);
                    } else {
                        this.drag_origin = None;
                        this.settings.save(&this.settings_path);
                    }
                    window.refresh();
                    cx.notify();
                })),
        )
    }

    fn render_transfer_bar(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let (transfer_id, received, total) = self.active_transfer.clone()?;
        let paused = self.paused_transfers.contains(&transfer_id);
        let p = theme::palette(self.settings.theme_mode != "light");
        let dark = self.settings.theme_mode != "light";
        let pct = if total > 0 { (received * 100 / total).min(100) } else { 0 };
        let this = cx.entity();
        Some(
            div()
                .id("active-transfer-bar")
                .absolute()
                .left(px(244.))
                .bottom(px(44.))
                .w(px(420.))
                .p_3()
                .rounded_xl()
                .bg(rgb(p.panel))
                .border_1()
                .border_color(rgb(p.accent))
                .shadow_lg()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    div().flex().flex_col().gap_0p5()
                        .child(div().text_xs().font_weight(FontWeight::SEMIBOLD)
                            .child(format!(
                                "{} 传输{} {}%",
                                if paused { "⏸" } else { "📦" },
                                if paused { "已暂停" } else { "中" },
                                pct
                            )))
                        .child(div().text_xs().text_color(rgb(p.muted))
                            .child(format!("{received} / {total} 字节"))),
                )
                .child(
                    div().flex().gap_2()
                        .child(theme::btn(
                            "transfer-pause",
                            if paused { "▶ 继续" } else { "⏸ 暂停" },
                            theme::ButtonKind::Secondary,
                            dark,
                            {
                                let this = this.clone();
                                let transfer_id = transfer_id.clone();
                                move |_, cx| {
                                    let _ = this.update(cx, |b, cx| {
                                        if b.paused_transfers.remove(&transfer_id) {
                                            let _ = b.cmd_tx.try_send(UiCommand::ResumeTransfer {
                                                transfer_id: transfer_id.clone(),
                                            });
                                            b.notify("已恢复传输", ToastTone::Success);
                                        } else {
                                            b.paused_transfers.insert(transfer_id.clone());
                                            let _ = b.cmd_tx.try_send(UiCommand::PauseTransfer {
                                                transfer_id: transfer_id.clone(),
                                            });
                                            b.notify("已暂停传输", ToastTone::Warn);
                                        }
                                        cx.notify();
                                    });
                                }
                            },
                        ))
                        .child(theme::btn("transfer-cancel", "✕ 取消", theme::ButtonKind::Danger, dark, {
                            let this = this.clone();
                            move |_, cx| {
                                let _ = this.update(cx, |b, cx| {
                                    let _ = b.cmd_tx.try_send(UiCommand::CancelTransfer {
                                        transfer_id: transfer_id.clone(),
                                    });
                                    b.active_transfer = None;
                                    b.paused_transfers.remove(&transfer_id);
                                    b.notify("已取消传输", ToastTone::Warn);
                                    cx.notify();
                                });
                            }
                        })),
                ),
        )
    }
}

fn mode_label(mode: ReceiveMode) -> &'static str {
    match mode {
        ReceiveMode::AutoAccept => "直接接收",
        ReceiveMode::Ask => "询问确认",
        ReceiveMode::SaveAsDialog => "另存为",
        ReceiveMode::RejectAll => "拒绝全部",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orb_drag_follows_mouse_without_jump() {
        let canvas = (px(1000.0), px(600.0));
        let avail_w = (canvas.0 - px(ORB_SIZE)).as_f32();
        let avail_h = (canvas.1 - px(ORB_SIZE + 30.0)).as_f32();
        let origin = point(px(0.3 * avail_w), px(0.4 * avail_h));
        // 窗口坐标 = 画布偏移 + 画布坐标 + 小球内抓取点 (20, 20)
        let down = point(px(SIDEBAR_W) + origin.x + px(20.0), px(TOPBAR_H) + origin.y + px(20.0));
        let grab = OrbBoard::drag_grab(down, origin);
        assert!((grab.x.as_f32() - 20.0).abs() < 0.01);
        assert!((grab.y.as_f32() - 20.0).abs() < 0.01);

        // 鼠标相对按下位置移动 (+50, +30)，小球应精确跟随，而不是跳到 (-228, -58)
        let moved = point(down.x + px(50.0), down.y + px(30.0));
        let (nx, ny) = OrbBoard::drag_normalized(moved, grab, canvas);
        assert!((nx - (0.3 * avail_w + 50.0) / avail_w).abs() < 1e-4);
        assert!((ny - (0.4 * avail_h + 30.0) / avail_h).abs() < 1e-4);
    }

    #[test]
    fn double_click_detection_is_tolerant_and_scoped_to_peer() {
        let now = Instant::now();
        let p = point(px(300.0), px(200.0));
        let last = Some(("peer-a".to_string(), now, p));
        // 双击间隔内轻微手抖（超出 Windows 默认 4px 容差）仍应识别为双击
        assert!(OrbBoard::double_click_hit(
            last.as_ref(),
            "peer-a",
            point(px(310.0), px(206.0)),
            now + Duration::from_millis(240)
        ));
        // 不同邻居、超时、位移过大均不算双击
        assert!(!OrbBoard::double_click_hit(
            last.as_ref(),
            "peer-b",
            p,
            now + Duration::from_millis(240)
        ));
        assert!(!OrbBoard::double_click_hit(
            last.as_ref(),
            "peer-a",
            p,
            now + Duration::from_millis(800)
        ));
        assert!(!OrbBoard::double_click_hit(
            last.as_ref(),
            "peer-a",
            point(px(360.0), px(200.0)),
            now + Duration::from_millis(240)
        ));
    }

    fn test_peer(id: &str, nick: &str, status: &str) -> PeerOrb {
        PeerOrb {
            node_id: id.into(),
            nickname: nick.into(),
            os: "Windows".into(),
            color: 0,
            progress: None,
            signature: String::new(),
            status: status.into(),
            avatar_path: None,
            unread: 0,
            alert: OrbAlert::None,
            last_chat_ts: 0,
        }
    }

    #[test]
    fn list_sort_by_online_recent_and_name() {
        let mut peers = vec![
            test_peer("a", "张三", "away"),
            test_peer("b", "Bob", "online"),
            test_peer("c", "Alice", "online"),
            test_peer("d", "赵六", "online"),
        ];
        let mut chats = HashMap::new();
        chats.insert("b".into(), 1000);
        chats.insert("c".into(), 2000);
        chats.insert("a".into(), 9000);

        // 智能：在线优先，在线内按最后聊天倒序，再按名称
        sort_peers(&mut peers, ListSort::Smart, &chats, &HashMap::new());
        assert_eq!(peers.iter().map(|p| p.node_id.as_str()).collect::<Vec<_>>(), ["c", "b", "d", "a"]);

        // 最近聊天：离线的张三因最新消息排第一
        sort_peers(&mut peers, ListSort::Recent, &chats, &HashMap::new());
        assert_eq!(peers.iter().map(|p| p.node_id.as_str()).collect::<Vec<_>>(), ["a", "c", "b", "d"]);

        // 名称：按备注优先
        let mut notes = HashMap::new();
        notes.insert("d".into(), "000-赵六".into());
        sort_peers(&mut peers, ListSort::Name, &chats, &notes);
        assert_eq!(peers.first().unwrap().node_id, "d");
    }
}
