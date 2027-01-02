//! LanZone 命令行验证程序（Phase 1 发现认证 + Phase 2 消息与文件传输验收）。

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};
use lanzone_core::{
    LanZoneService, ReceiveMode, ReceivePolicy, ServiceConfig, ServiceEvent,
};
use lanzone_crypto::{DeviceIdentity, ZoneKey};
use lanzone_discovery::{
    broadcast_addrs_for, network_interfaces, DiscoveryConfig, DiscoveryEvent, DEFAULT_DISCOVERY_PORT,
};
use lanzone_media::MediaEvent;
use lanzone_proto::caps;
use lanzone_transport::TransportMode;
use lanzone_ui_api::{UiEvent, media::MediaCoordinator};
use tokio::sync::mpsc;
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;

const DEFAULT_TRANSPORT_PORT: u16 = 45731;

#[derive(Parser, Debug)]
#[command(name = "lanzone-cli", version, about = "LanZone 无服务器局域网协作验证工具")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Args, Debug, Clone)]
struct CommonArgs {
    #[arg(long, default_value = "LanZone")]
    name: String,
    #[arg(long)]
    token: String,
    #[arg(long, default_value = "")]
    nickname: String,
    #[arg(long, default_value_t = DEFAULT_DISCOVERY_PORT)]
    port: u16,
    #[arg(long, default_value_t = DEFAULT_TRANSPORT_PORT)]
    transport_port: u16,
    /// 身份持久化目录（同机多实例需分别指定）
    #[arg(long)]
    profile: Option<PathBuf>,
    /// 接收文件保存根目录
    #[arg(long)]
    save_root: Option<PathBuf>,
    /// 手动添加邻居（IP 或 IP:发现端口，可重复）；广播被禁时的兜底发现
    #[arg(long = "manual")]
    manual: Vec<String>,
    /// 接收策略：auto / ask / save_as / reject
    #[arg(long, default_value = "auto")]
    policy: String,
    /// 传输模式：quic / tcp
    #[arg(long, default_value = "quic")]
    mode: String,
    /// 指定发现网卡 IPv4（如 192.168.3.88）；不填则自动扫描全部网卡
    #[arg(long)]
    interface: Option<String>,
    /// 以 JSON 行输出事件
    #[arg(long)]
    json: bool,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// 仅扫描并加入 Zone（Phase 1 发现验收）
    Discover {
        #[command(flatten)]
        common: CommonArgs,
        #[arg(long)]
        once: Option<u64>,
    },
    /// 启动完整服务，接收文本/文件/文件夹
    Serve {
        #[command(flatten)]
        common: CommonArgs,
        #[arg(long)]
        once: Option<u64>,
        /// 发布共享文件或文件夹（可重复），供邻居浏览与下载
        #[arg(long)]
        share: Vec<PathBuf>,
    },
    /// 向指定节点发送文本消息
    SendText {
        #[command(flatten)]
        common: CommonArgs,
        #[arg(long)]
        peer: String,
        #[arg(long)]
        text: String,
        #[arg(long, default_value_t = 12)]
        wait: u64,
    },
    /// 向指定节点发送内联图片消息（按文件魔数识别，超限自动压缩）
    SendImage {
        #[command(flatten)]
        common: CommonArgs,
        #[arg(long)]
        peer: String,
        #[arg(long)]
        path: PathBuf,
        #[arg(long, default_value_t = 15)]
        wait: u64,
    },
    /// 向指定节点发送文件或文件夹
    SendPath {
        #[command(flatten)]
        common: CommonArgs,
        #[arg(long)]
        peer: String,
        #[arg(long)]
        path: PathBuf,
        #[arg(long, default_value_t = 20)]
        wait: u64,
    },
    /// 向指定节点发起语音通话（Phase 4 验收）
    Call {
        #[command(flatten)]
        common: CommonArgs,
        #[arg(long)]
        peer: String,
        #[arg(long, default_value_t = 12)]
        wait: u64,
    },
    /// 开启限时二维码访客上传通道（Phase 7）
    Guest {
        #[command(flatten)]
        common: CommonArgs,
        #[arg(long, default_value_t = 300)]
        ttl: u64,
        #[arg(long, default_value_t = 100)]
        max_mb: u64,
        #[arg(long)]
        qr_out: Option<PathBuf>,
    },
    /// 扫描并查询媒体库（Phase 7）
    #[command(name = "medialib")]
    MediaLib {
        #[command(flatten)]
        common: CommonArgs,
        #[arg(long)]
        category: Option<String>,
        #[arg(long, default_value = "")]
        query: String,
    },
    /// 排查局域网发现：打印网卡、广播目标、Zone ID 并监听邻居
    NetCheck {
        #[command(flatten)]
        common: CommonArgs,
        #[arg(long, default_value_t = 8)]
        wait: u64,
    },
    /// 输出诊断报告与带宽统计（Phase 7）
    Diagnostics {
        #[command(flatten)]
        common: CommonArgs,
    },
    /// 浏览对端共享目录的直接子项
    ShareBrowse {
        #[command(flatten)]
        common: CommonArgs,
        #[arg(long)]
        peer: String,
        #[arg(long)]
        path: String,
        #[arg(long, default_value_t = 12)]
        wait: u64,
    },
    /// 请求对端发送其共享范围内的文件或文件夹（拉取式下载）
    ShareRequest {
        #[command(flatten)]
        common: CommonArgs,
        #[arg(long)]
        peer: String,
        #[arg(long)]
        path: String,
        #[arg(long, default_value_t = 20)]
        wait: u64,
    },
    /// 设置传输限速 KB/s（0 暂停，省略为不限速）
    RateLimit {
        #[command(flatten)]
        common: CommonArgs,
        #[arg(long)]
        kbps: Option<u64>,
    },
    /// 向 zone 内节点分发带 SHA-256 校验的升级包
    PublishUpgrade {
        #[command(flatten)]
        common: CommonArgs,
        #[arg(long)]
        peer: String,
        #[arg(long)]
        manifest: PathBuf,
        #[arg(long)]
        package: PathBuf,
        #[arg(long, default_value_t = 20)]
        wait: u64,
    },
    /// 聊天记录备份/恢复（JSONL）
    Chat {
        #[command(subcommand)]
        command: BackupCommands,
    },
    /// 手动添加邻居：向指定地址单播 HELLO 并等待 Zone 认证（广播被禁时的兜底）
    AddPeer {
        #[command(flatten)]
        common: CommonArgs,
        /// 目标地址：IPv4 或 IPv4:发现端口
        #[arg(long)]
        addr: String,
        /// 等待认证完成的秒数
        #[arg(long, default_value_t = 10)]
        wait: u64,
    },
}

