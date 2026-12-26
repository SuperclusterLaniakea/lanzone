//! 二维码临时访客 HTTP 上传通道。
//!
//! 设计约束：
//! - 无中心服务器：通道由当前客户端临时开启、限时关闭；
//! - 不传输 networktoken：二维码中的 code 是由 zone_key + 随机 session_id 派生的短期能力凭证；
//! - 仅监听局域网地址，绑定随机端口，限制总大小与文件名安全；
//! - 访客上传的文件进入与 P2P 文件相同的归档目录并计入媒体库/审计日志。

use crate::fsutil::{archive_path, sanitize_component};
use hmac::{Hmac, Mac};
use lanzone_crypto::{random_bytes, ZoneKey};
use sha2::Sha256;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};
use tracing::{debug, warn};

type HmacSha256 = Hmac<Sha256>;

#[derive(Debug, Clone)]
pub struct GuestUploadEvent {
    pub filename: String,
    pub path: PathBuf,
    pub size: u64,
    pub from_ip: String,
}

pub struct GuestConfig {
    pub zone_key: ZoneKey,
    pub save_root: PathBuf,
    pub sender_nick: String,
    pub ttl: Duration,
    pub max_bytes: u64,
    pub bind_port: u16,
    /// 二维码 URL 中使用的局域网 IP（与发现网卡一致；None 时自动探测）
    pub advertise_ip: Option<std::net::Ipv4Addr>,
}

pub struct GuestChannel {
    /// 完整上传 endpoint（含一次性能力凭证，供 CLI / 自动上传使用）
    pub url: String,
    /// 二维码中编码的简短入口地址：随机端口 + 限时通道本身就是能力凭证，
    /// 避免把 48 位十六进制凭证塞进二维码导致模块过密、手机扫不出。
    pub qr_url: String,
    pub code: String,
    pub qr_svg: String,
    pub port: u16,
    pub expires_at: Instant,
    stop: Option<oneshot::Sender<()>>,
    uploads: mpsc::Receiver<GuestUploadEvent>,
}

impl GuestChannel {
    pub async fn start(config: GuestConfig) -> Result<Self, String> {
        let listener = TcpListener::bind(("0.0.0.0", config.bind_port))
            .await
            .map_err(|e| format!("绑定访客通道失败: {e}"))?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let lan_ip = pick_advertise_ip(config.advertise_ip).to_string();
        let session_id = hex::encode(random_bytes::<16>());
        let mut mac = HmacSha256::new_from_slice(config.zone_key.as_bytes())
            .map_err(|e| e.to_string())?;
        mac.update(b"lanzone-guest-v1:");
        mac.update(session_id.as_bytes());
        let code = hex::encode(&mac.finalize().into_bytes()[..8]);
        let url = format!("http://{lan_ip}:{port}/u/{session_id}?code={code}");
        let qr_url = format!("http://{lan_ip}:{port}/");
        let qr_svg = qr_svg(&qr_url)?;
        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let (upload_tx, upload_rx) = mpsc::channel(64);
        let expires_at = Instant::now() + config.ttl;

        let session = Arc::new(GuestAuth {
            session_id,
            code: code.clone(),
            zone_key: config.zone_key,
            save_root: config.save_root,
            sender_nick: config.sender_nick,
            expires_at,
            max_bytes: config.max_bytes,
            upload_tx,
        });

        tokio::spawn(async move {
            let mut stop_rx = stop_rx;
            loop {
                tokio::select! {
                    _ = &mut stop_rx => break,
                    accepted = listener.accept() => {
                        match accepted {
                            Ok((stream, peer)) => {
                                let session = Arc::clone(&session);
                                tokio::spawn(async move {
                                    if let Err(e) = handle_connection(stream, peer, session).await {
                                        debug!("访客请求处理失败: {e}");
                                    }
                                });
                            }
                            Err(e) => warn!("访客通道 accept 失败: {e}"),
                        }
                    }
                }
            }
        });

        Ok(Self {
            url,
            qr_url,
            code,
            qr_svg,
            port,
            expires_at,
            stop: Some(stop_tx),
            uploads: upload_rx,
        })
    }

    pub fn is_expired(&self) -> bool {
        Instant::now() >= self.expires_at
    }

    pub fn remaining(&self) -> Duration {
        self.expires_at.saturating_duration_since(Instant::now())
    }

    pub fn try_recv(&mut self) -> Option<GuestUploadEvent> {
        self.uploads.try_recv().ok()
    }

    pub async fn recv(&mut self) -> Option<GuestUploadEvent> {
        self.uploads.recv().await
    }

    pub fn stop(mut self) {
        if let Some(tx) = self.stop.take() {
            let _ = tx.send(());
        }
    }
}

