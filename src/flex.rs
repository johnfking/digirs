//! FlexRadio SmartSDR API (TCP 4992) protocol helpers: line parsing, state tracking, LAN discovery.
//!
//! Wire format (SmartSDR API v1.x):
//!   radio -> client:  `V<version>` , `H<handle>` , `R<seq>|<hex code>|<msg>` , `S<handle>|<object> <k=v ...>`
//!   client -> radio:  `C<seq>|<command>\n`

use socket2::{Domain, Protocol, Socket, Type};
use std::collections::{BTreeMap, HashMap};
use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

pub const PORT: u16 = 4992;
pub const MODES: [&str; 11] = ["USB", "LSB", "DIGU", "DIGL", "CW", "AM", "SAM", "FM", "NFM", "DFM", "RTTY"];

#[derive(Clone, Default, Debug, PartialEq)]
pub struct Slice {
    pub index: u32,
    pub freq_mhz: f64,
    pub mode: String,
    pub tx: bool,
    pub active: bool,
}

#[derive(Clone, Default, Debug)]
pub struct FlexState {
    pub version: String,
    pub model: String,
    pub nickname: String,
    pub slices: BTreeMap<u32, Slice>,
    pub interlock: String,
    pub rfpower: Option<u32>,
    pub tunepower: Option<u32>,
    pub dax_tx: Option<bool>,
    pub tuning: bool,
}

impl FlexState {
    /// The slice the user most likely means: TX slice, else active, else first.
    pub fn main_slice(&self) -> Option<&Slice> {
        self.slices
            .values()
            .find(|s| s.tx)
            .or_else(|| self.slices.values().find(|s| s.active))
            .or_else(|| self.slices.values().next())
    }
}

pub fn slice_letter(i: u32) -> char {
    (b'A' + (i % 26) as u8) as char
}

fn kvs(s: &str) -> HashMap<&str, &str> {
    s.split_whitespace().filter_map(|t| t.split_once('=')).collect()
}

fn flag(v: &str) -> bool {
    v == "1" || v.eq_ignore_ascii_case("true")
}

/// Apply one `S<handle>|...` status line to the state.
pub fn apply_status(st: &mut FlexState, line: &str) {
    let Some(body) = line.strip_prefix('S').and_then(|l| l.split_once('|')).map(|x| x.1) else {
        return;
    };
    let mut words = body.split_whitespace();
    match words.next() {
        Some("slice") => {
            let Some(idx) = words.next().and_then(|w| w.parse::<u32>().ok()) else { return };
            let rest: String = words.collect::<Vec<_>>().join(" ");
            let kv = kvs(&rest);
            if kv.get("in_use").map(|v| !flag(v)).unwrap_or(false) {
                st.slices.remove(&idx);
                return;
            }
            let s = st.slices.entry(idx).or_insert_with(|| Slice { index: idx, ..Default::default() });
            if let Some(f) = kv.get("RF_frequency").and_then(|v| v.parse().ok()) {
                s.freq_mhz = f;
            }
            if let Some(m) = kv.get("mode") {
                s.mode = m.to_string();
            }
            if let Some(v) = kv.get("tx") {
                s.tx = flag(v);
            }
            if let Some(v) = kv.get("active") {
                s.active = flag(v);
            }
        }
        Some("interlock") => {
            let rest: String = words.collect::<Vec<_>>().join(" ");
            if let Some(s) = kvs(&rest).get("state") {
                st.interlock = s.to_string();
            }
        }
        Some("transmit") => {
            let rest: String = words.collect::<Vec<_>>().join(" ");
            let kv = kvs(&rest);
            if let Some(v) = kv.get("rfpower").and_then(|v| v.parse().ok()) {
                st.rfpower = Some(v);
            }
            if let Some(v) = kv.get("tunepower").and_then(|v| v.parse().ok()) {
                st.tunepower = Some(v);
            }
            if let Some(v) = kv.get("dax") {
                st.dax_tx = Some(flag(v));
            }
            if let Some(v) = kv.get("tune") {
                st.tuning = flag(v);
            }
        }
        Some("radio") => {
            let rest: String = words.collect::<Vec<_>>().join(" ");
            let kv = kvs(&rest);
            if let Some(n) = kv.get("nickname") {
                st.nickname = n.replace('\u{7f}', " ");
            }
        }
        _ => {}
    }
}

/// Parse a reply `R<seq>|<hex>|<msg>`; returns Some((seq, code, msg)).
pub fn parse_reply(line: &str) -> Option<(u32, u32, String)> {
    let body = line.strip_prefix('R')?;
    let mut p = body.splitn(3, '|');
    let seq = p.next()?.parse().ok()?;
    let code = u32::from_str_radix(p.next()?.trim(), 16).ok()?;
    Some((seq, code, p.next().unwrap_or("").trim().to_string()))
}

// ----------------------------------------------------------- VITA-49 audio

