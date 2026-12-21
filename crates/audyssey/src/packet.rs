//! Packet layout on TCP 1256:
//!
//! ```text
//! 0      header      'T' (0x54) client->AVR, 'R' (0x52) AVR->client
//! 1..3   size        u16 BE, whole packet including header and checksum
//! 3      cur_seq     u8
//! 4      last_seq    u8
//! 5..    command     ASCII; requests use the name's own length,
//!                    responses always occupy 5..=14 (10 bytes)
//! +0     cipher      u8; always 0x00, parameters are sent unencrypted
//! +1..3  param_size  u16 BE
//! +3..   params
//! last   checksum    sum of all preceding bytes & 0xFF
//! ```
//!
//! Packets are at most 531 bytes (18 + 512 + 1), so parameter
//! payloads above 512 bytes are split into sequenced packets by the caller.

use thiserror::Error;

pub const REQUEST: u8 = b'T';
pub const RESPONSE: u8 = b'R';
/// Largest packet: 18 header bytes + 512 parameter bytes + checksum.
pub const MAX_PACKET: usize = 531;
/// Largest parameter block in one packet.
pub const MAX_PARAMS: usize = 512;
/// Response command names are fixed at bytes 5..=14.
pub const RESPONSE_NAME_LEN: usize = 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packet {
    pub header: u8,
    pub cur_seq: u8,
    pub last_seq: u8,
    pub command: String,
    pub cipher: u8,
    pub params: Vec<u8>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum PacketError {
    #[error("packet too short ({0} bytes)")]
    Short(usize),
    #[error("unknown header byte 0x{0:02x}")]
    Header(u8),
    #[error("size field says {declared} bytes, have {actual}")]
    Size { declared: usize, actual: usize },
    #[error("parameter size {params} inconsistent with packet size {size}")]
    ParamSize { params: usize, size: usize },
    #[error("checksum 0x{found:02x}, expected 0x{expected:02x}")]
    Checksum { found: u8, expected: u8 },
    #[error("command name is not ASCII")]
    Name,
    #[error("parameters too large for one packet ({0} > 512 bytes)")]
    TooLarge(usize),
    #[error("stream desynchronised: dropped {0} bytes that cannot start a packet")]
    Desync(usize),
}

pub fn checksum(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0u8, |acc, b| acc.wrapping_add(*b))
}

impl Packet {
    /// A client->AVR packet, cipher 0, sequence 0/0.
    pub fn request(command: &str, params: impl Into<Vec<u8>>) -> Self {
        Self { header: REQUEST, cur_seq: 0, last_seq: 0, command: command.into(), cipher: 0, params: params.into() }
    }

    pub fn with_seq(mut self, cur: u8, last: u8) -> Self {
        self.cur_seq = cur;
        self.last_seq = last;
        self
    }

    pub fn encode(&self) -> Result<Vec<u8>, PacketError> {
        if !self.command.is_ascii() {
            return Err(PacketError::Name);
        }
        if self.params.len() > MAX_PARAMS {
            return Err(PacketError::TooLarge(self.params.len()));
        }
        let name = self.command.as_bytes();
        let size = 1 + 2 + 1 + 1 + name.len() + 1 + 2 + self.params.len() + 1;
        let mut out = Vec::with_capacity(size);
        out.push(self.header);
        out.extend_from_slice(&(size as u16).to_be_bytes());
        out.push(self.cur_seq);
        out.push(self.last_seq);
        out.extend_from_slice(name);
        out.push(self.cipher);
        out.extend_from_slice(&(self.params.len() as u16).to_be_bytes());
        out.extend_from_slice(&self.params);
        out.push(checksum(&out));
        Ok(out)
    }

    /// Decode one complete packet. Responses use the fixed 10-byte name;
    /// requests (e.g. from captured client traffic) infer the name length from
    /// the size and parameter-size fields.
    pub fn decode(bytes: &[u8]) -> Result<Self, PacketError> {
        if bytes.len() < 10 {
            return Err(PacketError::Short(bytes.len()));
        }
        let header = bytes[0];
        let size = u16::from_be_bytes([bytes[1], bytes[2]]) as usize;
        if size != bytes.len() {
            return Err(PacketError::Size { declared: size, actual: bytes.len() });
        }
        let name_len = match header {
            RESPONSE => RESPONSE_NAME_LEN,
            REQUEST => (1..=16)
                .find(|&n| {
                    let p = 6 + n;
                    p + 2 <= size && size == 9 + n + u16::from_be_bytes([bytes[p], bytes[p + 1]]) as usize
                })
                .ok_or(PacketError::ParamSize { params: 0, size })?,
            other => return Err(PacketError::Header(other)),
        };
        let p = 5 + name_len + 1;
        if size < p + 3 {
            return Err(PacketError::Short(size));
        }
        let param_len = u16::from_be_bytes([bytes[p], bytes[p + 1]]) as usize;
        if size != p + 2 + param_len + 1 {
            return Err(PacketError::ParamSize { params: param_len, size });
        }
        let expected = checksum(&bytes[..size - 1]);
        if bytes[size - 1] != expected {
            return Err(PacketError::Checksum { found: bytes[size - 1], expected });
        }
        let name = &bytes[5..5 + name_len];
        if !name.is_ascii() {
            return Err(PacketError::Name);
        }
        Ok(Self {
            header,
            cur_seq: bytes[3],
            last_seq: bytes[4],
            command: String::from_utf8_lossy(name).trim_end_matches(['\0', ' ']).to_string(),
            cipher: bytes[5 + name_len],
            params: bytes[p + 2..p + 2 + param_len].to_vec(),
        })
    }