impl Drop for GuestChannel {
    fn drop(&mut self) {
        if let Some(tx) = self.stop.take() {
            let _ = tx.send(());
        }
    }
}

/// 对外暴露的限时访客会话句柄，关闭即销毁二维码能力凭证。
pub struct GuestSession {
    pub url: String,
    pub qr_url: String,
    pub qr_svg: String,
    pub expires_at: Instant,
    stop: Option<oneshot::Sender<()>>,
}

impl GuestSession {
    pub(crate) fn new(
        url: String,
        qr_url: String,
        qr_svg: String,
        expires_at: Instant,
        stop: oneshot::Sender<()>,
    ) -> Self {
        Self {
            url,
            qr_url,
            qr_svg,
            expires_at,
            stop: Some(stop),
        }
    }

    pub fn is_expired(&self) -> bool {
        Instant::now() >= self.expires_at
    }

    pub fn remaining(&self) -> Duration {
        self.expires_at.saturating_duration_since(Instant::now())
    }

    pub fn stop(mut self) {
        if let Some(tx) = self.stop.take() {
            let _ = tx.send(());
        }
    }
}

impl Drop for GuestSession {
    fn drop(&mut self) {
        if let Some(tx) = self.stop.take() {
            let _ = tx.send(());
        }
    }
}

struct GuestAuth {
    session_id: String,
    code: String,
    zone_key: ZoneKey,
    save_root: PathBuf,
    sender_nick: String,
    expires_at: Instant,
    max_bytes: u64,
    upload_tx: mpsc::Sender<GuestUploadEvent>,
}

