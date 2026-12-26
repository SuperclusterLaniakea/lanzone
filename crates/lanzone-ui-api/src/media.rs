//! 媒体协调器：把 WebRTC 会话与 Zone 内加密信令连接在一起。
//!
//! 通话握手（全部经 `0x01 CONTROL` 加密帧传输，无信令服务器）：
//! ```text
//! A --CallInvite--> B
//! B --CallAccept--> A
//! A --Offer-------> B
//! B --Answer------> A
//! ```
//! 握手完成后，静音/举手/白板等控制消息同样走加密帧，媒体流走 str0m 的 UDP 通道。

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;

use lanzone_media::{
    MediaEvent, MediaSession, MediaSignal, RecordingSink, Topology, elect_relay, topology_for,
};
use tokio::sync::mpsc;

use crate::UiEvent;

pub struct ActiveSession {
    pub session_id: String,
    pub cmd_tx: mpsc::Sender<Vec<u8>>,
    pub peer_id: String,
    pub audio_muted: bool,
    pub video_muted: bool,
    pub hand_raised: bool,
}

pub struct MediaCoordinator {
    my_id: String,
    participant_ids: Vec<String>,
    sessions: HashMap<String, ActiveSession>,
    /// 发起方等待 Answer 的会话
    pending_offers: HashMap<String, MediaSession>,
    /// 发起方已发出的邀请 session_id
    outgoing_invites: HashMap<String, String>,
    /// 应答方收到的来电 (session_id, video, screen_share)
    incoming_invites: HashMap<String, (String, bool, bool)>,
    event_tx: mpsc::Sender<MediaEvent>,
    ui_tx: mpsc::Sender<UiEvent>,
    outbound_signal: mpsc::Sender<(String, MediaSignal)>,
    recorder: Option<RecordingSink>,
    media_config: lanzone_media::MediaConfig,
    /// 已加入会议的对等节点：会议自带语音，其媒体事件不弹独立通话窗口。
    meeting_peers: HashSet<String>,
}

impl MediaCoordinator {
    pub fn new(
        my_id: String,
        event_tx: mpsc::Sender<MediaEvent>,
        ui_tx: mpsc::Sender<UiEvent>,
        outbound_signal: mpsc::Sender<(String, MediaSignal)>,
    ) -> Self {
        Self {
            my_id,
            participant_ids: Vec::new(),
            sessions: HashMap::new(),
            pending_offers: HashMap::new(),
            outgoing_invites: HashMap::new(),
            incoming_invites: HashMap::new(),
            event_tx,
            ui_tx,
            outbound_signal,
            recorder: None,
            media_config: lanzone_media::MediaConfig::default(),
            meeting_peers: HashSet::new(),
        }
    }

    pub fn set_meeting_peers(&mut self, peers: impl IntoIterator<Item = String>) {
        self.meeting_peers = peers.into_iter().collect();
    }

    pub fn is_meeting_peer(&self, peer: &str) -> bool {
        self.meeting_peers.contains(peer)
    }

    /// 会议内静音：同步所有活跃媒体会话的静音状态。
    pub async fn set_mute(&mut self, muted: bool) {
        for s in self.sessions.values_mut() {
            s.audio_muted = muted;
        }
        let sessions: Vec<(String, String)> = self
            .sessions
            .iter()
            .map(|(k, s)| (k.clone(), s.session_id.clone()))
            .collect();
        for (peer, session_id) in sessions {
            self.signal(
                &peer,
                MediaSignal::MuteState {
                    session_id,
                    audio_muted: muted,
                    video_muted: false,
                },
            )
            .await;
        }
    }

    pub fn set_recorder(&mut self, recorder: RecordingSink) {
        self.recorder = Some(recorder);
    }

    pub fn set_media_config(&mut self, config: lanzone_media::MediaConfig) {
        self.media_config = config;
    }

    pub fn set_participants(&mut self, ids: Vec<String>) {
        self.participant_ids = ids;
    }

    pub fn topology(&self) -> Topology {
        topology_for(self.participant_ids.len())
    }

    pub fn relay(&self) -> Option<String> {
        elect_relay(&self.participant_ids)
    }