fn default_profile_dir(port: u16) -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
        .unwrap_or_else(std::env::temp_dir);
    base.join("LanZone").join(format!("cli-{port}"))
}

fn parse_policy(s: &str) -> Result<ReceiveMode> {
    Ok(match s {
        "auto" => ReceiveMode::AutoAccept,
        "ask" => ReceiveMode::Ask,
        "save_as" => ReceiveMode::SaveAsDialog,
        "reject" => ReceiveMode::RejectAll,
        other => anyhow::bail!("未知接收策略: {other}"),
    })
}

fn parse_mode(s: &str) -> Result<TransportMode> {
    Ok(match s {
        "quic" => TransportMode::Quic,
        "tcp" => TransportMode::Tcp,
        other => anyhow::bail!("未知传输模式: {other}"),
    })
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into()))
        .with_target(false)
        // 日志走 stderr：diagnostics/medialib 等命令的 stdout 承载 JSON 与结构化输出，
        // tracing-log 桥接的 mdns-sd ERROR 若打到 stdout 会污染下游 json.loads。
        .with_writer(std::io::stderr)
        .init();

    match cli.command {
        Commands::Discover { common, once } => discover_only(common, once).await,
        Commands::Serve { common, once, share } => serve(common, once, share).await,
        Commands::AddPeer { common, addr, wait } => add_peer(common, &addr, wait).await,
        Commands::Chat { command } => chat_backup(command),
        Commands::SendText {
            common,
            peer,
            text,
            wait,
        } => send_text(common, peer, text, wait).await,
        Commands::SendImage {
            common,
            peer,
            path,
            wait,
        } => send_image(common, peer, path, wait).await,
        Commands::SendPath {
            common,
            peer,
            path,
            wait,
        } => send_path(common, peer, path, wait).await,
        Commands::Call {
            common,
            peer,
            wait,
        } => call_peer(common, peer, wait).await,
        Commands::Guest {
            common,
            ttl,
            max_mb,
            qr_out,
        } => guest_channel(common, ttl, max_mb, qr_out).await,
        Commands::MediaLib {
            common,
            category,
            query,
        } => medialib(common, category, query).await,
        Commands::NetCheck { common, wait } => net_check(common, wait).await,
        Commands::Diagnostics { common } => diagnostics(common).await,
        Commands::ShareBrowse { common, peer, path, wait } => share_browse(common, peer, path, wait).await,
        Commands::ShareRequest { common, peer, path, wait } => share_request(common, peer, path, wait).await,
        Commands::RateLimit { common, kbps } => rate_limit(common, kbps).await,
        Commands::PublishUpgrade {
            common,
            peer,
            manifest,
            package,
            wait,
        } => publish_upgrade(common, peer, manifest, package, wait).await,
    }
}

fn parse_interface(value: &Option<String>) -> Result<Option<std::net::Ipv4Addr>> {
    match value.as_deref().map(str::trim) {
        None | Some("") => Ok(None),
        Some(s) => Ok(Some(
            s.parse::<std::net::Ipv4Addr>()
                .with_context(|| format!("--interface 需要 IPv4 地址，收到: {s}"))?,
        )),
    }
}

fn make_identity(common: &CommonArgs) -> Result<(DeviceIdentity, PathBuf, ZoneKey)> {
    let profile = common
        .profile
        .clone()
        .unwrap_or_else(|| default_profile_dir(common.port));
    let identity_path = profile.join("identity.json");
    let identity = DeviceIdentity::load_or_create(&identity_path, &common.nickname)
        .context("加载设备身份失败")?;
    let key = ZoneKey::derive(&common.name, &common.token);
    Ok((identity, profile, key))
}

