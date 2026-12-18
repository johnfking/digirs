//! Rig control: PTT (serial RTS/DTR, Kenwood/Yaesu CAT, Hamlib rigctld) and frequency readout.
//! All I/O happens on a worker thread so a slow port never blocks the UI.

use crate::flex::{self, FlexState};
pub use crate::netaudio::NetIo;
use crate::netaudio::NetAudio;
use serde::{Deserialize, Serialize};
use serialport::SerialPort;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize, Default, Debug)]
pub enum Method {
    #[default]
    None,
    SerialRts,
    SerialDtr,
    Kenwood,
    Yaesu,
    Rigctld,
    Flex,
}

impl Method {
    pub const ALL: [Method; 7] =
        [Method::Flex, Method::None, Method::SerialRts, Method::SerialDtr, Method::Kenwood, Method::Yaesu, Method::Rigctld];

    pub fn label(self) -> &'static str {
        match self {
            Method::Flex => "FlexRadio (SmartSDR API)",
            Method::None => "None (VOX)",
            Method::SerialRts => "Serial RTS",
            Method::SerialDtr => "Serial DTR",
            Method::Kenwood => "CAT: Kenwood / Elecraft (TX; RX;)",
            Method::Yaesu => "CAT: Yaesu (TX1; TX0;)",
            Method::Rigctld => "Hamlib rigctld (TCP)",
        }
    }

    pub fn needs_port(self) -> bool {
        matches!(self, Method::SerialRts | Method::SerialDtr | Method::Kenwood | Method::Yaesu)
    }

    pub fn is_cat(self) -> bool {
        matches!(self, Method::Kenwood | Method::Yaesu)
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct RigCfg {
    pub method: Method,
    pub port: String,
    pub baud: u32,
    pub addr: String,
    pub lead_ms: u32,
    pub tail_ms: u32,
    pub auto_connect: bool,
    /// Flex only: carry audio over the network (VITA-49/DAX) instead of a sound card
    pub net_audio: bool,
}

impl Default for RigCfg {
    fn default() -> Self {
        Self {
            method: Method::Flex,
            port: String::new(),
            baud: 38400,
            addr: String::new(),
            lead_ms: 200,
            tail_ms: 150,
            auto_connect: true,
            net_audio: true,
        }
    }
}

impl RigCfg {
    /// True when enough is configured to attempt a connection.
    pub fn ready(&self) -> bool {
        match self.method {
            Method::None => false,
            Method::Flex | Method::Rigctld => !self.addr.trim().is_empty(),
            _ => !self.port.is_empty(),
        }
    }
}

#[derive(Clone, Default)]
pub struct NetStatus {
    pub ready: bool,
    pub rx_packets: u64,
    pub tx_packets: u64,
}

#[derive(Clone, Default)]
pub struct Status {
    pub net: Option<NetStatus>,
    pub connected: bool,
    pub error: Option<String>,
    pub freq_hz: Option<u64>,
    pub ptt: bool,
    pub flex: Option<FlexState>,
}

enum Cmd {
    Ptt(bool),
    /// Raw SmartSDR API command text (Flex only), e.g. `slice tune 0 14.074`
    Flex(String),
    Shutdown,
}

pub struct Rig {
    tx: Sender<Cmd>,
    status: Arc<Mutex<Status>>,
    handle: Option<JoinHandle<()>>,
}

pub fn list_ports() -> Vec<String> {
    serialport::available_ports().map(|v| v.into_iter().map(|p| p.port_name).collect()).unwrap_or_default()
}

impl Rig {
    pub fn start(cfg: RigCfg, io: Option<NetIo>) -> Rig {
        let (tx, rx) = channel();
        let status = Arc::new(Mutex::new(Status::default()));
        let st = status.clone();
        if cfg.method == Method::Flex {
            let handle = std::thread::spawn(move || run_flex(cfg, rx, st, io));
            return Rig { tx, status, handle: Some(handle) };
        }
        let handle = std::thread::spawn(move || {
            let mut link = match Link::open(&cfg) {
                Ok(l) => l,
                Err(e) => {
                    st.lock().unwrap().error = Some(e);
                    return;
                }
            };
            {
                let mut s = st.lock().unwrap();
                s.connected = true;
                s.error = None;
            }
            loop {
                match rx.recv_timeout(Duration::from_millis(1000)) {
                    Ok(Cmd::Ptt(on)) => {
                        let r = link.ptt(on);
                        let mut s = st.lock().unwrap();
                        match r {
                            Ok(()) => {
                                s.ptt = on;
                                s.error = None;
                            }
                            Err(e) => s.error = Some(format!("PTT failed: {e}")),
                        }
                    }
                    Ok(Cmd::Flex(_)) => {} // Flex-only command; ignored by serial/rigctld backends
                    Ok(Cmd::Shutdown) | Err(RecvTimeoutError::Disconnected) => {
                        let _ = link.ptt(false);
                        st.lock().unwrap().ptt = false;
                        break;
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        if !st.lock().unwrap().ptt {
                            let f = link.freq();
                            st.lock().unwrap().freq_hz = f;
                        }
                    }
                }
            }
            st.lock().unwrap().connected = false;
        });
        Rig { tx, status, handle: Some(handle) }
    }

    pub fn status(&self) -> Status {
        self.status.lock().unwrap().clone()
    }

    pub fn ptt(&self, on: bool) {
        let _ = self.tx.send(Cmd::Ptt(on));
    }

    /// Send a raw SmartSDR API command (ignored by non-Flex backends).
    pub fn flex(&self, cmd: impl Into<String>) {
        let _ = self.tx.send(Cmd::Flex(cmd.into()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::time::Instant;

    fn wait(rig: &Rig, f: impl Fn(&Status) -> bool) -> Status {
        let t = Instant::now();
        loop {
            let s = rig.status();
            if f(&s) || t.elapsed() > Duration::from_secs(3) {
                return s;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn flex_network_audio_setup() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap().to_string();
        let (got_tx, got_rx) = channel::<String>();
        std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            s.write_all(b"V1.4.0.0\nH1A2B3C4D\n").unwrap();
            let mut r = BufReader::new(s.try_clone().unwrap());
            let mut line = String::new();
            while r.read_line(&mut line).unwrap_or(0) > 0 {
                let cmd = line.trim().to_string();
                line.clear();
                let (seq, body) = cmd.split_once('|').unwrap();
                let seq = seq.trim_start_matches('C');
                let reply = match body {
                    "stream create type=dax_rx dax_channel=1" => format!("R{seq}|0|04000009\n"),
                    "stream create type=dax_tx" => format!("R{seq}|50000016|bad\n"), // force the fallback
                    "stream create type=dax_tx1" => format!("R{seq}|0|84000001\n"),
                    _ => format!("R{seq}|0|\n"),
                };
                s.write_all(reply.as_bytes()).unwrap();
                if body == "sub slice all" {
                    s.write_all(b"S1|slice 2 in_use=1 RF_frequency=14.074000 mode=DIGU tx=1 active=1\n").unwrap();
                }
                got_tx.send(body.to_string()).unwrap();
            }
        });
        let io = NetIo { rx: Arc::new(Mutex::new(Vec::new())), tx: Arc::new(Mutex::new(Default::default())) };
        let cfg = RigCfg { method: Method::Flex, addr, net_audio: true, ..Default::default() };
        let rig = Rig::start(cfg, Some(io));
        let st = wait(&rig, |s| s.net.as_ref().map(|n| n.ready).unwrap_or(false));
        assert!(st.net.as_ref().map(|n| n.ready).unwrap_or(false), "not ready; error: {:?}", st.error);
        drop(rig); // sends stream remove for both streams
        let body: Vec<String> = std::iter::from_fn(|| got_rx.recv_timeout(Duration::from_millis(800)).ok()).collect();
        let has = |c: &str| body.iter().any(|b| b == c);
        assert!(has("client set send_reduced_bw_dax=true"), "{body:?}");
        assert!(body.iter().any(|b| b.starts_with("client udpport ")), "{body:?}");
        assert!(has("slice set 2 dax=1") && has("dax audio set 1 slice=2 tx=1"), "{body:?}");
        assert!(has("audio stream 0x4000009 slice 2 gain 50"), "{body:?}");
        assert!(has("stream remove 0x4000009") && has("stream remove 0x84000001"), "{body:?}");
    }

    #[test]
    fn flex_against_fake_radio() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap().to_string();
        let (got_tx, got_rx) = channel::<String>();
        std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            s.write_all(b"V1.4.0.0\nH1A2B3C4D\n").unwrap();
            let mut r = BufReader::new(s.try_clone().unwrap());
            let mut line = String::new();
            let mut sent_status = false;
            while r.read_line(&mut line).unwrap_or(0) > 0 {
                let cmd = line.trim().to_string();
                line.clear();
                let seq = cmd.split('|').next().unwrap().trim_start_matches('C').to_string();
                s.write_all(format!("R{seq}|0|\n").as_bytes()).unwrap();
                // like SmartSDR 4.x: the frequency is only reported on (re)subscribe, never after `slice tune`
                if cmd.ends_with("sub slice all") {
                    let f = if sent_status { "14.070000" } else { "14.074000" };
                    sent_status = true;
                    s.write_all(format!("S1A2B3C4D|slice 0 in_use=1 RF_frequency={f} mode=DIGU tx=1 active=1\n").as_bytes()).unwrap();
                }
                got_tx.send(cmd).unwrap();
            }
        });
        let cfg = RigCfg { method: Method::Flex, addr, net_audio: false, ..Default::default() };
        let rig = Rig::start(cfg, None);
        let st = wait(&rig, |s| s.freq_hz.is_some());
        assert!(st.connected, "error: {:?}", st.error);
        assert_eq!(st.freq_hz, Some(14_074_000));
        assert_eq!(st.flex.unwrap().slices[&0].mode, "DIGU");

        rig.flex("slice tune 0 14.070000");
        rig.ptt(true);
        rig.ptt(false);
        let st = wait(&rig, |s| s.freq_hz == Some(14_070_000));
        assert_eq!(st.freq_hz, Some(14_070_000), "tuned frequency never reached the UI state");
        rig.flex("transmit set rfpower=40");
        let st = wait(&rig, |s| s.flex.as_ref().map(|f| f.rfpower == Some(40)).unwrap_or(false));
        assert_eq!(st.flex.unwrap().rfpower, Some(40), "commanded power must show immediately");
        let cmds: Vec<String> = std::iter::from_fn(|| got_rx.recv_timeout(Duration::from_millis(800)).ok()).collect();
        let body: Vec<&str> = cmds.iter().map(|c| c.split_once('|').unwrap().1).collect();
        assert!(body.contains(&"sub slice all"), "{body:?}");
        let i = body.iter().position(|c| *c == "slice tune 0 14.070000").expect("tune sent");
        let after: Vec<&str> = body[i + 1..].iter().copied().filter(|c| *c != "sub slice all" && *c != "sub tx all" && !c.starts_with("transmit set")).collect();
        assert_eq!(after, ["xmit 1", "xmit 0"], "{body:?}");
    }
}

/// Diagnostic log of UI-issued Flex commands, their replies and `transmit` status lines
/// (`%TEMP%/digirs-flex.log`), to debug radio behaviour.
fn flog(msg: &str) {
    use std::io::Write as _;
    let path = std::env::temp_dir().join("digirs-flex.log");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
        let _ = writeln!(f, "{t} {msg}");
    }
}

