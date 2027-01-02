//! LanZone Android UniFFI 绑定。
//!
//! 直接复用 `lanzone-ui-api::start_controller`，保证 Android 与桌面端共用同一套
//! Zone 认证、发现、传输、接收策略与媒体协调实现，不另写第二套协议栈。

use std::path::PathBuf;
use std::sync::Arc;

use lanzone_core::ReceiveMode;
use lanzone_media::MediaSignal;
use lanzone_ui_api::{AppSettings, UiCommand, UiEvent, start_controller};
use tokio::sync::mpsc;

uniffi::setup_scaffolding!();

#[cfg(target_os = "android")]
mod android_audio;

#[derive(Debug, Clone, uniffi::Enum)]
pub enum ReceiveModeBridge {
    AutoAccept,
    Ask,
    SaveAsDialog,
    RejectAll,
}

impl From<ReceiveModeBridge> for ReceiveMode {
    fn from(v: ReceiveModeBridge) -> Self {
        match v {
            ReceiveModeBridge::AutoAccept => ReceiveMode::AutoAccept,
            ReceiveModeBridge::Ask => ReceiveMode::Ask,
            ReceiveModeBridge::SaveAsDialog => ReceiveMode::SaveAsDialog,
            ReceiveModeBridge::RejectAll => ReceiveMode::RejectAll,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct PeerInfo {
    pub node_id: String,
    pub nickname: String,
    pub os: String,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FileOfferInfo {
    pub transfer_id: String,
    pub from: String,
    pub nickname: String,
    pub file_count: u32,
    pub total_size: u64,
    pub first_name: String,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct CallInviteInfo {
    pub from: String,
    pub session_id: String,
    pub video: bool,
    pub screen_share: bool,
}

/// Kotlin 侧实现的事件回调；所有方法在 UniFFI 后台线程调用，UI 层需切回主线程。
#[uniffi::export(with_foreign)]
pub trait LanZoneListener: Send + Sync {
    fn on_ready(&self, node_id: String, zone_id: String);
    fn on_peer_joined(&self, peer: PeerInfo);
    fn on_peer_left(&self, node_id: String);
    fn on_text_received(&self, from: String, nickname: String, text: String, ts: i64);
    fn on_chat_attachment(
        &self,
        from: String,
        nickname: String,
        outgoing: bool,
        kind: String,
        name: String,
        path: String,
        size: u64,
        data_b64: String,
        ts: i64,
    );
    fn on_incoming_offer(&self, offer: FileOfferInfo);
    fn on_transfer_progress(&self, transfer_id: String, received: u64, total: u64);
    fn on_transfer_completed(&self, transfer_id: String, saved_paths: Vec<String>);
    fn on_transfer_failed(&self, transfer_id: String, reason: String);
    fn on_call_invite(&self, invite: CallInviteInfo);
    fn on_call_started(&self, peer: String, session_id: String, video: bool);
    fn on_call_accepted(&self, peer: String, session_id: String);
    fn on_call_rejected(&self, from: String, reason: String);
    fn on_call_ended(&self, from: String, session_id: String);
    fn on_media_signal(&self, from: String, nickname: String, json: String);
    fn on_media_event(&self, json: String);
    fn on_screen_frame(&self, from: String, jpeg_b64: String);
    fn on_error(&self, message: String);
    /// Phase 7 扩展事件（媒体库、访客通道、限速、诊断、录制、升级通知），JSON 负载。
    fn on_extension_event(&self, kind: String, json: String);
    /// 播放提示音：message | call | video | transfer（call/video 需循环直到 on_stop_ringtone）。
    fn on_play_sound(&self, kind: String);
    /// 停止正在响的来电铃声。
    fn on_stop_ringtone(&self);
}

#[derive(uniffi::Object)]
pub struct LanZoneClient {
    cmd_tx: mpsc::Sender<UiCommand>,
}

impl Drop for LanZoneClient {
    fn drop(&mut self) {
        let _ = self.cmd_tx.try_send(UiCommand::Shutdown);
    }
}

#[uniffi::export]
impl LanZoneClient {
    #[uniffi::constructor]
    pub fn start(
        zone_name: String,
        zone_token: String,
        nickname: String,
        save_root: String,
        receive_mode: ReceiveModeBridge,
        listener: Arc<dyn LanZoneListener>,
    ) -> Arc<Self> {
        let mut settings = AppSettings::default();
        settings.zone_name = zone_name;
        settings.zone_token = zone_token;
        settings.nickname = nickname;
        settings.save_root = PathBuf::from(save_root);
        settings.receive_mode = receive_mode.into();
        let (cmd_tx, evt_rx) = start_controller(settings);
        std::thread::Builder::new()
            .name("lanzone-uniffi-events".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("创建事件运行时失败");
                rt.block_on(async move {
                    let mut rx = evt_rx;
                    while let Some(ev) = rx.recv().await {
                        dispatch(&listener, ev);
                    }
                });
            })
            .expect("启动事件转发线程失败");
        Arc::new(Self { cmd_tx })
    }

    pub fn send_text(&self, peer: String, text: String) {
        let _ = self.cmd_tx.try_send(UiCommand::SendText { peer, text });
    }

    pub fn send_path(&self, peer: String, path: String) {
        let _ = self.cmd_tx.try_send(UiCommand::SendPath {
            peer,
            path: PathBuf::from(path),
        });
    }

    pub fn send_image(&self, peer: String, path: String) {
        let _ = self.cmd_tx.try_send(UiCommand::SendImage {
            peer,
            path: PathBuf::from(path),
        });
    }

    /// 请求对端发送其共享列表中的文件或文件夹（拉取式下载）
    pub fn request_file(&self, peer: String, path: String) {
        let _ = self.cmd_tx.try_send(UiCommand::RequestFile { peer, path });
    }

    /// 浏览对端共享文件夹的直接子项
    pub fn list_dir(&self, peer: String, path: String) {
        let _ = self.cmd_tx.try_send(UiCommand::ListDir { peer, path });
    }

    pub fn decide(&self, transfer_id: String, accept: bool, save_as: Option<String>) {
        let _ = self.cmd_tx.try_send(UiCommand::Decide {
            transfer_id,
            accept,
            save_as: save_as.map(PathBuf::from),
        });
    }

    /// 暂停发送端传输：分片循环挂起，接收端保留已写入内容
    pub fn pause_transfer(&self, transfer_id: String) {
        let _ = self.cmd_tx.try_send(UiCommand::PauseTransfer { transfer_id });
    }

    /// 恢复已暂停的传输：从断点继续推送剩余分片
    pub fn resume_transfer(&self, transfer_id: String) {
        let _ = self.cmd_tx.try_send(UiCommand::ResumeTransfer { transfer_id });
    }

    /// 取消传输：通知对端并停止后续分片读写
    pub fn cancel_transfer(&self, transfer_id: String) {
        let _ = self.cmd_tx.try_send(UiCommand::CancelTransfer { transfer_id });
    }

    /// 手动添加邻居（IP 或 IP:发现端口）；广播被禁时的兜底发现
    pub fn add_manual_peer(&self, addr: String) {
        let _ = self.cmd_tx.try_send(UiCommand::AddManualPeer { addr });
    }

    pub fn set_receive_mode(&self, mode: ReceiveModeBridge) {
        let _ = self.cmd_tx.try_send(UiCommand::SetReceiveMode(mode.into()));
    }

    pub fn set_participants(&self, ids: Vec<String>) {
        let _ = self.cmd_tx.try_send(UiCommand::SetParticipants(ids));
    }

    pub fn start_call(&self, peer: String, video: bool) {
        let _ = self.cmd_tx.try_send(UiCommand::StartCall {
            peer,
            video,
            screen_share: false,
        });
    }

    pub fn accept_call(&self, peer: String, session_id: String) {
        let _ = self.cmd_tx.try_send(UiCommand::AcceptCall { peer, session_id });
    }

    pub fn reject_call(&self, peer: String, session_id: String, reason: String) {
        let _ = self.cmd_tx.try_send(UiCommand::RejectCall {
            peer,
            session_id,
            reason,
        });
    }

    pub fn end_call(&self, peer: String, session_id: String) {
        let _ = self.cmd_tx.try_send(UiCommand::EndCall { peer, session_id });
    }

    /// 拉黑对等节点：其消息、文件、语音、视频与会议邀请全部静默，并终止当前会话。
    pub fn block_peer(&self, node_id: String) {
        let _ = self.cmd_tx.try_send(UiCommand::BlockPeer { node_id });
    }

    pub fn unblock_peer(&self, node_id: String) {
        let _ = self.cmd_tx.try_send(UiCommand::UnblockPeer { node_id });
    }

    /// 恢复持久化的黑名单（启动时调用一次）。
    pub fn set_blacklist(&self, ids: Vec<String>) {
        let _ = self.cmd_tx.try_send(UiCommand::SetBlacklist { ids });
    }

    /// 发送 `lanzone_media::MediaSignal` 的 JSON 表述（静音/举手/白板/屏幕共享控制）。
    pub fn send_media_signal_json(&self, peer: String, json: String) -> Result<(), LanZoneError> {
        let signal: MediaSignal = serde_json::from_str(&json)
            .map_err(|e| LanZoneError::InvalidArgument(e.to_string()))?;
        self.cmd_tx
            .try_send(UiCommand::SendMediaSignal { peer, signal })
            .map_err(|e| LanZoneError::Internal(e.to_string()))
    }

    pub fn set_rate_limit(&self, kbps: Option<u64>) {
        let _ = self
            .cmd_tx
            .try_send(UiCommand::SetRateLimit(kbps.map(|k| k.saturating_mul(1024))));
    }

    pub fn start_guest_channel(&self, ttl_secs: u64, max_bytes: u64) {
        let _ = self.cmd_tx.try_send(UiCommand::StartGuestChannel {
            ttl_secs,
            max_bytes,
        });
    }

    pub fn stop_guest_channel(&self) {
        let _ = self.cmd_tx.try_send(UiCommand::StopGuestChannel);
    }

    pub fn rescan_media(&self) {
        let _ = self.cmd_tx.try_send(UiCommand::RescanMedia);
    }

    pub fn open_media(&self, path: String) {
        let _ = self
            .cmd_tx
            .try_send(UiCommand::OpenMedia { path: PathBuf::from(path) });
    }

    pub fn request_diagnostics(&self) {
        let _ = self.cmd_tx.try_send(UiCommand::Diagnostics);
    }

    pub fn start_recording(&self, path: String) {
        let _ = self
            .cmd_tx
            .try_send(UiCommand::StartRecording { path: PathBuf::from(path) });
    }

    pub fn stop_recording(&self) {
        let _ = self.cmd_tx.try_send(UiCommand::StopRecording);
    }

    pub fn publish_upgrade(&self, peer: String, manifest_path: String, package_path: String) {
        let _ = self.cmd_tx.try_send(UiCommand::PublishUpgrade {
            peer,
            manifest_path: PathBuf::from(manifest_path),
            package_path: PathBuf::from(package_path),
        });
    }

    /// 全员广播（Zone 内所有人）
    pub fn send_group_text(&self, text: String) {
        let _ = self.cmd_tx.try_send(UiCommand::SendGroupText { text });
    }

    /// 指定成员群聊（非广播）
    pub fn send_group_chat(
        &self,
        group_id: String,
        group_name: String,
        members: Vec<String>,
        text: String,
    ) {
        let _ = self.cmd_tx.try_send(UiCommand::SendGroupChatTo {
            group_id,
            group_name,
            members,
            text,
        });
    }

    pub fn create_meeting(&self, title: String, members: Vec<String>, video: bool) {
        let _ = self.cmd_tx.try_send(UiCommand::CreateMeeting { title, members, video });
    }

    pub fn join_meeting(&self, meeting_id: String) {
        let _ = self.cmd_tx.try_send(UiCommand::JoinMeeting { meeting_id });
    }

    pub fn decline_meeting(&self, meeting_id: String, reason: String) {
        let _ = self.cmd_tx.try_send(UiCommand::DeclineMeeting { meeting_id, reason });
    }

    pub fn leave_meeting(&self, meeting_id: String) {
        let _ = self.cmd_tx.try_send(UiCommand::LeaveMeeting { meeting_id });
    }

    pub fn meeting_invite_more(&self, meeting_id: String, peers: Vec<String>) {
        let _ = self.cmd_tx.try_send(UiCommand::MeetingInviteMore { meeting_id, peers });
    }

    pub fn meeting_set_screen_share(&self, meeting_id: String, active: bool) {
        let _ = self.cmd_tx.try_send(UiCommand::MeetingSetScreenShare { meeting_id, active });
    }

    pub fn meeting_set_camera(&self, meeting_id: String, active: bool) {
        let _ = self.cmd_tx.try_send(UiCommand::MeetingSetCamera { meeting_id, active });
    }

    pub fn meeting_set_mute(&self, meeting_id: String, muted: bool) {
        let _ = self.cmd_tx.try_send(UiCommand::MeetingSetMute { meeting_id, muted });
    }

    pub fn meeting_set_speaker(&self, meeting_id: String, speaker: String) {
        let _ = self.cmd_tx.try_send(UiCommand::MeetingSetSpeaker { meeting_id, speaker });
    }

    pub fn shutdown(&self) {
        let _ = self.cmd_tx.try_send(UiCommand::Shutdown);
    }
}

#[uniffi::export]
pub fn app_version() -> String {
    lanzone_ui_api::version::APP_VERSION.to_string()
}

#[uniffi::export]
pub fn version_notes() -> String {
    lanzone_ui_api::version::version_notes_text()
}

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum LanZoneError {
    #[error("参数无效: {0}")]
    InvalidArgument(String),
    #[error("内部错误: {0}")]
    Internal(String),
}

fn dispatch(listener: &Arc<dyn LanZoneListener>, ev: UiEvent) {
    use lanzone_ui_api::sound::{SoundCue, sound_cue_for_event};
    match sound_cue_for_event(&ev) {
        Some(SoundCue::Play(kind)) => listener.on_play_sound(kind.as_str().into()),
        Some(SoundCue::StopRingtone) => listener.on_stop_ringtone(),
        None => {}
    }
    match ev {
        UiEvent::ChatActivity { .. } => {}
        UiEvent::GroupChatTextReceived {
            group_id,
            group_name,
            members,
            from,
            nickname,
            text,
            ts,
        } => listener.on_extension_event(
            "group_chat_text".to_string(),
            serde_json::json!({
                "group_id": group_id,
                "group_name": group_name,
                "members": members,
                "from": from,
                "nickname": nickname,
                "text": text,
                "ts": ts
            })
            .to_string(),
        ),
        UiEvent::Ready { node_id, zone_id, .. } => listener.on_ready(node_id, zone_id),
        UiEvent::PeerJoined {
            node_id,
            nickname,
            os,
        } => listener.on_peer_joined(PeerInfo {
            node_id,
            nickname,
            os,
        }),
        UiEvent::PeerLeft { node_id } => listener.on_peer_left(node_id),
        UiEvent::TextReceived {
            from,
            nickname,
            text,
            ts,
        } => listener.on_text_received(from, nickname, text, ts),
        UiEvent::ChatAttachmentReceived {
            from,
            nickname,
            attachment,
            ts,
        } => listener.on_chat_attachment(
            from,
            nickname,
            false,
            attachment.kind,
            attachment.name,
            attachment.remote_path.unwrap_or_default(),
            attachment.size,
            attachment.data_b64.unwrap_or_default(),
            ts,
        ),
        UiEvent::ChatAttachmentSent {
            peer,
            attachment,
            ts,
        } => listener.on_chat_attachment(
            peer.clone(),
            "我".into(),
            true,
            attachment.kind,
            attachment.name,
            attachment.remote_path.unwrap_or_default(),
            attachment.size,
            attachment.data_b64.unwrap_or_default(),
            ts,
        ),
        UiEvent::IncomingOffer {
            transfer_id,
            from,
            nickname,
            file_count,
            total_size,
            first_name,
        } => listener.on_incoming_offer(FileOfferInfo {
            transfer_id,
            from,
            nickname,
            file_count: file_count as u32,
            total_size,
            first_name,
        }),
        UiEvent::TransferProgress {
            transfer_id,
            received,
            total,
        } => listener.on_transfer_progress(transfer_id, received, total),
        UiEvent::TransferCompleted {
            transfer_id,
            saved_paths,
        } => listener.on_transfer_completed(
            transfer_id,
            saved_paths
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect(),
        ),
        UiEvent::TransferFailed { transfer_id, reason } => {
            listener.on_transfer_failed(transfer_id, reason)
        }
        UiEvent::CallInviteReceived {
            from,
            session_id,
            video,
            screen_share,
        } => listener.on_call_invite(CallInviteInfo {
            from,
            session_id,
            video,
            screen_share,
        }),
        UiEvent::CallStarted {
            peer,
            session_id,
            video,
            ..
        } => listener.on_call_started(peer, session_id, video),
        UiEvent::CallAccepted { peer, session_id } => listener.on_call_accepted(peer, session_id),
        UiEvent::CallRejected { from, reason, .. } => listener.on_call_rejected(from, reason),
        UiEvent::CallEnded { from, session_id } => listener.on_call_ended(from, session_id),
        UiEvent::MediaSignalReceived {
            from, nickname, signal, ..
        } => {
            if let Ok(json) = serde_json::to_string(&signal) {
                listener.on_media_signal(from, nickname, json);
            }
        }
        UiEvent::MediaEvent(mev) => {
            if let Ok(json) = serde_json::to_string(&mev) {
                listener.on_media_event(json);
            }
        }
        UiEvent::ScreenFrameReceived { from, jpeg_b64 } => listener.on_screen_frame(from, jpeg_b64),
        UiEvent::ScreenShareStopped { from } => listener.on_screen_frame(from, String::new()),
        UiEvent::ScreenShareStarted { .. }
        | UiEvent::MuteStateChanged { .. }
        | UiEvent::HandRaised { .. }
        | UiEvent::RelayElected { .. }
        | UiEvent::CallDeclined { .. } => {}
        UiEvent::Error(msg) => listener.on_error(msg),
        UiEvent::PeerManualAdded { .. } => {}
        ev @ (UiEvent::UpgradeNoticeReceived { .. }
        | UiEvent::GuestUploaded { .. }
        | UiEvent::GuestChannelStarted { .. }
        | UiEvent::GuestChannelClosed
        | UiEvent::MediaLibraryUpdated { .. }
        | UiEvent::RateLimitChanged { .. }
        | UiEvent::StatusChanged { .. }
        | UiEvent::DiagnosticsReport { .. }
        | UiEvent::RecordingStarted { .. }
        | UiEvent::RecordingStopped { .. }
        | UiEvent::CameraFrameReceived { .. }
        | UiEvent::CallStatus { .. }
        | UiEvent::AudioNotice(_)
        | UiEvent::GroupTextReceived { .. }
        | UiEvent::PeerProfileUpdated { .. }
        | UiEvent::CallAccepted { .. }
        | UiEvent::ShareListReceived { .. }
        | UiEvent::DirListingReceived { .. }
        | UiEvent::FileRequestResultReceived { .. }
        | UiEvent::MeetingInviteReceived { .. }
        | UiEvent::MeetingInviteDeclined { .. }
        | UiEvent::MeetingStateChanged { .. }
        | UiEvent::MeetingScreenFrame { .. }
        | UiEvent::MeetingCameraFrame { .. }
        | UiEvent::MeetingMuteChanged { .. }
        | UiEvent::HistoryLoaded { .. }) => {
            let (kind, json) = match &ev {
                UiEvent::UpgradeNoticeReceived { from, nickname, manifest } => (
                    "upgrade_notice",
                    serde_json::json!({ "from": from, "nickname": nickname, "manifest": manifest }).to_string(),
                ),
                UiEvent::GuestUploaded { filename, path, size, from_ip } => (
                    "guest_uploaded",
                    serde_json::json!({
                        "filename": filename,
                        "path": path.to_string_lossy(),
                        "size": size,
                        "from_ip": from_ip
                    }).to_string(),
                ),
                UiEvent::GuestChannelStarted { url, qr_url, qr_svg, ttl_secs } => (
                    "guest_channel_started",
                    serde_json::json!({ "url": url, "qr_url": qr_url, "qr_svg": qr_svg, "ttl_secs": ttl_secs }).to_string(),
                ),
                UiEvent::GuestChannelClosed => ("guest_channel_closed", "{}".to_string()),
                UiEvent::MediaLibraryUpdated { count, items } => (
                    "media_library_updated",
                    serde_json::json!({ "count": count, "items": items }).to_string(),
                ),
                UiEvent::RateLimitChanged { bytes_per_sec } => (
                    "rate_limit_changed",
                    serde_json::json!({ "bytes_per_sec": bytes_per_sec }).to_string(),
                ),
                UiEvent::DiagnosticsReport { json } => ("diagnostics_report", json.clone()),
                UiEvent::RecordingStarted { path } => (
                    "recording_started",
                    serde_json::json!({ "path": path.to_string_lossy() }).to_string(),
                ),
                UiEvent::RecordingStopped { path } => (
                    "recording_stopped",
                    serde_json::json!({ "path": path.to_string_lossy() }).to_string(),
                ),
                UiEvent::CameraFrameReceived { from, jpeg_b64 } => (
                    "camera_frame",
                    serde_json::json!({ "from": from, "jpeg_b64": jpeg_b64 }).to_string(),
                ),
                UiEvent::CallStatus { peer, text } => (
                    "call_status",
                    serde_json::json!({ "peer": peer, "text": text }).to_string(),
                ),
                UiEvent::AudioNotice(text) => (
                    "audio_notice",
                    serde_json::json!({ "text": text }).to_string(),
                ),
                UiEvent::GroupTextReceived { from, nickname, text, ts } => (
                    "group_text",
                    serde_json::json!({ "from": from, "nickname": nickname, "text": text, "ts": ts }).to_string(),
                ),
                UiEvent::PeerProfileUpdated { node_id, signature, status, avatar_path } => (
                    "peer_profile",
                    serde_json::json!({
                        "node_id": node_id,
                        "signature": signature,
                        "status": status,
                        "avatar_path": avatar_path.as_ref().map(|p| p.to_string_lossy().into_owned())
                    }).to_string(),
                ),
                UiEvent::HistoryLoaded { peer, messages } => (
                    "history_loaded",
                    serde_json::json!({ "peer": peer, "messages": messages }).to_string(),
                ),
                UiEvent::CallAccepted { peer, session_id } => (
                    "call_accepted",
                    serde_json::json!({ "peer": peer, "session_id": session_id }).to_string(),
                ),
                UiEvent::ShareListReceived { from, nickname, items } => (
                    "share_list_received",
                    serde_json::json!({ "from": from, "nickname": nickname, "items": items }).to_string(),
                ),
                UiEvent::DirListingReceived { from, nickname, request_id, path, entries, error } => (
                    "dir_listing_received",
                    serde_json::json!({
                        "from": from, "nickname": nickname, "request_id": request_id,
                        "path": path, "entries": entries, "error": error
                    }).to_string(),
                ),
                UiEvent::FileRequestResultReceived { from, nickname, request_id, ok, message } => (
                    "file_request_result",
                    serde_json::json!({
                        "from": from, "nickname": nickname, "request_id": request_id,
                        "ok": ok, "message": message
                    }).to_string(),
                ),
                UiEvent::MeetingInviteReceived { meeting_id, host, title, members, video } => (
                    "meeting_invite",
                    serde_json::json!({
                        "meeting_id": meeting_id, "host": host, "title": title,
                        "members": members, "video": video
                    }).to_string(),
                ),
                UiEvent::MeetingInviteDeclined { meeting_id, from, reason } => (
                    "meeting_invite_declined",
                    serde_json::json!({ "meeting_id": meeting_id, "from": from, "reason": reason }).to_string(),
                ),
                UiEvent::MeetingStateChanged { meeting_id, host, title, members, screen_sharer, active_speaker } => (
                    "meeting_state",
                    serde_json::json!({
                        "meeting_id": meeting_id, "host": host, "title": title,
                        "members": members, "screen_sharer": screen_sharer,
                        "active_speaker": active_speaker
                    }).to_string(),
                ),
                UiEvent::MeetingScreenFrame { meeting_id, from, jpeg_b64 } => (
                    "meeting_screen_frame",
                    serde_json::json!({ "meeting_id": meeting_id, "from": from, "jpeg_b64": jpeg_b64 }).to_string(),
                ),
                UiEvent::MeetingCameraFrame { meeting_id, from, jpeg_b64 } => (
                    "meeting_camera_frame",
                    serde_json::json!({ "meeting_id": meeting_id, "from": from, "jpeg_b64": jpeg_b64 }).to_string(),
                ),
                UiEvent::MeetingMuteChanged { meeting_id, from, muted } => (
                    "meeting_mute",
                    serde_json::json!({ "meeting_id": meeting_id, "from": from, "muted": muted }).to_string(),
                ),
                _ => unreachable!(),
            };
            listener.on_extension_event(kind.to_string(), json);
        }
    }
}