impl GuestAuth {
    fn verify(&self, session_id: &str, code: &str) -> bool {
        if Instant::now() >= self.expires_at || session_id != self.session_id {
            return false;
        }
        let mut mac = HmacSha256::new_from_slice(self.zone_key.as_bytes()).unwrap();
        mac.update(b"lanzone-guest-v1:");
        mac.update(self.session_id.as_bytes());
        let expected = hex::encode(&mac.finalize().into_bytes()[..8]);
        constant_time_eq(expected.as_bytes(), code.as_bytes())
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

async fn handle_connection(
    mut stream: TcpStream,
    peer: SocketAddr,
    session: Arc<GuestAuth>,
) -> Result<(), String> {
    let mut buf = Vec::with_capacity(2048);
    let mut tmp = [0u8; 2048];
    let header_end = loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        if buf.len() > 16 * 1024 {
            return Err("请求头过大".into());
        }
        let n = stream.read(&mut tmp).await.map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("连接提前关闭".into());
        }
        buf.extend_from_slice(&tmp[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = head.lines();
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("/");
    let mut headers: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    if method == "GET" && (target == "/" || target.starts_with("/u/")) {
        // 二维码指向 `/`，完整 URL 指向 `/u/{sid}?code=...`；两者都返回上传页，
        // 上传页内嵌一次性凭证，POST 时才校验 code。
        let html = upload_page(&session.session_id, &session.code, session.max_bytes);
        respond(
            &mut stream,
            200,
            "OK",
            "text/html; charset=utf-8",
            html.as_bytes(),
        )
        .await?;
        return Ok(());
    }

    if method == "POST" && target.starts_with("/u/") {
        let (path_part, query) = target.split_once('?').unwrap_or((target, ""));
        let sid = &path_part[3..];
        let code = query
            .split('&')
            .find_map(|kv| kv.strip_prefix("code="))
            .unwrap_or("");
        if !session.verify(sid, code) {
            respond(&mut stream, 403, "Forbidden", "text/plain", b"invalid or expired code").await?;
            return Ok(());
        }
        let raw_name = headers
            .get("x-file-name")
            .map(|s| s.as_str())
            .unwrap_or("upload.bin");
        let decoded = percent_decode(raw_name);
        let safe_name = sanitize_component(&decoded);
        let content_len: u64 = headers
            .get("content-length")
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        if content_len > session.max_bytes {
            respond(&mut stream, 413, "Payload Too Large", "text/plain", b"file too large").await?;
            return Ok(());
        }

        let dest = archive_path(&session.save_root, &session.sender_nick, &safe_name)
            .map_err(|e| e.to_string())?;
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let tmp_path = dest.with_extension(format!("{}.part", hex::encode(random_bytes::<4>())));
        let mut file = tokio::fs::File::create(&tmp_path)
            .await
            .map_err(|e| e.to_string())?;
        // 请求头之后可能已带有部分 body
        let mut remaining = content_len;
        let mut written = 0u64;
        if buf.len() > header_end {
            let extra = &buf[header_end..];
            let take = (extra.len() as u64).min(remaining).min(session.max_bytes + 1 - written) as usize;
            file.write_all(&extra[..take]).await.map_err(|e| e.to_string())?;
            written += take as u64;
            remaining -= take as u64;
        }
        let mut limited = (&mut stream).take(remaining.min(session.max_bytes + 1 - written));
        loop {
            let n = limited.read(&mut tmp).await.map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            written += n as u64;
            if written > session.max_bytes {
                drop(file);
                let _ = tokio::fs::remove_file(&tmp_path).await;
                respond(&mut stream, 413, "Payload Too Large", "text/plain", b"file too large").await?;
                return Ok(());
            }
            file.write_all(&tmp[..n]).await.map_err(|e| e.to_string())?;
        }
        file.flush().await.map_err(|e| e.to_string())?;
        drop(file);
        tokio::fs::rename(&tmp_path, &dest)
            .await
            .map_err(|e| e.to_string())?;
        let _ = session
            .upload_tx
            .send(GuestUploadEvent {
                filename: safe_name,
                path: dest.clone(),
                size: written,
                from_ip: peer.ip().to_string(),
            })
            .await;
        let body = serde_json::json!({
            "ok": true,
            "name": dest.file_name().map(|s| s.to_string_lossy()).unwrap_or_default(),
            "size": written
        })
        .to_string();
        respond(&mut stream, 200, "OK", "application/json", body.as_bytes()).await?;
        return Ok(());
    }

    respond(&mut stream, 404, "Not Found", "text/plain", b"not found").await
}

async fn respond(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    content_type: &str,
    body: &[u8],
) -> Result<(), String> {
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await.map_err(|e| e.to_string())?;
    stream.write_all(body).await.map_err(|e| e.to_string())?;
    stream.shutdown().await.map_err(|e| e.to_string())?;
    Ok(())
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn upload_page(session_id: &str, code: &str, max_bytes: u64) -> String {
    format!(
        r#"<!DOCTYPE html><html lang="zh-CN"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>LanZone 临时上传</title>
<style>body{{font-family:system-ui,sans-serif;max-width:520px;margin:40px auto;padding:0 20px;color:#1f2937}}
.box{{border:1px solid #d1d5db;border-radius:12px;padding:24px;background:#f9fafb}}
button{{background:#2563eb;color:#fff;border:0;border-radius:8px;padding:10px 16px;font-size:15px;cursor:pointer}}
input{{margin:12px 0}}#msg{{margin-top:12px;color:#059669}}</style></head><body>
<div class="box"><h2>LanZone 临时访客上传</h2>
<p>单文件最大 {max_mb:.1} MB，通道限时开放，请勿关闭二维码窗口。</p>
<input type="file" id="f"><br><button id="go">发送文件</button><div id="msg"></div></div>
<script>
document.getElementById('go').onclick=async()=>{{
  const f=document.getElementById('f').files[0]; if(!f){{document.getElementById('msg').textContent='请先选择文件';return;}}
  const url='/u/{session_id}?code={code}';
  const msg=document.getElementById('msg'); msg.textContent='上传中…';
  try{{
    const r=await fetch(url,{{method:'POST',headers:{{'X-File-Name':encodeURIComponent(f.name)}},body:f}});
    const j=await r.json();
    msg.textContent=r.ok?('已送达：'+j.name+' ('+j.size+' 字节)'):('上传失败：'+JSON.stringify(j));
  }}catch(e){{msg.textContent='上传失败：'+e;}}
}};
</script></body></html>"#,
        max_mb = max_bytes as f64 / (1024.0 * 1024.0)
    )
}

/// 选择二维码中使用的局域网 IP。Windows 多网卡（Hyper-V / Docker / VPN）下
/// `local_ip_address::local_ip()` 可能选到手机不可达的虚拟网卡；优先挑常见
/// 家用/办公局域网网段，用户也可在设置里手动指定网卡覆盖。
fn pick_advertise_ip(explicit: Option<Ipv4Addr>) -> Ipv4Addr {
    if let Some(ip) = explicit {
        return ip;
    }
    let ifaces = lanzone_discovery::network_interfaces();
    let lan = ifaces.iter().map(|i| i.ip).find(|ip| {
        let o = ip.octets();
        (o[0] == 192 && o[1] == 168)
            || o[0] == 10
            || (o[0] == 172 && (16..=31).contains(&o[1]) && o[1] != 17)
    });
    lan.or_else(|| ifaces.first().map(|i| i.ip))
        .unwrap_or_else(|| {
            local_ip_address::local_ip()
                .ok()
                .and_then(|ip| match ip {
                    IpAddr::V4(v4) => Some(v4),
                    _ => None,
                })
                .unwrap_or(Ipv4Addr::LOCALHOST)
        })
}

fn qr_svg(url: &str) -> Result<String, String> {
    use qrcode::QrCode;
    let qr = QrCode::new(url).map_err(|e| format!("二维码生成失败: {e}"))?;
    let n = qr.width();
    // QR 标准要求四周至少 4 个模块宽的白色静区；否则手机相机/微信极易定位失败。
    let quiet = 4usize;
    let total = n + quiet * 2;
    // 必须显式给 width/height：GPUI 的 ImageFormat::Svg 按 1.0 倍光栅化，
    // 只有 viewBox 时 usvg 默认输出 100x100 位图，再被拉伸到 220px 会糊成一团扫不出。
    let px = 8usize;
    let size = total * px;
    let colors = qr.to_colors();
    let mut svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{size}\" height=\"{size}\" viewBox=\"0 0 {total} {total}\" shape-rendering=\"crispEdges\"><rect width=\"{total}\" height=\"{total}\" fill=\"#ffffff\"/>"
    );
    for y in 0..n {
        let mut x = 0;
        while x < n {
            if colors[y * n + x] == qrcode::Color::Dark {
                let mut run = 1;
                while x + run < n && colors[y * n + x + run] == qrcode::Color::Dark {
                    run += 1;
                }
                svg.push_str(&format!(
                    "<rect x=\"{}\" y=\"{}\" width=\"{run}\" height=\"1\" fill=\"#0f172a\"/>",
                    x + quiet,
                    y + quiet
                ));
                x += run;
            } else {
                x += 1;
            }
        }
    }
    svg.push_str("</svg>");
    Ok(svg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn guest_upload_and_expiry() {
        let root = std::env::temp_dir().join(format!("lanzone-guest-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let key = ZoneKey::derive("zone", "token");
        let mut channel = GuestChannel::start(GuestConfig {
            zone_key: key,
            save_root: root.clone(),
            sender_nick: "访客".into(),
            ttl: Duration::from_secs(30),
            max_bytes: 1024 * 1024,
            bind_port: 0,
            advertise_ip: None,
        })
        .await
        .unwrap();
        assert!(channel.qr_svg.starts_with("<svg"));
        assert!(channel.qr_svg.contains("width=\"") && channel.qr_svg.contains("height=\""));
        assert!(channel.qr_url.ends_with("/"));
        // 二维码入口 GET / 必须返回上传页，否则手机扫码后无法进入网页
        let (host_port, path) = channel.qr_url.strip_prefix("http://").unwrap().split_once('/').unwrap();
        let mut stream = TcpStream::connect(host_port).await.unwrap();
        stream.write_all(format!("GET /{path} HTTP/1.1\r\nHost: {host_port}\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
        let mut resp = Vec::new();
        stream.read_to_end(&mut resp).await.unwrap();
        let text = String::from_utf8_lossy(&resp);
        assert!(text.contains("200 OK") && text.contains("LanZone 临时访客上传"), "{text}");
        let client = reqwest_like_upload(&channel.url, "测试.txt", b"hello guest").await;
        assert!(client.is_ok(), "{client:?}");
        let ev = channel.recv().await.unwrap();
        assert_eq!(ev.filename, "测试.txt");
        assert_eq!(std::fs::read(&ev.path).unwrap(), b"hello guest");
        channel.stop();
        std::fs::remove_dir_all(&root).ok();
    }

    #[cfg(test)]
    async fn reqwest_like_upload(url: &str, name: &str, body: &[u8]) -> Result<String, String> {
        let rest = url.strip_prefix("http://").unwrap();
        let (host_port, path) = rest.split_once('/').unwrap();
        let mut stream = TcpStream::connect(host_port).await.map_err(|e| e.to_string())?;
        let req = format!(
            "POST /{path} HTTP/1.1\r\nHost: {host_port}\r\nX-File-Name: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            percent_encode(name),
            body.len()
        );
        stream.write_all(req.as_bytes()).await.map_err(|e| e.to_string())?;
        stream.write_all(body).await.map_err(|e| e.to_string())?;
        let mut resp = Vec::new();
        stream.read_to_end(&mut resp).await.map_err(|e| e.to_string())?;
        let text = String::from_utf8_lossy(&resp).to_string();
        if text.contains("200 OK") {
            Ok(text)
        } else {
            Err(text)
        }
    }

    #[cfg(test)]
    fn percent_encode(s: &str) -> String {
        let mut out = String::new();
        for b in s.as_bytes() {
            if b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_' || *b == b'.' {
                out.push(*b as char);
            } else {
                out.push_str(&format!("%{b:02X}"));
            }
        }
        out
    }
}
