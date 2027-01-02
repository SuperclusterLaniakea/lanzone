//! 无服务器音视频与会议媒体层（基于 str0m Sans-IO WebRTC）。
//!
//! 设计要点：
//! - 无 STUN/TURN/信令服务器，仅使用局域网 host candidate；
//! - Offer/Answer 复用 `lanzone-core` 的加密 `CONTROL` 帧传输；
//! - ≤4 人使用 P2P Mesh；>4 人选举 zone 内一台客户端兼任轻量中继（SFU）；
//! - str0m 无内部线程，媒体会话由 tokio 驱动，内存占用可控。

pub mod audio;
pub mod recording;
pub mod video;

pub use recording::RecordingSink;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use str0m::change::{SdpAnswer, SdpOffer, SdpPendingOffer};
use str0m::channel::ChannelId;
use str0m::format::Codec;
use str0m::media::{Direction, Frequency, MediaKind, MediaTime, Mid, Pt};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc, RtcError};
use tokio::net::UdpSocket;
use tokio::sync::mpsc;

pub const DATA_CHANNEL_LABEL: &str = "lanzone-control";
pub const MESH_LIMIT: usize = 4;

#[derive(Debug, thiserror::Error)]
pub enum MediaError {
    #[error("WebRTC 错误: {0}")]
    Rtc(#[from] RtcError),
    #[error("SDP 解析失败: {0}")]
    Sdp(String),
    #[error("网络错误: {0}")]
    Io(#[from] std::io::Error),
    #[error("媒体会话状态不正确: {0}")]
    State(String),
}

/// 会议拓扑与信令消息，全部通过加密 CONTROL 帧传递。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MediaSignal {
    CallInvite {
        session_id: String,
        video: bool,
        screen_share: bool,
    },
    CallAccept {
        session_id: String,
    },
    CallReject {
        session_id: String,
        reason: String,
    },
    CallEnd {
        session_id: String,
    },
    Offer {
        session_id: String,
        sdp: String,
    },
    Answer {
        session_id: String,
        sdp: String,
    },
    IceCandidate {
        session_id: String,
        candidate: String,
    },
    MuteState {
        session_id: String,
        audio_muted: bool,
        video_muted: bool,
    },
    HandRaise {
        session_id: String,
        raised: bool,
    },
    RelayElected {
        session_id: String,
        relay_node_id: String,
    },
    /// 白板归一化坐标笔画（x/y 为 0..1）
    WhiteboardStroke {
        session_id: String,
        from_x: f32,
        from_y: f32,
        to_x: f32,
        to_y: f32,
        color: u32,
        width: f32,
        end: bool,
    },
    WhiteboardClear {
        session_id: String,
    },
    ScreenShareStart {
        session_id: String,
    },
    ScreenShareStop {
        session_id: String,
    },
    ScreenFrame {
        session_id: String,
        seq: u64,
        jpeg_b64: String,
    },
    /// 摄像头 JPEG 帧（通过加密控制帧传递，避免强依赖本机视频编码器）
    CameraFrame {
        session_id: String,
        seq: u64,
        jpeg_b64: String,
    },
    /// 请求对方允许远程协助（需对方显式授权）
    RemoteControlRequest {
        session_id: String,
    },
    /// 对方对远程协助请求的授权结果
    RemoteControlAuthorize {
        session_id: String,
        allowed: bool,
    },
    /// 远程输入事件（JSON：type=move/click/down/up/key/scroll）
    RemoteControlInput {
        session_id: String,
        payload: String,
    },
    /// 结束远程控制
    RemoteControlStop {
        session_id: String,
    },
    /// 多人会议邀请
    MeetingInvite {
        meeting_id: String,
        host: String,
        title: String,
        members: Vec<String>,
        video: bool,
    },
    /// 会议成员加入
    MeetingJoin {
        meeting_id: String,
        peer: String,
    },
    /// 会议成员拒绝邀请
    MeetingDecline {
        meeting_id: String,
        peer: String,
        reason: String,
    },
    /// 会议成员离开
    MeetingLeave {
        meeting_id: String,
        peer: String,
    },
    /// 主持人广播的会议最新状态（成员、共享者、发言人）
    MeetingState {
        meeting_id: String,
        host: String,
        title: String,
        members: Vec<String>,
        screen_sharer: Option<String>,
        active_speaker: String,
    },
    /// 开始/停止会议屏幕共享
    MeetingScreenShare {
        meeting_id: String,
        from: String,
        active: bool,
    },
    /// 会议屏幕共享帧（广播给所有参会者）
    MeetingScreenFrame {
        meeting_id: String,
        from: String,
        seq: u64,
        jpeg_b64: String,
    },
    /// 会议摄像头帧（广播给所有参会者）
    MeetingCameraFrame {
        meeting_id: String,
        from: String,
        seq: u64,
        jpeg_b64: String,
    },
    /// 会议成员静音状态
    MeetingMute {
        meeting_id: String,
        from: String,
        muted: bool,
    },
}

/// 媒体设备选择，来自 AppSettings。
#[derive(Debug, Clone, Default)]
pub struct MediaConfig {
    pub audio_input: Option<String>,
    pub audio_output: Option<String>,
    pub camera_device: Option<String>,
    /// 仅供离线单元测试：不唤醒本机声卡（避免 WASAPI/COM 在测试进程退出时崩溃）。
    pub audio_disabled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Topology {
    Mesh,
    ElectedRelay,
}

pub fn topology_for(peer_count: usize) -> Topology {
    if peer_count <= MESH_LIMIT {
        Topology::Mesh
    } else {
        Topology::ElectedRelay
    }
}

/// 确定性选举中继节点：按 node_id 字典序取最小者，所有客户端结果一致。
pub fn elect_relay(node_ids: &[String]) -> Option<String> {
    node_ids.iter().min().cloned()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum MediaEvent {
    Connected { peer_id: String, session_id: String },
    DataChannelOpen { peer_id: String, session_id: String },
    Data { peer_id: String, bytes: Vec<u8> },
    Disconnected { peer_id: String, session_id: String },
    /// 音频设备状态：Ready 或降级说明，UI 必须显示以便用户知晓。
    AudioStatus(String),
    /// 中继音频帧：当选中继收到某成员的 Opus 帧后上报，
    /// 由协调器以 `RELAY_AUDIO_PREFIX` 前缀转发给其他成员的会话。
    RelayAudio { from: String, bytes: Vec<u8> },
    /// 远端 H264 视频帧（str0m 帧级 API 已重组完整帧）。
    VideoFrame { from: String, bytes: Vec<u8> },
    Error(String),
}

/// DataChannel / 命令通道上中继音频帧的前缀标记：`[0xA1, Opus 帧...]`。
/// 其余不带此前缀的载荷仍按控制 JSON（白板等）处理。
pub const RELAY_AUDIO_PREFIX: u8 = 0xA1;

/// 单个 WebRTC 对等会话：持有 Rtc 状态机与 UDP socket，由 `run` 驱动。
pub struct MediaSession {
    pub peer_id: String,
    pub session_id: String,
    pub local_addr: SocketAddr,
    rtc: Rtc,
    socket: Arc<UdpSocket>,
    channel_id: Option<ChannelId>,
    pending_offer: Option<SdpPendingOffer>,
    #[allow(dead_code)]
    audio: Option<audio::AudioDevices>,
    mic_rx: Option<mpsc::Receiver<Vec<u8>>>,
    speaker_tx: Option<mpsc::Sender<Vec<u8>>>,
    audio_status: audio::AudioStatus,
    audio_mid: Option<Mid>,
    audio_pt: Option<Pt>,
    rtp_time: u64,
    recorder: Option<RecordingSink>,
    /// 当选中继模式：收到的音频帧上报 RelayAudio，由协调器转发给其他成员。
    relay: bool,
    /// 视频轨道：JPEG 输入队列（set_video_sender 注入）、协商出的 mid/PT、
    /// 懒加载的 H264 编码器与 90kHz RTP 时间基。
    video_rx: Option<mpsc::Receiver<Vec<u8>>>,
    video_mid: Option<Mid>,
    video_pt: Option<Pt>,
    video_encoder: Option<video::VideoEncoder>,
    video_rtp_time: u64,
}

fn start_audio(config: &MediaConfig) -> (
    Option<audio::AudioDevices>,
    Option<mpsc::Receiver<Vec<u8>>>,
    Option<mpsc::Sender<Vec<u8>>>,
    audio::AudioStatus,
) {
    if config.audio_disabled {
        return (None, None, None, audio::AudioStatus::Degraded("测试模式：未启用音频设备".into()));
    }
    let (devices, status) = audio::AudioDevices::start_with(
        config.audio_input.as_deref(),
        config.audio_output.as_deref(),
    );
    if !status.is_ready() {
        tracing::warn!("音频降级: {}", status.message());
    }
    match devices {
        Some((dev, mic_rx, speaker_tx)) => (Some(dev), mic_rx, speaker_tx, status),
        None => (None, None, None, status),
    }
}

fn opus_pt(rtc: &Rtc) -> Option<Pt> {
    rtc.codec_config()
        .params()
        .iter()
        .find(|p| p.spec().codec == Codec::Opus)
        .map(|p| p.pt())
}

fn h264_pt(rtc: &Rtc) -> Option<Pt> {
    rtc.codec_config()
        .params()
        .iter()
        .find(|p| p.spec().codec == Codec::H264)
        .map(|p| p.pt())
}

impl MediaSession {
    /// 作为发起方创建 Offer（含数据通道），返回 (会话, SDP Offer 字符串)。
    pub async fn create_offer(
        peer_id: String,
        session_id: String,
        bind_addr: SocketAddr,
        config: &MediaConfig,
    ) -> Result<(Self, String), MediaError> {
        let (mut rtc, socket, local_addr) = bind_rtc(bind_addr).await?;
        let mut change = rtc.sdp_api();
        let channel_id = change.add_channel(DATA_CHANNEL_LABEL.to_string());
        change.add_media(MediaKind::Audio, Direction::SendRecv, None, None, None);
        // 视频轨道：摄像头画面走 H264 RTP（信令层仅保留控制，不再传 JPEG b64）
        change.add_media(MediaKind::Video, Direction::SendRecv, None, None, None);
        let (offer, pending) = change
            .apply()
            .ok_or_else(|| MediaError::State("创建 Offer 失败".into()))?;
        let audio_pt = opus_pt(&rtc);
        let (audio, mic_rx, speaker_tx, audio_status) = start_audio(config);
        let session = Self {
            peer_id,
            session_id,
            local_addr,
            rtc,
            socket,
            channel_id: Some(channel_id),
            pending_offer: Some(pending),
            audio,
            mic_rx,
            speaker_tx,
            audio_status,
            audio_mid: None,
            audio_pt,
            rtp_time: 0,
            recorder: None,
            relay: false,
            video_rx: None,
            video_mid: None,
            video_pt: None,
            video_encoder: None,
            video_rtp_time: 0,
        };
        let sdp = offer.to_sdp_string();
        Ok((session, sdp))
    }

    /// 作为应答方接受 Offer，返回 (会话, SDP Answer 字符串)。
    pub async fn accept_offer(
        peer_id: String,
        session_id: String,
        bind_addr: SocketAddr,
        offer_sdp: &str,
        config: &MediaConfig,
    ) -> Result<(Self, String), MediaError> {
        let (mut rtc, socket, local_addr) = bind_rtc(bind_addr).await?;
        let offer = SdpOffer::from_sdp_string(offer_sdp)
            .map_err(|e| MediaError::Sdp(e.to_string()))?;
        let answer = rtc.sdp_api().accept_offer(offer)?;
        let audio_pt = opus_pt(&rtc);
        let (audio, mic_rx, speaker_tx, audio_status) = start_audio(config);
        Ok((
            Self {
                peer_id,
                session_id,
                local_addr,
                rtc,
                socket,
                channel_id: None,
                pending_offer: None,
                audio,
                mic_rx,
                speaker_tx,
                audio_status,
                audio_mid: None,
                audio_pt,
                rtp_time: 0,
                recorder: None,
                relay: false,
                video_rx: None,
                video_mid: None,
                video_pt: None,
                video_encoder: None,
                video_rtp_time: 0,
            },
            answer.to_sdp_string(),
        ))
    }

    /// 绑定本地会议录制汇；开始录制后收到的 Opus 包会写入 Ogg Opus 文件。
    pub fn set_recorder(&mut self, recorder: RecordingSink) {
        self.recorder = Some(recorder);
    }

    /// 开启中继模式：本端是会议当选中继，收到的成员音频帧额外上报 RelayAudio
    /// 供协调器转发给其他成员（本端照常播放，不受影响）。
    pub fn set_relay(&mut self, on: bool) {
        self.relay = on;
    }

    /// 注入视频发送队列：队列里是摄像头采集的 JPEG 帧，
    /// 会话内部转 H264 后经协商的视频轨道（RTP）发送。
    pub fn set_video_sender(&mut self, rx: mpsc::Receiver<Vec<u8>>) {
        self.video_rx = Some(rx);
    }

    /// 编码一帧 JPEG 并经视频轨道写出（90kHz 时钟，30fps 步进）。
    fn send_video_jpeg(&mut self, jpeg: &[u8]) -> Result<(), MediaError> {
        let Some(mid) = self.video_mid else {
            return Ok(()); // 视频轨未协商（旧版本对端），静默丢弃
        };
        let Some(pt) = self.video_pt else {
            return Ok(());
        };
        let Some(writer) = self.rtc.writer(mid) else {
            return Ok(());
        };
        let encoder = match self.video_encoder.as_mut() {
            Some(enc) => enc,
            None => {
                let Ok(enc) = video::VideoEncoder::new() else {
                    return Err(MediaError::State("H264 编码器初始化失败".into()));
                };
                self.video_encoder.insert(enc)
            }
        };
        let h264 = encoder.encode_jpeg(jpeg).map_err(MediaError::State)?;
        let time = MediaTime::new(self.video_rtp_time, Frequency::NINETY_KHZ);
        self.video_rtp_time = self.video_rtp_time.wrapping_add(3000); // 30fps
        writer.write(pt, Instant::now(), time, h264.as_slice())?;
        Ok(())
    }

    pub fn accept_answer(&mut self, answer_sdp: &str) -> Result<(), MediaError> {
        let answer = SdpAnswer::from_sdp_string(answer_sdp)
            .map_err(|e| MediaError::Sdp(e.to_string()))?;
        let pending = self
            .pending_offer
            .take()
            .ok_or_else(|| MediaError::State("没有待确认的 Offer".into()))?;
        self.rtc.sdp_api().accept_answer(pending, answer)?;
        Ok(())
    }

    pub fn add_ice_candidate(&mut self, candidate_sdp: &str) -> Result<(), MediaError> {
        let candidate = Candidate::from_sdp_string(candidate_sdp)
            .map_err(|e| MediaError::Sdp(e.to_string()))?;
        self.rtc.add_remote_candidate(candidate);
        Ok(())
    }

    pub fn send_data(&mut self, data: &[u8]) -> Result<(), MediaError> {
        let id = self
            .channel_id
            .ok_or_else(|| MediaError::State("数据通道尚未就绪".into()))?;
        let mut ch = self
            .rtc
            .channel(id)
            .ok_or_else(|| MediaError::State("数据通道已关闭".into()))?;
        ch.write(false, data)?;
        Ok(())
    }

    fn send_opus(&mut self, packet: Vec<u8>) -> Result<(), MediaError> {
        let (Some(mid), Some(pt)) = (self.audio_mid, self.audio_pt) else {
            return Ok(());
        };
        let Some(writer) = self.rtc.writer(mid) else {
            return Ok(());
        };
        let time = MediaTime::new(self.rtp_time, Frequency::FORTY_EIGHT_KHZ);
        self.rtp_time += audio::FRAME_SAMPLES as u64;
        writer.write(pt, Instant::now(), time, packet)?;
        Ok(())
    }

    /// 驱动 Rtc 输出、UDP 收发与事件分发，直到断开或外部取消。
    pub async fn run(
        mut self,
        mut cmds: mpsc::Receiver<Vec<u8>>,
        events: mpsc::Sender<MediaEvent>,
    ) -> Result<(), MediaError> {
        let mut buf = vec![0u8; 2000];
        let mut connected = false;
        let mut mic_rx = self.mic_rx.take();
        let mut video_rx = self.video_rx.take();
        let audio_status = self.audio_status.message();
        let _ = events.send(MediaEvent::AudioStatus(audio_status)).await;

        loop {
            match self.rtc.poll_output()? {
                Output::Timeout(deadline) => {
                    let wait = deadline.saturating_duration_since(Instant::now());
                    tokio::select! {
                        _ = tokio::time::sleep(wait) => {
                            self.rtc.handle_input(Input::Timeout(Instant::now()))?;
                        }
                        Some(data) = cmds.recv() => {
                            // 中继转发来的远端音频（0xA1 前缀）直接本地播放；
                            // 其余载荷仍走 DataChannel 发给对方（白板等控制消息）。
                            if data.first() == Some(&RELAY_AUDIO_PREFIX) {
                                if let Some(tx) = self.speaker_tx.as_ref() {
                                    let _ = tx.try_send(data[1..].to_vec());
                                }
                            } else {
                                let _ = self.send_data(&data);
                            }
                        }
                        Some(packet) = async {
                            match mic_rx.as_mut() {
                                Some(rx) => rx.recv().await,
                                None => std::future::pending().await,
                            }
                        }, if connected => {
                            if let Err(e) = self.send_opus(packet) {
                                tracing::debug!("语音包发送失败: {e}");
                            }
                        }
                        Some(jpeg) = async {
                            match video_rx.as_mut() {
                                Some(rx) => rx.recv().await,
                                None => std::future::pending().await,
                            }
                        }, if connected => {
                            if let Err(e) = self.send_video_jpeg(&jpeg) {
                                tracing::debug!("视频帧发送失败: {e}");
                            }
                        }
                        recv = self.socket.recv_from(&mut buf) => {
                            let (n, source) = recv?;
                            self.rtc.handle_input(Input::Receive(
                                Instant::now(),
                                Receive {
                                    proto: Protocol::Udp,
                                    source,
                                    destination: self.local_addr,
                                    contents: buf[..n].try_into()
                                        .map_err(|_| MediaError::State("UDP 包过大".into()))?,
                                },
                            ))?;
                        }
                    }
                }
                Output::Transmit(tx) => {
                    let _ = self.socket.send_to(&tx.contents, tx.destination).await;
                }
                Output::Event(ev) => match ev {
                    Event::Connected => {
                        connected = true;
                        let _ = events
                            .send(MediaEvent::Connected {
                                peer_id: self.peer_id.clone(),
                                session_id: self.session_id.clone(),
                            })
                            .await;
                    }
                    Event::IceConnectionStateChange(IceConnectionState::Disconnected) => {
                        break;
                    }
                    Event::ChannelOpen(id, label) => {
                        if label == DATA_CHANNEL_LABEL {
                            self.channel_id = Some(id);
                            let _ = events
                                .send(MediaEvent::DataChannelOpen {
                                    peer_id: self.peer_id.clone(),
                                    session_id: self.session_id.clone(),
                                })
                                .await;
                        }
                    }
                    Event::ChannelData(data) => {
                        if self.channel_id.is_none() {
                            self.channel_id = Some(data.id);
                        }
                        let _ = events
                            .send(MediaEvent::Data {
                                peer_id: self.peer_id.clone(),
                                bytes: data.data.to_vec(),
                            })
                            .await;
                    }
                    Event::MediaAdded(meta) => {
                        if meta.kind == MediaKind::Audio {
                            self.audio_mid = Some(meta.mid);
                            if self.audio_pt.is_none() {
                                self.audio_pt = opus_pt(&self.rtc);
                            }
                        } else if meta.kind == MediaKind::Video {
                            self.video_mid = Some(meta.mid);
                            if self.video_pt.is_none() {
                                self.video_pt = h264_pt(&self.rtc);
                            }
                        }
                    }
                    Event::MediaData(data) => {
                        if data.params.spec().codec == Codec::Opus {
                            if let Some(rec) = self.recorder.as_ref() {
                                rec.push_packet(&data.data);
                            }
                            if let Some(tx) = self.speaker_tx.as_ref() {
                                let _ = tx.try_send(data.data.to_vec());
                            }
                            // 中继模式：把成员音频帧上报协调器，转发给会议其他成员
                            if self.relay {
                                let _ = events
                                    .send(MediaEvent::RelayAudio {
                                        from: self.peer_id.clone(),
                                        bytes: data.data.to_vec(),
                                    })
                                    .await;
                            }
                        } else if data.params.spec().codec == Codec::H264 {
                            // 远端视频帧：交协调器解码后走现有 UI 显示路径
                            let _ = events
                                .send(MediaEvent::VideoFrame {
                                    from: self.peer_id.clone(),
                                    bytes: data.data.to_vec(),
                                })
                                .await;
                        }
                    }
                    _ => {}
                },
            }
        }

        if connected {
            let _ = events
                .send(MediaEvent::Disconnected {
                    peer_id: self.peer_id,
                    session_id: self.session_id,
                })
                .await;
        }
        Ok(())
    }
}

async fn bind_rtc(bind_addr: SocketAddr) -> Result<(Rtc, Arc<UdpSocket>, SocketAddr), MediaError> {
    let socket = Arc::new(UdpSocket::bind(bind_addr).await?);
    let bound = socket.local_addr()?;
    let mut rtc = Rtc::new(Instant::now());

    // 绑定 0.0.0.0 时不能把 0.0.0.0 写进 SDP candidate（RFC 8445 / str0m 会拒绝）。
    // 同时发布本机 LAN IP 与回环地址，兼顾跨机与同机回环验收。
    let mut candidates = Vec::new();
    if bound.ip().is_unspecified() {
        if let Ok(ip) = local_ip_address::local_ip() {
            candidates.push(SocketAddr::new(ip, bound.port()));
        }
        candidates.push(SocketAddr::new(std::net::Ipv4Addr::LOCALHOST.into(), bound.port()));
    } else {
        candidates.push(bound);
    }
    let local_addr = *candidates
        .first()
        .ok_or_else(|| MediaError::State("无法确定本地 candidate 地址".into()))?;
    for addr in &candidates {
        let candidate = Candidate::host(*addr, "udp")
            .map_err(|e| MediaError::Sdp(e.to_string()))?;
        rtc.add_local_candidate(candidate)
            .ok_or_else(|| MediaError::State("添加本地 candidate 失败".into()))?;
    }
    Ok((rtc, socket, local_addr))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mesh_and_relay_election() {
        assert_eq!(topology_for(1), Topology::Mesh);
        assert_eq!(topology_for(4), Topology::Mesh);
        assert_eq!(topology_for(5), Topology::ElectedRelay);
        assert_eq!(elect_relay(&[]), None);
        assert_eq!(
            elect_relay(&["bb".into(), "aa".into(), "cc".into()]),
            Some("aa".into())
        );
    }

    #[test]
    fn media_signal_roundtrip() {
        let sig = MediaSignal::WhiteboardStroke {
            session_id: "s1".into(),
            from_x: 0.1,
            from_y: 0.2,
            to_x: 0.3,
            to_y: 0.4,
            color: 0xff0000,
            width: 2.5,
            end: false,
        };
        let json = serde_json::to_string(&sig).unwrap();
        assert_eq!(serde_json::from_str::<MediaSignal>(&json).unwrap(), sig);
    }

    #[tokio::test]
    async fn webrtc_offer_answer_and_data_channel() {
        let bind = "127.0.0.1:0".parse().unwrap();
        let config = MediaConfig { audio_disabled: true, ..Default::default() };
        let (mut alice, offer) = MediaSession::create_offer("bob".into(), "s1".into(), bind, &config)
            .await
            .unwrap();
        let (bob, answer) = MediaSession::accept_offer("alice".into(), "s1".into(), bind, &offer, &config)
            .await
            .unwrap();
        alice.accept_answer(&answer).unwrap();

        let (a_evt_tx, mut a_evt_rx) = mpsc::channel(16);
        let (b_evt_tx, mut b_evt_rx) = mpsc::channel(16);
        let (a_cmd_tx, a_cmd_rx) = mpsc::channel(16);
        let (b_cmd_tx, b_cmd_rx) = mpsc::channel(16);
        let alice_task = tokio::spawn(async move { alice.run(a_cmd_rx, a_evt_tx).await });
        let bob_task = tokio::spawn(async move { bob.run(b_cmd_rx, b_evt_tx).await });

        let mut alice_connected = false;
        let mut bob_connected = false;
        let mut alice_channel = false;
        let mut bob_channel = false;
        let mut sent = false;
        let mut alice_got_pong = false;
        let mut bob_got_ping = false;
        for _ in 0..300 {
            tokio::select! {
                ev = a_evt_rx.recv() => match ev {
                    Some(MediaEvent::Connected { .. }) => alice_connected = true,
                    Some(MediaEvent::DataChannelOpen { .. }) => alice_channel = true,
                    Some(MediaEvent::Data { bytes, .. }) if bytes == b"pong" => alice_got_pong = true,
                    _ => {}
                },
                ev = b_evt_rx.recv() => match ev {
                    Some(MediaEvent::Connected { .. }) => bob_connected = true,
                    Some(MediaEvent::DataChannelOpen { .. }) => bob_channel = true,
                    Some(MediaEvent::Data { bytes, .. }) if bytes == b"ping" => {
                        bob_got_ping = true;
                        let _ = b_cmd_tx.try_send(b"pong".to_vec());
                    }
                    _ => {}
                },
                _ = tokio::time::sleep(std::time::Duration::from_millis(20)) => {}
            }
            if alice_channel && bob_channel && !sent {
                let _ = a_cmd_tx.try_send(b"ping".to_vec());
                sent = true;
            }
            if alice_got_pong && bob_got_ping {
                break;
            }
        }
        assert!(alice_connected, "Alice 未建立 WebRTC 连接");
        assert!(bob_connected, "Bob 未建立 WebRTC 连接");
        assert!(alice_channel && bob_channel, "数据通道未打开");
        assert!(bob_got_ping, "Bob 未收到数据通道消息");
        assert!(alice_got_pong, "Alice 未收到回包");
        alice_task.abort();
        bob_task.abort();
    }
}
