//! 无服务器 Zone 发现与身份认证（UDP 广播 + HMAC 挑战-响应）。
//!
//! 流程：
//!   A --HELLO{zone_name, node_id, pubkey, nonce_A}--> 广播
//!   B --CHALLENGE{node_id_B, nonce_B, echo_nonce=nonce_A, mac_B}--> A
//!   A --ACK{node_id_A, echo_nonce=nonce_B, mac_A}--> B
//!
//! networktoken 从不明文传输；zone_name 仅用于快速过滤。

use hmac::{Hmac, Mac};
use lanzone_crypto::{random_nonce, DeviceIdentity, ZoneKey, NODE_ID_LEN, NONCE_LEN, PUBKEY_LEN};
use lanzone_proto::{
    decode_ack, decode_challenge, decode_datagram, decode_hello, encode_datagram, discovery_kind,
    Ack, Challenge, Hello, PROTOCOL_VERSION,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use socket2::{Domain, Protocol, Socket, Type};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::{
    Arc, RwLock,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;
use tokio::sync::{Notify, mpsc, oneshot};
use tracing::{debug, info, trace, warn};

type HmacSha256 = Hmac<Sha256>;

pub const DEFAULT_DISCOVERY_PORT: u16 = 45730;
pub const HELLO_INTERVAL: Duration = Duration::from_secs(3);
pub const PEER_TIMEOUT: Duration = Duration::from_secs(15);
pub const NONCE_TTL: Duration = Duration::from_secs(60);
pub const CHALLENGE_MIN_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("UDP 套接字错误: {0}")]
    Socket(#[from] std::io::Error),
    #[error("协议帧错误: {0}")]
    Proto(#[from] lanzone_proto::Error),
    #[error("发现服务任务已退出")]
    TaskStopped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PeerState {
    Handshaking,
    Authenticated,
}

#[derive(Debug, Clone, Serialize)]
pub struct PeerInfo {
    pub node_id: String,
    pub pubkey: String,
    pub nickname: String,
    pub os: String,
    pub caps: u32,
    pub addr: String,
    pub udp_port: u16,
    pub transport_port: u16,
    pub state: PeerState,
    #[serde(skip)]
    pub last_seen: Instant,
}

#[derive(Debug, Clone)]
pub enum DiscoveryEvent {
    PeerJoined(PeerInfo),
    PeerUpdated(PeerInfo),
    PeerLeft(String),
}

pub struct DiscoveryConfig {
    pub zone_name: String,
    pub zone_key: ZoneKey,
    pub identity: DeviceIdentity,
    pub port: u16,
    pub transport_port: u16,
    pub caps: u32,
    /// 指定用于 Zone 发现的网卡 IPv4 地址；None 表示自动（全部网卡）。
    pub interface_ip: Option<Ipv4Addr>,
    /// 隐身：不广播 HELLO、不回应 CHALLENGE，但仍监听他人 HELLO 并可主动建连。
    pub invisible: bool,
    /// mDNS 兜底发现（_lanzone._udp.local，广播被禁但仍允许组播的网络可用）。
    /// 未指定时默认关闭，避免组播被禁环境反复重试。
    pub enable_mdns: Option<bool>,
}

#[derive(Clone)]
pub struct DiscoveryHandle {
    shutdown: Arc<std::sync::Mutex<Option<oneshot::Sender<()>>>>,
    pub node_id: String,
    pub zone_id: String,
    pub local_addrs: Vec<Ipv4Addr>,
    pub port: u16,
    peers: Arc<RwLock<HashMap<String, PeerInfo>>>,
    invisible: Arc<AtomicBool>,
    wake: Arc<Notify>,
    /// 手动添加邻居的指令通道：向指定地址单播 HELLO（广播被禁时的兜底）
    manual_tx: tokio::sync::mpsc::UnboundedSender<SocketAddrV4>,
}

impl DiscoveryHandle {
    /// 运行时切换隐身：不广播 HELLO、不回应 CHALLENGE，但仍监听他人 HELLO 并主动认证/建连。
    pub fn set_invisible(&self, invisible: bool) {
        self.invisible.store(invisible, Ordering::SeqCst);
        self.wake.notify_one();
    }

    /// 手动添加邻居：向 `ip[:discovery_port]` 单播 HELLO，走正常挑战握手与 Zone 校验。
    /// 广播被路由器/防火墙抑制时的兜底路径；加入后随每轮心跳保持刷新。
    pub fn add_manual_peer(&self, target: SocketAddrV4) {
        let _ = self.manual_tx.send(target);
    }

    pub fn is_invisible(&self) -> bool {
        self.invisible.load(Ordering::SeqCst)
    }

    pub fn peers_snapshot(&self) -> Vec<PeerInfo> {
        self.peers
            .read()
            .expect("peer table lock poisoned")
            .values()
            .filter(|p| p.state == PeerState::Authenticated)
            .cloned()
            .collect()
    }

    pub fn shutdown(&self) {
        if let Some(tx) = self.shutdown.lock().unwrap().take() {
            let _ = tx.send(());
        }
    }
}

pub fn local_ipv4_addrs() -> Vec<Ipv4Addr> {
    match local_ip_address::local_ip() {
        Ok(IpAddr::V4(v4)) => vec![v4],
        _ => vec![Ipv4Addr::LOCALHOST],
    }
}

/// 一个处于 Up 状态的 IPv4 网卡及其定向广播地址。
#[derive(Debug, Clone)]
pub struct InterfaceInfo {
    pub name: String,
    pub ip: Ipv4Addr,
    pub prefix_len: u8,
    pub broadcast: Ipv4Addr,
}

impl InterfaceInfo {
    pub fn label(&self) -> String {
        if self.name.is_empty() {
            format!("{}/{} → {}", self.ip, self.prefix_len, self.broadcast)
        } else {
            format!("{} · {}/{} → {}", self.name, self.ip, self.prefix_len, self.broadcast)
        }
    }
}

/// 枚举本机可用 IPv4 网卡。Windows 多网卡（Hyper-V/VPN/虚拟适配器）下，
/// `255.255.255.255` 常被系统路由到错误的虚拟网卡，必须同时向各网卡的
/// 定向子网广播地址发送发现报文。
pub fn network_interfaces() -> Vec<InterfaceInfo> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::NetworkManagement::IpHelper::{
            GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH, GAA_FLAG_SKIP_ANYCAST,
            GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
        };
        use windows_sys::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};

        const IF_OPER_STATUS_UP: i32 = 1;
        let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
        let mut size = 16 * 1024u32;
        let mut buf = vec![0u8; size as usize];
        // 首次调用若缓冲区不足会返回 ERROR_BUFFER_OVERFLOW (111) 并写入所需大小
        let code = unsafe {
            GetAdaptersAddresses(
                AF_INET as u32,
                flags,
                std::ptr::null(),
                buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH,
                &mut size,
            )
        };
        if code == 111 {
            buf.resize(size as usize, 0);
        } else if code != 0 {
            return Vec::new();
        }
        let code = unsafe {
            GetAdaptersAddresses(
                AF_INET as u32,
                flags,
                std::ptr::null(),
                buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH,
                &mut size,
            )
        };
        if code != 0 {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut adapter = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        while !adapter.is_null() {
            let a = unsafe { &*adapter };
            if a.OperStatus == IF_OPER_STATUS_UP {
                let name = if a.FriendlyName.is_null() {
                    String::new()
                } else {
                    unsafe {
                        let mut len = 0usize;
                        while *a.FriendlyName.add(len) != 0 {
                            len += 1;
                        }
                        String::from_utf16_lossy(std::slice::from_raw_parts(a.FriendlyName, len))
                    }
                };
                let mut ua = a.FirstUnicastAddress;
                while !ua.is_null() {
                    let u = unsafe { &*ua };
                    let prefix = u.OnLinkPrefixLength;
                    if prefix > 0 && prefix < 32 && !u.Address.lpSockaddr.is_null() {
                        let sin = unsafe { &*(u.Address.lpSockaddr as *const SOCKADDR_IN) };
                        if sin.sin_family == AF_INET as u16 {
                            let raw = unsafe { sin.sin_addr.S_un.S_addr };
                            // S_addr 为网络字节序，需转为主机序 u32 再交给 Ipv4Addr
                            let ip = Ipv4Addr::from(u32::from_be(raw));
                            let octets = ip.octets();
                            // 跳过回环与 APIPA 自动地址
                            if octets[0] != 127 && !(octets[0] == 169 && octets[1] == 254) {
                                let mask = u32::MAX << (32 - prefix);
                                let bc = Ipv4Addr::from((u32::from(ip) & mask) | !mask);
                                out.push(InterfaceInfo {
                                    name: name.clone(),
                                    ip,
                                    prefix_len: prefix,
                                    broadcast: bc,
                                });
                            }
                        }
                    }
                    ua = u.Next;
                }
            }
            adapter = a.Next;
        }
        out
    }
    #[cfg(not(windows))]
    {
        // Linux / macOS：通过 iproute2 枚举 Up 状态 IPv4 地址（无需额外系统调用依赖）。
        let Ok(output) = std::process::Command::new("ip")
            .args(["-4", "addr", "show"])
            .output()
        else {
            return Vec::new();
        };
        let text = String::from_utf8_lossy(&output.stdout);
        let mut out = Vec::new();
        let mut current = String::new();
        for line in text.lines() {
            if !line.starts_with(char::is_whitespace) {
                current = line
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("")
                    .trim_end_matches(':')
                    .to_string();
                continue;
            }
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.first() != Some(&"inet") || parts.len() < 2 {
                continue;
            }
            if parts.iter().any(|p| *p == "host") {
                continue; // 回环地址
            }
            let mut ip_prefix = parts[1].split('/');
            let Ok(ip) = ip_prefix.next().unwrap_or("").parse::<Ipv4Addr>() else {
                continue;
            };
            let prefix_len = ip_prefix
                .next()
                .and_then(|s| s.parse::<u8>().ok())
                .unwrap_or(24);
            if prefix_len >= 32 {
                continue;
            }
            let broadcast = parts
                .iter()
                .position(|p| *p == "brd")
                .and_then(|i| parts.get(i + 1))
                .and_then(|s| s.parse::<Ipv4Addr>().ok())
                .unwrap_or_else(|| {
                    let mask = u32::MAX << (32 - prefix_len);
                    Ipv4Addr::from((u32::from(ip) & mask) | !mask)
                });
            out.push(InterfaceInfo {
                name: current.clone(),
                ip,
                prefix_len,
                broadcast,
            });
        }
        out
    }
}

/// 返回所有发现广播目标：通用有限广播 + 各网卡定向子网广播（去重）。
pub fn broadcast_addrs() -> Vec<Ipv4Addr> {
    broadcast_addrs_for(None)
}

/// 按用户所选网卡返回发现广播目标。
///
/// `None`：自动模式，向有限广播与全部网卡定向广播发送，兼容多网卡环境；
/// `Some(ip)`：仅向所选网卡的定向子网广播发送，避免 Windows 把 `255.255.255.255`
/// 路由到虚拟网卡；若所选 IP 已不存在则回退到有限广播。
pub fn broadcast_addrs_for(interface_ip: Option<Ipv4Addr>) -> Vec<Ipv4Addr> {
    let ifaces = network_interfaces();
    let Some(ip) = interface_ip else {
        let mut out = vec![Ipv4Addr::BROADCAST];
        for iface in ifaces {
            if !out.contains(&iface.broadcast) {
                out.push(iface.broadcast);
            }
        }
        return out;
    };
    if let Some(iface) = ifaces.iter().find(|i| i.ip == ip) {
        vec![iface.broadcast]
    } else {
        warn!("所选发现网卡 {ip} 当前不可用，回退通用广播");
        vec![Ipv4Addr::BROADCAST]
    }
}

pub fn bind_udp(port: u16) -> Result<UdpSocket, Error> {
    let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    sock.set_reuse_address(true)?;
    // Unix 下同机多实例需要 SO_REUSEPORT；Windows 的 SO_REUSEADDR 已允许广播复用。
    #[cfg(unix)]
    sock.set_reuse_port(true)?;
    sock.set_broadcast(true)?;
    sock.bind(&SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port).into())?;
    sock.set_nonblocking(true)?;
    Ok(UdpSocket::from_std(sock.into())?)
}