async fn discover_only(common: CommonArgs, once: Option<u64>) -> Result<()> {
    let (identity, profile, zone_key) = make_identity(&common)?;
    let display_nickname = identity.nickname().to_string();
    let (handle, mut events) = lanzone_discovery::start(DiscoveryConfig {
        zone_name: common.name.clone(),
        zone_key,
        identity,
        port: common.port,
        transport_port: common.transport_port,
        caps: caps::FILE_TRANSFER
            | caps::FOLDER_TRANSFER
            | caps::TEXT_MESSAGE
            | caps::AUDIO_VIDEO
            | caps::SCREEN_SHARE
            | caps::WHITEBOARD,
        interface_ip: parse_interface(&common.interface)?,
        invisible: false,
        enable_mdns: Some(true),
    })
    .context("启动发现服务失败")?;

    if !common.json {
        println!("LanZone 发现服务已启动");
        println!("  zone_name : {}", common.name);
        println!("  zone_id   : {}", handle.zone_id);
        println!("  node_id   : {}", handle.node_id);
        println!("  nickname  : {display_nickname}");
        println!("  local_ip  : {:?}", handle.local_addrs);
        println!("  udp_port  : {}", handle.port);
        println!("  profile   : {}", profile.display());
        println!("等待同 zone 节点...\n");
    }

    let duration = once.map(Duration::from_secs);
    let started = Instant::now();
    loop {
        let ev = if let Some(d) = duration {
            let remaining = d.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                break;
            }
            match tokio::time::timeout(remaining, events.recv()).await {
                Ok(Some(ev)) => ev,
                _ => break,
            }
        } else {
            match events.recv().await {
                Some(ev) => ev,
                None => break,
            }
        };
        match &ev {
            DiscoveryEvent::PeerJoined(p) => {
                if common.json {
                    println!("{}", serde_json::json!({"event": "joined", "peer": p}));
                } else {
                    info!("[加入] {} ({}) @ {} [{}]", p.nickname, p.node_id, p.addr, p.os);
                }
            }
            DiscoveryEvent::PeerUpdated(p) => {
                if common.json {
                    println!("{}", serde_json::json!({"event": "updated", "peer": p}));
                } else {
                    info!("[更新] {} ({})", p.nickname, p.node_id);
                }
            }
            DiscoveryEvent::PeerLeft(id) => {
                if common.json {
                    println!("{}", serde_json::json!({"event": "left", "node_id": id}));
                } else {
                    warn!("[离开] {id}");
                }
            }
        }
    }
    let peers = handle.peers_snapshot();
    if common.json {
        println!(
            "{}",
            serde_json::json!({"event": "summary", "node_id": handle.node_id, "zone_id": handle.zone_id, "peers": peers})
        );
    } else {
        println!("\n当前已认证节点数: {}", peers.len());
        for p in &peers {
            println!("  - {} | {} | {}", p.nickname, p.node_id, p.addr);
        }
    }
    handle.shutdown();
    Ok(())
}

fn build_service_config(common: &CommonArgs) -> Result<ServiceConfig> {
    let (identity, profile, zone_key) = make_identity(common)?;
    let save_root = common
        .save_root
        .clone()
        .unwrap_or_else(|| profile.join("received"));
    Ok(ServiceConfig {
        zone_name: common.name.clone(),
        zone_key,
        identity,
        discovery_port: common.port,
        transport_port: common.transport_port,
        mode: parse_mode(&common.mode)?,
        save_root,
        policy: ReceivePolicy {
            default_mode: parse_policy(&common.policy)?,
            ..Default::default()
        },
        history_path: profile.join("history.sqlite"),
        db_password: lanzone_core::secret::DEFAULT_DB_PASSWORD.into(),
        interface_ip: parse_interface(&common.interface)?,
        invisible: false,
        enable_mdns: Some(true),
    })
}

