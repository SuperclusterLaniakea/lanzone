//! 应用服务聚合：发现、连接、消息、文件与文件夹传输、接收策略、历史。

use crate::audit::{AuditRecord, AuditStore, BandwidthDay, DiagnosticInfo, DiagnosticReport};
use crate::fsutil::{self, archive_path, path_within_roots, safe_join, sha256_file, LocalFile};
use crate::guest::{GuestChannel, GuestConfig, GuestSession, GuestUploadEvent};
use crate::history::{HistoryRecord, HistoryStore};
use crate::medialib::{CategoryStat, MediaCategory, MediaItem, MediaLibrary};
use crate::policy::{PolicyDecision, ReceiveMode, ReceivePolicy};
use crate::protocol::{
    decode_chunk, encode_chunk, AppMessage, ChatAttachment, Decision, FileEntry, FileOffer,
    MessageBody, SharedItem, CHUNK_SIZE,
};
use crate::ratelimit::RateLimiter;
use crate::upgrade::UpgradeManifest;
use lanzone_crypto::{random_bytes, DeviceIdentity, ZoneKey};
use lanzone_discovery::{DiscoveryConfig, DiscoveryEvent, DiscoveryHandle, PeerInfo};
use lanzone_proto::{frame_kind, PeerEnvelope};
use lanzone_transport::{FrameCodec, FrameReader, FrameWriter, TransportListener, TransportMode};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot, Mutex};
use tracing::{debug, warn};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("发现服务错误: {0}")]
    Discovery(#[from] lanzone_discovery::Error),
    #[error("传输错误: {0}")]
    Transport(#[from] lanzone_transport::Error),
    #[error("文件系统错误: {0}")]
    Fs(#[from] fsutil::Error),
    #[error("I/O 错误: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON 错误: {0}")]
    Json(#[from] serde_json::Error),
    #[error("SQLite 错误: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("节点未连接: {0}")]
    NotConnected(String),
    #[error("对端拒绝传输: {0}")]
    Rejected(String),
    #[error("等待对端决策超时")]
    DecisionTimeout,
    #[error("通道已关闭")]
    ChannelClosed,
    #[error("接收策略拒绝: {0}")]
    PolicyRejected(String),
    #[error("无效地址: {0}")]
    InvalidAddr(String),
}

pub type Result<T> = std::result::Result<T, Error>;

pub struct ServiceConfig {
    pub zone_name: String,
    pub zone_key: ZoneKey,
    pub identity: DeviceIdentity,
    pub discovery_port: u16,
    pub transport_port: u16,
    pub mode: TransportMode,
    pub save_root: PathBuf,
    pub policy: ReceivePolicy,
    pub history_path: PathBuf,
    /// 本地 SQLite 加密口令（默认 LanZone）
    pub db_password: String,
    /// 发现广播所用网卡 IPv4；None 表示自动（全部网卡）
    pub interface_ip: Option<Ipv4Addr>,
    /// 隐身：不广播自身存在，但可监听并主动连接邻居
    pub invisible: bool,
    /// mDNS 兜底发现（None=关闭；Some(true)=启用，广播被禁但组播可用的网络兜底）
    pub enable_mdns: Option<bool>,
}

#[derive(Debug, Clone)]
pub enum ServiceEvent {
    PeerJoined(PeerInfo),
    PeerLeft(String),
    TextReceived {
        from: String,
        nickname: String,
        text: String,
        ts: i64,
    },
    ChatAttachmentReceived {
        from: String,
        nickname: String,
        attachment: ChatAttachment,
        ts: i64,
    },
    IncomingOffer {
        from: String,
        nickname: String,
        offer: FileOffer,
        suggest_save_as: bool,
    },
    TransferStarted {
        transfer_id: String,
        from: String,
        file_count: usize,
        total_size: u64,
    },
    TransferProgress {
        transfer_id: String,
        received: u64,
        total: u64,
    },
    TransferCompleted {
        transfer_id: String,
        from: String,
        saved_paths: Vec<PathBuf>,
    },
    TransferFailed {
        transfer_id: String,
        reason: String,
    },
    MediaSignalReceived {
        from: String,
        nickname: String,
        signal: lanzone_media::MediaSignal,
    },
    UpgradeNoticeReceived {
        from: String,
        nickname: String,
        manifest: UpgradeManifest,
    },
    GroupTextReceived {
        from: String,
        nickname: String,
        text: String,
        ts: i64,
    },
    GroupChatTextReceived {
        group_id: String,
        group_name: String,
        members: Vec<String>,
        from: String,
        nickname: String,
        text: String,
        ts: i64,
    },
    ProfileReceived {
        from: String,
        signature: String,
        status: String,
        avatar_b64: Option<String>,
    },
    GuestUploaded(GuestUploadEvent),
    ShareListReceived {
        from: String,
        nickname: String,
        items: Vec<SharedItem>,
    },
    DirListingReceived {
        from: String,
        nickname: String,
        request_id: String,
        path: String,
        entries: Vec<SharedItem>,
        error: Option<String>,
    },
    FileRequestResultReceived {
        from: String,
        nickname: String,
        request_id: String,
        ok: bool,
        message: String,
    },
}

#[derive(Clone)]
struct LinkState {
    writer: Arc<Mutex<FrameWriter>>,
    peer_nick: String,
}

struct FileProgress {
    path: PathBuf,
    size: u64,
    written: u64,
    sha256: String,
    file: Option<File>,
}

struct ActiveTransfer {
    peer_id: String,
    pub sender_nick: String,
    files: HashMap<String, FileProgress>,
    total_files: usize,
    received: u64,
    total_size: u64,
    saved_paths: Vec<PathBuf>,
}

struct Inner {
    links: Mutex<HashMap<String, LinkState>>,
    pending_decisions: Mutex<HashMap<String, oneshot::Sender<Decision>>>,
    incoming_offers: Mutex<HashMap<String, (String, FileOffer)>>,
    transfers: Mutex<HashMap<String, ActiveTransfer>>,
    policy: std::sync::Mutex<ReceivePolicy>,
    limiter: Mutex<RateLimiter>,
    blacklist: std::sync::Mutex<HashSet<String>>,
    cancelled: Mutex<HashSet<String>>,
    /// 发送端已暂停的传输：分片循环在此等待，直到恢复或取消
    paused: Mutex<HashSet<String>>,
    invisible: AtomicBool,
    started_at: Instant,
    save_root: PathBuf,
    my_id: String,
    /// 本端已发布的共享根目录，用于校验远端浏览/下载请求，防止任意路径读取
    shared_roots: Mutex<Vec<SharedItem>>,
    /// 本端主动发起下载请求的 peer 及时间；收到其回传的 FileOffer 时自动接受
    auto_accept_peers: Mutex<HashSet<(String, Instant)>>,
}

pub struct LanZoneService {
    config: ServiceConfig,
    discovery: DiscoveryHandle,
    _listener: Arc<TransportListener>,
    inner: Arc<Inner>,
    events: mpsc::Sender<ServiceEvent>,
    history: Arc<HistoryStore>,
}

impl LanZoneService {
    /// 运行时切换隐身：不广播 HELLO、不回应 CHALLENGE、拒绝入站连接，
    /// 但仍监听他人 HELLO 并主动认证/建连，因此“别人看不到自己，自己能看到别人”。
    pub async fn set_invisible(&self, invisible: bool) {
        self.inner.invisible.store(invisible, Ordering::SeqCst);
        self.discovery.set_invisible(invisible);
        if invisible {
            // 立即释放已有链路，让此前已发现自己的邻居即时下线。
            self.inner.links.lock().await.clear();
        }
    }

    pub async fn start(config: ServiceConfig) -> Result<(Self, mpsc::Receiver<ServiceEvent>)> {
        std::fs::create_dir_all(&config.save_root)?;
        let (discovery, mut discovery_events) = lanzone_discovery::start(DiscoveryConfig {
            zone_name: config.zone_name.clone(),
            zone_key: config.zone_key.clone(),
            identity: config.identity.clone(),
            port: config.discovery_port,
            transport_port: config.transport_port,
            interface_ip: config.interface_ip,
            invisible: config.invisible,
            enable_mdns: config.enable_mdns,
            caps: lanzone_proto::caps::FILE_TRANSFER
                | lanzone_proto::caps::FOLDER_TRANSFER
                | lanzone_proto::caps::TEXT_MESSAGE
                | lanzone_proto::caps::AUDIO_VIDEO
                | lanzone_proto::caps::SCREEN_SHARE
                | lanzone_proto::caps::WHITEBOARD,
        })?;
        let listener = Arc::new(
            TransportListener::bind(config.mode, config.transport_port, &config.identity).await?,
        );
        let history = Arc::new(HistoryStore::open(
            &config.history_path,
            &config.db_password,
        )?);
        // 媒体库与审计表按需惰性创建，未使用这些功能时不执行建表与索引分配。
        let (events_tx, events_rx) = mpsc::channel(128);

        let inner = Arc::new(Inner {
            links: Mutex::new(HashMap::new()),
            pending_decisions: Mutex::new(HashMap::new()),
            incoming_offers: Mutex::new(HashMap::new()),
            transfers: Mutex::new(HashMap::new()),
            policy: std::sync::Mutex::new(config.policy.clone()),
            limiter: Mutex::new(RateLimiter::default()),
            blacklist: std::sync::Mutex::new(HashSet::new()),
            cancelled: Mutex::new(HashSet::new()),
            paused: Mutex::new(HashSet::new()),
            invisible: AtomicBool::new(config.invisible),
            started_at: Instant::now(),
            save_root: config.save_root.clone(),
            my_id: hex::encode(config.identity.node_id()),
            shared_roots: Mutex::new(Vec::new()),
            auto_accept_peers: Mutex::new(HashSet::new()),
        });

        // 接受循环
        {
            let listener = Arc::clone(&listener);
            let inner = Arc::clone(&inner);
            let events = events_tx.clone();
            let history = Arc::clone(&history);
            let identity = config.identity.clone();
            let key = config.zone_key.clone();
            let my_nick = config.identity.nickname().to_string();
            tokio::spawn(async move {
                loop {
                    match listener.accept(&identity, &key).await {
                        Ok((peer_id, codec)) => {
                            if inner.invisible.load(Ordering::SeqCst) {
                                debug!("隐身中，拒绝来自 {peer_id} 的入站连接");
                                continue;
                            }
                            register_link(inner.clone(), events.clone(), history.clone(), peer_id, String::new(), codec, my_nick.clone()).await;
                        }
                        Err(e) => {
                            warn!("接受连接失败: {e}");
                            tokio::time::sleep(Duration::from_millis(200)).await;
                        }
                    }
                }
            });
        }

        // 发现事件循环
        {
            let mode = config.mode;
            let inner = Arc::clone(&inner);
            let events = events_tx.clone();
            let history = Arc::clone(&history);
            let listener = Arc::clone(&listener);
            let identity = config.identity.clone();
            let key = config.zone_key.clone();
            let my_nick = config.identity.nickname().to_string();
            let my_id = hex::encode(identity.node_id());
            let invisible = Arc::clone(&inner);
            tokio::spawn(async move {
                while let Some(ev) = discovery_events.recv().await {
                    match ev {
                        DiscoveryEvent::PeerJoined(peer) => {
                            connect_discovered_peer(
                                &inner, &events, &history, &listener, mode,
                                &identity, &key, &my_nick, &my_id, &peer, invisible.invisible.load(Ordering::SeqCst),
                            ).await;
                            let _ = events.send(ServiceEvent::PeerJoined(peer)).await;
                        }
                        DiscoveryEvent::PeerUpdated(peer) => {
                            if let Some(link) = inner.links.lock().await.get_mut(&peer.node_id) {
                                link.peer_nick = peer.nickname.clone();
                            }
                            // 对端进程重启但 discovery 尚未判定离线时，会收到 PeerUpdated 而非 PeerJoined；
                            // 此时旧链路已断开，必须同样尝试重连，否则出现“互相可见但发送失败”。
                            connect_discovered_peer(
                                &inner, &events, &history, &listener, mode,
                                &identity, &key, &my_nick, &my_id, &peer, invisible.invisible.load(Ordering::SeqCst),
                            ).await;
                            let _ = events.send(ServiceEvent::PeerJoined(peer)).await;
                        }
                        DiscoveryEvent::PeerLeft(id) => {
                            inner.links.lock().await.remove(&id);
                            let _ = events.send(ServiceEvent::PeerLeft(id)).await;
                        }
                    }
                }
            });
        }

        // 周期性链路维护：断线重连与 missed PeerJoined 兜底
        {
            let discovery = discovery.clone();
            let inner = Arc::clone(&inner);
            let events = events_tx.clone();
            let history = Arc::clone(&history);
            let listener = Arc::clone(&listener);
            let identity = config.identity.clone();
            let key = config.zone_key.clone();
            let my_nick = config.identity.nickname().to_string();
            let my_id = hex::encode(identity.node_id());
            let mode = config.mode;
            let invisible = Arc::clone(&inner);
            tokio::spawn(async move {
                let mut ticker = tokio::time::interval(Duration::from_secs(3));
                ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                let mut last_attempt: HashMap<String, Instant> = HashMap::new();
                loop {
                    ticker.tick().await;
                    // 无邻居时不做任何重连检查与 HashMap 分配，保持后台静默。
                    let peers = discovery.peers_snapshot();
                    if peers.is_empty() {
                        last_attempt.clear();
                        continue;
                    }
                    for peer in peers {
                        if inner.links.lock().await.contains_key(&peer.node_id) {
                            last_attempt.remove(&peer.node_id);
                            continue;
                        }
                        // 选举方每 2s 重试；非选举方每 6s 兜底重试，避免双方都认为应由对方发起。
                        let elected = invisible.invisible.load(Ordering::SeqCst) || my_id.as_str() < peer.node_id.as_str();
                        let interval = if elected {
                            Duration::from_secs(2)
                        } else {
                            Duration::from_secs(6)
                        };
                        if last_attempt
                            .get(&peer.node_id)
                            .map(|t| t.elapsed() < interval)
                            .unwrap_or(false)
                        {
                            continue;
                        }
                        last_attempt.insert(peer.node_id.clone(), Instant::now());
                        let Ok(a) = peer.addr.parse::<SocketAddr>() else {
                            continue;
                        };
                        let addr = SocketAddr::new(a.ip(), peer.transport_port.max(1));
                        match listener
                            .connect(mode, &peer.node_id, addr, &identity, &key)
                            .await
                        {
                            Ok(codec) => {
                                debug!("链路维护重连 {} 成功", peer.node_id);
                                register_link(
                                    inner.clone(),
                                    events.clone(),
                                    history.clone(),
                                    peer.node_id.clone(),
                                    peer.nickname.clone(),
                                    codec,
                                    my_nick.clone(),
                                )
                                .await;
                            }
                            Err(e) => debug!("链路维护重连 {} 失败: {e}", peer.node_id),
                        }
                    }
                }
            });
        }

        Ok((
            Self {
                config,
                discovery,
                _listener: listener,
                inner,
                events: events_tx,
                history,
            },
            events_rx,
        ))
    }

    pub fn peers(&self) -> Vec<PeerInfo> {
        self.discovery.peers_snapshot()
    }

    /// 当前已建立加密链路的邻居 ID（用于群聊广播与资料同步）。
    /// 必须在 tokio 运行时内异步获取，避免 `blocking_lock()` 触发运行时嵌套阻塞 panic。
    pub async fn connected_peers(&self) -> Vec<String> {
        self.inner.links.lock().await.keys().cloned().collect()
    }

    pub fn history(&self, peer_id: &str, limit: usize) -> Result<Vec<HistoryRecord>> {
        Ok(self.history.recent(peer_id, limit)?)
    }

    pub fn node_id(&self) -> [u8; 16] {
        *self.config.identity.node_id()
    }

    pub fn nickname(&self) -> &str {
        self.config.identity.nickname()
    }

    pub fn shutdown(self) {
        self.discovery.shutdown();
    }

    /// 运行时切换全局默认接收策略。
    pub fn set_receive_mode(&self, mode: ReceiveMode) {
        self.inner.policy.lock().unwrap().default_mode = mode;
    }

    /// 运行时调整传输限速（字节/秒）；None 为不限速，Some(0) 为暂停。
    pub async fn set_rate_limit(&self, bytes_per_sec: Option<u64>) {
        crate::ratelimit::set_limit(&self.inner.limiter, bytes_per_sec).await;
    }

    pub async fn rate_limit(&self) -> Option<u64> {
        crate::ratelimit::limit(&self.inner.limiter).await
    }

    /// 扫描归档根目录并刷新媒体库索引。
    pub fn rescan_media(&self) -> Result<usize> {
        Ok(MediaLibrary::scan_root(self.history.conn(), &self.config.save_root)?)
    }

    pub fn media_list(
        &self,
        category: Option<MediaCategory>,
        query: &str,
        limit: usize,
    ) -> Result<Vec<MediaItem>> {
        Ok(MediaLibrary::list(self.history.conn(), category, query, limit)?)
    }

    pub fn media_stats(&self) -> Result<Vec<CategoryStat>> {
        Ok(MediaLibrary::stats(self.history.conn())?)
    }

    pub fn open_media(&self, path: &Path) -> Result<()> {
        MediaLibrary::open_with_system(path).map_err(Error::PolicyRejected)
    }

    pub fn audit_recent(&self, limit: usize) -> Result<Vec<AuditRecord>> {
        Ok(AuditStore::recent(self.history.conn(), limit)?)
    }

    pub fn bandwidth_by_day(&self, limit: usize) -> Result<Vec<BandwidthDay>> {
        Ok(AuditStore::bandwidth_by_day(self.history.conn(), limit)?)
    }

    pub async fn diagnostics(&self) -> Result<DiagnosticReport> {
        let rate_limit_bps = self.rate_limit().await;
        let info = DiagnosticInfo {
            version: env!("CARGO_PKG_VERSION").to_string(),
            node_id: hex::encode(self.node_id()),
            zone_name: self.config.zone_name.clone(),
            discovery_port: self.config.discovery_port,
            transport_port: self.config.transport_port,
            mode: format!("{:?}", self.config.mode).to_ascii_lowercase(),
            peers: self.peers().len(),
            links: self.inner.links.lock().await.len(),
            policy: format!("{:?}", self.inner.policy.lock().unwrap().default_mode),
            save_root: self.config.save_root.to_string_lossy().to_string(),
            rate_limit_bps,
            media_recording: false,
            uptime_secs: self.inner.started_at.elapsed().as_secs(),
        };
        Ok(AuditStore::diagnostics(self.history.conn(), info)?)
    }

    /// 开启限时二维码访客上传通道（不暴露 networktoken）。
    pub async fn start_guest_channel(
        &self,
        ttl: Duration,
        max_bytes: u64,
    ) -> Result<GuestSession> {
        let mut channel = GuestChannel::start(GuestConfig {
            zone_key: self.config.zone_key.clone(),
            save_root: self.config.save_root.clone(),
            sender_nick: "访客".to_string(),
            ttl,
            max_bytes,
            bind_port: 0,
            advertise_ip: self.config.interface_ip,
        })
        .await
        .map_err(Error::PolicyRejected)?;
        let url = channel.url.clone();
        let qr_url = channel.qr_url.clone();
        let qr_svg = channel.qr_svg.clone();
        let expires_at = channel.expires_at;
        let (stop_tx, mut stop_rx) = oneshot::channel::<()>();
        let events = self.events.clone();
        let conn = Arc::clone(self.history.conn());
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut stop_rx => break,
                    uploaded = channel.recv() => {
                        let Some(ev) = uploaded else { break };
                        let _ = MediaLibrary::upsert(&conn, &ev.path);
                        let _ = AuditStore::append(&conn, &AuditRecord {
                            id: hex::encode(lanzone_crypto::random_bytes::<8>()),
                            ts: chrono::Utc::now().timestamp_millis(),
                            kind: "guest_upload".into(),
                            peer_id: ev.from_ip.clone(),
                            detail: ev.filename.clone(),
                            bytes: ev.size,
                        });
                        let day = chrono::Local::now().format("%Y-%m-%d").to_string();
                        let _ = AuditStore::add_bandwidth(&conn, &day, "in", ev.size);
                        let _ = events.send(ServiceEvent::GuestUploaded(ev)).await;
                    }
                }
            }
        });
        Ok(GuestSession::new(url, qr_url, qr_svg, expires_at, stop_tx))
    }

    /// 设置黑名单：屏蔽其消息、文件与媒体信令，双向生效。
    pub fn set_blacklist(&self, ids: Vec<String>) {
        *self.inner.blacklist.lock().unwrap() = ids.into_iter().collect();
    }

    pub fn is_blacklisted(&self, peer_id: &str) -> bool {
        self.inner.blacklist.lock().unwrap().contains(peer_id)
    }

    /// 取消正在进行的传输，通知对端并停止后续分片读写。
    pub async fn cancel_transfer(&self, transfer_id: &str) -> Result<()> {
        let peer_id = {
            let transfers = self.inner.transfers.lock().await;
            transfers.get(transfer_id).map(|t| t.peer_id.clone())
        };
        let peer_id = match peer_id {
            Some(p) => Some(p),
            None => self.inner.incoming_offers.lock().await.get(transfer_id).map(|(p, _)| p.clone()),
        };
        self.inner.cancelled.lock().await.insert(transfer_id.to_string());
        self.inner.transfers.lock().await.remove(transfer_id);
        self.inner.incoming_offers.lock().await.remove(transfer_id);
        self.inner.pending_decisions.lock().await.remove(transfer_id);
        if let Some(peer) = peer_id {
            let from = hex::encode(self.config.identity.node_id());
            let nick = self.config.identity.nickname().to_string();
            let msg = AppMessage::new(&from, &nick, MessageBody::CancelTransfer {
                transfer_id: transfer_id.to_string(),
            });
            let _ = send_app_message(&self.inner, &peer, &msg).await;
        }
        let _ = self.events.send(ServiceEvent::TransferFailed {
            transfer_id: transfer_id.to_string(),
            reason: "传输已取消".into(),
        }).await;
        Ok(())
    }

    /// 暂停发送端分片：发送循环挂起，接收端保持已写入内容，恢复后从断点继续。
    pub async fn pause_transfer(&self, transfer_id: &str) -> Result<()> {
        self.inner.paused.lock().await.insert(transfer_id.to_string());
        Ok(())
    }

    /// 恢复已暂停的传输：发送循环从当前偏移继续推送剩余分片。
    pub async fn resume_transfer(&self, transfer_id: &str) -> Result<()> {
        self.inner.paused.lock().await.remove(transfer_id);
        Ok(())
    }

    /// 手动添加邻居：向 `ip[:discovery_port]` 单播 HELLO，走正常挑战握手与 Zone 校验。
    /// 广播被路由器/防火墙抑制时的兜底路径；此后每轮心跳对其单播刷新。
    pub fn add_manual_peer(&self, target: &str) -> Result<String> {
        let target = target.trim();
        let addr = if let Ok(sa) = target.parse::<std::net::SocketAddrV4>() {
            sa
        } else if let Ok(ip) = target.parse::<std::net::Ipv4Addr>() {
            std::net::SocketAddrV4::new(ip, self.discovery.port)
        } else {
            return Err(Error::PolicyRejected(format!(
                "无法解析邻居地址（需要 IPv4 或 IPv4:端口）: {target}"
            )));
        };
        self.discovery.add_manual_peer(addr);
        Ok(format!("已向 {addr} 单播 HELLO，等待 Zone 认证完成"))
    }

    pub async fn send_text(&self, peer_id: &str, text: impl Into<String>) -> Result<i64> {
        if self.is_blacklisted(peer_id) {
            return Err(Error::PolicyRejected("对方在黑名单中".into()));
        }
        let text = text.into();
        if !self.ensure_connected(peer_id, Duration::from_secs(4)).await {
            return Err(Error::NotConnected(peer_id.to_string()));
        }
        let from = hex::encode(self.config.identity.node_id());
        let nick = self.config.identity.nickname().to_string();
        let msg = AppMessage::new(&from, &nick, MessageBody::Text { text: text.clone() });
        send_app_message(&self.inner, peer_id, &msg).await?;
        self.history.append(&HistoryRecord {
            id: msg.id.clone(),
            peer_id: peer_id.to_string(),
            direction: "out".into(),
            body: serde_json::to_string(&msg.body)?,
            ts: msg.ts,
        })?;
        let _ = AuditStore::append(
            self.history.conn(),
            &AuditRecord {
                id: format!("audit-{}", msg.id),
                ts: msg.ts,
                kind: "text_sent".into(),
                peer_id: peer_id.to_string(),
                // 审计表明文存储，不写入聊天正文（正文仅存于加密的 messages 表）
                detail: "文字消息".into(),
                bytes: text.len() as u64,
            },
        );
        Ok(msg.ts)
    }

    /// 发送聊天附件消息（图片内联 / 文件与文件夹卡片）。
    pub async fn send_chat_attachment(
        &self,
        peer_id: &str,
        attachment: ChatAttachment,
    ) -> Result<i64> {
        if self.is_blacklisted(peer_id) {
            return Err(Error::PolicyRejected("对方在黑名单中".into()));
        }
        if attachment.data_b64.as_ref().is_some_and(|d| d.len() > 4 * 1024 * 1024) {
            return Err(Error::PolicyRejected("图片超过 3MB，请改用文件发送".into()));
        }
        if !self.ensure_connected(peer_id, Duration::from_secs(4)).await {
            return Err(Error::NotConnected(peer_id.to_string()));
        }
        let from = hex::encode(self.config.identity.node_id());
        let nick = self.config.identity.nickname().to_string();
        let msg = AppMessage::new(&from, &nick, MessageBody::ChatAttachment(attachment));
        send_app_message(&self.inner, peer_id, &msg).await?;
        self.history.append(&HistoryRecord {
            id: msg.id.clone(),
            peer_id: peer_id.to_string(),
            direction: "out".into(),
            body: serde_json::to_string(&msg.body)?,
            ts: msg.ts,
        })?;
        Ok(msg.ts)
    }

    /// Zone 内全员广播文字（飞秋群聊），逐条经加密控制帧发送。
    pub async fn send_group_text(&self, text: impl Into<String>) -> Result<usize> {
        let text = text.into();
        let from = hex::encode(self.config.identity.node_id());
        let nick = self.config.identity.nickname().to_string();
        let msg = AppMessage::new(&from, &nick, MessageBody::GroupText { text });
        let mut peers = self.discovery.peers_snapshot().into_iter()
            .map(|p| p.node_id).collect::<Vec<_>>();
        peers.extend(self.connected_peers().await);
        peers.sort();
        peers.dedup();
        let mut delivered = 0;
        for peer in peers {
            if self.is_blacklisted(&peer) {
                continue;
            }
            if !self.ensure_connected(&peer, Duration::from_secs(2)).await {
                continue;
            }
            if send_app_message(&self.inner, &peer, &msg).await.is_ok() {
                delivered += 1;
            }
        }
        Ok(delivered)
    }

    /// 向指定成员群聊发送消息（非全员广播），仅投递给 members 中的在线邻居。
    /// 群 ID 与成员清单随消息下发，接收端据此自动建立/更新本地群会话。
    pub async fn send_group_chat_to(
        &self,
        group_id: &str,
        group_name: &str,
        members: &[String],
        text: impl Into<String>,
    ) -> Result<usize> {
        let text = text.into();
        let from = hex::encode(self.config.identity.node_id());
        let nick = self.config.identity.nickname().to_string();
        let msg = AppMessage::new(
            &from,
            &nick,
            MessageBody::GroupChatText {
                group_id: group_id.to_string(),
                group_name: group_name.to_string(),
                members: members.to_vec(),
                text,
            },
        );
        // 群成员可能仅完成 UDP 发现、尚未建立加密传输通道；逐个主动建连，
        // 否则 send_app_message 会静默失败，导致「我发了消息但群里没人收到」。
        let mut delivered = 0;
        for peer in members {
            if peer == &from || self.is_blacklisted(peer) {
                continue;
            }
            if !self.ensure_connected(peer, Duration::from_secs(2)).await {
                continue;
            }
            if send_app_message(&self.inner, peer, &msg).await.is_ok() {
                delivered += 1;
            }
        }
        Ok(delivered)
    }

    /// 向单个邻居同步昵称、签名、状态与头像（base64 PNG）。
    pub async fn send_profile(
        &self,
        peer_id: &str,
        signature: &str,
        status: &str,
        avatar_b64: Option<String>,
    ) -> Result<()> {
        let from = hex::encode(self.config.identity.node_id());
        let nick = self.config.identity.nickname().to_string();
        let msg = AppMessage::new(
            &from,
            &nick,
            MessageBody::Profile {
                signature: signature.to_string(),
                status: status.to_string(),
                avatar_b64,
            },
        );
        send_app_message(&self.inner, peer_id, &msg).await
    }

    /// 向所有已连接邻居广播个人资料。
    pub async fn broadcast_profile(
        &self,
        signature: &str,
        status: &str,
        avatar_b64: Option<String>,
    ) -> usize {
        let peers = self.connected_peers().await;
        let mut count = 0;
        for peer in peers {
            if self.send_profile(&peer, signature, status, avatar_b64.clone()).await.is_ok() {
                count += 1;
            }
        }
        count
    }

    /// 向所有已连接邻居广播媒体库共享清单。
    pub async fn send_share_list(&self, items: Vec<SharedItem>) -> usize {
        let from = hex::encode(self.config.identity.node_id());
        let nick = self.config.identity.nickname().to_string();
        let msg = AppMessage::new(&from, &nick, MessageBody::ShareList { items });
        let mut count = 0;
        for peer in self.connected_peers().await {
            if send_app_message(&self.inner, &peer, &msg).await.is_ok() {
                count += 1;
            }
        }
        count
    }

    /// 通过加密控制帧发送 WebRTC 信令与会议控制消息。
    pub async fn send_media_signal(
        &self,
        peer_id: &str,
        signal: lanzone_media::MediaSignal,
    ) -> Result<()> {
        if self.is_blacklisted(peer_id) {
            return Err(Error::PolicyRejected("对方在黑名单中".into()));
        }
        let from = hex::encode(self.config.identity.node_id());
        let nick = self.config.identity.nickname().to_string();
        let msg = AppMessage::new(&from, &nick, MessageBody::MediaSignal(signal));
        if !self.ensure_connected(peer_id, Duration::from_secs(4)).await {
            return Err(Error::NotConnected(peer_id.to_string()));
        }
        send_app_message(&self.inner, peer_id, &msg).await
    }

    pub async fn send_path(&self, peer_id: &str, path: &Path) -> Result<String> {
        if self.is_blacklisted(peer_id) {
            return Err(Error::PolicyRejected("对方在黑名单中".into()));
        }
        if !self.ensure_connected(peer_id, Duration::from_secs(4)).await {
            return Err(Error::NotConnected(peer_id.to_string()));
        }
        let from = self.inner.my_id.clone();
        let nick = self.config.identity.nickname().to_string();
        send_path_inner(
            &self.inner,
            &self.events,
            &self.history,
            &from,
            &nick,
            peer_id,
            path,
        )
        .await
    }


    /// 确保与指定 peer 存在加密传输链路；发现已完成但链路偶发断开时等待自愈，
    /// 若按 node_id 选举应由本端发起则立即主动连接。
    pub async fn ensure_connected(&self, peer_id: &str, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let my_id = self.inner.my_id.clone();
        let nick = self.config.identity.nickname().to_string();
        loop {
            if self.inner.links.lock().await.contains_key(peer_id) {
                return true;
            }
            let invisible = self.inner.invisible.load(Ordering::SeqCst);
            if let Some(peer) = self.discovery.peers_snapshot().iter().find(|p| p.node_id == peer_id).cloned() {
                if invisible || my_id < peer.node_id {
                    connect_discovered_peer(
                        &self.inner,
                        &self.events,
                        &self.history,
                        &self._listener,
                        self.config.mode,
                        &self.config.identity,
                        &self.config.zone_key,
                        &nick,
                        &my_id,
                        &peer,
                        invisible,
                    )
                    .await;
                }
            }
            if self.inner.links.lock().await.contains_key(peer_id) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    /// 同步本端已发布的共享根目录，用于校验远端浏览/下载请求。
    pub async fn set_shared_items(&self, items: Vec<SharedItem>) {
        *self.inner.shared_roots.lock().await = items;
    }

    /// 拉取式下载：请求对端发送其共享列表中的文件或文件夹。
    /// 请求方会记录该 peer，收到其回传的 FileOffer 时自动接受，无需再手动确认。
    pub async fn request_file(&self, peer_id: &str, path: &str) -> Result<String> {
        if self.is_blacklisted(peer_id) {
            return Err(Error::PolicyRejected("对方在黑名单中".into()));
        }
        if !self.ensure_connected(peer_id, Duration::from_secs(4)).await {
            return Err(Error::NotConnected(peer_id.to_string()));
        }
        {
            let mut pending = self.inner.auto_accept_peers.lock().await;
            pending.retain(|(_, t)| t.elapsed() < Duration::from_secs(300));
            pending.insert((peer_id.to_string(), Instant::now()));
        }
        let request_id = hex::encode(random_bytes::<8>());
        let from = self.inner.my_id.clone();
        let nick = self.config.identity.nickname().to_string();
        let msg = AppMessage::new(
            &from,
            &nick,
            MessageBody::RequestFile {
                request_id: request_id.clone(),
                path: path.to_string(),
            },
        );
        send_app_message(&self.inner, peer_id, &msg).await?;
        Ok(request_id)
    }

    /// 浏览对端共享文件夹内的直接子项。
    pub async fn list_dir(&self, peer_id: &str, path: &str) -> Result<String> {
        if self.is_blacklisted(peer_id) {
            return Err(Error::PolicyRejected("对方在黑名单中".into()));
        }
        if !self.ensure_connected(peer_id, Duration::from_secs(4)).await {
            return Err(Error::NotConnected(peer_id.to_string()));
        }
        let request_id = hex::encode(random_bytes::<8>());
        let from = self.inner.my_id.clone();
        let nick = self.config.identity.nickname().to_string();
        let msg = AppMessage::new(
            &from,
            &nick,
            MessageBody::ListDir {
                request_id: request_id.clone(),
                path: path.to_string(),
            },
        );
        send_app_message(&self.inner, peer_id, &msg).await?;
        Ok(request_id)
    }

    /// 对收到的 IncomingOffer 作出决策；save_as 为另存为的根目录或单文件路径。
    pub async fn decide(
        &self,
        transfer_id: &str,
        accept: bool,
        save_as: Option<PathBuf>,
    ) -> Result<()> {
        let (peer_id, offer) = self
            .inner
            .incoming_offers
            .lock()
            .await
            .remove(transfer_id)
            .ok_or_else(|| Error::PolicyRejected("没有待决策的传输请求".into()))?;
        let from = hex::encode(self.config.identity.node_id());
        let nick = self.config.identity.nickname().to_string();
        let decision = Decision {
            transfer_id: transfer_id.to_string(),
            accept,
            save_as: save_as.as_ref().map(|p| p.to_string_lossy().to_string()),
            // 断点续传：把目标路径已有写入量作为偏移告知发送方（仅单文件启用）
            resume_offset: probe_resume_offset(&self.inner, &offer, &save_as),
            reason: if accept {
                None
            } else {
                Some("用户拒绝".into())
            },
        };
        let msg = AppMessage::new(&from, &nick, MessageBody::Decision(decision.clone()));
        send_app_message(&self.inner, &peer_id, &msg).await?;
        if accept {
            register_incoming(&self.inner, &self.events, &peer_id, &offer, save_as).await;
        }
        Ok(())
    }
}

async fn send_path_inner(
    inner: &Arc<Inner>,
    _events: &mpsc::Sender<ServiceEvent>,
    history: &Arc<HistoryStore>,
    from: &str,
    nick: &str,
    peer_id: &str,
    path: &Path,
) -> Result<String> {
    let files = fsutil::collect_path(path)?;
    if files.is_empty() {
        return Err(Error::Fs(fsutil::Error::UnsafePath("空文件夹".into())));
    }
    let entries: Vec<FileEntry> = files
        .iter()
        .map(|f| FileEntry {
            rel_path: f.rel_path.clone(),
            size: f.size,
            sha256: f.sha256.clone(),
        })
        .collect();
    let total_size: u64 = files.iter().map(|f| f.size).sum();
    let transfer_id = hex::encode(random_bytes::<16>());
    let offer = FileOffer {
        transfer_id: transfer_id.clone(),
        files: entries,
        total_size,
        sender_nick: nick.to_string(),
    };
    let (tx, rx) = oneshot::channel();
    inner
        .pending_decisions
        .lock()
        .await
        .insert(transfer_id.clone(), tx);

    let msg = AppMessage::new(from, nick, MessageBody::FileOffer(offer));
    if let Err(e) = send_app_message(inner, peer_id, &msg).await {
        inner.pending_decisions.lock().await.remove(&transfer_id);
        return Err(e);
    }
    let decision = tokio::time::timeout(Duration::from_secs(300), rx)
        .await
        .map_err(|_| Error::DecisionTimeout)?
        .map_err(|_| Error::ChannelClosed)?;
    if !decision.accept {
        return Err(Error::Rejected(decision.reason.unwrap_or_else(|| "对端拒绝".into())));
    }

    let link = inner
        .links
        .lock()
        .await
        .get(peer_id)
        .cloned()
        .ok_or_else(|| Error::NotConnected(peer_id.to_string()))?;
    let id_arr: [u8; 16] = hex::decode(&transfer_id).unwrap().try_into().unwrap();

    // 断点续传：接收方在 Decision.resume_offset 携带已写入字节数（当前仅单文件传输启用）
    let mut start_offset = 0u64;
    if files.len() == 1 && decision.resume_offset > 0 && decision.resume_offset < files[0].size {
        start_offset = decision.resume_offset;
    }

    // 发送端进度：每 300ms 节流上报一次（含续传起点），驱动本地暂停/取消 UI
    let mut sent_total = if files.len() == 1 { start_offset } else { 0 };
    let mut last_emit = Instant::now();
    let _ = _events
        .send(ServiceEvent::TransferProgress {
            transfer_id: transfer_id.clone(),
            received: sent_total,
            total: total_size,
        })
        .await;

    for LocalFile {
        rel_path,
        abs_path,
        size: _,
        sha256: _,
    } in &files
    {
        let mut file = File::open(abs_path)?;
        let mut offset = if files.len() == 1 { start_offset } else { 0 };
        if offset > 0 {
            file.seek(SeekFrom::Start(offset))?;
        }
        let mut buf = vec![0u8; CHUNK_SIZE];
        loop {
            if inner.cancelled.lock().await.contains(&transfer_id) {
                return Err(Error::PolicyRejected("传输已取消".into()));
            }
            // 暂停：挂起发送循环，等待恢复；QUIC/TCP 流控天然背压接收端
            while inner.paused.lock().await.contains(&transfer_id) {
                if inner.cancelled.lock().await.contains(&transfer_id) {
                    return Err(Error::PolicyRejected("传输已取消".into()));
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            inner.limiter.lock().await.acquire(n as u64).await;
            let frame = encode_chunk(&id_arr, rel_path, offset, &buf[..n]);
            let mut w = link.writer.lock().await;
            w.send_frame(frame_kind::FILE_CHUNK as u8, &frame).await?;
            drop(w);
            offset += n as u64;
            sent_total += n as u64;
            if last_emit.elapsed() >= Duration::from_millis(300) {
                last_emit = Instant::now();
                let _ = _events
                    .send(ServiceEvent::TransferProgress {
                        transfer_id: transfer_id.clone(),
                        received: sent_total.min(total_size),
                        total: total_size,
                    })
                    .await;
            }
        }
    }
    let done = AppMessage::new(
        from,
        nick,
        MessageBody::TransferDone {
            transfer_id: transfer_id.clone(),
        },
    );
    send_app_message(inner, peer_id, &done).await?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let day = chrono::Local::now().format("%Y-%m-%d").to_string();
    let _ = AuditStore::add_bandwidth(history.conn(), &day, "out", total_size);
    let _ = AuditStore::append(
        history.conn(),
        &AuditRecord {
            id: format!("audit-{transfer_id}"),
            ts: chrono::Utc::now().timestamp_millis(),
            kind: "transfer_sent".into(),
            peer_id: peer_id.to_string(),
            detail: files
                .iter()
                .map(|f| f.rel_path.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            bytes: total_size,
        },
    );
    Ok(transfer_id)
}


#[allow(clippy::too_many_arguments)]
async fn connect_discovered_peer(
    inner: &Arc<Inner>,
    events: &mpsc::Sender<ServiceEvent>,
    history: &Arc<HistoryStore>,
    listener: &TransportListener,
    mode: TransportMode,
    identity: &DeviceIdentity,
    key: &ZoneKey,
    my_nick: &str,
    my_id: &str,
    peer: &lanzone_discovery::PeerInfo,
    invisible: bool,
) {
    let Ok(a) = peer.addr.parse::<SocketAddr>() else {
        return;
    };
    let addr = SocketAddr::new(a.ip(), peer.transport_port.max(1));
    // 按 node_id 字典序选举唯一发起方，避免双方同时主动连接产生碰撞
    let should_initiate = invisible || my_id < peer.node_id.as_str();
    if !should_initiate || inner.links.lock().await.contains_key(&peer.node_id) {
        return;
    }
    match listener
        .connect(mode, &peer.node_id, addr, identity, key)
        .await
    {
        Ok(codec) => {
            register_link(
                inner.clone(),
                events.clone(),
                history.clone(),
                peer.node_id.clone(),
                peer.nickname.clone(),
                codec,
                my_nick.to_string(),
            )
            .await;
        }
        Err(e) => debug!("主动连接 {} 失败: {e}", peer.node_id),
    }
}

async fn register_link(
    inner: Arc<Inner>,
    events: mpsc::Sender<ServiceEvent>,
    history: Arc<HistoryStore>,
    peer_id: String,
    peer_nick: String,
    codec: FrameCodec,
    my_nick: String,
) {
    let (reader, writer) = codec.split();
    let writer = Arc::new(Mutex::new(writer));
    inner.links.lock().await.insert(
        peer_id.clone(),
        LinkState {
            writer: Arc::clone(&writer),
            peer_nick,
        },
    );
    // 新连接替换旧连接；旧 reader_loop 退出时由 Arc::ptr_eq 保护，不会误删新 link。
    tokio::spawn(async move {
        reader_loop(inner, events, history, peer_id, reader, my_nick, writer).await;
    });
}

async fn reader_loop(
    inner: Arc<Inner>,
    events: mpsc::Sender<ServiceEvent>,
    history: Arc<HistoryStore>,
    peer_id: String,
    mut reader: FrameReader,
    my_nick: String,
    writer: Arc<Mutex<FrameWriter>>,
) {
    loop {
        match reader.recv_frame().await {
            Ok((kind, payload)) => match kind {
                k if k == frame_kind::CONTROL as u8 => {
                    use prost::Message as _;
                    let Ok(env) = PeerEnvelope::decode(payload.as_slice()) else {
                        continue;
                    };
                    let Ok(msg) = serde_json::from_slice::<AppMessage>(&env.payload) else {
                        continue;
                    };
                    handle_app_message(&inner, &events, &history, &peer_id, &my_nick, msg).await;
                }
                k if k == frame_kind::FILE_CHUNK as u8 => {
                    handle_chunk(&inner, &events, &history, &payload).await;
                }
                _ => {}
            },
            Err(e) => {
                debug!("与 {peer_id} 的连接断开: {e}");
                break;
            }
        }
    }
    let mut links = inner.links.lock().await;
    if links
        .get(&peer_id)
        .is_some_and(|l| Arc::ptr_eq(&l.writer, &writer))
    {
        links.remove(&peer_id);
    }
}

async fn handle_app_message(
    inner: &Arc<Inner>,
    events: &mpsc::Sender<ServiceEvent>,
    history: &Arc<HistoryStore>,
    peer_id: &str,
    my_nick: &str,
    msg: AppMessage,
) {
    if inner.blacklist.lock().unwrap().contains(peer_id)
        && !matches!(msg.body, MessageBody::CancelTransfer { .. })
    {
        return;
    }
    match msg.body {
        MessageBody::Text { text } => {
            let _ = history.append(&HistoryRecord {
                id: msg.id.clone(),
                peer_id: peer_id.to_string(),
                direction: "in".into(),
                body: serde_json::to_string(&MessageBody::Text { text: text.clone() })
                    .unwrap_or_default(),
                ts: msg.ts,
            });
            let _ = AuditStore::append(
                history.conn(),
                &AuditRecord {
                    id: format!("audit-{}", msg.id),
                    ts: msg.ts,
                    kind: "text_received".into(),
                    peer_id: peer_id.to_string(),
                    detail: "文字消息".into(),
                    bytes: text.len() as u64,
                },
            );
            let _ = events
                .send(ServiceEvent::TextReceived {
                    from: peer_id.to_string(),
                    nickname: msg.from_nick,
                    text,
                    ts: msg.ts,
                })
                .await;
        }
        MessageBody::ChatAttachment(mut attachment) => {
            // 内联图片自动落盘到 received/<对方昵称>/，使双端「另存为 / 下载图片」无需二次请求
            if attachment.kind == "image" {
                use base64::Engine as _;
                if let Some(bytes) = attachment.data_b64.as_deref()
                    .and_then(|s| base64::engine::general_purpose::STANDARD.decode(s).ok())
                {
                    let name = if attachment.name.is_empty() { "image.jpg".into() } else { attachment.name.clone() };
                    if let Ok(target) = crate::fsutil::archive_path(&inner.save_root, &msg.from_nick, &name) {
                        if let Some(parent) = target.parent() {
                            let _ = std::fs::create_dir_all(parent);
                        }
                        if std::fs::write(&target, &bytes).is_ok() {
                            attachment.remote_path = Some(target.to_string_lossy().into_owned());
                        }
                    }
                }
            }
            let _ = history.append(&HistoryRecord {
                id: msg.id.clone(),
                peer_id: peer_id.to_string(),
                direction: "in".into(),
                body: serde_json::to_string(&MessageBody::ChatAttachment(attachment.clone()))
                    .unwrap_or_default(),
                ts: msg.ts,
            });
            let _ = AuditStore::append(
                history.conn(),
                &AuditRecord {
                    id: format!("audit-{}", msg.id),
                    ts: msg.ts,
                    kind: "attachment_received".into(),
                    peer_id: peer_id.to_string(),
                    detail: attachment.display_text(),
                    bytes: attachment.size,
                },
            );
            let _ = events
                .send(ServiceEvent::ChatAttachmentReceived {
                    from: peer_id.to_string(),
                    nickname: msg.from_nick,
                    attachment,
                    ts: msg.ts,
                })
                .await;
        }
        MessageBody::FileOffer(offer) => {
            handle_offer(inner, events, peer_id, my_nick, offer).await;
        }
        MessageBody::Decision(decision) => {
            if let Some(tx) = inner
                .pending_decisions
                .lock()
                .await
                .remove(&decision.transfer_id)
            {
                let _ = tx.send(decision);
            }
        }
        MessageBody::TransferDone { transfer_id } => {
            maybe_finish_transfer(inner, events, history, &transfer_id).await;
        }
        MessageBody::MediaSignal(signal) => {
            let _ = events
                .send(ServiceEvent::MediaSignalReceived {
                    from: peer_id.to_string(),
                    nickname: msg.from_nick,
                    signal,
                })
                .await;
        }
        MessageBody::UpgradeNotice(manifest) => {
            let _ = events
                .send(ServiceEvent::UpgradeNoticeReceived {
                    from: peer_id.to_string(),
                    nickname: msg.from_nick,
                    manifest,
                })
                .await;
        }
        MessageBody::GroupText { text } => {
            let _ = events
                .send(ServiceEvent::GroupTextReceived {
                    from: peer_id.to_string(),
                    nickname: msg.from_nick,
                    text,
                    ts: msg.ts,
                })
                .await;
        }
        MessageBody::GroupChatText {
            group_id,
            group_name,
            members,
            text,
        } => {
            let _ = events
                .send(ServiceEvent::GroupChatTextReceived {
                    group_id,
                    group_name,
                    members,
                    from: peer_id.to_string(),
                    nickname: msg.from_nick,
                    text,
                    ts: msg.ts,
                })
                .await;
        }
        MessageBody::Profile {
            signature,
            status,
            avatar_b64,
        } => {
            let _ = events
                .send(ServiceEvent::ProfileReceived {
                    from: peer_id.to_string(),
                    signature,
                    status,
                    avatar_b64,
                })
                .await;
        }
        MessageBody::ShareList { items } => {
            let _ = events
                .send(ServiceEvent::ShareListReceived {
                    from: peer_id.to_string(),
                    nickname: msg.from_nick,
                    items,
                })
                .await;
        }
        MessageBody::RequestFile { request_id, path } => {
            let roots = inner.shared_roots.lock().await.clone();
            let target = PathBuf::from(&path);
            if !path_within_roots(&roots, &target) {
                let reply = AppMessage::new(
                    &inner.my_id,
                    my_nick,
                    MessageBody::FileRequestResult {
                        request_id,
                        ok: false,
                        message: "该路径不在对方已发布的共享范围内".into(),
                    },
                );
                let _ = send_app_message(inner, peer_id, &reply).await;
                return;
            }
            let my_id = inner.my_id.clone();
            let nick = my_nick.to_string();
            let peer = peer_id.to_string();
            let inner_bg = inner.clone();
            let events_bg = events.clone();
            let history_bg = history.clone();
            tokio::spawn(async move {
                if let Err(e) = send_path_inner(
                    &inner_bg,
                    &events_bg,
                    &history_bg,
                    &my_id,
                    &nick,
                    &peer,
                    &target,
                )
                .await
                {
                    let reply = AppMessage::new(
                        &my_id,
                        &nick,
                        MessageBody::FileRequestResult {
                            request_id,
                            ok: false,
                            message: format!("发送失败: {e}"),
                        },
                    );
                    let _ = send_app_message(&inner_bg, &peer, &reply).await;
                }
            });
        }
        MessageBody::ListDir { request_id, path } => {
            let roots = inner.shared_roots.lock().await.clone();
            let (entries, error) = match list_dir_entries(&roots, &path) {
                Ok(entries) => (entries, None),
                Err(e) => (Vec::new(), Some(e)),
            };
            let reply = AppMessage::new(
                &inner.my_id,
                my_nick,
                MessageBody::DirListing {
                    request_id,
                    path,
                    entries,
                    error,
                },
            );
            let _ = send_app_message(inner, peer_id, &reply).await;
        }
        MessageBody::DirListing {
            request_id,
            path,
            entries,
            error,
        } => {
            let _ = events
                .send(ServiceEvent::DirListingReceived {
                    from: peer_id.to_string(),
                    nickname: msg.from_nick,
                    request_id,
                    path,
                    entries,
                    error,
                })
                .await;
        }
        MessageBody::FileRequestResult {
            request_id,
            ok,
            message,
        } => {
            let _ = events
                .send(ServiceEvent::FileRequestResultReceived {
                    from: peer_id.to_string(),
                    nickname: msg.from_nick,
                    request_id,
                    ok,
                    message,
                })
                .await;
        }
        MessageBody::CancelTransfer { transfer_id } => {
            inner.cancelled.lock().await.insert(transfer_id.clone());
            inner.transfers.lock().await.remove(&transfer_id);
            inner.incoming_offers.lock().await.remove(&transfer_id);
            inner.pending_decisions.lock().await.remove(&transfer_id);
            let _ = events
                .send(ServiceEvent::TransferFailed {
                    transfer_id,
                    reason: "对方取消了传输".into(),
                })
                .await;
        }
    }
}

async fn maybe_finish_transfer(
    inner: &Arc<Inner>,
    events: &mpsc::Sender<ServiceEvent>,
    history: &Arc<HistoryStore>,
    transfer_id: &str,
) {
    inner.cancelled.lock().await.remove(transfer_id);
    let mut transfers = inner.transfers.lock().await;
    let Some(transfer) = transfers.get(transfer_id) else {
        return;
    };
    if transfer.files.values().any(|f| f.written < f.size)
        || transfer.saved_paths.len() < transfer.total_files
    {
        return;
    }
    let finished = transfers.remove(transfer_id).unwrap();
    for path in &finished.saved_paths {
        let _ = MediaLibrary::upsert(history.conn(), path);
    }
    let day = chrono::Local::now().format("%Y-%m-%d").to_string();
    let _ = AuditStore::add_bandwidth(history.conn(), &day, "in", finished.total_size);
    let _ = AuditStore::append(
        history.conn(),
        &AuditRecord {
            id: format!("audit-{transfer_id}"),
            ts: chrono::Utc::now().timestamp_millis(),
            kind: "transfer_completed".into(),
            peer_id: finished.peer_id.clone(),
            detail: format!(
                "{} 个文件，来自 {}",
                finished.saved_paths.len(),
                finished.sender_nick
            ),
            bytes: finished.total_size,
        },
    );
    let _ = events
        .send(ServiceEvent::TransferCompleted {
            transfer_id: transfer_id.to_string(),
            from: finished.peer_id,
            saved_paths: finished.saved_paths,
        })
        .await;
}

async fn handle_offer(
    inner: &Arc<Inner>,
    events: &mpsc::Sender<ServiceEvent>,
    peer_id: &str,
    my_nick: &str,
    offer: FileOffer,
) {
    let transfer_id = offer.transfer_id.clone();
    // 若本端刚刚主动点击过「下载」，这是对方按请求回传的文件，直接自动接收，
    // 不再受默认「询问接收」或「拒收全部」策略阻塞。
    let auto_accept = {
        let mut pending = inner.auto_accept_peers.lock().await;
        let mut hit = false;
        pending.retain(|(p, t)| {
            if t.elapsed() >= Duration::from_secs(300) {
                return false;
            }
            if p == peer_id {
                hit = true;
                return false;
            }
            true
        });
        hit
    };
    if auto_accept {
        let resume_offset = register_incoming(inner, events, peer_id, &offer, None).await;
        let msg = AppMessage::new(
            &inner.my_id,
            my_nick,
            MessageBody::Decision(Decision {
                transfer_id,
                accept: true,
                save_as: None,
                resume_offset,
                reason: None,
            }),
        );
        let _ = send_app_message(inner, peer_id, &msg).await;
        return;
    }
    let decision = inner.policy.lock().unwrap().decide(peer_id, &offer);
    let suggest_save_as = matches!(decision, PolicyDecision::SaveAsDialog);
    match decision {
        PolicyDecision::Reject(reason) => {
            let from = hex::encode(lanzone_crypto::random_bytes::<8>());
            let msg = AppMessage::new(
                &from,
                my_nick,
                MessageBody::Decision(Decision {
                    transfer_id: transfer_id.clone(),
                    accept: false,
                    save_as: None,
                    resume_offset: 0,
                    reason: Some(reason),
                }),
            );
            let _ = send_app_message(inner, peer_id, &msg).await;
        }
        PolicyDecision::AutoAccept => {
            let resume_offset = register_incoming(inner, events, peer_id, &offer, None).await;
            let from = hex::encode(lanzone_crypto::random_bytes::<8>());
            let msg = AppMessage::new(
                &from,
                my_nick,
                MessageBody::Decision(Decision {
                    transfer_id: transfer_id.clone(),
                    accept: true,
                    save_as: None,
                    resume_offset,
                    reason: None,
                }),
            );
            let _ = send_app_message(inner, peer_id, &msg).await;
        }
        PolicyDecision::Ask | PolicyDecision::SaveAsDialog => {
            inner
                .incoming_offers
                .lock()
                .await
                .insert(transfer_id, (peer_id.to_string(), offer.clone()));
            let _ = events
                .send(ServiceEvent::IncomingOffer {
                    from: peer_id.to_string(),
                    nickname: offer.sender_nick.clone(),
                    offer,
                    suggest_save_as,
                })
                .await;
        }
    }
}

/// 解析接收文件的目标路径（register_incoming 与续传探测共用，保证路径一致）。
///
/// 归档规则在「同名不覆盖」基础上对续传做例外：已存在的同名文件若是
/// 本次传输的部分写入（长度小于全量）或内容完全一致（长度相等且哈希一致），
/// 则复用该文件继续写入/跳过，而不是重命名为 `(1)`。
fn resolve_incoming_path(
    inner: &Inner,
    offer: &FileOffer,
    save_as: &Option<PathBuf>,
    entry: &FileEntry,
) -> std::result::Result<PathBuf, String> {
    match save_as {
        Some(dir) if offer.files.len() == 1 && dir.extension().is_some() => Ok(dir.clone()),
        Some(dir) => safe_join(dir, &entry.rel_path).map_err(|e| e.to_string()),
        None => {
            let base = inner
                .save_root
                .join(fsutil::sanitize_component(&offer.sender_nick));
            let target = safe_join(&base, &entry.rel_path).map_err(|e| e.to_string())?;
            if !target.exists() {
                return Ok(target);
            }
            let len = std::fs::metadata(&target).map(|m| m.len()).unwrap_or(0);
            let reusable = if len < entry.size {
                true // 部分写入 → 断点续传
            } else if len == entry.size {
                entry.sha256.is_empty()
                    || sha256_file(&target)
                        .map(|h| h == entry.sha256)
                        .unwrap_or(false)
            } else {
                false
            };
            if reusable {
                return Ok(target);
            }
            // 同名不覆盖：找空闲的 `(n)` 后缀
            let stem = target
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "file".into());
            let ext = target.extension().map(|s| s.to_string_lossy().into_owned());
            let parent = target.parent().unwrap_or(&base).to_path_buf();
            for i in 1..10_000u32 {
                let name = match &ext {
                    Some(e) => format!("{stem} ({i}).{e}"),
                    None => format!("{stem} ({i})"),
                };
                let candidate = parent.join(name);
                if !candidate.exists() {
                    return Ok(candidate);
                }
            }
            Err("同名文件过多".into())
        }
    }
}

/// 探测单文件传输的续传偏移：
/// - 目标路径已有部分写入 → 返回其长度，发送方从该偏移继续；
/// - 文件已完整且 SHA-256 一致 → 返回全量，发送方跳过发送直接完成；
/// - 其余情况（目录传输 / 无残留 / 哈希不一致）→ 0，从头传输。
fn probe_resume_offset(inner: &Inner, offer: &FileOffer, save_as: &Option<PathBuf>) -> u64 {
    if offer.files.len() != 1 {
        return 0;
    }
    let entry = &offer.files[0];
    let path = match resolve_incoming_path(inner, offer, save_as, entry) {
        Ok(p) => p,
        Err(_) => return 0,
    };
    let len = match std::fs::metadata(&path) {
        Ok(m) => m.len(),
        Err(_) => return 0,
    };
    if len == 0 || len > entry.size {
        return 0;
    }
    if len == entry.size {
        if entry.sha256.is_empty() {
            return len;
        }
        return if sha256_file(&path).map(|h| h == entry.sha256).unwrap_or(false) {
            len
        } else {
            0
        };
    }
    len
}

async fn register_incoming(
    inner: &Arc<Inner>,
    events: &mpsc::Sender<ServiceEvent>,
    peer_id: &str,
    offer: &FileOffer,
    save_as: Option<PathBuf>,
) -> u64 {
    let mut files = HashMap::new();
    let mut saved_paths = Vec::new();
    let mut resume_total = 0u64;
    for entry in &offer.files {
        let path = match resolve_incoming_path(inner, offer, &save_as, entry) {
            Ok(p) => p,
            Err(e) => {
                let _ = events
                    .send(ServiceEvent::TransferFailed {
                        transfer_id: offer.transfer_id.clone(),
                        reason: e,
                    })
                    .await;
                return 0;
            }
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        // 断点续传预填：残留文件视为已写入部分；完整且哈希一致时直接记为已完成
        let existing = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let mut written = 0u64;
        let mut already_done = false;
        if offer.files.len() == 1 && existing > 0 && existing <= entry.size {
            if existing == entry.size {
                let hash_ok = entry.sha256.is_empty()
                    || sha256_file(&path).map(|h| h == entry.sha256).unwrap_or(false);
                if hash_ok {
                    written = existing;
                    already_done = true;
                }
            } else {
                written = existing;
            }
        }
        if already_done {
            saved_paths.push(path.clone());
            resume_total = written;
        } else {
            resume_total = written;
        }
        files.insert(
            entry.rel_path.clone(),
            FileProgress {
                path,
                size: entry.size,
                written,
                sha256: entry.sha256.clone(),
                file: None,
            },
        );
    }
    inner.transfers.lock().await.insert(
        offer.transfer_id.clone(),
        ActiveTransfer {
            peer_id: peer_id.to_string(),
            sender_nick: offer.sender_nick.clone(),
            files,
            total_files: offer.files.len(),
            received: 0,
            total_size: offer.total_size,
            saved_paths,
        },
    );
    let _ = events
        .send(ServiceEvent::TransferStarted {
            transfer_id: offer.transfer_id.clone(),
            from: peer_id.to_string(),
            file_count: offer.files.len(),
            total_size: offer.total_size,
        })
        .await;
    resume_total
}

async fn handle_chunk(
    inner: &Arc<Inner>,
    events: &mpsc::Sender<ServiceEvent>,
    history: &Arc<HistoryStore>,
    payload: &[u8],
) {
    let Some((id, rel_path, offset, data)) = decode_chunk(payload) else {
        return;
    };
    let transfer_id = hex::encode(id);
    if inner.cancelled.lock().await.contains(&transfer_id) {
        return;
    }
    inner.limiter.lock().await.acquire(data.len() as u64).await;
    let mut transfers = inner.transfers.lock().await;
    let Some(transfer) = transfers.get_mut(&transfer_id) else {
        return;
    };
    let Some(progress) = transfer.files.get_mut(&rel_path) else {
        return;
    };
    if offset != progress.written || offset + data.len() as u64 > progress.size {
        let _ = events
            .send(ServiceEvent::TransferFailed {
                transfer_id: transfer_id.clone(),
                reason: format!("分片偏移不匹配: {rel_path} offset={offset}, expected={}", progress.written),
            })
            .await;
        transfers.remove(&transfer_id);
        return;
    }
    if progress.file.is_none() {
        // 续传时 progress.written 已预填残留长度，不得截断已有内容
        match File::options()
            .write(true)
            .create(true)
            .truncate(progress.written == 0)
            .open(&progress.path)
        {
            Ok(f) => progress.file = Some(f),
            Err(e) => {
                let _ = events
                    .send(ServiceEvent::TransferFailed {
                        transfer_id: transfer_id.clone(),
                        reason: e.to_string(),
                    })
                    .await;
                transfers.remove(&transfer_id);
                return;
            }
        }
    }
    let file = progress.file.as_mut().unwrap();
    if file.seek(SeekFrom::Start(offset)).is_err() || file.write_all(data).is_err() {
        let _ = events
            .send(ServiceEvent::TransferFailed {
                transfer_id: transfer_id.clone(),
                reason: "写入文件失败".into(),
            })
            .await;
        transfers.remove(&transfer_id);
        return;
    }
    progress.written += data.len() as u64;
    transfer.received += data.len() as u64;
    let _ = events
        .send(ServiceEvent::TransferProgress {
            transfer_id: transfer_id.clone(),
            received: transfer.received,
            total: transfer.total_size,
        })
        .await;

    let file_done = progress.written >= progress.size;
    let expected_hash = progress.sha256.clone();
    let saved_path = progress.path.clone();
    if file_done {
        if !expected_hash.is_empty() {
            match sha256_file(&saved_path) {
                Ok(actual) if actual == expected_hash => {}
                Ok(actual) => {
                    let _ = events
                        .send(ServiceEvent::TransferFailed {
                            transfer_id: transfer_id.clone(),
                            reason: format!("SHA-256 校验失败: {rel_path}, 期望 {expected_hash}, 实际 {actual}"),
                        })
                        .await;
                    transfers.remove(&transfer_id);
                    return;
                }
                Err(e) => {
                    let _ = events
                        .send(ServiceEvent::TransferFailed {
                            transfer_id: transfer_id.clone(),
                            reason: e.to_string(),
                        })
                        .await;
                    transfers.remove(&transfer_id);
                    return;
                }
            }
        }
        transfer.saved_paths.push(saved_path);
    }
    drop(transfers);
    maybe_finish_transfer(inner, events, history, &transfer_id).await;
}

pub(crate) async fn send_app_message_public(
    service: &LanZoneService,
    peer_id: &str,
    msg: &AppMessage,
) -> Result<()> {
    send_app_message(&service.inner, peer_id, msg).await
}

async fn send_app_message(inner: &Arc<Inner>, peer_id: &str, msg: &AppMessage) -> Result<()> {
    let link = inner
        .links
        .lock()
        .await
        .get(peer_id)
        .cloned()
        .ok_or_else(|| Error::NotConnected(peer_id.to_string()))?;
    let encoded = serde_json::to_vec(msg)?;
    let mut writer = link.writer.lock().await;
    if let Err(e) = writer.send_envelope(frame_kind::CONTROL, &encoded).await {
        drop(writer);
        // 链路已失效：从表中移除，使下一次 ensure_connected 能自动重建连接
        inner.links.lock().await.remove(peer_id);
        return Err(Error::Transport(e));
    }
    Ok(())
}

/// 枚举共享目录的直接子项（仅允许位于已发布共享根目录内）。
fn list_dir_entries(roots: &[SharedItem], path: &str) -> std::result::Result<Vec<SharedItem>, String> {
    let target = Path::new(path);
    if !fsutil::path_within_roots(roots, target) {
        return Err("该目录不在对方已发布的共享范围内".into());
    }
    let entries = std::fs::read_dir(target).map_err(|e| format!("无法读取目录: {e}"))?;
    let mut out = Vec::new();
    for entry in entries.take(2000).flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        let p = entry.path();
        let name = p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let category = if meta.is_dir() {
            "文件夹".into()
        } else {
            fsutil::share_category(&p)
        };
        out.push(SharedItem {
            name,
            path: p.to_string_lossy().into_owned(),
            size: if meta.is_dir() { 0 } else { meta.len() },
            category,
        });
    }
    out.sort_by(|a, b| {
        let a_dir = a.category == "文件夹";
        let b_dir = b.category == "文件夹";
        b_dir.cmp(&a_dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(out)
}

#[cfg(test)]
mod resume_tests {
    use super::*;
    use crate::protocol::FileEntry;

    fn test_inner(save_root: &std::path::Path) -> Arc<Inner> {
        Arc::new(Inner {
            links: Mutex::new(HashMap::new()),
            pending_decisions: Mutex::new(HashMap::new()),
            incoming_offers: Mutex::new(HashMap::new()),
            transfers: Mutex::new(HashMap::new()),
            policy: std::sync::Mutex::new(ReceivePolicy::default()),
            limiter: Mutex::new(RateLimiter::default()),
            blacklist: std::sync::Mutex::new(HashSet::new()),
            cancelled: Mutex::new(HashSet::new()),
            paused: Mutex::new(HashSet::new()),
            invisible: AtomicBool::new(false),
            started_at: Instant::now(),
            save_root: save_root.to_path_buf(),
            my_id: "00".repeat(16),
            shared_roots: Mutex::new(Vec::new()),
            auto_accept_peers: Mutex::new(HashSet::new()),
        })
    }

    fn sha(data: &[u8]) -> String {
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        h.update(data);
        hex::encode(h.finalize())
    }

    fn offer_one(name: &str, size: u64, sha256: &str) -> FileOffer {
        FileOffer {
            transfer_id: "ab".repeat(8),
            files: vec![FileEntry {
                rel_path: name.to_string(),
                size,
                sha256: sha256.to_string(),
            }],
            total_size: size,
            sender_nick: "Peer".into(),
        }
    }

    #[test]
    fn probe_resume_offset_partial_overflow_and_complete_cases() {
        let tmp = std::env::temp_dir().join(format!("lz-resume-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let inner = test_inner(&tmp);
        let data = b"hello lanzone resume".repeat(10);
        let checksum = sha(&data);
        let offer = offer_one("a.bin", data.len() as u64, &checksum);

        // 无残留 → 0
        assert_eq!(probe_resume_offset(&inner, &offer, &None), 0);

        let target = tmp.join("Peer").join("a.bin");
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();

        // 部分残留 → 残留长度
        std::fs::write(&target, &data[..data.len() / 2]).unwrap();
        assert_eq!(probe_resume_offset(&inner, &offer, &None), (data.len() / 2) as u64);

        // 超过全量的异常残留 → 0（从头覆盖）
        let mut overflow = data.clone();
        overflow.extend_from_slice(b"extra");
        std::fs::write(&target, &overflow).unwrap();
        assert_eq!(probe_resume_offset(&inner, &offer, &None), 0);

        std::fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn probe_resume_offset_complete_hash_match_skips_and_mismatch_restarts() {
        let tmp = std::env::temp_dir().join(format!("lz-resume2-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let inner = test_inner(&tmp);
        let data = b"lanzone instant resume".repeat(8);
        let checksum = sha(&data);
        let offer = offer_one("b.bin", data.len() as u64, &checksum);
        let target = tmp.join("Peer").join("b.bin");
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();

        // 完整且哈希一致 → 全量偏移（秒传）
        std::fs::write(&target, &data).unwrap();
        assert_eq!(probe_resume_offset(&inner, &offer, &None), data.len() as u64);

        // 同长度但内容不同 → 0（从头重传）
        let bad: Vec<u8> = data.iter().map(|b| b ^ 0xff).collect();
        std::fs::write(&target, &bad).unwrap();
        assert_eq!(probe_resume_offset(&inner, &offer, &None), 0);

        std::fs::remove_dir_all(&tmp).ok();
    }

    #[tokio::test]
    async fn register_incoming_prefills_partial_and_completes_existing() {
        let tmp = std::env::temp_dir().join(format!("lz-resume3-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let inner = test_inner(&tmp);
        let (events_tx, _events_rx) = tokio::sync::mpsc::channel(16);
        let data = b"register prefill".repeat(16);
        let checksum = sha(&data);
        let target = tmp.join("Peer").join("c.bin");
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();

        // 残留 1/2 → 预填 written，返回偏移
        std::fs::write(&target, &data[..data.len() / 2]).unwrap();
        let offer = offer_one("c.bin", data.len() as u64, &checksum);
        let offset = register_incoming(&inner, &events_tx, "peer-id", &offer, None).await;
        assert_eq!(offset, (data.len() / 2) as u64);
        {
            let transfers = inner.transfers.lock().await;
            let t = transfers.get(&offer.transfer_id).unwrap();
            assert_eq!(t.files.get("c.bin").unwrap().written, (data.len() / 2) as u64);
            assert!(t.saved_paths.is_empty());
        }

        // 已完整且哈希一致 → 直接记为已完成，返回全量偏移
        std::fs::write(&target, &data).unwrap();
        let offset2 = register_incoming(&inner, &events_tx, "peer-id", &offer, None).await;
        assert_eq!(offset2, data.len() as u64);
        {
            let transfers = inner.transfers.lock().await;
            let t = transfers.get(&offer.transfer_id).unwrap();
            assert_eq!(t.saved_paths.len(), 1);
            assert_eq!(t.files.get("c.bin").unwrap().written, data.len() as u64);
        }

        std::fs::remove_dir_all(&tmp).ok();
    }
}