struct PendingChallenge {
    nonce_b: [u8; NONCE_LEN],
    echo_nonce_a: [u8; NONCE_LEN],
    sent_at: Instant,
}

struct DiscoveryService {
    socket: UdpSocket,
    zone_name: String,
    zone_id: String,
    zone_key: ZoneKey,
    identity: DeviceIdentity,
    port: u16,
    transport_port: u16,
    caps: u32,
    broadcast_targets: Vec<SocketAddrV4>,
    /// 手动添加的邻居地址：每轮心跳对其单播 HELLO，保持在线刷新
    manual_targets: Vec<SocketAddrV4>,
    manual_rx: tokio::sync::mpsc::UnboundedReceiver<SocketAddrV4>,
    invisible: Arc<AtomicBool>,
    wake: Arc<Notify>,
    peers: Arc<RwLock<HashMap<String, PeerInfo>>>,
    my_hello_nonces: HashMap<[u8; NONCE_LEN], Instant>,
    pending_challenges: HashMap<[u8; NODE_ID_LEN], PendingChallenge>,
    last_challenge_sent: HashMap<[u8; NODE_ID_LEN], Instant>,
    events: mpsc::Sender<DiscoveryEvent>,
}

pub fn start(config: DiscoveryConfig) -> Result<(DiscoveryHandle, mpsc::Receiver<DiscoveryEvent>), Error> {
    let socket = bind_udp(config.port)?;
    let (events_tx, events_rx) = mpsc::channel(256);
    let (shutdown_tx, shutdown_rx) = oneshot::channel();
    let node_id = hex::encode(config.identity.node_id());
    let zone_id = hex::encode(config.zone_key.zone_id());
    let local_addrs = config
        .interface_ip
        .map(|ip| vec![ip])
        .unwrap_or_else(local_ipv4_addrs);
    let peers = Arc::new(RwLock::new(HashMap::new()));
    let invisible = Arc::new(AtomicBool::new(config.invisible));
    let wake = Arc::new(Notify::new());
    let broadcast_targets = broadcast_addrs_for(config.interface_ip)
        .into_iter()
        .map(|ip| SocketAddrV4::new(ip, config.port))
        .collect();
    debug!("发现广播目标: {:?}", broadcast_targets);

    let (manual_tx, manual_rx) = tokio::sync::mpsc::unbounded_channel();
        let svc = DiscoveryService {
            socket,
            zone_name: config.zone_name,
            zone_id: zone_id.clone(),
            zone_key: config.zone_key,
            identity: config.identity,
            port: config.port,
            transport_port: config.transport_port,
            caps: config.caps,
        broadcast_targets,
        manual_targets: Vec::new(),
        manual_rx,
        invisible: Arc::clone(&invisible),
        wake: Arc::clone(&wake),
        peers: Arc::clone(&peers),
        my_hello_nonces: HashMap::new(),
        pending_challenges: HashMap::new(),
        last_challenge_sent: HashMap::new(),
        events: events_tx,
    };

    tokio::spawn(async move {
        svc.run(shutdown_rx).await;
    });

    // mDNS 兜底发现：与手动添加同一条认证路径（解析到同 Zone 的对端后单播 HELLO）
    if config.enable_mdns.unwrap_or(false) {
        match spawn_mdns_actor(
            &node_id,
            &zone_id,
            config.port,
            config.interface_ip,
            manual_tx.clone(),
        ) {
            Ok(_) => debug!("mDNS 兜底发现已启用 (_lanzone._udp.local)"),
            Err(e) => warn!("mDNS 启用失败（跳过，不影响广播发现）: {e}"),
        }
    }

    Ok((
        DiscoveryHandle {
            shutdown: Arc::new(std::sync::Mutex::new(Some(shutdown_tx))),
            node_id,
            zone_id,
            local_addrs,
            port: config.port,
            peers,
            invisible,
            wake,
            manual_tx,
        },
        events_rx,
    ))
}

