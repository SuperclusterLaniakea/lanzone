//! LanZone 协议定义与帧编解码。
//!
//! UDP 发现包格式（8 字节帧头 + Protobuf 负载）：
//!   [0..4]  MAGIC = "LZV1"
//!   [4]     VERSION = 1
//!   [5]     KIND = DiscoveryKind (1=Hello, 2=Challenge, 3=Ack)
//!   [6..8]  payload length (u16 LE)
//!
//! 与 proto/lanzone.proto 中的 DiscoveryEnvelope/PeerEnvelope 字段号一一对应；
//! oneof 的判别由帧头 KIND 承载，避免额外的嵌套编码开销。

use prost::Message;

pub const MAGIC: [u8; 4] = *b"LZV1";
pub const PROTOCOL_VERSION: u8 = 1;
pub const HEADER_LEN: usize = 8;
pub const NODE_ID_LEN: usize = 16;
pub const NONCE_LEN: usize = 24;
pub const PUBKEY_LEN: usize = 32;

pub mod discovery_kind {
    pub const HELLO: u8 = 1;
    pub const CHALLENGE: u8 = 2;
    pub const ACK: u8 = 3;
}

pub mod frame_kind {
    pub const CONTROL: u32 = 1;
    pub const MESSAGE: u32 = 2;
    pub const FILE_CHUNK: u32 = 3;
    pub const PREVIEW: u32 = 4;
}

pub mod caps {
    pub const FILE_TRANSFER: u32 = 1 << 0;
    pub const TEXT_MESSAGE: u32 = 1 << 1;
    pub const AUDIO_VIDEO: u32 = 1 << 2;
    pub const SCREEN_SHARE: u32 = 1 << 3;
    pub const FOLDER_TRANSFER: u32 = 1 << 4;
    pub const WHITEBOARD: u32 = 1 << 5;
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("数据报过短: {0} 字节")]
    TooShort(usize),
    #[error("无效魔数")]
    BadMagic,
    #[error("不支持的协议版本: {0}")]
    BadVersion(u8),
    #[error("未知的帧类型: {0}")]
    BadKind(u8),
    #[error("声明长度 {declared} 与实际长度 {actual} 不符")]
    LengthMismatch { declared: usize, actual: usize },
    #[error("Protobuf 解码失败: {0}")]
    Decode(#[from] prost::DecodeError),
}

/// 验证 Protobuf 字段号与 proto/lanzone.proto 保持一致。
#[derive(Clone, PartialEq, Message)]
pub struct Hello {
    #[prost(uint32, tag = "1")]
    pub version: u32,
    #[prost(string, tag = "2")]
    pub zone_name: String,
    #[prost(bytes = "vec", tag = "3")]
    pub node_id: Vec<u8>,
    #[prost(bytes = "vec", tag = "4")]
    pub pubkey: Vec<u8>,
    #[prost(bytes = "vec", tag = "5")]
    pub nonce: Vec<u8>,
    #[prost(string, tag = "6")]
    pub nickname: String,
    #[prost(string, tag = "7")]
    pub os: String,
    #[prost(uint32, tag = "8")]
    pub caps: u32,
    #[prost(uint32, tag = "9")]
    pub udp_port: u32,
    #[prost(uint32, tag = "10")]
    pub transport_port: u32,
    #[prost(string, tag = "11")]
    pub zone_id: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct Challenge {
    #[prost(uint32, tag = "1")]
    pub version: u32,
    #[prost(bytes = "vec", tag = "2")]
    pub node_id: Vec<u8>,
    #[prost(bytes = "vec", tag = "3")]
    pub nonce: Vec<u8>,
    #[prost(bytes = "vec", tag = "4")]
    pub echo_nonce: Vec<u8>,
    #[prost(bytes = "vec", tag = "5")]
    pub mac: Vec<u8>,
}

#[derive(Clone, PartialEq, Message)]
pub struct Ack {
    #[prost(uint32, tag = "1")]
    pub version: u32,
    #[prost(bytes = "vec", tag = "2")]
    pub node_id: Vec<u8>,
    #[prost(bytes = "vec", tag = "3")]
    pub echo_nonce: Vec<u8>,
    #[prost(bytes = "vec", tag = "4")]
    pub mac: Vec<u8>,
}

#[derive(Clone, PartialEq, Message)]
pub struct PeerEnvelope {
    #[prost(uint32, tag = "1")]
    pub version: u32,
    #[prost(uint32, tag = "2")]
    pub kind: u32,
    #[prost(bytes = "vec", tag = "3")]
    pub payload: Vec<u8>,
}

/// 封装为 UDP 数据报：8 字节帧头 + Protobuf 负载。
pub fn encode_datagram(kind: u8, msg: &impl Message) -> Result<Vec<u8>, Error> {
    let payload = msg.encode_to_vec();
    let len = u16::try_from(payload.len()).map_err(|_| Error::LengthMismatch {
        declared: u16::MAX as usize,
        actual: payload.len(),
    })?;
    let mut out = Vec::with_capacity(HEADER_LEN + payload.len());
    out.extend_from_slice(&MAGIC);
    out.push(PROTOCOL_VERSION);
    out.push(kind);
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&payload);
    Ok(out)
}