    pub fn is_relay(&self) -> bool {
        self.relay().as_deref() == Some(self.my_id.as_str())
    }

    fn bind_addr(&self) -> SocketAddr {
        "0.0.0.0:0".parse().unwrap()
    }

    async fn signal(&self, peer: &str, signal: MediaSignal) {
        let _ = self.outbound_signal.send((peer.to_string(), signal)).await;
    }

    /// 发起通话：仅发送邀请，待对方 CallAccept 后再创建 Offer。
    pub async fn invite(&mut self, peer: &str, video: bool, screen_share: bool) -> anyhow::Result<String> {
        // 上次通话窗口被直接关闭（未按挂断）等异常可能留下会话状态；
        // 自愈清理后再发起，避免永久卡在「已有通话进行中」。
        if self.sessions.contains_key(peer)
            || self.outgoing_invites.contains_key(peer)
            || self.incoming_invites.contains_key(peer)
        {
            self.sessions.remove(peer);
            self.pending_offers.remove(peer);
            self.outgoing_invites.remove(peer);
            self.incoming_invites.remove(peer);
            self.signal(peer, MediaSignal::CallEnd { session_id: String::new() }).await;
        }
        let session_id = hex::encode(lanzone_crypto::random_bytes::<8>());
        self.outgoing_invites
            .insert(peer.to_string(), session_id.clone());
        self.signal(
            peer,
            MediaSignal::CallInvite {
                session_id: session_id.clone(),
                video,
                screen_share,
            },
        )
        .await;
        Ok(session_id)
    }

    /// 接受来电：等待对方的 Offer（不主动创建 Offer）。
    /// 保留 `incoming_invites` 直到 Offer 到达，否则 Answer 阶段会被跳过。
    pub async fn accept_call(&mut self, peer: &str, session_id: &str) -> anyhow::Result<()> {
        if self.incoming_invites.get(peer).map(|(sid, _, _)| sid.as_str()) != Some(session_id) {
            anyhow::bail!("没有来自 {peer} 的待接听来电");
        }
        self.signal(
            peer,
            MediaSignal::CallAccept {
                session_id: session_id.to_string(),
            },
        )
        .await;
        Ok(())
    }

    /// 拒绝来电。
    pub async fn reject_call(&mut self, peer: &str, session_id: &str, reason: &str) {
        self.incoming_invites.remove(peer);
        self.signal(
            peer,
            MediaSignal::CallReject {
                session_id: session_id.to_string(),
                reason: reason.to_string(),
            },
        )
        .await;
    }

    /// 主动挂断。
    pub async fn end_call(&mut self, peer: &str, session_id: &str) {
        self.sessions.remove(peer);
        self.pending_offers.remove(peer);
        self.outgoing_invites.remove(peer);
        self.incoming_invites.remove(peer);
        self.signal(
            peer,
            MediaSignal::CallEnd {
                session_id: session_id.to_string(),
            },
        )
        .await;
    }