/// 启动 mDNS 发布/浏览：实例名 = 本机 node_id，TXT 带 zone_id 过滤跨 Zone 噪声。
/// 解析到同 Zone 对端后走 add_manual_peer 的单播 HELLO 通道完成认证。
fn spawn_mdns_actor(
    node_id_hex: &str,
    zone_id_hex: &str,
    discovery_port: u16,
    interface_ip: Option<Ipv4Addr>,
    manual_tx: tokio::sync::mpsc::UnboundedSender<SocketAddrV4>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
    use std::collections::HashMap;

    let mdns = ServiceDaemon::new()?;
    // 指定网卡时收敛组播范围：多虚拟网卡环境（WSL/Hyper-V）跨网卡组播不可达，
    // 全接口监听只会收到自身回环副本
    if let Some(ip) = interface_ip {
        use mdns_sd::IfKind;
        mdns.disable_interface(IfKind::All)?;
        mdns.enable_interface(IfKind::from(std::net::IpAddr::V4(ip)))?;
        debug!("mDNS 已收敛到网卡 {ip}");
    }
    let instance = format!("{node_id_hex}._lanzone._udp.local.");
    let host = format!("{node_id_hex}.local.");
    let props = HashMap::from([("zone_id".to_string(), zone_id_hex.to_string())]);
    // 多网卡环境必须 addr_auto：由 daemon 在所有在线接口上宣告本机地址，
    // 否则 addresses 为空、对端查询得到的结果无法解析到 IP
    let info = ServiceInfo::new(
        "_lanzone._udp.local.",
        node_id_hex,
        &host,
        "",
        discovery_port,
        Some(props),
    )?
    .enable_addr_auto();
    mdns.register(info)?;

    let receiver = mdns.browse("_lanzone._udp.local.")?;
    let zone = zone_id_hex.to_string();
    let self_instance = instance;
    tokio::spawn(async move {
        // 解析结果去抖：同一 node 只转发一次（认证后重复 HELLO 无害但浪费）
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        while let Ok(event) = receiver.recv_async().await {
            if let ServiceEvent::ServiceResolved(info) = event {
                let fullname = info.get_fullname().to_string();
                if fullname == self_instance {
                    continue;
                }
                let zone_match = info
                    .get_property_val_str("zone_id")
                    .map(|z| z == zone)
                    .unwrap_or(false);
                if !zone_match {
                    continue;
                }
                let Some(ip) = info
                    .get_addresses()
                    .iter()
                    .find_map(|ip| match ip {
                        std::net::IpAddr::V4(v4) => Some(*v4),
                        _ => None,
                    })
                else {
                    continue;
                };
                let target = std::net::SocketAddrV4::new(ip, info.get_port() as u16);
                if seen.insert(fullname) {
                    debug!("mDNS 解析到同 Zone 对端: {target}");
                    let _ = manual_tx.send(target);
                }
            }
        }
    });
    Ok(())
}