async fn serve(common: CommonArgs, once: Option<u64>, share: Vec<PathBuf>) -> Result<()> {
    let cfg = build_service_config(&common)?;
    let (service, mut events) = LanZoneService::start(cfg).await?;
    // 手动添加的邻居：逐个单播 HELLO（广播被禁时的兜底发现）
    for addr in &common.manual {
        match service.add_manual_peer(addr) {
            Ok(msg) => println!("[manual] {msg}"),
            Err(e) => println!("[manual] 添加 {addr} 失败: {e}"),
        }
    }
    let shares: Vec<lanzone_core::protocol::SharedItem> = share
        .iter()
        .filter_map(|p| {
            let meta = std::fs::metadata(p).ok()?;
            Some(lanzone_core::protocol::SharedItem {
                name: p.file_name().map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| p.to_string_lossy().into_owned()),
                path: p.to_string_lossy().into_owned(),
                size: if meta.is_dir() { 0 } else { meta.len() },
                category: if meta.is_dir() { "文件夹".into() } else { lanzone_core::fsutil::share_category(p) },
            })
        })
        .collect();
    service.set_shared_items(shares.clone()).await;
    let (me, _, _) = make_identity(&common)?;
    println!(
        "LanZone 服务已启动 zone={} node_id={} 策略={}",
        common.name,
        hex::encode(me.node_id()),
        common.policy
    );
    let deadline = once.map(|s| Instant::now() + Duration::from_secs(s));
    let (media_evt_tx, mut media_evt_rx) = mpsc::channel::<MediaEvent>(64);
    let (ui_evt_tx, mut ui_evt_rx) = mpsc::channel::<UiEvent>(64);
    let (sig_tx, mut sig_rx) = mpsc::channel::<(String, lanzone_media::MediaSignal)>(64);
    let mut coordinator = MediaCoordinator::new(
        hex::encode(me.node_id()),
        media_evt_tx,
        ui_evt_tx,
        sig_tx,
    );

    loop {
        let deadline_fut = async {
            if let Some(dl) = deadline {
                tokio::time::sleep(dl.saturating_duration_since(Instant::now())).await;
            } else {
                std::future::pending::<()>().await;
            }
        };
        tokio::select! {
            _ = deadline_fut => break,
            Some(ev) = events.recv() => match ev {
            ServiceEvent::PeerJoined(p) => {
                println!("[加入] {} ({})", p.nickname, p.node_id);
                if !shares.is_empty() {
                    let _ = service.send_share_list(shares.clone()).await;
                }
            }
            ServiceEvent::PeerLeft(id) => println!("[离开] {id}"),
            ServiceEvent::TextReceived { nickname, text, .. } => {
                if common.json {
                    println!("{}", serde_json::json!({"event": "text", "from": nickname, "text": text}));
                } else {
                    println!("[文本] {nickname}: {text}");
                }
            }
            ServiceEvent::ChatAttachmentReceived { nickname, attachment, .. } => {
                if common.json {
                    println!("{}", serde_json::json!({"event": "attachment", "from": nickname, "kind": attachment.kind, "name": attachment.name, "size": attachment.size, "inline_b64_len": attachment.data_b64.as_ref().map(|s| s.len()).unwrap_or(0)}));
                } else {
                    println!("[{}] {nickname}: {}", attachment.kind, attachment.display_text());
                }
            }
            ServiceEvent::GroupChatTextReceived { group_id, nickname, text, .. } => {
                if common.json {
                    println!("{}", serde_json::json!({"event": "group_chat", "group_id": group_id, "from": nickname, "text": text}));
                } else {
                    println!("[群聊 {group_id}] {nickname}: {text}");
                }
            }
            ServiceEvent::IncomingOffer {
                from,
                nickname,
                offer,
                suggest_save_as,
            } => {
                println!(
                    "[收到文件] {nickname} ({from}) 共 {} 个文件, {} 字节",
                    offer.files.len(),
                    offer.total_size
                );
                for f in &offer.files {
                    println!("  - {} ({} 字节)", f.rel_path, f.size);
                }
                let save_as = if suggest_save_as || common.policy == "ask" {
                    print!("接受? 输入 y 接受 / n 拒绝 / 目录路径另存为: ");
                    io::stdout().flush().ok();
                    let mut line = String::new();
                    io::stdin().lock().read_line(&mut line)?;
                    let input = line.trim();
                    if input.eq_ignore_ascii_case("n") {
                        service.decide(&offer.transfer_id, false, None).await?;
                        continue;
                    }
                    if input.is_empty() || input.eq_ignore_ascii_case("y") {
                        None
                    } else {
                        Some(PathBuf::from(input))
                    }
                } else {
                    None
                };
                service.decide(&offer.transfer_id, true, save_as).await?;
            }
            ServiceEvent::TransferStarted {
                file_count,
                total_size,
                ..
            } => println!("[传输开始] {file_count} 个文件, {total_size} 字节"),
            ServiceEvent::TransferProgress {
                received, total, ..
            } => {
                if received == total {
                    println!("[传输进度] {received}/{total} (100%)");
                }
            }
            ServiceEvent::TransferCompleted { saved_paths, .. } => {
                println!("[传输完成] {} 个文件已保存", saved_paths.len());
                for p in &saved_paths {
                    println!("  -> {}", p.display());
                }
            }
            ServiceEvent::TransferFailed { reason, .. } => println!("[传输失败] {reason}"),
            ServiceEvent::MediaSignalReceived { from, nickname, signal } => {
                println!("[媒体信令] {nickname}: {}", serde_json::to_string(&signal).unwrap_or_default());
                if let Err(e) = coordinator.on_signal(&from, signal.clone()).await {
                    println!("[媒体信令处理失败] {e}");
                }
            }
            ServiceEvent::UpgradeNoticeReceived { nickname, manifest, .. } => {
                println!("[升级通知] {nickname} 发布 {} ({})", manifest.version, manifest.filename);
            }
            ServiceEvent::GuestUploaded(ev) => {
                println!("[访客上传] {} ({} 字节) -> {}", ev.filename, ev.size, ev.path.display());
            }
            ServiceEvent::GroupTextReceived { nickname, text, .. } => {
                println!("[群聊] {nickname}: {text}");
            }
            ServiceEvent::ProfileReceived { from, signature, status, .. } => {
                println!("[资料] {from} [{status}] {signature}");
            }
            ServiceEvent::ShareListReceived { nickname, items, .. } => {
                println!("[共享清单] {nickname} 发布 {} 项共享", items.len());
            }
            ServiceEvent::DirListingReceived { nickname, path, entries, error, .. } => {
                if let Some(err) = error {
                    println!("[共享目录失败] {nickname} {path}: {err}");
                } else {
                    println!("[共享目录] {nickname} {path} 共 {} 项", entries.len());
                    for item in &entries {
                        println!("  [{}] {} ({}) {}", item.category, item.name, item.size, item.path);
                    }
                }
            }
            ServiceEvent::FileRequestResultReceived { nickname, ok, message, .. } => {
                println!("[下载请求{}] {nickname}: {message}", if ok { "受理" } else { "失败" });
            }
            },
            Some(mev) = media_evt_rx.recv() => match mev {
                MediaEvent::Connected { session_id, .. } => println!("[通话已连接] session={session_id}"),
                MediaEvent::DataChannelOpen { .. } => println!("[数据通道已打开]"),
                MediaEvent::Disconnected { .. } => println!("[通话已断开]"),
                MediaEvent::Error(e) => println!("[媒体错误] {e}"),
                _ => {}
            },
            Some(uev) = ui_evt_rx.recv() => {
                if let UiEvent::CallInviteReceived { from, session_id, .. } = uev {
                    println!("[来电] {from} session={session_id}，自动接听");
                    let _ = coordinator.accept_call(&from, &session_id).await;
                }
            }
            Some((peer, signal)) = sig_rx.recv() => {
                if let Err(e) = service.send_media_signal(&peer, signal).await {
                    println!("[信令发送失败] {e}");
                }
            }
            else => break,
        }
    }
    service.shutdown();
    Ok(())
}

async fn wait_for_peer(
    events: &mut tokio::sync::mpsc::Receiver<ServiceEvent>,
    peer: &str,
    wait_secs: u64,
) -> Result<bool> {
    let deadline = Instant::now() + Duration::from_secs(wait_secs);
    while Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match tokio::time::timeout(remaining, events.recv()).await {
            Ok(Some(ServiceEvent::PeerJoined(p))) if p.node_id == peer => return Ok(true),
            Ok(Some(_)) => {}
            _ => break,
        }
    }
    Ok(false)
}