/// 解帧，返回 (kind, protobuf 负载切片)。
pub fn decode_datagram(buf: &[u8]) -> Result<(u8, &[u8]), Error> {
    if buf.len() < HEADER_LEN {
        return Err(Error::TooShort(buf.len()));
    }
    if buf[0..4] != MAGIC {
        return Err(Error::BadMagic);
    }
    if buf[4] != PROTOCOL_VERSION {
        return Err(Error::BadVersion(buf[4]));
    }
    let kind = buf[5];
    if !matches!(
        kind,
        discovery_kind::HELLO | discovery_kind::CHALLENGE | discovery_kind::ACK
    ) {
        return Err(Error::BadKind(kind));
    }
    let declared = u16::from_le_bytes([buf[6], buf[7]]) as usize;
    let payload = &buf[HEADER_LEN..];
    if declared != payload.len() {
        return Err(Error::LengthMismatch {
            declared,
            actual: payload.len(),
        });
    }
    Ok((kind, payload))
}

pub fn decode_hello(payload: &[u8]) -> Result<Hello, Error> {
    Ok(Hello::decode(payload)?)
}

pub fn decode_challenge(payload: &[u8]) -> Result<Challenge, Error> {
    Ok(Challenge::decode(payload)?)
}

pub fn decode_ack(payload: &[u8]) -> Result<Ack, Error> {
    Ok(Ack::decode(payload)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_hello() -> Hello {
        Hello {
            version: PROTOCOL_VERSION as u32,
            zone_name: "office".into(),
            node_id: vec![0x11; NODE_ID_LEN],
            pubkey: vec![0x22; PUBKEY_LEN],
            nonce: vec![0x33; NONCE_LEN],
            nickname: "测试机".into(),
            os: "windows".into(),
            caps: caps::FILE_TRANSFER | caps::TEXT_MESSAGE,
            udp_port: 45730,
            transport_port: 45731,
            zone_id: "aabbccdd".into(),
        }
    }

    #[test]
    fn hello_roundtrip() {
        let original = sample_hello();
        let datagram = encode_datagram(discovery_kind::HELLO, &original).unwrap();
        assert_eq!(&datagram[0..4], &MAGIC);
        let (kind, payload) = decode_datagram(&datagram).unwrap();
        assert_eq!(kind, discovery_kind::HELLO);
        assert_eq!(decode_hello(payload).unwrap(), original);
    }

    #[test]
    fn reject_invalid_frames() {
        assert!(matches!(
            decode_datagram(&[1, 2, 3]),
            Err(Error::TooShort(3))
        ));
        let mut bad_magic = encode_datagram(discovery_kind::HELLO, &sample_hello()).unwrap();
        bad_magic[0] = b'X';
        assert!(matches!(decode_datagram(&bad_magic), Err(Error::BadMagic)));
        let mut bad_len = encode_datagram(discovery_kind::HELLO, &sample_hello()).unwrap();
        bad_len[6] = 0xFF;
        assert!(matches!(
            decode_datagram(&bad_len),
            Err(Error::LengthMismatch { .. })
        ));
    }

    #[test]
    fn challenge_and_ack_roundtrip() {
        let c = Challenge {
            version: 1,
            node_id: vec![1; 16],
            nonce: vec![2; 24],
            echo_nonce: vec![3; 24],
            mac: vec![4; 32],
        };
        let d = encode_datagram(discovery_kind::CHALLENGE, &c).unwrap();
        let (kind, payload) = decode_datagram(&d).unwrap();
        assert_eq!(kind, discovery_kind::CHALLENGE);
        assert_eq!(decode_challenge(payload).unwrap(), c);

        let a = Ack {
            version: 1,
            node_id: vec![5; 16],
            echo_nonce: vec![6; 24],
            mac: vec![7; 32],
        };
        let d = encode_datagram(discovery_kind::ACK, &a).unwrap();
        let (kind, payload) = decode_datagram(&d).unwrap();
        assert_eq!(kind, discovery_kind::ACK);
        assert_eq!(decode_ack(payload).unwrap(), a);
    }
}