fn set_err(st: &Arc<Mutex<Status>>, e: impl Into<String>) {
    st.lock().unwrap().error = Some(e.into());
}

/// What a reply to a tagged command means.
#[derive(Clone, Copy, PartialEq)]
enum Pend {
    Udp,
    RxCreate,
    TxCreate,
    TxCreateAlt,
    /// failures are expected/harmless (legacy commands)
    Optional,
}

fn run_flex(cfg: RigCfg, rx: std::sync::mpsc::Receiver<Cmd>, st: Arc<Mutex<Status>>, io: Option<NetIo>) {
    use std::collections::HashMap;
    use std::net::ToSocketAddrs;
    use std::sync::atomic::Ordering::Relaxed;
    let addr_s = if cfg.addr.contains(':') { cfg.addr.clone() } else { format!("{}:{}", cfg.addr, flex::PORT) };
    let addr = match addr_s.to_socket_addrs().ok().and_then(|mut a| a.next()) {
        Some(a) => a,
        None => return set_err(&st, format!("bad radio address {:?}: use the Find radios button or type an IP", cfg.addr)),
    };
    let sock = match TcpStream::connect_timeout(&addr, Duration::from_secs(3)) {
        Ok(s) => s,
        Err(e) => return set_err(&st, format!("Flex {addr}: {e}")),
    };
    sock.set_read_timeout(Some(Duration::from_millis(100))).ok();
    sock.set_nodelay(true).ok();
    let mut w = sock.try_clone().expect("clone socket");
    let mut r = BufReader::new(sock);

    let mut state = FlexState::default();
    let mut seq: u32 = 0;
    let mut pending: HashMap<u32, Pend> = HashMap::new();
    let mut send = |w: &mut TcpStream, cmd: &str| -> std::io::Result<u32> {
        seq += 1;
        w.write_all(format!("C{seq}|{cmd}\n").as_bytes())?;
        Ok(seq)
    };
    macro_rules! tagged {
        ($tag:expr, $($arg:tt)*) => {{
            if let Ok(n) = send(&mut w, &format!($($arg)*)) { pending.insert(n, $tag); }
        }};
    }
    let mut cmds: Vec<String> = vec!["client program DigiRS".into(), "sub slice all".into(), "sub tx all".into(), "sub radio all".into()];

    // Network audio: bind a UDP socket and tell the radio where to send VITA-49 streams.
    let net = match io {
        Some(io) if cfg.net_audio => match NetAudio::start(addr.ip(), io) {
            Ok(n) => Some(n),
            Err(e) => {
                set_err(&st, format!("network audio: {e}"));
                None
            }
        },
        _ => None,
    };
    for c in cmds.drain(..) {
        if let Err(e) = send(&mut w, &c) {
            return set_err(&st, format!("Flex: {e}"));
        }
    }
    if let Some(n) = &net {
        tagged!(Pend::Optional, "client set send_reduced_bw_dax=true");
        tagged!(Pend::Udp, "client udpport {}", n.port);
    }
    {
        let mut s = st.lock().unwrap();
        s.connected = true;
        s.error = None;
    }

    let mut acc: Vec<u8> = Vec::new();
    let mut last_ptt = false;
    let mut dax_slice: Option<u32> = None;
    let mut streams_requested = false;
    // SmartSDR 4.x does not push RF_frequency after `slice tune`, so re-subscribing is how we learn the
    // new frequency: shortly after any slice command, and every couple of seconds to follow the radio's own knob.
    let mut logged: HashMap<u32, String> = HashMap::new();
    let mut last_resub = std::time::Instant::now();
    let mut resub_at: Option<std::time::Instant> = None;
    'outer: loop {
        if resub_at.map(|t| t <= std::time::Instant::now()).unwrap_or(false) || last_resub.elapsed() > Duration::from_secs(2) {
            resub_at = None;
            last_resub = std::time::Instant::now();
            tagged!(Pend::Optional, "sub slice all");
            tagged!(Pend::Optional, "sub tx all");
        }
        // outgoing commands from the UI
        loop {
            match rx.try_recv() {
                Ok(Cmd::Ptt(on)) => {
                    last_ptt = on;
                    if let Err(e) = send(&mut w, if on { "xmit 1" } else { "xmit 0" }) {
                        set_err(&st, format!("Flex PTT: {e}"));
                    } else {
                        st.lock().unwrap().ptt = on;
                    }
                }
                Ok(Cmd::Flex(c)) => {
                    // show a commanded value at once; the radio only confirms it on the next re-subscribe
                    if let Some(v) = c.strip_prefix("transmit set rfpower=").and_then(|v| v.trim().parse().ok()) {
                        state.rfpower = Some(v);
                    } else if let Some(v) = c.strip_prefix("transmit set tunepower=").and_then(|v| v.trim().parse().ok()) {
                        state.tunepower = Some(v);
                    } else if let Some(v) = c.strip_prefix("transmit set dax=") {
                        state.dax_tx = Some(v.trim() == "1");
                    }
                    if c.starts_with("slice ") || c.starts_with("transmit ") {
                        resub_at = Some(std::time::Instant::now() + Duration::from_millis(200));
                    }
                    match send(&mut w, &c) {
                        Ok(n) => {
                            flog(&format!("SEND C{n} {c}"));
                            logged.insert(n, c.clone());
                        }
                        Err(e) => set_err(&st, format!("Flex: {e}")),
                    }
                }
                Ok(Cmd::Shutdown) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    if last_ptt {
                        let _ = send(&mut w, "xmit 0");
                    }
                    if let Some(n) = &net {
                        for id in [n.rx_stream.load(Relaxed), n.tx_stream.load(Relaxed)] {
                            if id != 0 {
                                let _ = send(&mut w, &format!("stream remove 0x{id:X}"));
                            }
                        }
                    }
                    break 'outer;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
            }
        }

        // once a slice exists, route it to DAX channel 1 and create the streams
        if let Some(n) = &net {
            if let Some(idx) = state.main_slice().map(|s| s.index) {
                if dax_slice != Some(idx) {
                    dax_slice = Some(idx);
                    tagged!(Pend::Optional, "slice set {idx} dax=1");
                    tagged!(Pend::Optional, "dax audio set 1 slice={idx} tx=1");
                    tagged!(Pend::Optional, "transmit set dax=1");
                    if !streams_requested {
                        streams_requested = true;
                        tagged!(Pend::RxCreate, "stream create type=dax_rx dax_channel=1");
                        tagged!(Pend::TxCreate, "stream create type=dax_tx");
                    }
                }
            }
            let mut s = st.lock().unwrap();
            s.net = Some(NetStatus {
                ready: n.ready(),
                rx_packets: n.rx_packets.load(Relaxed),
                tx_packets: n.tx_packets.load(Relaxed),
            });
        }

        // incoming lines
        match r.read_until(b'\n', &mut acc) {
            Ok(0) => {
                set_err(&st, "Flex: radio closed the connection");
                break;
            }
            Ok(_) if acc.ends_with(b"\n") => {
                let line = String::from_utf8_lossy(&acc).trim().to_string();
                acc.clear();
                if let Some(v) = line.strip_prefix('V') {
                    state.version = v.to_string();
                } else if let Some((rseq, code, msg)) = flex::parse_reply(&line) {
                    if let Some(c) = logged.remove(&rseq) {
                        flog(&format!("REPLY R{rseq} code=0x{code:X} msg={msg:?} (to {c})"));
                    }
                    let tag = pending.remove(&rseq);
                    let stream_id = u32::from_str_radix(msg.trim().trim_start_matches("0x"), 16).unwrap_or(0);
                    match (tag, code) {
                        // 0x1xxxxxxx replies are informational (e.g. "unknown client program"), not errors
                        (None, c) if c >> 28 == 1 => {}
                        (Some(Pend::RxCreate), 0) => {
                            if let Some(n) = &net {
                                n.rx_stream.store(stream_id, Relaxed);
                            }
                            if let Some(idx) = dax_slice {
                                tagged!(Pend::Optional, "audio stream 0x{stream_id:X} slice {idx} gain 50");
                            }
                        }
                        (Some(Pend::TxCreate), 0) | (Some(Pend::TxCreateAlt), 0) => {
                            if let Some(n) = &net {
                                n.tx_stream.store(stream_id, Relaxed);
                            }
                        }
                        // some firmware wants the channel number appended to the stream type
                        (Some(Pend::TxCreate), _) => tagged!(Pend::TxCreateAlt, "stream create type=dax_tx1"),
                        (Some(Pend::Optional), _) | (_, 0) => {}
                        (Some(Pend::RxCreate), c) => set_err(&st, format!("Flex: DAX RX stream refused (0x{c:X}) {msg}")),
                        (Some(Pend::TxCreateAlt), c) => set_err(&st, format!("Flex: DAX TX stream refused (0x{c:X}) {msg}")),
                        (Some(Pend::Udp), c) => set_err(&st, format!("Flex: client udpport refused (0x{c:X}) {msg}")),
                        (None, c) => set_err(&st, format!("Flex rejected a command (0x{c:X}) {msg}")),
                    }
                } else {
                    if line.contains("|transmit ") && (line.contains("rfpower=") || line.contains("tunepower=")) {
                        flog(&format!("STATUS {}", line.split_whitespace().filter(|w| w.contains("power") || w.starts_with('S')).collect::<Vec<_>>().join(" ")));
                    }
                    flex::apply_status(&mut state, &line);
                }
                let mut s = st.lock().unwrap();
                s.freq_hz = state.main_slice().map(|sl| (sl.freq_mhz * 1e6).round() as u64);
                s.flex = Some(state.clone());
            }
            Ok(_) => {}
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(e) => {
                set_err(&st, format!("Flex: {e}"));
                break;
            }
        }
    }
    drop(net);
    let mut s = st.lock().unwrap();
    s.connected = false;
    s.ptt = false;
    s.net = None;
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::Shutdown);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