async fn send_text(common: CommonArgs, peer: String, text: String, wait: u64) -> Result<()> {
    let cfg = build_service_config(&common)?;
    println!("发送端 node_id={}", hex::encode(cfg.identity.node_id()));
    let (service, mut events) = LanZoneService::start(cfg).await?;
    if !wait_for_peer(&mut events, &peer, wait).await? {
        anyhow::bail!("等待节点 {peer} 超时");
    }
    tokio::time::sleep(Duration::from_millis(400)).await;
    let mut last_err = None;
    for _ in 0..20 {
        match service.send_text(&peer, text.clone()).await {
            Ok(_) => {
                println!("文本已发送到 {peer}");
                service.shutdown();
                return Ok(());
            }
            Err(e) => {
                last_err = Some(e);
                tokio::time::sleep(Duration::from_millis(400)).await;
            }
        }
    }
    service.shutdown();
    Err(anyhow::anyhow!("发送文本失败: {:?}", last_err))
}

async fn send_image(common: CommonArgs, peer: String, path: PathBuf, wait: u64) -> Result<()> {
    let raw = std::fs::read(&path)?;
    let (bytes, mime) = lanzone_platform::prepare_chat_image(&raw, 3 * 1024 * 1024)
        .map_err(|e| anyhow::anyhow!(e))?;
    let mut name = path.file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "image.jpg".into());
    let stem = std::path::Path::new(&name)
        .file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "image".into());
    name = match mime.as_str() {
        "image/jpeg" => format!("{stem}.jpg"),
        "image/png" => format!("{stem}.png"),
        "image/gif" => format!("{stem}.gif"),
        "image/webp" => format!("{stem}.webp"),
        "image/bmp" => format!("{stem}.bmp"),
        _ => format!("{stem}.jpg"),
    };
    use base64::Engine as _;
    let att = lanzone_core::protocol::ChatAttachment {
        kind: "image".into(),
        name,
        size: bytes.len() as u64,
        mime: Some(mime),
        data_b64: Some(base64::engine::general_purpose::STANDARD.encode(&bytes)),
        remote_path: None,
    };
    let cfg = build_service_config(&common)?;
    println!("发送端 node_id={}", hex::encode(cfg.identity.node_id()));
    let (service, mut events) = LanZoneService::start(cfg).await?;
    if !wait_for_peer(&mut events, &peer, wait).await? {
        anyhow::bail!("等待节点 {peer} 超时");
    }
    tokio::time::sleep(Duration::from_millis(400)).await;
    let mut last_err = None;
    for _ in 0..20 {
        match service.send_chat_attachment(&peer, att.clone()).await {
            Ok(_) => {
                println!("图片已发送到 {peer} ({} bytes, {})", att.size, att.name);
                service.shutdown();
                return Ok(());
            }
            Err(e) => {
                last_err = Some(e);
                tokio::time::sleep(Duration::from_millis(400)).await;
            }
        }
    }
    service.shutdown();
    Err(anyhow::anyhow!("发送图片失败: {:?}", last_err))
}

async fn send_path(common: CommonArgs, peer: String, path: PathBuf, wait: u64) -> Result<()> {
    let cfg = build_service_config(&common)?;
    println!("发送端 node_id={}", hex::encode(cfg.identity.node_id()));
    let (service, mut events) = LanZoneService::start(cfg).await?;
    if !wait_for_peer(&mut events, &peer, wait).await? {
        anyhow::bail!("等待节点 {peer} 超时");
    }
    tokio::time::sleep(Duration::from_millis(400)).await;
    let mut last_err = None;
    for _ in 0..20 {
        match service.send_path(&peer, &path).await {
            Ok(tid) => {
                println!("文件或文件夹已发送到 {peer}, transfer_id={tid}");
                service.shutdown();
                return Ok(());
            }
            Err(e) => {
                last_err = Some(e);
                tokio::time::sleep(Duration::from_millis(400)).await;
            }
        }
    }
    service.shutdown();
    Err(anyhow::anyhow!("发送失败: {:?}", last_err))
}

async fn share_browse(common: CommonArgs, peer: String, path: String, wait: u64) -> Result<()> {
    let cfg = build_service_config(&common)?;
    let (service, mut events) = LanZoneService::start(cfg).await?;
    if !wait_for_peer(&mut events, &peer, wait).await? {
        anyhow::bail!("等待节点 {peer} 超时");
    }
    tokio::time::sleep(Duration::from_millis(400)).await;
    let request_id = service.list_dir(&peer, &path).await?;
    let deadline = Instant::now() + Duration::from_secs(wait);
    let mut found = false;
    while Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        tokio::select! {
            _ = tokio::time::sleep(remaining) => break,
            Some(ev) = events.recv() => {
                if let ServiceEvent::DirListingReceived { request_id: rid, entries, error, .. } = ev {
                    if rid != request_id { continue; }
                    if let Some(err) = error { anyhow::bail!("浏览共享目录失败: {err}"); }
                    println!("[共享目录] {path} 共 {} 项", entries.len());
                    for item in &entries {
                        println!("  [{}] {} ({}) {}", item.category, item.name, item.size, item.path);
                    }
                    found = true;
                    break;
                }
            }
        }
    }
    service.shutdown();
    if !found { anyhow::bail!("等待共享目录列表超时"); }
    Ok(())
}