    /// 处理来自 core 的媒体信令。
    pub async fn on_signal(&mut self, from: &str, signal: MediaSignal) -> anyhow::Result<()> {
        match signal {
            MediaSignal::CallInvite {
                session_id,
                video,
                screen_share,
            } => {
                // 双方同时互相发起邀请（会议中两名成员互相呼叫）时按节点 ID 决胜：
                // ID 较大的一方放弃自己的主叫、改接对方的邀请；ID 较小的一方保持主叫并忽略来邀。
                // 否则双方都清掉 outgoing_invites，各自的 CallAccept 到达后无人匹配，
                // 永远停在邀请态、不会产生 Offer/Answer，会议就没有声音。
                if self.outgoing_invites.contains_key(from) {
                    if self.my_id.as_str() > from {
                        self.outgoing_invites.remove(from);
                    } else {
                        return Ok(());
                    }
                }
                // 对方重新发起通话时清理可能残留的旧会话/旧邀请，避免被旧状态挡住
                if self.sessions.contains_key(from)
                    || self.outgoing_invites.contains_key(from)
                    || self.incoming_invites.contains_key(from)
                {
                    self.sessions.remove(from);
                    self.pending_offers.remove(from);
                    self.outgoing_invites.remove(from);
                    self.incoming_invites.remove(from);
                    if !self.is_meeting_peer(from) {
                        let _ = self.ui_tx.send(UiEvent::CallEnded {
                            from: from.to_string(),
                            session_id: String::new(),
                        }).await;
                    }
                }
                self.incoming_invites
                    .insert(from.to_string(), (session_id.clone(), video, screen_share));
                if !self.is_meeting_peer(from) {
                    let _ = self
                        .ui_tx
                        .send(UiEvent::CallInviteReceived {
                            from: from.to_string(),
                            session_id,
                            video,
                            screen_share,
                        })
                        .await;
                }
            }
            MediaSignal::CallAccept { session_id } => {
                if self.outgoing_invites.get(from).map(|s| s.as_str()) == Some(session_id.as_str()) {
                    // 对方已接听：立刻通知 UI 切换「连接中」状态，不能等 WebRTC Answer 完成，
                    // 否则无音频设备或媒体协商较慢时界面会一直卡在「正在呼叫/连接中」。
                    // 会议成员之间的媒体握手不产生普通通话 UI 事件，避免会中误弹「已接听」。
                    if !self.is_meeting_peer(from) {
                        let _ = self
                            .ui_tx
                            .send(UiEvent::CallAccepted {
                                peer: from.to_string(),
                                session_id: session_id.clone(),
                            })
                            .await;
                    }
                    match MediaSession::create_offer(
                        from.to_string(),
                        session_id.clone(),
                        self.bind_addr(),
                        &self.media_config,
                    )
                    .await
                    {
                        Ok((session, offer)) => {
                            self.pending_offers.insert(from.to_string(), session);
                            self.signal(from, MediaSignal::Offer { session_id, sdp: offer })
                                .await;
                        }
                        Err(e) => {
                            tracing::warn!("创建通话 Offer 失败: {e}");
                            let _ = self
                                .ui_tx
                                .send(UiEvent::CallStatus {
                                    peer: from.to_string(),
                                    text: format!("媒体协商失败，已保持通话界面: {e}"),
                                })
                                .await;
                        }
                    }
                }
            }
            MediaSignal::CallReject { session_id, reason } => {
                self.outgoing_invites.remove(from);
                if !self.is_meeting_peer(from) {
                    let _ = self
                        .ui_tx
                        .send(UiEvent::CallRejected {
                            from: from.to_string(),
                            session_id,
                            reason,
                        })
                        .await;
                }
            }
            MediaSignal::Offer { session_id, sdp } => {
                if self.incoming_invites.contains_key(from) {
                    let (session, answer) = MediaSession::accept_offer(
                        from.to_string(),
                        session_id.clone(),
                        self.bind_addr(),
                        &sdp,
                        &self.media_config,
                    )
                    .await?;
                    self.incoming_invites.remove(from);
                    self.signal(from, MediaSignal::Answer { session_id, sdp: answer })
                        .await;
                    self.spawn_session(from, session).await;
                }
            }
            MediaSignal::Answer { session_id, sdp } => {
                if self.outgoing_invites.get(from).map(|s| s.as_str()) == Some(session_id.as_str()) {
                    self.outgoing_invites.remove(from);
                    if let Some(mut session) = self.pending_offers.remove(from) {
                        session.accept_answer(&sdp)?;
                        self.spawn_session(from, session).await;
                    }
                }
            }
            MediaSignal::IceCandidate { candidate, .. } => {
                if let Some(session) = self.pending_offers.get_mut(from) {
                    session.add_ice_candidate(&candidate)?;
                }
            }
            MediaSignal::CallEnd { session_id } => {
                self.sessions.remove(from);
                self.pending_offers.remove(from);
                self.outgoing_invites.remove(from);
                self.incoming_invites.remove(from);
                if !self.is_meeting_peer(from) {
                    let _ = self
                        .ui_tx
                        .send(UiEvent::CallEnded {
                            from: from.to_string(),
                            session_id,
                        })
                        .await;
                }
            }
            MediaSignal::MuteState {
                session_id,
                audio_muted,
                video_muted,
            } => {
                if let Some(s) = self.sessions.get_mut(from) {
                    s.audio_muted = audio_muted;
                    s.video_muted = video_muted;
                }
                let _ = self
                    .ui_tx
                    .send(UiEvent::MuteStateChanged {
                        from: from.to_string(),
                        session_id,
                        audio_muted,
                        video_muted,
                    })
                    .await;
            }
            MediaSignal::HandRaise { session_id, raised } => {
                if let Some(s) = self.sessions.get_mut(from) {
                    s.hand_raised = raised;
                }
                let _ = self
                    .ui_tx
                    .send(UiEvent::HandRaised {
                        from: from.to_string(),
                        session_id,
                        raised,
                    })
                    .await;
            }
            MediaSignal::RelayElected {
                session_id,
                relay_node_id,
            } => {
                let _ = self
                    .ui_tx
                    .send(UiEvent::RelayElected {
                        session_id,
                        relay_node_id,
                    })
                    .await;
            }
            // 白板/举手/静音/屏幕帧等均走加密 CONTROL 帧，由 UI 层统一消费，
            // 不重复投递到 WebRTC DataChannel，避免事件重复。
            _ => {}
        }
        Ok(())
    }