// ---------------------------------------------------------------------- link

enum Link {
    Serial { port: Box<dyn SerialPort>, method: Method },
    Tcp { w: TcpStream, r: BufReader<TcpStream> },
}

impl Link {
    fn open(cfg: &RigCfg) -> Result<Link, String> {
        match cfg.method {
            Method::None => Err("no PTT method selected".into()),
            Method::Rigctld => {
                let addr = cfg.addr.parse().map_err(|_| format!("bad address {:?} (use host:port, e.g. 127.0.0.1:4532)", cfg.addr))?;
                let w = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).map_err(|e| format!("rigctld: {e}"))?;
                w.set_read_timeout(Some(Duration::from_millis(600))).ok();
                w.set_write_timeout(Some(Duration::from_millis(600))).ok();
                w.set_nodelay(true).ok();
                let r = BufReader::new(w.try_clone().map_err(|e| e.to_string())?);
                Ok(Link::Tcp { w, r })
            }
            m => {
                if cfg.port.is_empty() {
                    return Err("choose a serial port".into());
                }
                let baud = if m.is_cat() { cfg.baud } else { 9600 };
                let mut port = serialport::new(&cfg.port, baud)
                    .timeout(Duration::from_millis(300))
                    .open()
                    .map_err(|e| format!("{}: {e}", cfg.port))?;
                // Opening a port can assert RTS/DTR on Windows; make sure we are not keyed.
                if !m.is_cat() {
                    port.write_request_to_send(false).ok();
                    port.write_data_terminal_ready(false).ok();
                }
                Ok(Link::Serial { port, method: m })
            }
        }
    }

    fn ptt(&mut self, on: bool) -> Result<(), String> {
        match self {
            Link::Serial { port, method } => match method {
                Method::SerialRts => port.write_request_to_send(on).map_err(|e| e.to_string()),
                Method::SerialDtr => port.write_data_terminal_ready(on).map_err(|e| e.to_string()),
                Method::Kenwood => port.write_all(if on { b"TX0;" } else { b"RX;" }).map_err(|e| e.to_string()),
                Method::Yaesu => port.write_all(if on { b"TX1;" } else { b"TX0;" }).map_err(|e| e.to_string()),
                _ => Ok(()),
            },
            Link::Tcp { w, r } => {
                w.write_all(if on { b"T 1\n" } else { b"T 0\n" }).map_err(|e| e.to_string())?;
                let mut line = String::new();
                r.read_line(&mut line).map_err(|e| e.to_string())?;
                if line.trim().starts_with("RPRT 0") || line.trim().is_empty() {
                    Ok(())
                } else {
                    Err(format!("rigctld said {}", line.trim()))
                }
            }
        }
    }

    fn freq(&mut self) -> Option<u64> {
        match self {
            Link::Serial { port, method } if method.is_cat() => {
                port.clear(serialport::ClearBuffer::Input).ok();
                port.write_all(b"FA;").ok()?;
                let mut buf = Vec::new();
                let mut b = [0u8; 1];
                while buf.len() < 40 {
                    match port.read(&mut b) {
                        Ok(1) => {
                            buf.push(b[0]);
                            if b[0] == b';' {
                                break;
                            }
                        }
                        _ => return None,
                    }
                }
                let s = String::from_utf8_lossy(&buf);
                s.trim().strip_prefix("FA")?.trim_end_matches(';').parse().ok()
            }
            Link::Tcp { w, r } => {
                w.write_all(b"f\n").ok()?;
                let mut line = String::new();
                r.read_line(&mut line).ok()?;
                line.trim().parse().ok()
            }
            _ => None,
        }
    }
}