/// Class ID of reduced-bandwidth DAX audio: OUI 0x001C2D, info class 0x534C, packet class 0x0123.
/// Payload is mono, signed 16-bit big-endian, 24 kHz, 128 samples per packet.
pub const DAX_REDUCED_CLASS: u64 = 0x0000_1c2d_534c_0123;
pub const DAX_RATE: f32 = 24000.0;
pub const DAX_PKT_SAMPLES: usize = 128;

pub struct Vita<'a> {
    pub stream_id: u32,
    pub class_id: u64,
    pub count: u8,
    pub payload: &'a [u8],
}

/// Parse a VITA-49 packet as sent by the radio (variable preamble per the header flags).
pub fn parse_vita(p: &[u8]) -> Option<Vita<'_>> {
    if p.len() < 4 {
        return None;
    }
    let ty = p[0] >> 4;
    let class = p[0] & 0x08 != 0;
    let trailer = p[0] & 0x04 != 0;
    let tsi = p[1] >> 6;
    let tsf = (p[1] >> 4) & 3;
    let count = p[1] & 0x0f;
    let words = u16::from_be_bytes([p[2], p[3]]) as usize;
    let total = (words * 4).min(p.len());
    let mut pos = 4;
    let mut stream_id = 0;
    if ty == 1 || ty == 3 {
        stream_id = u32::from_be_bytes(p.get(pos..pos + 4)?.try_into().ok()?);
        pos += 4;
    }
    let mut class_id = 0;
    if class {
        class_id = u64::from_be_bytes(p.get(pos..pos + 8)?.try_into().ok()?);
        pos += 8;
    }
    if tsi != 0 {
        pos += 4;
    }
    if tsf != 0 {
        pos += 8;
    }
    let end = total.checked_sub(if trailer { 4 } else { 0 })?;
    if pos > end {
        return None;
    }
    Some(Vita { stream_id, class_id, count, payload: &p[pos..end] })
}

/// Decode a reduced-bandwidth DAX payload to f32 samples in [-1, 1).
pub fn pcm_to_f32(payload: &[u8], out: &mut Vec<f32>) {
    for c in payload.chunks_exact(2) {
        out.push(i16::from_be_bytes([c[0], c[1]]) as f32 / 32768.0);
    }
}

/// Build a TX DAX packet (header bytes match what working DAX clients send).
pub fn build_tx_packet(stream_id: u32, count: u8, samples: &[i16]) -> Vec<u8> {
    let words = (samples.len() * 2 / 4 + 7) as u16;
    let mut p = Vec::with_capacity(28 + samples.len() * 2);
    p.push(0x18); // IF data with stream id, class id present
    p.push(0xd0 | (count & 0x0f)); // TSI other, TSF sample count
    p.extend_from_slice(&words.to_be_bytes());
    p.extend_from_slice(&stream_id.to_be_bytes());
    p.extend_from_slice(&DAX_REDUCED_CLASS.to_be_bytes());
    p.extend_from_slice(&[0u8; 12]); // timestamps
    for s in samples {
        p.extend_from_slice(&s.to_be_bytes());
    }
    p
}

// ------------------------------------------------------------- discovery

#[derive(Clone, Debug)]
pub struct Found {
    pub ip: String,
    pub port: u16,
    pub model: String,
    pub nickname: String,
    pub serial: String,
}

/// Parse the text payload of a discovery packet (a VITA-49 header followed by k=v text).
pub fn parse_discovery(packet: &[u8]) -> Option<Found> {
    let text = String::from_utf8_lossy(packet);
    let start = text.find("ip=").or_else(|| text.find("model="))?;
    let text = &text[text.get(..start)?.rfind(|c: char| !c.is_ascii_graphic() && c != ' ').map(|i| i + 1).unwrap_or(0)..];
    let clean: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let kv = kvs(&clean);
    Some(Found {
        ip: kv.get("ip")?.to_string(),
        port: kv.get("port").and_then(|p| p.parse().ok()).unwrap_or(PORT),
        model: kv.get("model").unwrap_or(&"FLEX").to_string(),
        nickname: kv.get("nickname").or_else(|| kv.get("name")).map(|s| s.replace('_', " ")).unwrap_or_default(),
        serial: kv.get("serial").unwrap_or(&"").to_string(),
    })
}