    async fn spawn_session(&mut self, peer: &str, mut session: MediaSession) {
        let peer_key = peer.to_string();
        let session_id = session.session_id.clone();
        let (cmd_tx, cmd_rx) = mpsc::channel(32);
        let evt_tx = self.event_tx.clone();
        if let Some(rec) = self.recorder.clone() {
            session.set_recorder(rec);
        }
        tokio::spawn(async move {
            if let Err(e) = session.run(cmd_rx, evt_tx).await {
                tracing::warn!("WebRTC 会话异常: {e}");
            }
        });
        self.sessions.insert(
            peer_key.clone(),
            ActiveSession {
                session_id,
                cmd_tx,
                peer_id: peer_key,
                audio_muted: false,
                video_muted: false,
                hand_raised: false,
            },
        );
    }

    /// 通过已建立的数据通道向对端发送白板等辅助数据。
    pub async fn send_to_peer(&self, peer: &str, signal: &MediaSignal) -> anyhow::Result<()> {
        let bytes = serde_json::to_vec(signal)?;
        if let Some(s) = self.sessions.get(peer) {
            let _ = s.cmd_tx.send(bytes).await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reject_clears_incoming_and_next_invite_prompts_again() {
        let (event_tx, _event_rx) = mpsc::channel(16);
        let (ui_tx, mut ui_rx) = mpsc::channel(16);
        let (signal_tx, mut signal_rx) = mpsc::channel(16);
        let mut coord = MediaCoordinator::new(
            "me".into(),
            event_tx,
            ui_tx,
            signal_tx,
        );
        let peer = "peer-a";
        coord
            .on_signal(peer, MediaSignal::CallInvite {
                session_id: "s1".into(), video: false, screen_share: false,
            })
            .await
            .unwrap();
        assert!(matches!(ui_rx.try_recv(), Ok(UiEvent::CallInviteReceived { .. })));
        assert!(coord.incoming_invites.contains_key(peer));

        coord.reject_call(peer, "s1", "用户拒绝").await;
        assert!(!coord.incoming_invites.contains_key(peer));
        assert!(matches!(signal_rx.try_recv(), Ok((_, MediaSignal::CallReject { .. }))));
        // 拒绝本身不产生任何新的来电事件；页面提示可彻底清空
        assert!(ui_rx.try_recv().is_err());

        // 对方再次发起时才会重新提示
        coord
            .on_signal(peer, MediaSignal::CallInvite {
                session_id: "s2".into(), video: true, screen_share: false,
            })
            .await
            .unwrap();
        assert!(matches!(ui_rx.try_recv(), Ok(UiEvent::CallInviteReceived { .. })));
    }

    #[tokio::test]
    async fn end_call_clears_state_and_notifies_peer() {
        let (event_tx, _event_rx) = mpsc::channel(16);
        let (ui_tx, _ui_rx) = mpsc::channel(16);
        let (signal_tx, mut signal_rx) = mpsc::channel(16);
        let mut coord = MediaCoordinator::new("me".into(), event_tx, ui_tx, signal_tx);
        coord.outgoing_invites.insert("peer-b".into(), "s3".into());
        coord.end_call("peer-b", "s3").await;
        assert!(!coord.outgoing_invites.contains_key("peer-b"));
        assert!(!coord.sessions.contains_key("peer-b"));
        assert!(matches!(signal_rx.try_recv(), Ok((_, MediaSignal::CallEnd { .. }))));
    }

    /// 会议两人同时互相发起 CallInvite：必须通过节点 ID 决胜解除碰撞，
    /// 且自动接听发生在 on_signal 之后，最终双方都建立媒体会话，不产生普通通话 UI 事件。
    #[tokio::test]
    async fn meeting_mutual_invites_resolve_and_auto_accept_connects_media() {
        let offline = || lanzone_media::MediaConfig {
            audio_disabled: true,
            ..Default::default()
        };
        let mk = |id: &str| {
            let (event_tx, _event_rx) = mpsc::channel::<MediaEvent>(64);
            let (ui_tx, ui_rx) = mpsc::channel::<UiEvent>(64);
            let (signal_tx, signal_rx) = mpsc::channel::<(String, MediaSignal)>(64);
            let mut c = MediaCoordinator::new(id.into(), event_tx, ui_tx, signal_tx);
            c.set_media_config(offline());
            (c, ui_rx, signal_rx)
        };
        let (mut host, mut host_ui, mut host_sig) = mk("node-a");
        let (mut joiner, mut joiner_ui, mut joiner_sig) = mk("node-b");
        let members = vec!["node-a".to_string(), "node-b".to_string()];
        host.set_meeting_peers(members.clone());
        joiner.set_meeting_peers(members);

        let s_host = host.invite("node-b", true, false).await.unwrap();
        let (_, inv_from_host) = host_sig.try_recv().unwrap();
        let s_join = joiner.invite("node-a", true, false).await.unwrap();
        let (_, inv_from_joiner) = joiner_sig.try_recv().unwrap();
        assert!(matches!(inv_from_host, MediaSignal::CallInvite { .. }));
        assert!(matches!(inv_from_joiner, MediaSignal::CallInvite { .. }));

        // 两条邀请交叉到达双方
        joiner.on_signal("node-a", inv_from_host).await.unwrap();
        host.on_signal("node-b", inv_from_joiner).await.unwrap();

        // 会议成员之间的握手不得产生普通通话/挂断 UI 事件
        assert!(host_ui.try_recv().is_err(), "会议不应触发普通通话 UI 事件");
        assert!(joiner_ui.try_recv().is_err(), "会议不应触发普通通话 UI 事件");

        // ID 较小的一方保持主叫，接受来邀应失败；ID 较大的一方改接对方邀请
        assert!(host.accept_call("node-b", &s_join).await.is_err());
        joiner.accept_call("node-a", &s_host).await.unwrap();
        let (to, accept) = joiner_sig.try_recv().unwrap();
        assert_eq!(to, "node-a");
        assert!(matches!(&accept, MediaSignal::CallAccept { session_id } if session_id == &s_host));

        // 主叫收到 CallAccept 后生成 Offer
        host.on_signal("node-b", accept).await.unwrap();
        let (to, offer) = host_sig.try_recv().unwrap();
        assert_eq!(to, "node-b");
        assert!(matches!(&offer, MediaSignal::Offer { session_id, .. } if session_id == &s_host));

        // 被叫回 Answer，双方都进入会话态
        joiner.on_signal("node-a", offer).await.unwrap();
        assert_eq!(joiner.sessions.len(), 1);
        assert_eq!(
            joiner.sessions.get("node-a").map(|s| s.session_id.as_str()),
            Some(s_host.as_str()),
        );
        let (to, answer) = joiner_sig.try_recv().unwrap();
        assert_eq!(to, "node-a");
        host.on_signal("node-b", answer).await.unwrap();
        assert_eq!(host.sessions.len(), 1);
        assert_eq!(
            host.sessions.get("node-b").map(|s| s.session_id.as_str()),
            Some(s_host.as_str()),
        );

        // 整个会议握手过程都不应冒出普通通话的「已接听 / 已挂断」UI 事件
        assert!(host_ui.try_recv().is_err());
        assert!(joiner_ui.try_recv().is_err());
    }
}
