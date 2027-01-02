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
    /// 视频发送通道：摄像头采集的 JPEG 帧经会话转 H264 走 RTP 视频轨。
    pub video_tx: mpsc::Sender<Vec<u8>>,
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
    /// 上次向成员广播的当选中继：变化时才重发 RelayElected。
    last_announced_relay: Option<String>,
    /// 当前会议成员（含自己）。非空时拓扑与中继选举基于会议成员而非全体邻居。
    meeting_members: Vec<String>,
    /// 远端视频解码器（每对端一个）：H264 帧 → JPEG。
    video_decoders: HashMap<String, Result<lanzone_media::video::VideoDecoder, String>>,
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
            last_announced_relay: None,
            meeting_members: Vec::new(),
            video_decoders: HashMap::new(),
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

    /// 设置当前会议成员（含自己）。中继选举与拓扑决策以此为基准，
    /// 避免用全体邻居人数误判拓扑。
    pub fn set_meeting_members(&mut self, ids: Vec<String>) {
        self.meeting_members = ids;
    }

    /// 拓扑判定基准集合：在会议中用会议成员，否则退回全体邻居。
    fn topology_base(&self) -> &[String] {
        if self.meeting_members.len() >= 2 {
            &self.meeting_members
        } else {
            &self.participant_ids
        }
    }

    pub fn topology(&self) -> Topology {
        topology_for(self.topology_base().len())
    }

    pub fn relay(&self) -> Option<String> {
        elect_relay(self.topology_base())
    }

    pub fn is_relay(&self) -> bool {
        self.relay().as_deref() == Some(self.my_id.as_str())
    }

    /// 中继星型拓扑下的媒体连接决策：
    /// - Mesh（≤4 人）：全连接，任意两人直连；
    /// - ElectedRelay（>4 人）：只有中继与全员直连，非中继成员之间不建立直连，
    ///   其媒体经中继转发（见 `MediaSession` 的中继音频通道）。
    pub fn should_connect_to(&self, peer: &str) -> bool {
        if self.topology() == Topology::Mesh {
            return true;
        }
        self.is_relay() || self.relay().as_deref() == Some(peer)
    }

    /// 成员集合变化后调用：当选中继与上次广播不一致时，向全体成员广播
    /// `RelayElected`，保证所有客户端对中继的认知一致（确定性选举已保证结果相同）。
    pub async fn maybe_announce_relay(&mut self, meeting_id: &str) {
        let relay = match self.relay() {
            Some(r) => r,
            None => return,
        };
        if self.last_announced_relay.as_deref() == Some(relay.as_str()) {
            return;
        }
        self.last_announced_relay = Some(relay.clone());
        let peers: Vec<String> = self
            .topology_base()
            .iter()
            .filter(|p| **p != self.my_id)
            .cloned()
            .collect();
        for peer in peers {
            self.signal(
                &peer,
                MediaSignal::RelayElected {
                    session_id: meeting_id.to_string(),
                    relay_node_id: relay.clone(),
                },
            )
            .await;
        }
        let _ = self
            .ui_tx
            .send(UiEvent::RelayElected {
                session_id: meeting_id.to_string(),
                relay_node_id: relay,
            })
            .await;
    }

    fn bind_addr(&self) -> SocketAddr {
        "0.0.0.0:0".parse().unwrap()
    }

    async fn signal(&self, peer: &str, signal: MediaSignal) {
        let _ = self.outbound_signal.send((peer.to_string(), signal)).await;
    }

    /// 发起通话：仅发送邀请，待对方 CallAccept 后再创建 Offer。
    pub async fn invite(&mut self, peer: &str, video: bool, screen_share: bool) -> anyhow::Result<String> {
        // 中继星型拓扑（>4 人）下，非中继成员之间不建立直连，媒体经中继转发。
        if !self.should_connect_to(peer) {
            tracing::info!("中继拓扑：跳过与 {peer} 的直连，其媒体将经中继转发");
            return Ok(String::new());
        }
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
        // 当选中继：成员音频帧经本端上报转发给其他成员（星型拓扑的星心）
        if self.is_relay() {
            session.set_relay(true);
        }
        let (cmd_tx, cmd_rx) = mpsc::channel(32);
        let (video_tx, video_rx) = mpsc::channel(8);
        session.set_video_sender(video_rx);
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
                video_tx,
                peer_id: peer_key,
                audio_muted: false,
                video_muted: false,
                hand_raised: false,
            },
        );
    }

    /// 发送一帧摄像头 JPEG 到对端会话（会话内部转 H264 走 RTP 视频轨）。
    /// 会话不存在或视频队列满（编码跟不上采集）时丢弃，保持实时性优先。
    pub fn send_video_frame(&self, peer: &str, jpeg: &[u8]) {
        if let Some(s) = self.sessions.get(peer) {
            let _ = s.video_tx.try_send(jpeg.to_vec());
        }
    }

    /// 解码远端 H264 帧为 JPEG（复用现有 `CameraFrameReceived` UI 显示路径）。
    /// 解码器按对端懒加载；新会话建立时清掉旧解码器避免状态错位。
    pub fn decode_video_frame(&mut self, from: &str, h264: &[u8]) -> Option<Vec<u8>> {
        if !self.sessions.contains_key(from) {
            self.video_decoders.remove(from);
        }
        let dec = self
            .video_decoders
            .entry(from.to_string())
            .or_insert_with(lanzone_media::video::VideoDecoder::new);
        match dec {
            Ok(d) => d.decode_h264_to_jpeg(h264, 65).ok().flatten(),
            Err(_) => None,
        }
    }

    /// 中继音频转发：把某成员的 Opus 帧发给会议内其他成员的会话
    /// （0xA1 前缀标记，接收端会话本地播放，不再二次转发）。
    /// 由事件循环在收到 `MediaEvent::RelayAudio` 时调用。
    pub fn relay_audio(&self, from: &str, bytes: &[u8]) {
        let mut frame = Vec::with_capacity(bytes.len() + 1);
        frame.push(lanzone_media::RELAY_AUDIO_PREFIX);
        frame.extend_from_slice(bytes);
        for (peer, s) in &self.sessions {
            if peer == from {
                continue;
            }
            let _ = s.cmd_tx.try_send(frame.clone());
        }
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

    /// 中继拓扑决策：≤4 人全连接；>4 人只有中继与全员直连，非中继之间不直连。
    #[test]
    fn relay_topology_connectivity_matrix() {
        let mk = |id: &str, members: Vec<String>| {
            let (event_tx, _e) = mpsc::channel::<MediaEvent>(8);
            let (ui_tx, _u) = mpsc::channel::<UiEvent>(8);
            let (sig_tx, _s) = mpsc::channel::<(String, MediaSignal)>(8);
            let mut c = MediaCoordinator::new(id.into(), event_tx, ui_tx, sig_tx);
            c.set_meeting_members(members);
            c
        };
        let small: Vec<String> = ["a", "b", "c", "d"].iter().map(|s| s.to_string()).collect();
        // Mesh：任意成员互相直连
        let c = mk("b", small.clone());
        assert_eq!(c.topology(), Topology::Mesh);
        assert!(c.should_connect_to("a"));
        assert!(c.should_connect_to("d"));

        let big: Vec<String> = ["a", "b", "c", "d", "e"].iter().map(|s| s.to_string()).collect();
        // 中继（字典序最小 a）与全员直连
        let c = mk("a", big.clone());
        assert_eq!(c.topology(), Topology::ElectedRelay);
        assert!(c.is_relay());
        assert!(c.should_connect_to("b") && c.should_connect_to("e"));
        // 非中继成员：只直连中继
        let c = mk("c", big.clone());
        assert!(!c.is_relay());
        assert!(c.should_connect_to("a"));
        assert!(!c.should_connect_to("b"));
        assert!(!c.should_connect_to("e"));
        // 非会议成员（meeting_members 为空）退回 participant_ids 基准
        let (event_tx, _e) = mpsc::channel::<MediaEvent>(8);
        let (ui_tx, _u) = mpsc::channel::<UiEvent>(8);
        let (sig_tx, _s) = mpsc::channel::<(String, MediaSignal)>(8);
        let mut c = MediaCoordinator::new("me".into(), event_tx, ui_tx, sig_tx);
        c.set_participants(vec!["me".into(), "p".into()]);
        assert_eq!(c.topology(), Topology::Mesh);
        assert!(c.should_connect_to("p"));
    }

    /// 成员超过阈值后，中继当选需向其他成员广播且只广播一次（变化时才重发）。
    #[tokio::test]
    async fn relay_election_announced_once_to_all_members() {
        let (event_tx, _e) = mpsc::channel::<MediaEvent>(16);
        let (ui_tx, mut ui_rx) = mpsc::channel::<UiEvent>(16);
        let (sig_tx, mut sig_rx) = mpsc::channel::<(String, MediaSignal)>(16);
        let mut c = MediaCoordinator::new("node-b".into(), event_tx, ui_tx, sig_tx);
        let members: Vec<String> = ["node-a", "node-b", "node-c", "node-d", "node-e"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        c.set_meeting_members(members.clone());

        c.maybe_announce_relay("m1").await;
        // 4 个远端成员各收到一条 RelayElected，当选者为字典序最小的 node-a
        let mut notified = Vec::new();
        while let Ok((peer, sig)) = sig_rx.try_recv() {
            notified.push(peer);
            assert!(matches!(&sig, MediaSignal::RelayElected { relay_node_id, .. } if relay_node_id == "node-a"));
        }
        notified.sort();
        assert_eq!(notified, vec!["node-a", "node-c", "node-d", "node-e"]);
        assert!(matches!(ui_rx.try_recv(), Ok(UiEvent::RelayElected { relay_node_id, .. }) if relay_node_id == "node-a"));

        // 成员集合未变化：不重复广播
        c.maybe_announce_relay("m1").await;
        assert!(sig_rx.try_recv().is_err());

        // 成员退出后中继不变（node-a 仍在）：同样不重发
        let smaller: Vec<String> = members.iter().filter(|p| *p != "node-e").cloned().collect();
        c.set_meeting_members(smaller.clone());
        c.maybe_announce_relay("m1").await;
        assert!(sig_rx.try_recv().is_err());

        // 中继退出：改选 node-b（本机）并重新广播
        let without_a: Vec<String> = smaller.into_iter().filter(|p| p != "node-a").collect();
        c.set_meeting_members(without_a);
        c.maybe_announce_relay("m1").await;
        let mut re_elected = Vec::new();
        while let Ok((_, sig)) = sig_rx.try_recv() {
            assert!(matches!(&sig, MediaSignal::RelayElected { relay_node_id, .. } if relay_node_id == "node-b"));
            re_elected.push(());
        }
        assert_eq!(re_elected.len(), 2);
    }

    /// 中继音频转发：源成员帧发往其他所有会话并带 0xA1 前缀，源本身不收。
    #[test]
    fn relay_audio_forwards_to_other_sessions_only() {
        let (event_tx, _e) = mpsc::channel::<MediaEvent>(8);
        let (ui_tx, _u) = mpsc::channel::<UiEvent>(8);
        let (sig_tx, _s) = mpsc::channel::<(String, MediaSignal)>(8);
        let mut c = MediaCoordinator::new("node-a".into(), event_tx, ui_tx, sig_tx);
        let mut mk_active = |id: &str| {
            let (tx, mut rx) = mpsc::channel::<Vec<u8>>(8);
            let (vtx, _vrx) = mpsc::channel::<Vec<u8>>(8);
            c.sessions.insert(
                id.to_string(),
                ActiveSession {
                    session_id: format!("s-{id}"),
                    cmd_tx: tx,
                    video_tx: vtx,
                    peer_id: id.to_string(),
                    audio_muted: false,
                    video_muted: false,
                    hand_raised: false,
                },
            );
            rx
        };
        let mut rx_b = mk_active("node-b");
        let mut rx_c = mk_active("node-c");
        let mut rx_d = mk_active("node-d");

        c.relay_audio("node-b", &[1, 2, 3]);
        let got = rx_c.try_recv().unwrap();
        assert_eq!(got[0], lanzone_media::RELAY_AUDIO_PREFIX);
        assert_eq!(&got[1..], &[1, 2, 3]);
        let _ = rx_d.try_recv().unwrap();
        // 源成员不收到自己的帧
        assert!(rx_b.try_recv().is_err());
    }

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