/// Listen for radio broadcasts on UDP 4992 for `secs` seconds. Shares the port so SmartSDR can run too.
pub fn discover(secs: u64) -> Result<Vec<Found>, String> {
    let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP)).map_err(|e| e.to_string())?;
    sock.set_reuse_address(true).map_err(|e| e.to_string())?;
    #[cfg(all(unix, not(any(target_os = "solaris", target_os = "illumos"))))]
    sock.set_reuse_port(true).ok();
    let addr: SocketAddr = ([0, 0, 0, 0], PORT).into();
    sock.bind(&addr.into()).map_err(|e| format!("discovery bind: {e}"))?;
    let sock: UdpSocket = sock.into();
    sock.set_read_timeout(Some(Duration::from_millis(250))).ok();
    let end = Instant::now() + Duration::from_secs(secs);
    let mut found: Vec<Found> = Vec::new();
    let mut buf = [0u8; 2048];
    while Instant::now() < end {
        if let Ok((n, _)) = sock.recv_from(&mut buf) {
            if let Some(f) = parse_discovery(&buf[..n]) {
                if !found.iter().any(|x| x.ip == f.ip) {
                    found.push(f);
                }
            }
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slice_status() {
        let mut st = FlexState::default();
        apply_status(&mut st, "S12345678|slice 0 in_use=1 RF_frequency=14.070000 mode=DIGU tx=1 active=1");
        apply_status(&mut st, "S12345678|slice 1 in_use=1 RF_frequency=7.074000 mode=USB tx=0 active=0");
        let m = st.main_slice().unwrap();
        assert_eq!((m.index, m.mode.as_str(), m.tx), (0, "DIGU", true));
        assert!((m.freq_mhz - 14.07).abs() < 1e-9);
        apply_status(&mut st, "S12345678|slice 0 RF_frequency=14.074000");
        assert!((st.slices[&0].freq_mhz - 14.074).abs() < 1e-9);
        assert_eq!(st.slices[&0].mode, "DIGU"); // partial update keeps other fields
        apply_status(&mut st, "S12345678|slice 0 in_use=0");
        assert!(!st.slices.contains_key(&0));
        assert_eq!(st.main_slice().unwrap().index, 1);
    }

    #[test]
    fn transmit_and_interlock() {
        let mut st = FlexState::default();
        apply_status(&mut st, "S1|transmit rfpower=35 tunepower=10 dax=1 tune=0");
        apply_status(&mut st, "S1|interlock state=TRANSMITTING");
        assert_eq!((st.rfpower, st.tunepower, st.dax_tx), (Some(35), Some(10), Some(true)));
        assert_eq!(st.interlock, "TRANSMITTING");
    }

    #[test]
    fn replies() {
        assert_eq!(parse_reply("R7|0|"), Some((7, 0, String::new())));
        assert_eq!(parse_reply("R8|50000016|Invalid command"), Some((8, 0x5000_0016, "Invalid command".into())));
        assert_eq!(parse_reply("S1|slice 0"), None);
    }

    #[test]
    fn vita_tx_roundtrip() {
        let samples: Vec<i16> = (0..128).map(|i| (i * 100 - 6000) as i16).collect();
        let pkt = build_tx_packet(0x8400_0001, 5, &samples);
        assert_eq!(pkt.len(), 28 + 256);
        assert_eq!(&pkt[..4], &[0x18, 0xd5, 0x00, 71]); // 256/4 + 7 = 71 words
        let v = parse_vita(&pkt).unwrap();
        assert_eq!((v.stream_id, v.class_id, v.count), (0x8400_0001, DAX_REDUCED_CLASS, 5));
        let mut f = Vec::new();
        pcm_to_f32(v.payload, &mut f);
        assert_eq!(f.len(), 128);
        assert!((f[10] - (samples[10] as f32 / 32768.0)).abs() < 1e-6);
    }

    #[test]
    fn vita_rx_with_ext_type() {
        // header as sent by the radio for audio: ext data w/ stream id (0x3), class present, TSI/TSF set
        let mut p = vec![0x38, 0xd0, 0x00, 0x00];
        p.extend_from_slice(&0x0400_0009u32.to_be_bytes());
        p.extend_from_slice(&DAX_REDUCED_CLASS.to_be_bytes());
        p.extend_from_slice(&[0u8; 12]);
        p.extend_from_slice(&[0x12, 0x34, 0xff, 0xff]);
        let words = (p.len() / 4) as u16;
        p[2..4].copy_from_slice(&words.to_be_bytes());
        let v = parse_vita(&p).unwrap();
        assert_eq!(v.stream_id, 0x0400_0009);
        assert_eq!(v.payload, &[0x12, 0x34, 0xff, 0xff]);
    }

    #[test]
    fn discovery_payload() {
        let mut pkt = vec![0x38u8, 0x00, 0x00, 0x2a, 0x00, 0x01, 0x02, 0x03];
        pkt.extend_from_slice(b"discovery_protocol_version=3.0.0.2 model=FLEX-8400 serial=1234-5678-8400-1111 version=3.5.9 nickname=Shack_Flex callsign=N0CALL ip=192.168.1.50 port=4992 status=Available");
        let f = parse_discovery(&pkt).unwrap();
        assert_eq!((f.ip.as_str(), f.port, f.model.as_str()), ("192.168.1.50", 4992, "FLEX-8400"));
        assert_eq!(f.nickname, "Shack Flex");
    }
}