async fn share_request(common: CommonArgs, peer: String, path: String, wait: u64) -> Result<()> {
    let cfg = build_service_config(&common)?;
    let (service, mut events) = LanZoneService::start(cfg).await?;
    if !wait_for_peer(&mut events, &peer, wait).await? {
        anyhow::bail!("等待节点 {peer} 超时");
    }
    tokio::time::sleep(Duration::from_millis(400)).await;
    let request_id = service.request_file(&peer, &path).await?;
    println!("[请求下载] {peer} -> {path} (request_id={request_id})");
    let deadline = Instant::now() + Duration::from_secs(wait);
    let mut done = false;
    while Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        tokio::select! {
            _ = tokio::time::sleep(remaining) => break,
            Some(ev) = events.recv() => match ev {
                ServiceEvent::TransferCompleted { saved_paths, .. } => {
                    for p in &saved_paths {
                        println!("[下载完成] {}", p.display());
                    }
                    done = true;
                    break;
                }
                ServiceEvent::FileRequestResultReceived { request_id: rid, ok, message, .. }
                    if rid == request_id && !ok => anyhow::bail!("下载请求被拒绝: {message}"),
                ServiceEvent::TransferFailed { reason, .. } => anyhow::bail!("传输失败: {reason}"),
                _ => {}
            }
        }
    }
    service.shutdown();
    if !done { anyhow::bail!("等待下载完成超时"); }
    Ok(())
}

async fn call_peer(common: CommonArgs, peer: String, wait: u64) -> Result<()> {
    let cfg = build_service_config(&common)?;
    let (service, mut events) = LanZoneService::start(cfg).await?;
    let (me, _, _) = make_identity(&common)?;
    println!("发起端 node_id={}", hex::encode(me.node_id()));
    let (media_evt_tx, mut media_evt_rx) = mpsc::channel::<MediaEvent>(64);
    let (ui_evt_tx, mut ui_evt_rx) = mpsc::channel::<UiEvent>(64);
    let (sig_tx, mut sig_rx) = mpsc::channel::<(String, lanzone_media::MediaSignal)>(64);
    let mut coordinator = MediaCoordinator::new(
        hex::encode(me.node_id()),
        media_evt_tx,
        ui_evt_tx,
        sig_tx,
    );

    if !wait_for_peer(&mut events, &peer, wait).await? {
        anyhow::bail!("等待节点 {peer} 超时");
    }
    tokio::time::sleep(Duration::from_millis(400)).await;
    let session_id = coordinator.invite(&peer, false, false).await?;
    println!("[发起通话] session={session_id}");

    let deadline = Instant::now() + Duration::from_secs(15);
    let mut connected = false;
    let mut channel_open = false;
    while Instant::now() < deadline && !(connected && channel_open) {
        let remaining = deadline.saturating_duration_since(Instant::now());
        tokio::select! {
            _ = tokio::time::sleep(remaining) => break,
            Some(mev) = media_evt_rx.recv() => match mev {
                MediaEvent::Connected { .. } => {
                    connected = true;
                    println!("[通话已连接]");
                }
                MediaEvent::DataChannelOpen { .. } => {
                    channel_open = true;
                    println!("[数据通道已打开]");
                }
                MediaEvent::Disconnected { .. } => println!("[通话已断开]"),
                _ => {}
            },
            Some((to, signal)) = sig_rx.recv() => {
                service.send_media_signal(&to, signal).await?;
            }
            Some(ev) = events.recv() => {
                if let ServiceEvent::MediaSignalReceived { from, signal, .. } = ev {
                    println!("[媒体信令] {}", serde_json::to_string(&signal).unwrap_or_default());
                    coordinator.on_signal(&from, signal).await?;
                }
            }
            Some(_) = ui_evt_rx.recv() => {}
        }
    }
    service.shutdown();
    if !(connected && channel_open) {
        anyhow::bail!("WebRTC 通话未能建立");
    }
    Ok(())
}

async fn guest_channel(
    common: CommonArgs,
    ttl: u64,
    max_mb: u64,
    qr_out: Option<PathBuf>,
) -> Result<()> {
    let cfg = build_service_config(&common)?;
    let (service, mut events) = LanZoneService::start(cfg).await?;
    let session = service
        .start_guest_channel(Duration::from_secs(ttl), max_mb.saturating_mul(1024 * 1024))
        .await?;
    println!("[访客通道] URL: {}", session.url);
    println!("[访客通道] 有效期: {} 秒，单文件上限: {max_mb} MB", ttl);
    if let Some(path) = qr_out {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).ok();
        }
        std::fs::write(&path, &session.qr_svg)?;
        println!("[访客通道] 二维码 SVG: {}", path.display());
    }
    let deadline = Instant::now() + Duration::from_secs(ttl);
    while Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        tokio::select! {
            _ = tokio::time::sleep(remaining) => break,
            Some(ev) = events.recv() => {
                if let ServiceEvent::GuestUploaded(u) = ev {
                    println!("[访客上传] {} ({} 字节) -> {}", u.filename, u.size, u.path.display());
                }
            }
        }
    }
    session.stop();
    service.shutdown();
    Ok(())
}

async fn medialib(common: CommonArgs, category: Option<String>, query: String) -> Result<()> {
    let cfg = build_service_config(&common)?;
    let (service, _events) = LanZoneService::start(cfg).await?;
    let count = service.rescan_media()?;
    let cat = match category.as_deref() {
        Some("image") => Some(lanzone_core::MediaCategory::Image),
        Some("video") => Some(lanzone_core::MediaCategory::Video),
        Some("audio") => Some(lanzone_core::MediaCategory::Audio),
        Some("archive") => Some(lanzone_core::MediaCategory::Archive),
        Some("document") => Some(lanzone_core::MediaCategory::Document),
        Some("apk") => Some(lanzone_core::MediaCategory::Apk),
        Some("other") => Some(lanzone_core::MediaCategory::Other),
        Some(other) => anyhow::bail!("未知分类: {other}"),
        None => None,
    };
    println!("[媒体库] 本次扫描更新 {count} 项");
    for stat in service.media_stats()? {
        println!("  {:<6} {:>4} 项  {:>10} 字节", stat.category.label(), stat.count, stat.bytes);
    }
    for item in service.media_list(cat, &query, 100)? {
        println!("  [{}] {} ({}) -> {}", item.category.label(), item.name, item.size, item.path.display());
    }
    service.shutdown();
    Ok(())
}

