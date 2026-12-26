//! 对等传输层：QUIC(TLS 1.3) 主通道 + TCP(AES-256-GCM) 回退。
//!
//! 帧格式（双向有序流，控制与文件数据共用）：
//!   [magic "LZF1" 4B][version 1B][kind 1B][length u32 LE][payload]
//! TCP 模式下整个帧（除魔数与长度）使用 AES-256-GCM 加密；QUIC 由 TLS 1.3 保护。

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use hkdf::Hkdf;
use lanzone_crypto::{random_bytes, DeviceIdentity, ZoneKey, NODE_ID_LEN, PUBKEY_LEN};
use lanzone_proto::{frame_kind, PeerEnvelope, PROTOCOL_VERSION};
use quinn::{ClientConfig, Endpoint, ServerConfig};
use rcgen::{CertificateParams, KeyPair, PKCS_ED25519};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::net::SocketAddr;
use std::sync::Once;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tracing::{debug, trace};

pub const FRAME_MAGIC: [u8; 4] = *b"LZF1";
pub const FRAME_HEADER_LEN: usize = 10;
/// 控制帧可承载内联图片（3MB 原图 base64 约 4MB），上限留足余量同时防止恶意超大帧 OOM。
pub const MAX_FRAME_LEN: usize = 6 * 1024 * 1024;
const SESSION_DOMAIN: &[u8] = b"lanzone-session-v1";
const SPKI_ED25519_PREFIX: [u8; 12] = [
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
];