impl DiscoveryService {
    async fn run(mut self, mut shutdown: oneshot::Receiver<()>) {
        let mut ticker = tokio::time::interval(HELLO_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut buf = vec![0u8; 65535];

        loop {
            tokio::select! {
                _ = &mut shutdown => {
                    debug!("发现服务停止");
                    break;
                }
                _ = ticker.tick() => {
                    if !self.invisible.load(Ordering::SeqCst) {
                        self.broadcast_hello().await;
                    }
                    self.cleanup();
                }
                target = self.manual_rx.recv() => {
                    // 手动添加邻居：登记地址并立即单播 HELLO，触发正常挑战握手
                    if let Some(addr) = target {
                        if !self.manual_targets.contains(&addr) {
                            info!("手动添加邻居: {addr}");
                            self.manual_targets.push(addr);
                        }
                        if !self.invisible.load(Ordering::SeqCst) {
                            self.unicast_hello(SocketAddr::V4(addr)).await;
                        }
                    }
                }
                _ = self.wake.notified() => {
                    // 从隐身恢复可见时立即广播 HELLO，不必等待下一轮 ticker。
                    if !self.invisible.load(Ordering::SeqCst) {
                        self.broadcast_hello().await;
                    }
                }
                res = self.socket.recv_from(&mut buf) => {
                    match res {
                        Ok((len, addr)) => {
                            if let Err(e) = self.handle_datagram(&buf[..len], addr).await {
                                trace!("忽略无效数据报 from {addr}: {e}");
                            }
                        }
                        Err(e) => warn!("UDP 接收错误: {e}"),
                    }
                }
            }
        }
    }

    /// 广播数据报。挑战/确认帧也走广播：Windows 下同端口多实例的单播只投递给一个套接字，
    /// 而广播可复制到所有监听者；目标由 echo_nonce 状态与 MAC 中的双方 node_id 绑定。
    /// 同时向每个网卡的定向子网广播地址发送，避免 Windows 把 255.255.255.255 路由到虚拟网卡。
    async fn broadcast(&self, datagram: &[u8]) {
        for &target in &self.broadcast_targets {
            if let Err(e) = self.socket.send_to(datagram, SocketAddr::V4(target)).await {
                trace!("广播数据报失败 to {target}: {e}");
            }
        }
    }

    /// 向手动添加的邻居单播 HELLO：广播被禁时的兜底路径
    async fn unicast_hello(&mut self, target: SocketAddr) {
        let datagram = self.make_hello_datagram();
        if let Some(d) = datagram {
            if let Err(e) = self.socket.send_to(&d, target).await {
                trace!("单播 HELLO 失败 to {target}: {e}");
            }
        }
    }

    /// 构造 HELLO 数据报并登记本次 nonce（用于识别 echo）。
    fn make_hello_datagram(&mut self) -> Option<Vec<u8>> {
        let nonce = random_nonce();
        let hello = Hello {
            version: PROTOCOL_VERSION as u32,
            zone_name: self.zone_name.clone(),
            node_id: self.identity.node_id().to_vec(),
            pubkey: self.identity.pubkey().to_vec(),
            nonce: nonce.to_vec(),
            nickname: self.identity.nickname().to_string(),
            os: std::env::consts::OS.to_string(),
            caps: self.caps,
            udp_port: self.port as u32,
            transport_port: self.transport_port as u32,
            zone_id: self.zone_id.clone(),
        };
        let datagram = encode_datagram(discovery_kind::HELLO, &hello).ok()?;
        self.my_hello_nonces.insert(nonce, Instant::now());
        Some(datagram)
    }

    async fn broadcast_hello(&mut self) {
        let Some(datagram) = self.make_hello_datagram() else {
            return;
        };
        self.broadcast(&datagram).await;
        // 手动添加的邻居同步刷新（单播），保持不依赖广播
        for &target in &self.manual_targets {
            if let Err(e) = self.socket.send_to(&datagram, SocketAddr::V4(target)).await {
                trace!("单播 HELLO 失败 to {target}: {e}");
            }
        }
    }

    fn cleanup(&mut self) {
        let now = Instant::now();
        self.my_hello_nonces.retain(|_, t| now.duration_since(*t) < NONCE_TTL);
        self.pending_challenges
            .retain(|_, p| now.duration_since(p.sent_at) < NONCE_TTL);
        self.last_challenge_sent
            .retain(|_, t| now.duration_since(*t) < NONCE_TTL);

        let mut removed = Vec::new();
        if let Ok(mut table) = self.peers.write() {
            table.retain(|id, peer| {
                if now.duration_since(peer.last_seen) > PEER_TIMEOUT {
                    removed.push(id.clone());
                    false
                } else {
                    true
                }
            });
        }
        for id in removed {
            let _ = self.events.try_send(DiscoveryEvent::PeerLeft(id));
        }
    }

    async fn handle_datagram(&mut self, buf: &[u8], addr: SocketAddr) -> Result<(), Error> {
        let (kind, payload) = decode_datagram(buf)?;
        match kind {
            discovery_kind::HELLO => self.on_hello(decode_hello(payload)?, addr).await,
            discovery_kind::CHALLENGE => self.on_challenge(decode_challenge(payload)?, addr).await,
            discovery_kind::ACK => self.on_ack(decode_ack(payload)?, addr).await,
            _ => unreachable!("decode_datagram 已校验 kind"),
        }
    }

    fn verify_node_id(node_id: &[u8], pubkey: &[u8]) -> bool {
        if node_id.len() != NODE_ID_LEN || pubkey.len() != PUBKEY_LEN {
            return false;
        }
        let digest = Sha256::digest(pubkey);
        digest[..NODE_ID_LEN] == *node_id
    }

    async fn on_hello(&mut self, hello: Hello, addr: SocketAddr) -> Result<(), Error> {
        if hello.version != PROTOCOL_VERSION as u32 || hello.zone_name != self.zone_name {
            return Ok(());
        }
        // zone_id = HKDF(zone_name, zone_token) 派生标识；名称或 Token 任一不同即丢弃，
        // 不进入 Handshaking 表、不发起挑战。旧版空 zone_id 由 CHALLENGE/ACK MAC 兜底。
        if !hello.zone_id.is_empty() && hello.zone_id != self.zone_id {
            debug!("丢弃 zone_id 不匹配的 HELLO（Zone 名称或 Token 不一致）");
            return Ok(());
        }
        if !Self::verify_node_id(&hello.node_id, &hello.pubkey) || hello.nonce.len() != NONCE_LEN {
            return Ok(());
        }
        let id_arr: [u8; NODE_ID_LEN] = hello.node_id.clone().try_into().unwrap();
        if id_arr == *self.identity.node_id() {
            return Ok(());
        }
        let id = hex::encode(&id_arr);
        let now = Instant::now();
        let event = {
            let mut table = self.peers.write().expect("peer table lock poisoned");
            let existing = table.get_mut(&id);
            match existing {
                Some(peer) => {
                    let changed = peer.nickname != hello.nickname || peer.caps != hello.caps;
                    peer.nickname = hello.nickname.clone();
                    peer.os = hello.os.clone();
                    peer.caps = hello.caps;
                    peer.addr = addr.to_string();
                    peer.udp_port = hello.udp_port as u16;
                    peer.transport_port = hello.transport_port as u16;
                    peer.last_seen = now;
                    if peer.state == PeerState::Authenticated && changed {
                        Some(DiscoveryEvent::PeerUpdated(peer.clone()))
                    } else {
                        None
                    }
                }
                None => {
                    let peer = PeerInfo {
                        node_id: id.clone(),
                        pubkey: hex::encode(&hello.pubkey),
                        nickname: hello.nickname.clone(),
                        os: hello.os.clone(),
                        caps: hello.caps,
                        addr: addr.to_string(),
                        udp_port: hello.udp_port as u16,
                        transport_port: hello.transport_port as u16,
                        state: PeerState::Handshaking,
                        last_seen: now,
                    };
                    table.insert(id.clone(), peer);
                    None
                }
            }
        };
        if let Some(ev) = event {
            let _ = self.events.send(ev).await;
        }

        // 隐身时仍对他人 HELLO 发起认证：这样自己能看到并连接别人，
        // 但不会 broadcast_hello，也不回应 CHALLENGE，因此别人看不到自己。
        // 已认证的对端只需心跳；未认证则发起挑战（限频）
        let authenticated = self
            .peers
            .read()
            .expect("peer table lock poisoned")
            .get(&id)
            .is_some_and(|p| p.state == PeerState::Authenticated);
        if authenticated {
            return Ok(());
        }
        if self
            .last_challenge_sent
            .get(&id_arr)
            .is_some_and(|t| now.duration_since(*t) < CHALLENGE_MIN_INTERVAL)
        {
            return Ok(());
        }

        let nonce_b = random_nonce();
        let mac = self.zone_key.challenge_mac(
            &hello.nonce,
            &nonce_b,
            self.identity.node_id(),
            &id_arr,
        );
        let challenge = Challenge {
            version: PROTOCOL_VERSION as u32,
            node_id: self.identity.node_id().to_vec(),
            nonce: nonce_b.to_vec(),
            echo_nonce: hello.nonce.clone(),
            mac: mac.to_vec(),
        };
        let datagram = encode_datagram(discovery_kind::CHALLENGE, &challenge)?;
        // 单播 + 广播双发：单播保证跨端口/手动添加的邻居可达，广播兼容
        // Windows 同机多实例（同端口单播只投递给一个套接字）
        self.broadcast(&datagram).await;
        if let Err(e) = self.socket.send_to(&datagram, addr).await {
            trace!("单播 CHALLENGE 失败 to {addr}: {e}");
        }
        self.last_challenge_sent.insert(id_arr, now);
        self.pending_challenges.insert(
            id_arr,
            PendingChallenge {
                nonce_b,
                echo_nonce_a: hello.nonce.try_into().unwrap(),
                sent_at: now,
            },
        );
        debug!("向 {} 发送挑战", id);
        Ok(())
    }

    async fn on_challenge(&mut self, ch: Challenge, addr: SocketAddr) -> Result<(), Error> {
        if self.invisible.load(Ordering::SeqCst) {
            return Ok(());
        }
        if ch.version != PROTOCOL_VERSION as u32
            || ch.node_id.len() != NODE_ID_LEN
            || ch.nonce.len() != NONCE_LEN
            || ch.echo_nonce.len() != NONCE_LEN
        {
            return Ok(());
        }
        let nonce_a: [u8; NONCE_LEN] = ch.echo_nonce.clone().try_into().unwrap();
        if !self.my_hello_nonces.contains_key(&nonce_a) {
            trace!("丢弃未知 nonce_A 的 CHALLENGE");
            return Ok(());
        }
        let id_b: [u8; NODE_ID_LEN] = ch.node_id.clone().try_into().unwrap();
        if id_b == *self.identity.node_id() {
            return Ok(());
        }
        let nonce_b: [u8; NONCE_LEN] = ch.nonce.clone().try_into().unwrap();
        if !self.zone_key.verify_challenge(
            &ch.mac,
            &nonce_a,
            &nonce_b,
            &id_b,
            self.identity.node_id(),
        ) {
            warn!("CHALLENGE MAC 校验失败 from {addr}");
            return Ok(());
        }

        let mac = self.zone_key.ack_mac(
            &nonce_a,
            &nonce_b,
            self.identity.node_id(),
            &id_b,
        );
        let ack = Ack {
            version: PROTOCOL_VERSION as u32,
            node_id: self.identity.node_id().to_vec(),
            echo_nonce: nonce_b.to_vec(),
            mac: mac.to_vec(),
        };
        let datagram = encode_datagram(discovery_kind::ACK, &ack)?;
        // 单播 + 广播双发，理由同 CHALLENGE
        self.broadcast(&datagram).await;
        if let Err(e) = self.socket.send_to(&datagram, addr).await {
            trace!("单播 ACK 失败 to {addr}: {e}");
        }

        let id = hex::encode(id_b);
        let event = {
            let mut table = self.peers.write().expect("peer table lock poisoned");
            match table.get_mut(&id) {
                Some(peer) => {
                    let was_new = peer.state != PeerState::Authenticated;
                    peer.state = PeerState::Authenticated;
                    peer.addr = addr.to_string();
                    peer.last_seen = Instant::now();
                    if was_new {
                        Some(DiscoveryEvent::PeerJoined(peer.clone()))
                    } else {
                        None
                    }
                }
                None => {
                    // 陌生对端的 CHALLENGE 不直接建表认证：若对端隐身（只听不播），
                    // 此处建表会导致本端反向"发现"隐身方。认证交由对端随后的
                    // 单播 HELLO 走 on_hello → CHALLENGE → ACK 正常流程完成。
                    None
                }
            }
        };
        if let Some(ev) = event {
            debug!("已认证对端加入: {id}");
            let _ = self.events.send(ev).await;
            // 顺带单播 HELLO，让对方补齐我们的昵称/能力/端口信息
            self.unicast_hello(addr).await;
        }
        Ok(())
    }

    async fn on_ack(&mut self, ack: Ack, addr: SocketAddr) -> Result<(), Error> {
        if ack.version != PROTOCOL_VERSION as u32
            || ack.node_id.len() != NODE_ID_LEN
            || ack.echo_nonce.len() != NONCE_LEN
        {
            return Ok(());
        }
        let id_a: [u8; NODE_ID_LEN] = ack.node_id.clone().try_into().unwrap();
        let Some(pending) = self.pending_challenges.get(&id_a) else {
            trace!("丢弃无对应挑战的 ACK");
            return Ok(());
        };
        if ack.echo_nonce.as_slice() != pending.nonce_b {
            return Ok(());
        }
        let nonce_a = pending.echo_nonce_a;
        let nonce_b = pending.nonce_b;
        if !self.zone_key.verify_ack(
            &ack.mac,
            &nonce_a,
            &nonce_b,
            &id_a,
            self.identity.node_id(),
        ) {
            warn!("ACK MAC 校验失败 from {addr}");
            return Ok(());
        }
        self.pending_challenges.remove(&id_a);

        let id = hex::encode(id_a);
        let event = {
            let mut table = self.peers.write().expect("peer table lock poisoned");
            if let Some(peer) = table.get_mut(&id) {
                let was_new = peer.state != PeerState::Authenticated;
                peer.state = PeerState::Authenticated;
                peer.addr = addr.to_string();
                peer.last_seen = Instant::now();
                if was_new {
                    Some(DiscoveryEvent::PeerJoined(peer.clone()))
                } else {
                    None
                }
            } else {
                None
            }
        };
        if let Some(ev) = event {
            debug!("双向认证完成: {id}");
            let _ = self.events.send(ev).await;
            // 单播 HELLO 让对方补齐我们的昵称/能力/端口信息；
            // 手动单播场景（广播被禁）下这是对方完成认证的唯一途径
            self.unicast_hello(addr).await;
        }
        Ok(())
    }
}

/// 常量时间 HMAC 校验 helper（供后续传输层复用）。
pub fn hmac_verify(key: &[u8], mac: &[u8], data: &[u8]) -> bool {
    let mut h = HmacSha256::new_from_slice(key).expect("HMAC accepts any key length");
    h.update(data);
    h.verify_slice(mac).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use lanzone_crypto::ZoneKey;
    use lanzone_proto::caps;

    /// 申请一个内核分配的空闲 UDP 端口（绑定 :0 后立即释放）。
    /// 规避固定测试端口落入 Hyper-V/WSL 等动态保留区间导致的环境性失败。
    fn free_udp_port() -> u16 {
        std::net::UdpSocket::bind(("127.0.0.1", 0))
            .expect("绑定空闲端口失败")
            .local_addr()
            .expect("读取端口失败")
            .port()
    }

    #[tokio::test]
    async fn two_instances_same_token_discover_each_other() {
        let port = free_udp_port();
        let key = ZoneKey::derive("test-zone", "token-123");
        let id_a = DeviceIdentity::generate("A");
        let id_b = DeviceIdentity::generate("B");
        let (handle_a, mut rx_a) = start(DiscoveryConfig {
            zone_name: "test-zone".into(),
            zone_key: key.clone(),
            identity: id_a,
            port,
            transport_port: 45740,
            caps: caps::FILE_TRANSFER | caps::TEXT_MESSAGE,
            interface_ip: None,
            invisible: false,
            enable_mdns: None,
        })
        .unwrap();
        let (handle_b, mut rx_b) = start(DiscoveryConfig {
            zone_name: "test-zone".into(),
            zone_key: key,
            identity: id_b,
            port,
            transport_port: 45740,
            caps: caps::FILE_TRANSFER,
            interface_ip: None,
            invisible: false,
            enable_mdns: None,
        })
        .unwrap();

        let joined_a = tokio::time::timeout(Duration::from_secs(6), rx_a.recv())
            .await
            .expect("A 应在 6 秒内发现 B")
            .expect("事件通道未关闭");
        let joined_b = tokio::time::timeout(Duration::from_secs(6), rx_b.recv())
            .await
            .expect("B 应在 6 秒内发现 A")
            .expect("事件通道未关闭");
        assert!(matches!(joined_a, DiscoveryEvent::PeerJoined(ref p) if p.nickname == "B"));
        assert!(matches!(joined_b, DiscoveryEvent::PeerJoined(ref p) if p.nickname == "A"));
        assert_eq!(handle_a.peers_snapshot().len(), 1);
        assert_eq!(handle_b.peers_snapshot().len(), 1);
        handle_a.shutdown();
        handle_b.shutdown();
    }

    #[tokio::test]
    async fn invisible_peer_sees_others_without_being_seen() {
        let port = free_udp_port();
        let key = ZoneKey::derive("stealth-zone", "stealth-token");
        let id_stealth = DeviceIdentity::generate("Stealth");
        let id_visible = DeviceIdentity::generate("Visible");
        let (stealth, mut stealth_ev) = start(DiscoveryConfig {
            zone_name: "stealth-zone".into(),
            zone_key: key.clone(),
            identity: id_stealth,
            port,
            transport_port: 45745,
            caps: caps::FILE_TRANSFER | caps::TEXT_MESSAGE,
            interface_ip: None,
            invisible: true,
            enable_mdns: None,
        })
        .unwrap();
        let (visible, mut visible_ev) = start(DiscoveryConfig {
            zone_name: "stealth-zone".into(),
            zone_key: key,
            identity: id_visible,
            port,
            transport_port: 45745,
            caps: caps::FILE_TRANSFER | caps::TEXT_MESSAGE,
            interface_ip: None,
            invisible: false,
            enable_mdns: None,
        })
        .unwrap();

        let joined = tokio::time::timeout(Duration::from_secs(8), stealth_ev.recv())
            .await
            .expect("隐身方应在 8 秒内发现可见方")
            .expect("事件通道未关闭");
        assert!(matches!(joined, DiscoveryEvent::PeerJoined(ref p) if p.nickname == "Visible"));
        assert!(stealth.is_invisible());

        let quiet = tokio::time::timeout(Duration::from_secs(4), visible_ev.recv()).await;
        assert!(quiet.is_err(), "可见方不应发现隐身方: {quiet:?}");
        assert_eq!(visible.peers_snapshot().len(), 0);

        // 运行时切回可见：立即广播 HELLO，可见方应发现隐身方
        stealth.set_invisible(false);
        assert!(!stealth.is_invisible());
        let joined_visible = tokio::time::timeout(Duration::from_secs(8), visible_ev.recv())
            .await
            .expect("切回可见后对方应在 8 秒内发现")
            .expect("事件通道未关闭");
        assert!(matches!(joined_visible, DiscoveryEvent::PeerJoined(ref p) if p.nickname == "Stealth"));
        stealth.shutdown();
        visible.shutdown();
    }

    #[tokio::test]
    async fn different_token_cannot_discover() {
        let port = free_udp_port();
        let id_a = DeviceIdentity::generate("A");
        let id_b = DeviceIdentity::generate("B");
        let (handle_a, mut rx_a) = start(DiscoveryConfig {
            zone_name: "office".into(),
            zone_key: ZoneKey::derive("office", "token-1"),
            identity: id_a,
            port,
            transport_port: 45740,
            caps: 0,
            interface_ip: None,
            invisible: false,
            enable_mdns: None,
        })
        .unwrap();
        let (handle_b, mut rx_b) = start(DiscoveryConfig {
            zone_name: "office".into(),
            zone_key: ZoneKey::derive("office", "token-2"),
            identity: id_b,
            port,
            transport_port: 45740,
            caps: 0,
            interface_ip: None,
            invisible: false,
            enable_mdns: None,
        })
        .unwrap();

        let res = tokio::time::timeout(Duration::from_secs(4), async {
            tokio::select! {
                e = rx_a.recv() => e,
                e = rx_b.recv() => e,
            }
        })
        .await;
        assert!(res.is_err(), "不同 token 不应发现对方");
        assert!(handle_a.peers_snapshot().is_empty());
        assert!(handle_b.peers_snapshot().is_empty());
        handle_a.shutdown();
        handle_b.shutdown();
    }

    #[tokio::test]
    async fn different_zone_name_cannot_discover() {
        let port = free_udp_port();
        let id_a = DeviceIdentity::generate("A");
        let id_b = DeviceIdentity::generate("B");
        let (handle_a, mut rx_a) = start(DiscoveryConfig {
            zone_name: "office".into(),
            zone_key: ZoneKey::derive("office", "same-token"),
            identity: id_a,
            port,
            transport_port: 45740,
            caps: 0,
            interface_ip: None,
            invisible: false,
            enable_mdns: None,
        })
        .unwrap();
        let (handle_b, mut rx_b) = start(DiscoveryConfig {
            zone_name: "home".into(),
            zone_key: ZoneKey::derive("home", "same-token"),
            identity: id_b,
            port,
            transport_port: 45740,
            caps: 0,
            interface_ip: None,
            invisible: false,
            enable_mdns: None,
        })
        .unwrap();
        assert_ne!(handle_a.zone_id, handle_b.zone_id);
        let res = tokio::time::timeout(Duration::from_secs(4), async {
            tokio::select! {
                e = rx_a.recv() => e,
                e = rx_b.recv() => e,
            }
        })
        .await;
        assert!(res.is_err(), "不同 Zone 名称不应发现对方");
        assert!(handle_a.peers_snapshot().is_empty());
        assert!(handle_b.peers_snapshot().is_empty());
        handle_a.shutdown();
        handle_b.shutdown();
    }

    #[test]
    fn zone_id_requires_both_name_and_token() {
        let a = ZoneKey::derive("office", "token-1");
        let b = ZoneKey::derive("office", "token-2");
        let c = ZoneKey::derive("home", "token-1");
        assert_ne!(hex::encode(a.zone_id()), hex::encode(b.zone_id()));
        assert_ne!(hex::encode(a.zone_id()), hex::encode(c.zone_id()));
    }

    #[test]
    fn broadcast_addrs_for_selected_interface() {
        let ifaces = network_interfaces();
        let all = broadcast_addrs();
        assert!(all.contains(&Ipv4Addr::BROADCAST));
        if let Some(first) = ifaces.first() {
            let selected = broadcast_addrs_for(Some(first.ip));
            assert_eq!(selected, vec![first.broadcast]);
        }
        let fallback = broadcast_addrs_for(Some(Ipv4Addr::new(203, 0, 113, 1)));
        assert_eq!(fallback, vec![Ipv4Addr::BROADCAST]);
    }
}