async fn diagnostics(common: CommonArgs) -> Result<()> {
    let cfg = build_service_config(&common)?;
    let (service, _events) = LanZoneService::start(cfg).await?;
    let report = service.diagnostics().await?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    service.shutdown();
    Ok(())
}

async fn rate_limit(common: CommonArgs, kbps: Option<u64>) -> Result<()> {
    let cfg = build_service_config(&common)?;
    let (service, _events) = LanZoneService::start(cfg).await?;
    service.set_rate_limit(kbps.map(|k| k.saturating_mul(1024))).await;
    println!("[限速] 当前: {:?} bytes/s", service.rate_limit().await);
    service.shutdown();
    Ok(())
}

async fn publish_upgrade(
    common: CommonArgs,
    peer: String,
    manifest: PathBuf,
    package: PathBuf,
    wait: u64,
) -> Result<()> {
    let cfg = build_service_config(&common)?;
    let (service, mut events) = LanZoneService::start(cfg).await?;
    if !wait_for_peer(&mut events, &peer, wait).await? {
        anyhow::bail!("等待节点 {peer} 超时");
    }
    tokio::time::sleep(Duration::from_millis(400)).await;
    let m = lanzone_core::UpgradeManifest::load(&manifest).map_err(anyhow::Error::msg)?;
    let mut last_err = None;
    for _ in 0..20 {
        match lanzone_core::upgrade::publish_upgrade(&service, &peer, &m, &package).await {
            Ok(id) => {
                println!("[升级包已分发] version={} transfer={id}", m.version);
                service.shutdown();
                return Ok(());
            }
            Err(e) => {
                last_err = Some(e);
                tokio::time::sleep(Duration::from_millis(400)).await;
            }
        }
    }
    service.shutdown();
    anyhow::bail!("升级包分发失败: {:?}", last_err)
}

async fn net_check(common: CommonArgs, wait: u64) -> Result<()> {
    let (identity, profile, zone_key) = make_identity(&common)?;
    println!("=== LanZone 网络发现排查 ===");
    println!("Zone 名称 : {}", common.name);
    println!("Zone ID   : {}", hex::encode(zone_key.zone_id()));
    println!("本机节点  : {}", hex::encode(identity.node_id()));
    println!("身份目录  : {}", profile.display());
    println!("发现端口  : UDP {}", common.port);
    let selected_ip = parse_interface(&common.interface)?;
    println!(
        "发现网卡  : {}",
        selected_ip
            .map(|ip| ip.to_string())
            .unwrap_or_else(|| "自动（全部网卡）".into())
    );
    let ifaces = network_interfaces();
    if ifaces.is_empty() {
        println!("网卡枚举  : 未获取到 Up 状态 IPv4 网卡（走通用广播）");
    } else {
        for iface in &ifaces {
            println!("  网卡     : {}", iface.label());
        }
    }
    println!("广播目标  : {:?}", broadcast_addrs_for(selected_ip));
    println!("--- 监听 {} 秒，等待邻居 ---", wait);
    let cfg = DiscoveryConfig {
        zone_name: common.name.clone(),
        zone_key,
        identity,
        port: common.port,
        transport_port: common.transport_port,
        caps: caps::FILE_TRANSFER | caps::TEXT_MESSAGE | caps::FOLDER_TRANSFER,
        interface_ip: selected_ip,
        invisible: false,
        enable_mdns: Some(true),
    };
    let (handle, mut events) = lanzone_discovery::start(cfg)?;
    let deadline = Instant::now() + Duration::from_secs(wait);
    let mut joined = 0usize;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        tokio::select! {
            _ = tokio::time::sleep(remaining) => break,
            Some(ev) = events.recv() => match ev {
                DiscoveryEvent::PeerJoined(p) => {
                    joined += 1;
                    println!("[发现邻居] {} ({}) @ {}", p.nickname, p.node_id, p.addr);
                }
                DiscoveryEvent::PeerLeft(id) => println!("[邻居离开] {id}"),
                DiscoveryEvent::PeerUpdated(p) => println!("[邻居更新] {} ({})", p.nickname, p.node_id),
            }
        }
    }
    println!("--- 结果：发现 {joined} 个邻居 ---");
    if joined == 0 {
        println!("排查建议：");
        println!("  1. 两台机器的 Zone 名称与 Token 必须逐字符一致（含大小写与空格）");
        println!("  2. 两台机器防火墙需放行 UDP {} 入站与出站，以及 TCP/QUIC {} 入站", common.port, common.transport_port);
        println!("  3. Windows 网络配置文件应为「专用网络」，并开启「网络发现」");
        println!("  4. 对比两台机器 netcheck 打印的 Zone ID 是否相同");
        println!("  5. 多网卡/VPN 环境用 --interface <本机局域网 IPv4> 指定发现网卡（桌面端在设置→发现网络中选择）");
    }
    handle.shutdown();
    Ok(())
}