static RUSTLS_INIT: Once = Once::new();

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("I/O 错误: {0}")]
    Io(#[from] std::io::Error),
    #[error("QUIC 错误: {0}")]
    Quic(#[from] quinn::ConnectionError),
    #[error("QUIC 连接错误: {0}")]
    Connect(#[from] quinn::ConnectError),
    #[error("TLS 配置错误: {0}")]
    Tls(#[from] rustls::Error),
    #[error("证书生成错误: {0}")]
    Cert(#[from] rcgen::Error),
    #[error("JSON 错误: {0}")]
    Json(#[from] serde_json::Error),
    #[error("加密错误")]
    Crypto,
    #[error("帧格式错误: {0}")]
    Frame(String),
    #[error("身份认证失败: {0}")]
    Auth(String),
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportMode {
    Quic,
    Tcp,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionHello {
    pub version: u32,
    pub node_id: String,
    pub pubkey: String,
    pub nonce: String,
    pub target: String,
    pub signature: String,
}

impl SessionHello {
    fn sign_bytes(node_id: &str, target: &str, nonce: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(SESSION_DOMAIN.len() + node_id.len() + target.len() + nonce.len());
        out.extend_from_slice(SESSION_DOMAIN);
        out.extend_from_slice(node_id.as_bytes());
        out.extend_from_slice(target.as_bytes());
        out.extend_from_slice(nonce);
        out
    }

    pub fn new(identity: &DeviceIdentity, target_node_id: &str) -> Self {
        let node_id = hex::encode(identity.node_id());
        let nonce = random_bytes::<24>();
        let msg = Self::sign_bytes(&node_id, target_node_id, &nonce);
        let signature = identity.sign(&msg);
        Self {
            version: PROTOCOL_VERSION as u32,
            node_id,
            pubkey: hex::encode(identity.pubkey()),
            nonce: hex::encode(nonce),
            target: target_node_id.to_string(),
            signature: hex::encode(signature),
        }
    }

    pub fn verify(&self, expected_target: &str) -> Result<[u8; 24]> {
        if self.version != PROTOCOL_VERSION as u32 || self.target != expected_target {
            return Err(Error::Auth("会话版本或目标节点不匹配".into()));
        }
        let pubkey = hex::decode(&self.pubkey).map_err(|_| Error::Auth("公钥编码无效".into()))?;
        let pubkey_arr: [u8; PUBKEY_LEN] = pubkey
            .try_into()
            .map_err(|_| Error::Auth("公钥长度无效".into()))?;
        let digest = Sha256::digest(pubkey_arr);
        if digest[..NODE_ID_LEN] != hex::decode(&self.node_id).unwrap_or_default()[..] {
            return Err(Error::Auth("node_id 与公钥不匹配".into()));
        }
        let nonce = hex::decode(&self.nonce).map_err(|_| Error::Auth("nonce 编码无效".into()))?;
        let nonce_arr: [u8; 24] = nonce
            .try_into()
            .map_err(|_| Error::Auth("nonce 长度无效".into()))?;
        let sig = hex::decode(&self.signature).map_err(|_| Error::Auth("签名编码无效".into()))?;
        let sig_arr: [u8; 64] = sig
            .try_into()
            .map_err(|_| Error::Auth("签名长度无效".into()))?;
        let msg = Self::sign_bytes(&self.node_id, &self.target, &nonce_arr);
        if !DeviceIdentity::verify(&pubkey_arr, &msg, &sig_arr) {
            return Err(Error::Auth("Ed25519 签名无效".into()));
        }
        Ok(nonce_arr)
    }
}

/// 每方向独立密钥的 AES-256-GCM 帧加密器。
struct SessionCipher {
    send: Aes256Gcm,
    recv: Aes256Gcm,
}

impl SessionCipher {
    fn derive(
        zone_key: &ZoneKey,
        initiator_nonce: &[u8; 24],
        responder_nonce: &[u8; 24],
        initiator: bool,
    ) -> Self {
        let mut salt = Vec::with_capacity(48);
        salt.extend_from_slice(initiator_nonce);
        salt.extend_from_slice(responder_nonce);
        let hk = Hkdf::<Sha256>::new(Some(&salt), zone_key.as_bytes());
        let mut k1 = [0u8; 32];
        let mut k2 = [0u8; 32];
        hk.expand(b"lanzone-tcp-initiator", &mut k1).unwrap();
        hk.expand(b"lanzone-tcp-responder", &mut k2).unwrap();
        let (send, recv) = if initiator { (k1, k2) } else { (k2, k1) };
        Self {
            send: Aes256Gcm::new_from_slice(&send).unwrap(),
            recv: Aes256Gcm::new_from_slice(&recv).unwrap(),
        }
    }

}

fn aes_nonce(counter: u64) -> [u8; 12] {
    let mut n = [0u8; 12];
    n[0..4].copy_from_slice(b"LZNC");
    n[4..12].copy_from_slice(&counter.to_le_bytes());
    n
}

async fn write_frame_to<W: AsyncWrite + Unpin>(
    writer: &mut W,
    cipher: &mut Option<Aes256Gcm>,
    counter: &mut u64,
    kind: u8,
    payload: &[u8],
) -> Result<()> {
    let body = match cipher {
        Some(c) => {
            let n = aes_nonce(*counter);
            *counter += 1;
            c.encrypt(Nonce::from_slice(&n), payload)
                .map_err(|_| Error::Crypto)?
        }
        None => payload.to_vec(),
    };
    let len = u32::try_from(body.len()).map_err(|_| Error::Frame("帧过大".into()))?;
    let mut header = [0u8; FRAME_HEADER_LEN];
    header[0..4].copy_from_slice(&FRAME_MAGIC);
    header[4] = PROTOCOL_VERSION;
    header[5] = kind;
    header[6..10].copy_from_slice(&len.to_le_bytes());
    writer.write_all(&header).await?;
    writer.write_all(&body).await?;
    writer.flush().await?;
    Ok(())
}

async fn read_frame_from<R: AsyncRead + Unpin>(
    reader: &mut R,
    cipher: &Option<Aes256Gcm>,
    counter: &mut u64,
) -> Result<(u8, Vec<u8>)> {
    let mut header = [0u8; FRAME_HEADER_LEN];
    reader.read_exact(&mut header).await?;
    if header[0..4] != FRAME_MAGIC {
        return Err(Error::Frame("帧魔数错误".into()));
    }
    if header[4] != PROTOCOL_VERSION {
        return Err(Error::Frame("不支持的帧版本".into()));
    }
    let len = u32::from_le_bytes([header[6], header[7], header[8], header[9]]) as usize;
    if len > MAX_FRAME_LEN {
        return Err(Error::Frame(format!("帧长度超限: {len}")));
    }
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body).await?;
    let payload = match cipher {
        Some(c) => {
            let n = aes_nonce(*counter);
            *counter += 1;
            c.decrypt(Nonce::from_slice(&n), body.as_slice())
                .map_err(|_| Error::Crypto)?
        }
        None => body,
    };
    Ok((header[5], payload))
}

fn encode_envelope(kind: u32, payload: &[u8]) -> Vec<u8> {
    let env = PeerEnvelope {
        version: PROTOCOL_VERSION as u32,
        kind,
        payload: payload.to_vec(),
    };
    prost::Message::encode_to_vec(&env)
}

/// 已认证连接的写半部，可独立交给发送任务。
pub struct FrameWriter {
    writer: Box<dyn AsyncWrite + Unpin + Send>,
    cipher: Option<Aes256Gcm>,
    counter: u64,
    /// 保持 QUIC 客户端 Endpoint 存活，避免连接随临时句柄析构而断开
    _endpoint: Option<Endpoint>,
}

impl FrameWriter {
    pub async fn send_frame(&mut self, kind: u8, payload: &[u8]) -> Result<()> {
        write_frame_to(&mut self.writer, &mut self.cipher, &mut self.counter, kind, payload).await
    }

    pub async fn send_envelope(&mut self, kind: u32, payload: &[u8]) -> Result<()> {
        self.send_frame(frame_kind::CONTROL as u8, &encode_envelope(kind, payload))
            .await
    }
}

/// 已认证连接的读半部，可独立交给接收任务。
pub struct FrameReader {
    reader: Box<dyn AsyncRead + Unpin + Send>,
    cipher: Option<Aes256Gcm>,
    counter: u64,
}

impl FrameReader {
    pub async fn recv_frame(&mut self) -> Result<(u8, Vec<u8>)> {
        read_frame_from(&mut self.reader, &self.cipher, &mut self.counter).await
    }

    pub async fn recv_envelope(&mut self) -> Result<PeerEnvelope> {
        let (kind, payload) = self.recv_frame().await?;
        if kind != frame_kind::CONTROL as u8 {
            return Err(Error::Frame("期望控制帧".into()));
        }
        Ok(prost::Message::decode(payload.as_slice()).map_err(|e| {
            Error::Frame(format!("PeerEnvelope 解码失败: {e}"))
        })?)
    }
}

/// 一条已认证的对等字节流连接（控制帧与文件数据帧共用）。
pub struct FrameCodec {
    pub peer_node_id: String,
    pub mode: TransportMode,
    reader: Box<dyn AsyncRead + Unpin + Send>,
    writer: Box<dyn AsyncWrite + Unpin + Send>,
    cipher: Option<SessionCipher>,
    recv_counter: u64,
    endpoint: Option<Endpoint>,
}

impl FrameCodec {
    /// 拆分为独立读/写半部，供收发任务并发持有而不互相阻塞。
    pub fn split(self) -> (FrameReader, FrameWriter) {
        let (send_cipher, recv_cipher) = match self.cipher {
            Some(c) => (Some(c.send), Some(c.recv)),
            None => (None, None),
        };
        (
            FrameReader {
                reader: self.reader,
                cipher: recv_cipher,
                counter: self.recv_counter,
            },
            FrameWriter {
                writer: self.writer,
                cipher: send_cipher,
                counter: 0,
                _endpoint: self.endpoint,
            },
        )
    }

    pub async fn send_frame(&mut self, kind: u8, payload: &[u8]) -> Result<()> {
        let mut cipher = self.cipher.as_mut().map(|c| c.send.clone());
        let mut counter = 0u64;
        write_frame_to(&mut self.writer, &mut cipher, &mut counter, kind, payload).await
    }

    pub async fn recv_frame(&mut self) -> Result<(u8, Vec<u8>)> {
        let cipher = self.cipher.as_ref().map(|c| c.recv.clone());
        read_frame_from(&mut self.reader, &cipher, &mut self.recv_counter).await
    }
}

#[allow(deprecated)]
fn ensure_provider() {
    RUSTLS_INIT.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

fn self_signed_cert(identity: &DeviceIdentity) -> Result<(CertificateDer<'static>, PrivateKeyDer<'static>)> {
    let seed_der = identity.seed_der();
    let key_der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(seed_der.clone()));
    let key_pair = KeyPair::from_der_and_sign_algo(&key_der, &PKCS_ED25519)?;
    let params = CertificateParams::new(vec!["lanzone.local".into()])?;
    let cert = params.self_signed(&key_pair)?;
    Ok((
        CertificateDer::from(cert.der().to_vec()),
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(seed_der)),
    ))
}

#[derive(Debug)]
struct DeviceCertVerifier {
    expected_node_id: [u8; NODE_ID_LEN],
}

#[allow(deprecated)]
impl rustls::client::danger::ServerCertVerifier for DeviceCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> std::result::Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        let der = end_entity.as_ref();
        let ok = der.windows(44).any(|w| {
            w[0..12] == SPKI_ED25519_PREFIX
                && Sha256::digest(&w[12..44])[..NODE_ID_LEN] == self.expected_node_id
        });
        if ok {
            Ok(rustls::client::danger::ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General("证书不包含期望的设备 Ed25519 公钥".into()))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &rustls::crypto::ring::default_provider().signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &rustls::crypto::ring::default_provider().signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        rustls::crypto::ring::default_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// 监听端：同时启动 QUIC 与 TCP 监听（可按策略只启用其一）。
pub struct TransportListener {
    pub quic: Option<Endpoint>,
    pub tcp: Option<tokio::net::TcpListener>,
    pub port: u16,
}

impl TransportListener {
    pub async fn bind(
        mode: TransportMode,
        port: u16,
        identity: &DeviceIdentity,
    ) -> Result<Self> {
        ensure_provider();
        let addr: SocketAddr = format!("0.0.0.0:{port}").parse().unwrap();
        let (quic, tcp) = match mode {
            TransportMode::Quic => {
                let (cert, key) = self_signed_cert(identity)?;
                let server_config = ServerConfig::with_single_cert(vec![cert], key)?;
                let endpoint = Endpoint::server(server_config, addr)?;
                (Some(endpoint), None)
            }
            TransportMode::Tcp => (None, Some(tokio::net::TcpListener::bind(addr).await?)),
        };
        Ok(Self { quic, tcp, port })
    }

    pub fn local_addr(&self) -> Option<SocketAddr> {
        if let Some(ep) = &self.quic {
            ep.local_addr().ok()
        } else if let Some(l) = &self.tcp {
            l.local_addr().ok()
        } else {
            None
        }
    }

    pub async fn accept(&self, identity: &DeviceIdentity, zone_key: &ZoneKey) -> Result<(String, FrameCodec)> {
        let my_id = hex::encode(identity.node_id());
        match (&self.quic, &self.tcp) {
            (Some(endpoint), _) => {
                let incoming = endpoint
                    .accept()
                    .await
                    .ok_or_else(|| Error::Frame("QUIC 端点已关闭".into()))?;
                let conn = incoming.await?;
                let (send, recv) = conn.accept_bi().await?;
                handshake_server(
                    Box::new(recv),
                    Box::new(send),
                    identity,
                    zone_key,
                    &my_id,
                    TransportMode::Quic,
                    false,
                )
                .await
            }
            (_, Some(listener)) => {
                let (stream, _addr) = listener.accept().await?;
                let (read, write) = stream.into_split();
                handshake_server(
                    Box::new(read),
                    Box::new(write),
                    identity,
                    zone_key,
                    &my_id,
                    TransportMode::Tcp,
                    true,
                )
                .await
            }
            _ => Err(Error::Frame("监听端未配置任何传输通道".into())),
        }
    }

    pub async fn connect(
        &self,
        mode: TransportMode,
        target_node_id: &str,
        addr: SocketAddr,
        identity: &DeviceIdentity,
        zone_key: &ZoneKey,
    ) -> Result<FrameCodec> {
        let my_id = hex::encode(identity.node_id());
        let hello = SessionHello::new(identity, target_node_id);
        match mode {
            TransportMode::Quic => {
                let mut endpoint = Endpoint::client("0.0.0.0:0".parse().unwrap())?;
                let node_bytes = hex::decode(target_node_id)
                    .map_err(|_| Error::Auth("目标 node_id 编码无效".into()))?;
                let node_arr: [u8; NODE_ID_LEN] = node_bytes
                    .try_into()
                    .map_err(|_| Error::Auth("目标 node_id 长度无效".into()))?;
                let rustls_cfg = rustls::ClientConfig::builder()
                    .dangerous()
                    .with_custom_certificate_verifier(std::sync::Arc::new(
                        DeviceCertVerifier {
                            expected_node_id: node_arr,
                        },
                    ))
                    .with_no_client_auth();
                let quic_cfg = quinn::crypto::rustls::QuicClientConfig::try_from(rustls_cfg)
                    .map_err(|e| Error::Frame(format!("QUIC 客户端配置失败: {e}")))?;
                endpoint.set_default_client_config(ClientConfig::new(std::sync::Arc::new(quic_cfg)));
                let conn = endpoint.connect(addr, "lanzone")?.await?;
                let (send, recv) = conn.open_bi().await?;
                let mut codec = FrameCodec {
                    peer_node_id: target_node_id.to_string(),
                    mode,
                    reader: Box::new(recv),
                    writer: Box::new(send),
                    cipher: None,
                    recv_counter: 0,
                    endpoint: Some(endpoint),
                };
                let bytes = serde_json::to_vec(&hello)?;
                codec.send_frame(frame_kind::CONTROL as u8, &bytes).await?;
                debug!("QUIC 已连接 {}", target_node_id);
                Ok(codec)
            }
            TransportMode::Tcp => {
                let mut stream = tokio::net::TcpStream::connect(addr).await?;
                let bytes = serde_json::to_vec(&hello)?;
                write_plain_frame(&mut stream, &bytes).await?;
                let (mut read, write) = stream.into_split();
                let peer_hello: SessionHello =
                    serde_json::from_slice(&read_plain_frame(&mut read).await?)?;
                let peer_nonce = peer_hello.verify(&my_id)?;
                let my_nonce: [u8; 24] = hex::decode(&hello.nonce).unwrap().try_into().unwrap();
                let cipher = SessionCipher::derive(zone_key, &my_nonce, &peer_nonce, true);
                debug!("TCP 已连接 {}", peer_hello.node_id);
                trace!("TCP 会话密钥已派生");
                Ok(FrameCodec {
                    peer_node_id: peer_hello.node_id,
                    mode,
                    reader: Box::new(read),
                    writer: Box::new(write),
                    cipher: Some(cipher),
                    recv_counter: 0,
                    endpoint: None,
                })
            }
        }
    }
}

type DynReader = Box<dyn AsyncRead + Unpin + Send>;
type DynWriter = Box<dyn AsyncWrite + Unpin + Send>;

async fn handshake_server(
    mut reader: DynReader,
    mut writer: DynWriter,
    identity: &DeviceIdentity,
    zone_key: &ZoneKey,
    my_id: &str,
    mode: TransportMode,
    encrypted: bool,
) -> Result<(String, FrameCodec)> {
    let bytes = if encrypted {
        read_plain_frame(&mut reader).await?
    } else {
        let (kind, payload) = read_frame(&mut reader, false, 0).await?;
        if kind != frame_kind::CONTROL as u8 {
            return Err(Error::Frame("首帧不是控制帧".into()));
        }
        payload
    };
    let hello: SessionHello = serde_json::from_slice(&bytes)?;
    let peer_nonce = hello.verify(my_id)?;
    let cipher = if encrypted {
        let reply = SessionHello::new(identity, &hello.node_id);
        write_plain_frame(&mut writer, &serde_json::to_vec(&reply)?).await?;
        let my_nonce: [u8; 24] = hex::decode(&reply.nonce).unwrap().try_into().unwrap();
        Some(SessionCipher::derive(zone_key, &peer_nonce, &my_nonce, false))
    } else {
        None
    };
    let peer_id = hello.node_id.clone();
    debug!("已认证对端连接: {peer_id} ({mode:?})");
    Ok((
        peer_id.clone(),
        FrameCodec {
            peer_node_id: peer_id,
            mode,
            reader,
            writer,
            cipher,
            recv_counter: 0,
            endpoint: None,
        },
    ))
}

async fn read_plain_frame<R: AsyncRead + Unpin>(reader: &mut R) -> Result<Vec<u8>> {
    let (_kind, payload) = read_frame(reader, false, 0).await?;
    Ok(payload)
}

async fn write_plain_frame<W: AsyncWrite + Unpin>(writer: &mut W, payload: &[u8]) -> Result<()> {
    let len = u32::try_from(payload.len()).map_err(|_| Error::Frame("帧过大".into()))?;
    let mut header = [0u8; FRAME_HEADER_LEN];
    header[0..4].copy_from_slice(&FRAME_MAGIC);
    header[4] = PROTOCOL_VERSION;
    header[5] = frame_kind::CONTROL as u8;
    header[6..10].copy_from_slice(&len.to_le_bytes());
    writer.write_all(&header).await?;
    writer.write_all(payload).await?;
    writer.flush().await?;
    Ok(())
}

async fn read_frame<R: AsyncRead + Unpin>(
    reader: &mut R,
    _encrypted: bool,
    _counter: u64,
) -> Result<(u8, Vec<u8>)> {
    let mut header = [0u8; FRAME_HEADER_LEN];
    reader.read_exact(&mut header).await?;
    if header[0..4] != FRAME_MAGIC {
        return Err(Error::Frame("帧魔数错误".into()));
    }
    let len = u32::from_le_bytes([header[6], header[7], header[8], header[9]]) as usize;
    if len > MAX_FRAME_LEN {
        return Err(Error::Frame(format!("帧长度超限: {len}")));
    }
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload).await?;
    Ok((header[5], payload))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_hello_signature_and_target_binding() {
        let alice = DeviceIdentity::generate("Alice");
        let bob = DeviceIdentity::generate("Bob");
        let hello = SessionHello::new(&alice, &hex::encode(bob.node_id()));
        let nonce = hello.verify(&hex::encode(bob.node_id())).unwrap();
        assert_eq!(hex::encode(nonce), hello.nonce);
        assert!(hello.verify(&hex::encode(alice.node_id())).is_err());
    }

    #[tokio::test]
    async fn tcp_roundtrip_encrypted_frames() {
        let alice = DeviceIdentity::generate("Alice");
        let bob = DeviceIdentity::generate("Bob");
        let key = ZoneKey::derive("office", "token");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let bob_id = hex::encode(bob.node_id());
        let alice_id = hex::encode(alice.node_id());
        let (server_key, server_bob_id, server_alice_id) = (key.clone(), bob_id.clone(), alice_id.clone());

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (read, write) = stream.into_split();
            let (peer_id, mut codec) =
                handshake_server(Box::new(read), Box::new(write), &bob, &server_key, &server_bob_id, TransportMode::Tcp, true)
                    .await
                    .unwrap();
            assert_eq!(peer_id, server_alice_id);
            let (kind, payload) = codec.recv_frame().await.unwrap();
            assert_eq!(kind, frame_kind::MESSAGE as u8);
            assert_eq!(payload, b"hello lanzone");
            codec.send_frame(frame_kind::MESSAGE as u8, b"ack").await.unwrap();
        });

        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        let hello = SessionHello::new(&alice, &bob_id);
        write_plain_frame(&mut stream, &serde_json::to_vec(&hello).unwrap())
            .await
            .unwrap();
        let (mut read, mut write) = stream.into_split();
        let reply: SessionHello =
            serde_json::from_slice(&read_plain_frame(&mut read).await.unwrap()).unwrap();
        let peer_nonce = reply.verify(&alice_id).unwrap();
        let my_nonce: [u8; 24] = hex::decode(&hello.nonce).unwrap().try_into().unwrap();
        let mut codec = FrameCodec {
            peer_node_id: bob_id,
            mode: TransportMode::Tcp,
            reader: Box::new(read),
            writer: Box::new(write),
            cipher: Some(SessionCipher::derive(&key, &my_nonce, &peer_nonce, true)),
            recv_counter: 0,
            endpoint: None,
        };
        codec.send_frame(frame_kind::MESSAGE as u8, b"hello lanzone").await.unwrap();
        let (_, payload) = codec.recv_frame().await.unwrap();
        assert_eq!(payload, b"ack");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn quic_roundtrip_cert_bound_to_node_id() {
        let alice = DeviceIdentity::generate("Alice");
        let bob = DeviceIdentity::generate("Bob");
        let key = ZoneKey::derive("office", "token");
        let bob_id = hex::encode(bob.node_id());
        let alice_id = hex::encode(alice.node_id());

        let server_ep = TransportListener::bind(TransportMode::Quic, 0, &bob).await.unwrap();
        let client_ep = TransportListener::bind(TransportMode::Quic, 0, &alice).await.unwrap();
        let addr = SocketAddr::new("127.0.0.1".parse().unwrap(), server_ep.local_addr().unwrap().port());

        let (accept_res, connect_res) = tokio::join!(
            tokio::time::timeout(std::time::Duration::from_secs(5), server_ep.accept(&bob, &key)),
            tokio::time::timeout(
                std::time::Duration::from_secs(5),
                client_ep.connect(TransportMode::Quic, &bob_id, addr, &alice, &key)
            )
        );
        eprintln!("QUIC accept = {:?}", accept_res.as_ref().map(|r| r.as_ref().map(|(id, _)| id.clone())));
        eprintln!("QUIC connect = {:?}", connect_res.as_ref().map(|r| r.as_ref().map(|_| "ok")));
        let (peer_id, mut server_codec) = accept_res.expect("QUIC accept 超时").unwrap_or_else(|e| panic!("QUIC accept 失败: {e}"));
        assert_eq!(peer_id, alice_id);
        let mut client_codec = connect_res.expect("QUIC connect 超时").unwrap_or_else(|e| panic!("QUIC connect 失败: {e}"));
        assert_eq!(client_codec.peer_node_id, bob_id);

        client_codec
            .send_frame(frame_kind::MESSAGE as u8, b"quic-hello")
            .await
            .unwrap();
        let (_, payload) = server_codec.recv_frame().await.unwrap();
        assert_eq!(payload, b"quic-hello");
        server_codec
            .send_frame(frame_kind::MESSAGE as u8, b"quic-ack")
            .await
            .unwrap();
        let (_, payload) = client_codec.recv_frame().await.unwrap();
        assert_eq!(payload, b"quic-ack");
    }
}