    /// Parameters parsed as JSON, if they are JSON.
    pub fn json(&self) -> Option<serde_json::Value> {
        serde_json::from_slice(&self.params).ok()
    }
}

/// Smallest valid packet: header, size, two seq bytes, a 1-byte name,
/// cipher, param size, checksum.
pub const MIN_PACKET: usize = 10;
/// Largest size the framer accepts. Packets are 531 bytes at most (729 for
/// one captured GET_AVRSTS reply); anything far beyond means the stream is corrupt.
pub const MAX_FRAME: usize = 2048;

/// Splits a TCP byte stream into packets using the size field.
#[derive(Debug, Default)]
pub struct Framer {
    buf: Vec<u8>,
}

impl Framer {
    pub fn push(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    fn plausible_start(buf: &[u8]) -> bool {
        match buf {
            [h, ..] if *h != REQUEST && *h != RESPONSE => false,
            [_, a, b, ..] => (MIN_PACKET..=MAX_FRAME).contains(&(u16::from_be_bytes([*a, *b]) as usize)),
            _ => true, // too short to judge yet
        }
    }

    /// Next complete packet's bytes, if buffered. If the buffer does not
    /// start with a plausible packet (header 'T'/'R', size 10..=2048), bytes
    /// are dropped up to the next plausible start and `Desync` is returned.
    pub fn next_frame(&mut self) -> Result<Option<Vec<u8>>, PacketError> {
        if !Self::plausible_start(&self.buf) {
            let skip = (1..self.buf.len()).find(|&i| Self::plausible_start(&self.buf[i..])).unwrap_or(self.buf.len());
            self.buf.drain(..skip);
            return Err(PacketError::Desync(skip));
        }
        if self.buf.len() < 3 {
            return Ok(None);
        }
        let size = u16::from_be_bytes([self.buf[1], self.buf[2]]) as usize;
        if self.buf.len() < size {
            return Ok(None);
        }
        Ok(Some(self.buf.drain(..size).collect()))
    }

    pub fn buffered(&self) -> usize {
        self.buf.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_roundtrip() {
        let p = Packet::request("SET_POSNUM", br#"{"Position":1,"ChSetup":["FL","C"]}"#.to_vec()).with_seq(0, 0);
        let bytes = p.encode().unwrap();
        assert_eq!(bytes[0], b'T');
        assert_eq!(u16::from_be_bytes([bytes[1], bytes[2]]) as usize, bytes.len());
        assert_eq!(Packet::decode(&bytes).unwrap(), p);
    }

    #[test]
    fn nine_letter_command_roundtrip() {
        let p = Packet::request("CALIBRATE", b"{}".to_vec());
        assert_eq!(Packet::decode(&p.encode().unwrap()).unwrap(), p);
    }

    #[test]
    fn empty_params() {
        let p = Packet::request("GET_AVRINF", Vec::new());
        let b = p.encode().unwrap();
        assert_eq!(b.len(), 1 + 2 + 2 + 10 + 1 + 2 + 1);
        assert_eq!(Packet::decode(&b).unwrap(), p);
    }

    #[test]
    fn rejects_bad_checksum() {
        let mut b = Packet::request("GET_AVRINF", Vec::new()).encode().unwrap();
        *b.last_mut().unwrap() ^= 1;
        assert!(matches!(Packet::decode(&b), Err(PacketError::Checksum { .. })));
    }

    #[test]
    fn rejects_oversized_params() {
        assert_eq!(Packet::request("SET_COEFDT", vec![0; 513]).encode(), Err(PacketError::TooLarge(513)));
    }

    #[test]
    fn framer_splits_and_joins() {
        let a = Packet::request("GET_AVRINF", Vec::new()).encode().unwrap();
        let b = Packet::request("GET_AVRSTS", Vec::new()).encode().unwrap();
        let mut f = Framer::default();
        let mut joined = a.clone();
        joined.extend_from_slice(&b);
        f.push(&joined[..5]);
        assert_eq!(f.next_frame(), Ok(None));
        f.push(&joined[5..]);
        assert_eq!(f.next_frame(), Ok(Some(a)));
        assert_eq!(f.next_frame(), Ok(Some(b)));
        assert_eq!(f.next_frame(), Ok(None));
    }

    #[test]
    fn framer_resyncs_after_garbage() {
        let good = Packet::request("GET_AVRINF", Vec::new()).encode().unwrap();
        let mut f = Framer::default();
        f.push(&[0x52, 0x00, 0x00, 0xFF]); // 'R' with size 0, then junk
        f.push(&good);
        assert_eq!(f.next_frame(), Err(PacketError::Desync(4)));
        assert_eq!(f.next_frame(), Ok(Some(good)));
        let mut g = Framer::default();
        g.push(&[0x52, 0xFF, 0xFF]); // absurd size must not wait for 64 KiB
        assert!(matches!(g.next_frame(), Err(PacketError::Desync(_))));
    }
}