/// 手动添加邻居：向指定地址单播 HELLO，等待挑战握手完成并打印对端身份。
/// 只走发现层（不做传输建连），认证后即退出；后续通信由正常服务流程按需建连。
async fn add_peer(common: CommonArgs, addr: &str, wait: u64) -> Result<()> {
    let (identity, _profile, zone_key) = make_identity(&common)?;
    let (handle, mut events) = lanzone_discovery::start(DiscoveryConfig {
        zone_name: common.name.clone(),
        zone_key,
        identity,
        port: common.port,
        transport_port: common.transport_port,
        caps: caps::FILE_TRANSFER
            | caps::FOLDER_TRANSFER
            | caps::TEXT_MESSAGE
            | caps::AUDIO_VIDEO
            | caps::SCREEN_SHARE
            | caps::WHITEBOARD,
        interface_ip: parse_interface(&common.interface)?,
        invisible: false,
        enable_mdns: Some(true),
    })
    .context("启动发现服务失败")?;
    let trimmed = addr.trim();
    let target = if let Ok(sa) = trimmed.parse::<std::net::SocketAddrV4>() {
        sa
    } else if let Ok(ip) = trimmed.parse::<std::net::Ipv4Addr>() {
        std::net::SocketAddrV4::new(ip, handle.port)
    } else {
        anyhow::bail!("无法解析邻居地址（需要 IPv4 或 IPv4:端口）: {addr}")
    };
    handle.add_manual_peer(target);
    println!("[manual] 已向 {target} 单播 HELLO，等待 Zone 认证完成");
    let deadline = Instant::now() + Duration::from_secs(wait);
    let mut found: Option<String> = None;
    while Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match tokio::time::timeout(remaining, events.recv()).await {
            Ok(Some(DiscoveryEvent::PeerJoined(p))) => {
                println!("[认证成功] {} ({}) @ {}", p.nickname, p.node_id, p.addr);
                found = Some(p.node_id);
                break;
            }
            Ok(Some(_)) => {}
            _ => break,
        }
    }
    handle.shutdown();
    // 认证成功即退出；发现层句柄已关闭，避免常驻任务影响进程退出
    match found {
        Some(id) => {
            println!("node_id={id}");
            std::process::exit(0);
        }
        None => {
            eprintln!(
                "Error: 等待超时：未能在 {wait}s 内完成 Zone 认证（检查地址、发现端口与 Zone Token 是否一致）"
            );
            std::process::exit(1);
        }
    }
}

// ---- P3-2 聊天记录备份/恢复 ----

#[derive(Subcommand)]
#[derive(Debug)]
enum BackupCommands {
    /// 导出聊天记录为 JSONL（每行一条，含 id/peer/direction/body/ts）
    Export {
        #[command(flatten)]
        common: CommonArgs,
        /// 聊天库路径（默认 <profile>/history.sqlite）
        #[arg(long)]
        db: Option<PathBuf>,
        /// 聊天库口令（默认 LanZone）
        #[arg(long)]
        password: Option<String>,
        /// 导出文件（JSONL）
        #[arg(long)]
        out: PathBuf,
    },
    /// 从 JSONL 导入聊天记录（按 id 去重，已存在跳过）
    Import {
        #[command(flatten)]
        common: CommonArgs,
        #[arg(long)]
        db: Option<PathBuf>,
        #[arg(long)]
        password: Option<String>,
        #[arg(long)]
        input: PathBuf,
    },
}

fn resolve_chat_db(common: &CommonArgs, db: &Option<PathBuf>) -> PathBuf {
    db.clone().unwrap_or_else(|| {
        let profile = common
            .profile
            .clone()
            .unwrap_or_else(|| default_profile_dir(common.port));
        profile.join("history.sqlite")
    })
}

fn resolve_chat_password(password: &Option<String>) -> String {
    password
        .clone()
        .unwrap_or_else(|| lanzone_core::secret::DEFAULT_DB_PASSWORD.to_string())
}

fn chat_backup(command: BackupCommands) -> Result<()> {
    match command {
        BackupCommands::Export {
            common,
            db,
            password,
            out,
        } => {
            let store = lanzone_core::history::HistoryStore::open(
                &resolve_chat_db(&common, &db),
                &resolve_chat_password(&password),
            )
            .map_err(|e| anyhow::anyhow!("打开聊天库失败: {e}"))?;
            let records = store
                .export_all()
                .map_err(|e| anyhow::anyhow!("读取聊天记录失败: {e}"))?;
            if let Some(parent) = out.parent() {
                std::fs::create_dir_all(parent).ok();
            }
            let mut w = std::io::BufWriter::new(std::fs::File::create(&out)?);
            use std::io::Write as _;
            for r in &records {
                writeln!(
                    w,
                    "{}",
                    serde_json::json!({
                        "id": r.id,
                        "peer_id": r.peer_id,
                        "direction": r.direction,
                        "body": r.body,
                        "ts": r.ts,
                    })
                )?;
            }
            w.flush()?;
            println!("已导出 {} 条记录到 {}", records.len(), out.display());
            Ok(())
        }
        BackupCommands::Import {
            common,
            db,
            password,
            input,
        } => {
            let store = lanzone_core::history::HistoryStore::open(
                &resolve_chat_db(&common, &db),
                &resolve_chat_password(&password),
            )
            .map_err(|e| anyhow::anyhow!("打开聊天库失败: {e}"))?;
            let file = std::fs::File::open(&input)?;
            let reader = std::io::BufReader::new(file);
            let mut records = Vec::new();
            for (lineno, line) in reader.lines().enumerate() {
                let line = line?;
                if line.trim().is_empty() {
                    continue;
                }
                let v: serde_json::Value = serde_json::from_str(&line)
                    .map_err(|e| anyhow::anyhow!("第 {} 行解析失败: {e}", lineno + 1))?;
                records.push(lanzone_core::history::HistoryRecord {
                    id: v["id"].as_str().unwrap_or_default().to_string(),
                    peer_id: v["peer_id"].as_str().unwrap_or_default().to_string(),
                    direction: v["direction"].as_str().unwrap_or_default().to_string(),
                    body: v["body"].as_str().unwrap_or_default().to_string(),
                    ts: v["ts"].as_i64().unwrap_or(0),
                });
            }
            let inserted = store
                .import_records(&records)
                .map_err(|e| anyhow::anyhow!("导入失败: {e}"))?;
            println!(
                "导入完成：共 {} 条，新增 {} 条，跳过已存在 {} 条",
                records.len(),
                inserted,
                records.len() - inserted
            );
            Ok(())
        }
    }
}
