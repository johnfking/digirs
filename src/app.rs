use crate::browser::{Browser, Decode};
use crate::audio::{self, Audio};
use crate::cw;
use crate::dominoex;
use crate::mfsk;
use crate::fsq;
use crate::ifkp;
use crate::navtex;
use crate::olivia;
use crate::packet;
use crate::thor;
use crate::throb;
use crate::psk31;
use crate::rig::{self, Method, Rig, RigCfg};
use crate::qsolog::{self, Logbook, Qso};
use crate::rtty;
use crate::waterfall::{self, Waterfall, BINS, MAX_HZ};
use eframe::egui::{self, Align2, Color32, FontId, Rect, RichText, Sense, Stroke, TextureHandle, TextureOptions};
use serde::{Deserialize, Serialize};
use crate::flex::{self, Found};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const ACCENT: Color32 = Color32::from_rgb(70, 160, 255);
const TX_RED: Color32 = Color32::from_rgb(255, 80, 80);
const TX_TEXT: Color32 = Color32::from_rgb(255, 190, 110);
const RX_TEXT: Color32 = Color32::from_rgb(205, 225, 245);
const PANEL: Color32 = Color32::from_rgb(16, 19, 27);
const CARD: Color32 = Color32::from_rgb(24, 28, 39);

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum Mode {
    Psk31,
    Rtty,
    Olivia,
    Contestia,
    Cw,
    Mfsk,
    Domino,
    Thor,
    Packet,
    Throb,
    Navtex,
    Ifkp,
    Fsq,
}

impl Mode {
    const ALL: [Mode; 13] = [Mode::Psk31, Mode::Rtty, Mode::Olivia, Mode::Contestia, Mode::Cw, Mode::Mfsk, Mode::Domino, Mode::Thor, Mode::Packet, Mode::Throb, Mode::Navtex, Mode::Ifkp, Mode::Fsq];

    fn index(self) -> usize {
        Mode::ALL.iter().position(|m| *m == self).unwrap_or(0)
    }

    /// Audio carrier (Hz) a mode starts at: wide modes are centred, narrow ones sit low.
    fn default_freq(self) -> f32 {
        match self {
            Mode::Psk31 => 1000.0,
            Mode::Cw => 700.0,
            Mode::Packet => 1700.0,
            _ => 1500.0,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Mode::Psk31 => "BPSK31",
            Mode::Rtty => "RTTY 45",
            Mode::Olivia => "Olivia",
            Mode::Contestia => "Contestia",
            Mode::Cw => "CW",
            Mode::Mfsk => "MFSK16",
            Mode::Domino => "DominoEX 16",
            Mode::Thor => "THOR 16",
            Mode::Packet => "Packet 1200",
            Mode::Throb => "Throb 2",
            Mode::Navtex => "NAVTEX / SITOR-B",
            Mode::Ifkp => "IFKP",
            Mode::Fsq => "FSQ",
        }
    }
}

/// A power value the user set here: (value, what the radio was reporting when it was set).
type Held = Option<(f32, Option<u32>)>;

/// A 0-100 slider for a radio setting. SmartSDR 4.x does not report live power back to other clients (its
/// `transmit rfpower` status stays at an old value), so the slider keeps what the user set and only gives it
/// up if the radio reports a different value than it did at the time.
/// Returns a `transmit set` command to send once, on release (never while dragging, so power never sweeps
/// through intermediate values on a live transmitter).
fn held_slider(ui: &mut egui::Ui, held: &mut Held, radio: Option<u32>, label: &str, key: &str) -> Option<String> {
    if matches!(*held, Some((_, base)) if base != radio) {
        *held = None; // the radio reported something new: believe it
    }
    let mut v = held.map(|h| h.0).unwrap_or(radio.unwrap_or(0) as f32);
    let r = ui.add(egui::Slider::new(&mut v, 0.0..=100.0).integer().text(label));
    let mut cmd = None;
    if r.changed() {
        *held = Some((v, radio));
        if !r.dragged() {
            cmd = Some(format!("transmit set {key}={}", v as u32)); // keyboard step
        }
    }
    if r.drag_stopped() {
        if let Some((hv, _)) = *held {
            cmd = Some(format!("transmit set {key}={}", hv as u32));
        }
    }
    cmd
}

/// HF bands offered as quick-tune buttons: (label, lower edge MHz, upper edge MHz).
const BANDS: [(&str, f64, f64); 8] = [
    ("80", 3.5, 4.0),
    ("40", 7.0, 7.3),
    ("30", 10.1, 10.15),
    ("20", 14.0, 14.35),
    ("17", 18.068, 18.168),
    ("15", 21.0, 21.45),
    ("12", 24.89, 24.99),
    ("10", 28.0, 29.7),
];

impl Mode {
    /// Conventional USB dial frequency (MHz) for this mode on each band, in `BANDS` order.
    /// PSK31 and RTTY follow the usual calling frequencies. Olivia has no single standard: these are the
    /// commonly used ones, so check the band plan or your net before relying on them.
    fn dial_mhz(self) -> [f64; 8] {
        match self {
            Mode::Psk31 => [3.580, 7.070, 10.142, 14.070, 18.100, 21.070, 24.920, 28.120],
            Mode::Rtty => [3.580, 7.080, 10.140, 14.080, 18.100, 21.080, 24.920, 28.080],
            // CW: the usual QRP calling frequencies
            Mode::Cw => [3.560, 7.030, 10.106, 14.060, 18.096, 21.060, 24.906, 28.060],
            // MFSK16 activity frequencies (approximate: check the band plan)
            Mode::Mfsk => [3.5805, 7.0385, 10.1405, 14.0805, 18.1005, 21.0805, 24.9205, 28.0805],
            // DominoEX activity frequencies (approximate: check the band plan)
            Mode::Domino => [3.5805, 7.0385, 10.1405, 14.0805, 18.1005, 21.0805, 24.9205, 28.0805],
            // THOR activity frequencies (approximate: check the band plan)
            Mode::Thor => [3.5805, 7.0385, 10.1405, 14.0805, 18.1005, 21.0805, 24.9205, 28.0805],
            // Packet: 1200 baud on HF is rare; 300 baud HF packet lives around these (USB, check the band plan)
            Mode::Packet => [3.620, 7.103, 10.147, 14.103, 18.105, 21.103, 24.925, 28.103],
            // Throb activity frequencies (approximate: check the band plan)
            Mode::Throb => [3.5805, 7.0385, 10.1405, 14.0805, 18.1005, 21.0805, 24.9205, 28.0805],
            // NAVTEX is on 518 / 490 / 4209.5 kHz (4209.5 is the only one in the HF bands this list covers: none), so jump to
            // the nearest ham-band SITOR-B activity instead
            // IFKP calling frequencies (approximate: check the band plan)
            // FSQ calling frequencies (approximate: check the band plan)
            Mode::Fsq => [3.5885, 7.0435, 10.1435, 14.0835, 18.1035, 21.0835, 24.9235, 28.0835],
            Mode::Ifkp => [3.5825, 7.0425, 10.1425, 14.0825, 18.1025, 21.0825, 24.9225, 28.0825],
            Mode::Navtex => [3.590, 7.043, 10.140, 14.075, 18.103, 21.075, 24.925, 28.075],
            // Olivia and Contestia share their activity frequencies
            Mode::Olivia | Mode::Contestia => [3.583, 7.072, 10.138, 14.072, 18.102, 21.072, 24.922, 28.072],
        }
    }
}

/// Which cards of the right-hand panel are shown.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq)]
#[serde(default)] // a settings file saved before a panel existed must still load
struct Sections {
    radio: bool,
    flex: bool,
    mode: bool,
    station: bool,
    audio: bool,
    receive: bool,
    macros: bool,
    /// the signal list between the text window and the waterfall
    signals: bool,
}

impl Default for Sections {
    fn default() -> Self {
        Sections { radio: true, flex: true, mode: true, station: true, audio: true, receive: true, macros: true, signals: true }
    }
}

fn one() -> u32 {
    1
}

/// Write 8 kHz mono audio as a 16-bit WAV file next to the settings; returns a message for the user.
fn save_wav(data: &[f32]) -> String {
    let dir = dirs_dir();
    let name = format!("digirs-rx-{}.wav", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0));
    let path = dir.join(name);
    let mut b: Vec<u8> = Vec::with_capacity(44 + data.len() * 2);
    let len = (data.len() * 2) as u32;
    b.extend(b"RIFF");
    b.extend((36 + len).to_le_bytes());
    b.extend(b"WAVEfmt ");
    b.extend(16u32.to_le_bytes());
    b.extend(1u16.to_le_bytes());
    b.extend(1u16.to_le_bytes());
    b.extend(8000u32.to_le_bytes());
    b.extend(16000u32.to_le_bytes());
    b.extend(2u16.to_le_bytes());
    b.extend(16u16.to_le_bytes());
    b.extend(b"data");
    b.extend(len.to_le_bytes());
    for x in data {
        b.extend(((x.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
    }
    match std::fs::write(&path, b) {
        Ok(()) => format!("Saved {}", path.display()),
        Err(e) => format!("Could not save: {e}"),
    }
}

/// Current UTC as (year, month, day, hour, minute, second).
fn utc_now() -> (i64, u32, u32, u32, u32, u32) {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // civil-from-days (Howard Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    (y, m, d, (rem / 3600) as u32, ((rem % 3600) / 60) as u32, (rem % 60) as u32)
}

/// Does this word look like an amateur callsign (e.g. W1AW, K1ABC, G3XYZ/P, 9A1AA)?
fn looks_like_call(w: &str) -> bool {
    let core = w.split('/').max_by_key(|p| p.len()).unwrap_or(w);
    let n = core.len();
    if !(3..=7).contains(&n) || !core.chars().all(|c| c.is_ascii_alphanumeric()) {
        return false;
    }
    let b = core.as_bytes();
    // letters/digits prefix, a digit, then 1-3 letters at the end
    let tail = b.iter().rev().take_while(|c| c.is_ascii_alphabetic()).count();
    (1..=3).contains(&tail) && n > tail && b[n - tail - 1].is_ascii_digit() && b[..n - tail - 1].iter().any(|c| c.is_ascii_alphabetic() || n - tail - 1 > 0)
}

fn dirs_dir() -> std::path::PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("."))
}

fn yes() -> bool {
    true
}

fn default_vol() -> f32 {
    1.0
}

/// SmartSDR commands that make the radio's own keyer send `text` (the CWX interface): set the speed, then queue the
/// text with every space replaced by 0x7f. Letters only go out in upper case; quotes cannot be sent.
fn cwx_commands(text: &str, wpm: u32) -> Vec<String> {
    let body: String = text
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c.to_ascii_uppercase() })
        .filter(|c| *c != '"' && !c.is_control())
        .collect::<String>()
        .trim()
        .replace(' ', "\u{7f}");
    if body.is_empty() {
        return vec![];
    }
    vec![format!("cw wpm {}", wpm.clamp(5, 100)), format!("cwx send \"{body}\"")]
}

fn default_cw_squelch() -> f32 {
    cw::DEFAULT_SQUELCH_DB
}

fn default_squelch() -> f32 {
    crate::browser::DEFAULT_SQUELCH_DB
}

fn default_wpm() -> u32 {
    20
}

fn default_contestia() -> olivia::Config {
    olivia::Config::contestia_default()
}

#[derive(Serialize, Deserialize, Clone)]
struct Settings {
    mode: Mode,
    freq: f32,
    my_call: String,
    my_name: String,
    my_qth: String,
    his_call: String,
    input: String,
    output: String,
    #[serde(default = "yes")]
    monitor: bool,
    #[serde(default)]
    monitor_dev: String,
    #[serde(default = "default_vol")]
    monitor_vol: f32,
    tx_level: f32,
    afc: bool,
    floor_db: f32,
    ceil_db: f32,
    macros: Vec<(String, String)>,
    #[serde(default)]
    rig: RigCfg,
    #[serde(default)]
    olivia: olivia::Config,
    #[serde(default)]
    rtty: rtty::Config,
    /// BPSK speed multiplier: 1 = BPSK31, 2 = BPSK63, 4 = BPSK125, 8 = BPSK250
    #[serde(default = "one")]
    psk_speed: u32,
    /// QPSK (with the K=5 forward error correction) instead of BPSK
    #[serde(default)]
    psk_qpsk: bool,
    #[serde(default)]
    psk_robust: bool,
    #[serde(default = "default_wpm")]
    cw_wpm: u32,
    /// CW squelch: how far above plain noise the keyed signal's envelope must stand before it is decoded
    #[serde(default = "default_cw_squelch")]
    cw_squelch_db: f32,
    /// signal list squelch: dB a carrier must stand above the noise around it
    #[serde(default = "default_squelch")]
    squelch_db: f32,
    #[serde(default)]
    mfsk: mfsk::Config,
    #[serde(default)]
    domino: dominoex::Config,
    #[serde(default)]
    thor: thor::Config,
    #[serde(default)]
    packet: packet::Config,
    #[serde(default)]
    throb: throb::Config,
    #[serde(default)]
    fsq: fsq::Config,
    /// transmit on a different audio frequency than the one being received
    #[serde(default)]
    split: bool,
    #[serde(default)]
    tx_freq: f32,
    #[serde(default)]
    sections: Sections,
    /// audio carrier frequency remembered for each mode (BPSK31, RTTY, Olivia)
    #[serde(default)]
    mode_freqs: Vec<f32>,
    #[serde(default = "default_contestia")]
    contestia: olivia::Config,
}

impl Settings {
    /// PSK flavour: 0 = BPSK, 1 = QPSK, 2 = PSKR.
    fn psk_kind(&self) -> u8 {
        if self.psk_robust {
            2
        } else if self.psk_qpsk {
            1
        } else {
            0
        }
    }

    /// Audio frequency to transmit on: the receive frequency unless split is on.
    fn tx_hz(&self) -> f32 {
        if self.split && self.tx_freq > 0.0 {
            self.tx_freq
        } else {
            self.freq
        }
    }

    fn freq_for(&self, m: Mode) -> f32 {
        self.mode_freqs.get(m.index()).copied().unwrap_or_else(|| m.default_freq())
    }

    fn set_freq_for(&mut self, m: Mode, f: f32) {
        while self.mode_freqs.len() < Mode::ALL.len() {
            let next = Mode::ALL[self.mode_freqs.len()];
            self.mode_freqs.push(next.default_freq());
        }
        self.mode_freqs[m.index()] = f;
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            mode: Mode::Psk31,
            freq: 1000.0,
            my_call: String::new(),
            my_name: String::new(),
            my_qth: String::new(),
            his_call: String::new(),
            input: String::new(),
            output: String::new(),
            monitor: true,
            monitor_dev: String::new(),
            monitor_vol: 1.0,
            tx_level: 0.3,
            rig: RigCfg::default(),
            olivia: olivia::Config::default(),
            rtty: rtty::Config::default(),
            psk_speed: 1,
            psk_qpsk: false,
            psk_robust: false,
            cw_wpm: 20,
            squelch_db: crate::browser::DEFAULT_SQUELCH_DB,
            cw_squelch_db: cw::DEFAULT_SQUELCH_DB,
            mfsk: mfsk::Config::default(),
            domino: dominoex::Config::default(),
            thor: thor::Config::default(),
            packet: packet::Config::default(),
            throb: throb::Config::default(),
            fsq: fsq::Config::default(),
            split: false,
            tx_freq: 0.0,
            sections: Sections::default(),
            mode_freqs: Vec::new(),
            contestia: olivia::Config::contestia_default(),
            afc: true,
            floor_db: -95.0,
            ceil_db: -35.0,
            macros: vec![
                ("CQ".into(), "CQ CQ CQ de {MYCALL} {MYCALL} {MYCALL} pse k\n".into()),
                ("Answer".into(), "{CALL} de {MYCALL} {MYCALL} k\n".into()),
                (
                    "Exchange".into(),
                    "{CALL} de {MYCALL} - tnx for the call. ur RST 599 599. name is {MYNAME}, QTH {MYQTH}. btu {CALL} de {MYCALL} k\n".into(),
                ),
                ("BTU".into(), "{CALL} de {MYCALL} k\n".into()),
                ("73".into(), "{CALL} de {MYCALL} - tnx for the QSO, 73 and all the best. sk\n".into()),
            ],
        }
    }
}

/// `--demo`: loops two synthetic PSK31 signals plus noise so the UI can be shown without a radio.
struct Demo {
    buf: Vec<f32>,
    pos: f64,
    last: std::time::Instant,
}

impl Demo {
    fn new() -> Self {
        let a = psk31::Modulator::new(1, 1000.0)
            .transmit_text("CQ CQ CQ de W1AW W1AW W1AW pse k\nCQ CQ CQ de W1AW W1AW W1AW pse k\n", 0.30);
        let b = psk31::Modulator::new(1, 1650.0)
            .transmit_text("W1AW de K1ABC K1ABC ur 599 599 in Ohio, name John. btu\n", 0.12);
        let n = a.len().max(b.len()) + 16_000;
        let mut seed = 99u32;
        let buf = (0..n)
            .map(|i| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let noise = ((seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5) * 0.02;
                a.get(i).copied().unwrap_or(0.0) + b.get(i).copied().unwrap_or(0.0) + noise
            })
            .collect();
        Self { buf, pos: 0.0, last: std::time::Instant::now() }
    }

    fn pull(&mut self) -> Vec<f32> {
        let dt = self.last.elapsed().as_secs_f64();
        self.last = std::time::Instant::now();
        let n = (dt * 8000.0) as usize;
        let out = (0..n).map(|i| self.buf[(self.pos as usize + i) % self.buf.len()]).collect();
        self.pos = (self.pos + n as f64) % self.buf.len() as f64;
        out
    }
}

#[derive(PartialEq, Clone, Copy)]
enum Kind {
    Rx,
    Tx,
}

pub struct App {
    s: Settings,
    /// when settings were last written to disk
    last_persist: std::time::Instant,
    audio: Audio,
    in_devs: Vec<String>,
    out_devs: Vec<String>,
    wf: Waterfall,
    tex: Option<TextureHandle>,
    psk: psk31::Demodulator,
    rtty: rtty::Demodulator,
    olivia: olivia::Demodulator,
    contestia: olivia::Demodulator,
    cw: cw::Demodulator,
    mfsk: mfsk::Demodulator,
    domino: dominoex::Demodulator,
    thor: thor::Demodulator,
    packet: packet::Demodulator,
    throb: throb::Demodulator,
    navtex: navtex::Demodulator,
    ifkp: ifkp::Demodulator,
    fsq: fsq::Demodulator,
    settings_open: bool,
    logbook: Logbook,
    browser: Browser,
    /// the Log QSO dialog, while it is open
    qso_draft: Option<Qso>,
    log_open: bool,
    /// screenshot helper: open the Log QSO dialog once (`--demo --log-dialog`)
    shot_log_dialog: bool,
    settings_tab: usize,
    rf_edit: Held,
    tune_edit: Held,
    log: Vec<(Kind, String)>,
    tx_text: String,
    transmitting: bool,
    /// a CW message is being sent by the radio's own keyer until this moment
    cwx_until: Option<Instant>,
    level: f32,
    rig: Option<Rig>,
    rig_ports: Vec<String>,
    found: Arc<Mutex<Option<Result<Vec<Found>, String>>>>,
    scanning: bool,
    /// a LAN search was started by the app itself (not the button): connect when it finds the radio
    auto_pending: bool,
    auto_scanned: bool,
    ptt_on: bool,
    test_ptt: bool,
    notice: Option<String>,
    demo: Option<Demo>,
    /// received audio being recorded to a WAV file (8 kHz), and where the last one went
    recording: Option<Vec<f32>>,
    logo: Option<egui::TextureHandle>,
    rec_note: String,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        setup_style(&cc.egui_ctx);
        let demo = std::env::args().any(|a| a == "--demo");
        let mut s: Settings = if demo { Settings::default() } else { cc.storage.and_then(|st| eframe::get_value(st, "settings")).unwrap_or_default() };
        if demo {
            s.my_call = "W1AW".into();
            s.his_call = "K1ABC".into();
            s.my_name = "Hiram".into();
            s.rig.method = Method::None; // no radio in demo mode...
            if std::env::args().any(|a| a == "--fake-flex") {
                // ...unless pointed at examples/fake_flex.rs
                s.rig = RigCfg { method: Method::Flex, addr: "127.0.0.1:4992".into(), net_audio: false, ..RigCfg::default() };
            }
            if std::env::args().any(|a| a == "--split") {
                s.split = true;
                s.tx_freq = 1650.0;
            }
            s.floor_db = -105.0;
            s.ceil_db = -35.0;
            // screenshot helpers: `--mode rtty|olivia`, `--settings-window`
            let args: Vec<String> = std::env::args().collect();
            if let Some(m) = args.iter().position(|a| a == "--mode").and_then(|i| args.get(i + 1)) {
                s.mode = match m.as_str() {
                    "rtty" => Mode::Rtty,
                    "olivia" => Mode::Olivia,
                    "contestia" => Mode::Contestia,
                    "cw" => Mode::Cw,
                    "mfsk" => Mode::Mfsk,
                    "domino" | "dominoex" => Mode::Domino,
                    "thor" => Mode::Thor,
                    "packet" => Mode::Packet,
                    "throb" => Mode::Throb,
                    "navtex" | "sitor" => Mode::Navtex,
                    "ifkp" => Mode::Ifkp,
                    "fsq" => Mode::Fsq,
                    _ => Mode::Psk31,
                };
                s.freq = s.freq_for(s.mode);
            }
        }
        let mut audio = Audio::new();
        audio.open_input(&s.input);
        audio.open_output(&s.output);
        audio.open_monitor(s.monitor, &s.monitor_dev);
        let mut psk = psk31::make_demod(s.psk_kind(), s.psk_speed, s.freq);
        psk.set_afc(s.afc);
        let rig = (s.rig.ready() && s.rig.auto_connect).then(|| {
            let net = s.rig.method == Method::Flex && s.rig.net_audio;
            audio.set_net(net, &s.input, &s.output);
            Rig::start(s.rig.clone(), net.then(|| audio.io()))
        });
        Self {
            demo: demo.then(Demo::new),
            recording: None,
            logo: None,
            rec_note: String::new(),
            rig,
            found: Arc::new(Mutex::new(None)),
            scanning: false,
            auto_pending: false,
            auto_scanned: false,
            last_persist: std::time::Instant::now(),
            rig_ports: rig::list_ports(),
            ptt_on: false,
            test_ptt: false,
            notice: None,
            rtty: rtty::Demodulator::new(s.rtty, s.freq),
            olivia: olivia::Demodulator::new(s.olivia, s.freq),
            contestia: olivia::Demodulator::new(s.contestia, s.freq),
            cw: cw::Demodulator::new(s.cw_wpm, s.freq),
            mfsk: mfsk::Demodulator::new(s.mfsk, s.freq),
            domino: dominoex::Demodulator::new(s.domino, s.freq),
            thor: thor::Demodulator::new(s.thor, s.freq),
            packet: packet::Demodulator::new(s.packet, s.freq),
            throb: throb::Demodulator::new(s.throb, s.freq),
            navtex: navtex::Demodulator::new(s.freq),
            ifkp: ifkp::Demodulator::new(s.freq),
            fsq: fsq::Demodulator::new(s.fsq, s.freq),
            settings_open: demo && std::env::args().any(|a| a == "--settings-window"),
            browser: Browser::new(),
            logbook: Logbook::open(if demo { None } else { Some(dirs_dir().join("digirs-log.adi")) }),
            qso_draft: None,
            log_open: false,
            shot_log_dialog: demo && std::env::args().any(|a| a == "--log-dialog"),
            settings_tab: 0,
            rf_edit: None,
            tune_edit: None,
            psk,
            audio,
            in_devs: audio::input_devices(),
            out_devs: audio::output_devices(),
            wf: Waterfall::new(),
            tex: None,
            log: Vec::new(),
            tx_text: String::new(),
            transmitting: false,
            cwx_until: None,
            level: 0.0,
            s,
        }
    }

    /// Label of a mode with its current speed, e.g. "BPSK63" or "RTTY 45".
    fn mode_label(&self, m: Mode) -> String {
        match m {
            Mode::Psk31 => psk31::kind_name(self.s.psk_kind(), self.s.psk_speed),
            Mode::Rtty => format!("RTTY {}", self.s.rtty.baud as u32),
            Mode::Mfsk => self.s.mfsk.spec().name.to_string(),
            Mode::Domino => self.s.domino.spec().name.to_string(),
            Mode::Thor => self.s.thor.spec().name.to_string(),
            Mode::Packet => self.s.packet.name().to_string(),
            Mode::Throb => self.s.throb.spec().name.to_string(),
            Mode::Navtex => "NAVTEX / SITOR-B".to_string(),
            Mode::Ifkp => "IFKP".to_string(),
            Mode::Fsq => self.s.fsq.name().to_string(),
            _ => m.label().to_string(),
        }
    }

    /// Write the settings to disk within a couple of seconds of any change, so a crash or kill loses nothing.
    fn persist_settings(&mut self, frame: &mut eframe::Frame) {
        if self.demo.is_some() || self.last_persist.elapsed() < Duration::from_secs(2) {
            return;
        }
        self.last_persist = std::time::Instant::now();
        if let Some(st) = frame.storage_mut() {
            let before = st.get_string("settings");
            eframe::set_value(st, "settings", &self.s);
            if st.get_string("settings") != before {
                st.flush();
            }
        }
    }

    fn select_mode(&mut self, m: Mode) {
        if m != self.s.mode {
            self.s.set_freq_for(self.s.mode, self.s.freq);
            self.s.mode = m;
            self.log.clear(); // text from the previous mode is meaningless in the new one
            let f = self.s.freq_for(m);
            self.set_freq(f);
            if self.s.split {
                self.s.tx_freq = self.s.freq; // each mode has its own frequency: start the new one unsplit
            }
        }
    }

    /// Controls for one mode's settings. Used both by the side-panel Mode card (current mode) and by the
    /// settings window (any mode). `scope` keeps widget ids apart when both are on screen.
    fn mode_controls(&mut self, ui: &mut egui::Ui, m: Mode, scope: &str, with_freq: bool) {
        if with_freq {
            let mut f = if m == self.s.mode { self.s.freq } else { self.s.freq_for(m) };
            if ui.add(egui::Slider::new(&mut f, 200.0..=2800.0).text("Audio Hz")).changed() {
                if m == self.s.mode {
                    self.set_freq(f);
                } else {
                    self.s.set_freq_for(m, f.round());
                }
            }
        }
        match m {
            Mode::Psk31 => {
                let cur = (self.s.psk_speed, self.s.psk_kind());
                let (mut sp, mut kind) = cur;
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut kind, 0u8, "BPSK");
                    ui.selectable_value(&mut kind, 1u8, "QPSK");
                    ui.selectable_value(&mut kind, 2u8, "PSKR");
                });
                if kind != cur.1 {
                    sp = psk31::fit_speed(kind, sp);
                }
                egui::ComboBox::from_id_source((scope, "psk_speed"))
                    .selected_text(format!("{} ({:.0} baud)", psk31::kind_name(kind, sp), psk31::baud(sp)))
                    .show_ui(ui, |ui| {
                        for &v in psk31::speeds_for(kind) {
                            ui.selectable_value(&mut sp, v, psk31::kind_name(kind, v));
                        }
                    });
                if (sp, kind) != cur {
                    self.s.psk_speed = sp;
                    self.s.psk_qpsk = kind == 1;
                    self.s.psk_robust = kind == 2;
                    self.psk = psk31::make_demod(kind, sp, self.s.freq);
                    self.psk.set_afc(self.s.afc);
                }
                if ui.checkbox(&mut self.s.afc, "AFC (follows drifting signals)").changed() {
                    self.psk.set_afc(self.s.afc);
                }
                ui.label(
                    RichText::new(match self.s.psk_kind() {
                        1 => "QPSK adds error correction (a few dB better than BPSK at the same speed) but needs correct tuning.",
                        2 => "PSKR: BPSK with strong error correction and interleaving. Slower to start (it needs a moment to fill its buffers) but copes with noise and fading far better than plain BPSK.",
                        _ => "One carrier; faster speeds need a stronger, cleaner signal.",
                    })
                    .small()
                    .weak(),
                );
            }
            Mode::Rtty => {
                let cur = self.s.rtty;
                let mut cfg = cur;
                egui::ComboBox::from_id_source((scope, "rtty_baud"))
                    .selected_text(format!("{} baud", cfg.baud))
                    .show_ui(ui, |ui| {
                        for b in rtty::BAUDS {
                            ui.selectable_value(&mut cfg.baud, b, format!("{b}"));
                        }
                    });
                egui::ComboBox::from_id_source((scope, "rtty_shift"))
                    .selected_text(format!("{} Hz shift", cfg.shift))
                    .show_ui(ui, |ui| {
                        for sh in rtty::SHIFTS {
                            ui.selectable_value(&mut cfg.shift, sh, format!("{sh}"));
                        }
                    });
                ui.checkbox(&mut cfg.auto, "Auto-detect polarity (receive)");
                let label = if cfg.auto { "Reverse (TX, and RX start)" } else { "Reverse (swap mark/space)" };
                ui.checkbox(&mut cfg.reverse, label);
                if cfg.auto && self.rtty.locked() {
                    let txt = if self.rtty.reversed() { "Receiving reversed (swapped mark/space)" } else { "Receiving normal polarity" };
                    ui.label(RichText::new(txt).small().weak());
                }
                if cfg != cur {
                    self.s.rtty = cfg;
                    self.rtty = rtty::Demodulator::new(cfg, self.s.freq);
                }
                ui.label(RichText::new("Amateur RTTY is normally 45.45 baud / 170 Hz.").small().weak());
            }
            Mode::Cw => {
                let cur = self.s.cw_wpm;
                let mut w = cur;
                ui.add(egui::Slider::new(&mut w, cw::MIN_WPM..=cw::MAX_WPM).text("WPM (send)"));
                if w != cur {
                    self.s.cw_wpm = w;
                }
                ui.label(RichText::new("Sending speed. Receiving follows the other station's speed by itself.").small().weak());
                ui.add(egui::Slider::new(&mut self.s.cw_squelch_db, 10.0..=40.0).suffix(" dB").fixed_decimals(0).text("Squelch"))
                    .on_hover_text("Nothing is decoded until the signal is this far above plain noise. Raise it if static prints stray letters; lower it for weak stations.");
                ui.label(RichText::new("Static prints nothing; a keyed signal opens the squelch.").small().weak());
            }
            Mode::Fsq => {
                let cur = self.s.fsq;
                let mut cfg = cur;
                egui::ComboBox::from_id_source((scope, "fsq_speed"))
                    .selected_text(fsq::SPEEDS[cfg.index].0)
                    .show_ui(ui, |ui| {
                        for (i, sp) in fsq::SPEEDS.iter().enumerate() {
                            ui.selectable_value(&mut cfg.index, i, sp.0);
                        }
                    });
                if cfg != cur {
                    self.s.fsq = cfg;
                    self.fsq = fsq::Demodulator::new(cfg, self.s.freq);
                }
                let c = self.s.fsq;
                ui.label(
                    RichText::new(format!("{}: {:.1} baud, {:.0} Hz wide. Plain chat only (no directed commands or pictures). Messages carry your callsign from Station settings.", c.name(), c.baud(), c.bandwidth()))
                        .small()
                        .weak(),
                );
            }
            Mode::Ifkp => {
                ui.label(
                    RichText::new(format!(
                        "33 tones, {:.1} baud, {:.0} Hz wide. Text only (no pictures). Sent text starts with a short idle lead-in.",
                        ifkp::baud(),
                        ifkp::bandwidth()
                    ))
                    .small()
                    .weak(),
                );
            }
            Mode::Navtex => {
                ui.label(
                    RichText::new("100 baud, 170 Hz shift, CCIR-476 with every character sent twice (forward error correction). Marked tone is the upper one: use USB with the dial at the signal's lower tone minus the offset, or the center-frequency marker on the pair of tones.")
                        .small()
                        .weak(),
                );
            }
            Mode::Throb => {
                let cur = self.s.throb;
                let mut cfg = cur;
                egui::ComboBox::from_id_source((scope, "throb_variant"))
                    .selected_text(throb::SPECS[cfg.index].name)
                    .show_ui(ui, |ui| {
                        for (i, sp) in throb::SPECS.iter().enumerate() {
                            ui.selectable_value(&mut cfg.index, i, sp.name);
                        }
                    });
                if cfg != cur {
                    self.s.throb = cfg;
                    self.throb = throb::Demodulator::new(cfg, self.s.freq);
                }
                let c = self.s.throb;
                ui.label(
                    RichText::new(format!(
                        "{}: {:.1} symbols/s, {:.0} Hz wide. Very slow. Upper case only. Tune to within about 1 Hz of the other station.",
                        c.spec().name,
                        c.symbols_per_second(),
                        c.bandwidth()
                    ))
                    .small()
                    .weak(),
                );
            }
            Mode::Packet => {
                let cur = self.s.packet;
                let mut cfg = cur;
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut cfg.vhf, true, "1200 baud");
                    ui.selectable_value(&mut cfg.vhf, false, "300 baud");
                });
                if cfg != cur {
                    self.s.packet = cfg;
                    self.packet = packet::Demodulator::new(cfg, self.s.freq);
                }
                ui.label(
                    RichText::new(format!(
                        "AX.25 UI frames over AFSK, {:.0} Hz shift. Send as SOURCE>DEST,VIA:text (APRS style); without that header the frame goes from your callsign to CQ. Center the pair of tones on the waterfall marker.",
                        self.s.packet.shift()
                    ))
                    .small()
                    .weak(),
                );
            }
            Mode::Thor => {
                let cur = self.s.thor;
                let mut cfg = cur;
                egui::ComboBox::from_id_source((scope, "thor_variant"))
                    .selected_text(thor::SPECS[cfg.index].name)
                    .show_ui(ui, |ui| {
                        for (i, sp) in thor::SPECS.iter().enumerate() {
                            ui.selectable_value(&mut cfg.index, i, sp.name);
                        }
                    });
                if cfg != cur {
                    self.s.thor = cfg;
                    self.thor = thor::Demodulator::new(cfg, self.s.freq);
                }
                let c = self.s.thor;
                ui.label(
                    RichText::new(format!(
                        "{}: {} tones, {:.1} Hz apart, {:.0} Hz wide, {:.1} baud, ~{:.1} chars/s, with error correction. Both stations must use the same variant.",
                        c.spec().name,
                        crate::ifk::NUMTONES,
                        c.tone_spacing(),
                        c.bandwidth(),
                        c.baud(),
                        c.chars_per_second()
                    ))
                    .small()
                    .weak(),
                );
            }
            Mode::Domino => {
                let cur = self.s.domino;
                let mut cfg = cur;
                egui::ComboBox::from_id_source((scope, "domino_variant"))
                    .selected_text(dominoex::SPECS[cfg.index].name)
                    .show_ui(ui, |ui| {
                        for (i, sp) in dominoex::SPECS.iter().enumerate() {
                            ui.selectable_value(&mut cfg.index, i, sp.name);
                        }
                    });
                if cfg != cur {
                    self.s.domino = cfg;
                    self.domino = dominoex::Demodulator::new(cfg, self.s.freq);
                }
                let c = self.s.domino;
                ui.label(
                    RichText::new(format!(
                        "{}: {} tones, {:.1} Hz apart, {:.0} Hz wide, {:.1} baud, ~{:.1} chars/s. Tuning does not need to be exact: DominoEX sends tone steps.",
                        c.spec().name,
                        crate::ifk::NUMTONES,
                        c.tone_spacing(),
                        c.bandwidth(),
                        c.baud(),
                        c.chars_per_second()
                    ))
                    .small()
                    .weak(),
                );
            }
            Mode::Mfsk => {
                let cur = self.s.mfsk;
                let mut cfg = cur;
                egui::ComboBox::from_id_source((scope, "mfsk_variant"))
                    .selected_text(mfsk::SPECS[cfg.index].name)
                    .show_ui(ui, |ui| {
                        for (i, sp) in mfsk::SPECS.iter().enumerate() {
                            ui.selectable_value(&mut cfg.index, i, sp.name);
                        }
                    });
                if cfg != cur {
                    self.s.mfsk = cfg;
                    self.mfsk = mfsk::Demodulator::new(cfg, self.s.freq);
                }
                let c = self.s.mfsk;
                ui.label(
                    RichText::new(format!(
                        "{}: {} tones, {:.1} Hz apart, {:.0} Hz wide, ~{:.1} chars/s. Both stations must use the same variant, tuned to within a few Hz.",
                        c.spec().name,
                        c.spec().numtones,
                        c.tone_spacing(),
                        c.bandwidth(),
                        c.chars_per_second()
                    ))
                    .small()
                    .weak(),
                );
            }
            Mode::Olivia | Mode::Contestia => {
                let contestia = m == Mode::Contestia;
                let cur = if contestia { self.s.contestia } else { self.s.olivia };
                let mut cfg = cur;
                egui::ComboBox::from_id_source((scope, "olivia_tones"))
                    .selected_text(format!("{} tones", cfg.tones))
                    .show_ui(ui, |ui| {
                        for t in [4usize, 8, 16, 32, 64, 128, 256] {
                            ui.selectable_value(&mut cfg.tones, t, t.to_string());
                        }
                    });
                egui::ComboBox::from_id_source((scope, "olivia_bw"))
                    .selected_text(format!("{} Hz bandwidth", cfg.bandwidth))
                    .show_ui(ui, |ui| {
                        for b in [125usize, 250, 500, 1000, 2000] {
                            ui.selectable_value(&mut cfg.bandwidth, b, b.to_string());
                        }
                    });
                if cfg != cur {
                    let cfg = cfg.normalized();
                    if contestia {
                        self.s.contestia = cfg;
                        self.contestia = olivia::Demodulator::new(cfg, self.s.freq);
                    } else {
                        self.s.olivia = cfg;
                        self.olivia = olivia::Demodulator::new(cfg, self.s.freq);
                    }
                }
                let c = if contestia { self.s.contestia } else { self.s.olivia };
                ui.label(
                    RichText::new(format!(
                        "{} {}/{}: {:.1} baud, ~{:.1} chars/s. Both stations must use the same tones/bandwidth.{}",
                        m.label(),
                        c.tones,
                        c.bandwidth,
                        c.baud(),
                        c.chars_per_second(),
                        if contestia { " Upper-case letters, digits and basic punctuation only." } else { "" }
                    ))
                    .small()
                    .weak(),
                );
            }
        }
    }

    /// Audio frequency we transmit on: the receive frequency, unless split is on.
    fn tx_hz(&self) -> f32 {
        self.s.tx_hz()
    }

    fn set_split(&mut self, on: bool) {
        if on && !self.s.split {
            self.s.tx_freq = self.s.freq;
        }
        self.s.split = on;
    }

    fn set_tx_freq(&mut self, f: f32) {
        self.s.tx_freq = f.clamp(200.0, MAX_HZ - 200.0).round();
        self.s.split = true;
    }

    fn set_freq(&mut self, f: f32) {
        self.s.freq = f.clamp(200.0, MAX_HZ - 200.0).round();
        self.s.set_freq_for(self.s.mode, self.s.freq);
        self.psk.set_freq(self.s.freq);
        self.rtty.set_freq(self.s.freq);
        self.olivia.set_freq(self.s.freq);
        self.contestia.set_freq(self.s.freq);
        self.cw.set_freq(self.s.freq);
        self.mfsk.set_freq(self.s.freq);
        self.domino.set_freq(self.s.freq);
        self.thor.set_freq(self.s.freq);
        self.packet.set_freq(self.s.freq);
        self.throb.set_freq(self.s.freq);
        self.navtex.set_freq(self.s.freq);
        self.ifkp.set_freq(self.s.freq);
        self.fsq.set_freq(self.s.freq);
    }

    fn append(&mut self, kind: Kind, text: &str) {
        if text.is_empty() {
            return;
        }
        match self.log.last_mut() {
            Some((k, t)) if *k == kind => t.push_str(text),
            _ => self.log.push((kind, text.to_string())),
        }
        let total: usize = self.log.iter().map(|(_, t)| t.len()).sum();
        if total > 40_000 {
            self.log.remove(0);
        }
    }

    fn expand(&self, t: &str) -> String {
        t.replace("{MYCALL}", &self.s.my_call.to_uppercase())
            .replace("{CALL}", &self.s.his_call.to_uppercase())
            .replace("{MYNAME}", &self.s.my_name)
            .replace("{MYQTH}", &self.s.my_qth)
            .replace("{UTC}", &{
                let (_, _, _, h, mi, _) = utc_now();
                format!("{h:02}{mi:02}Z")
            })
            .replace("{DATE}", &{
                let (y, m, d, ..) = utc_now();
                format!("{y:04}-{m:02}-{d:02}")
            })
            .replace("{FREQ}", &match self.rig.as_ref().and_then(|r| r.status().freq_hz) {
                Some(f) => format!("{:.3} MHz", (f as f64 + self.s.freq as f64) / 1e6),
                None => format!("{:.0} Hz", self.s.freq),
            })
    }

    /// ADIF (MODE, SUBMODE) for the current mode, plus DigiRS's own name for it.
    fn adif_mode(&self) -> (String, String, String) {
        let squash = |n: &str| n.replace(' ', "").to_uppercase();
        let app = self.mode_label(self.s.mode);
        let (mode, sub): (&str, String) = match self.s.mode {
            Mode::Psk31 => {
                let n = psk31::kind_name(self.s.psk_kind(), self.s.psk_speed);
                ("PSK", n.strip_prefix('B').map(|x| x.to_string()).unwrap_or(n))
            }
            Mode::Rtty => ("RTTY", String::new()),
            Mode::Cw => ("CW", String::new()),
            Mode::Olivia => {
                let c = self.s.olivia;
                let n = format!("OLIVIA {}/{}", c.tones, c.bandwidth);
                const OK: [&str; 7] = ["OLIVIA 4/125", "OLIVIA 4/250", "OLIVIA 8/250", "OLIVIA 8/500", "OLIVIA 16/500", "OLIVIA 16/1000", "OLIVIA 32/1000"];
                ("OLIVIA", if OK.contains(&n.as_str()) { n } else { String::new() })
            }
            Mode::Contestia => ("CONTESTI", String::new()),
            Mode::Mfsk => ("MFSK", self.s.mfsk.spec().name.to_string()),
            Mode::Domino => {
                let n = self.s.domino.spec().name;
                ("DOMINO", if n.ends_with("Micro") { "DOM-M".to_string() } else { format!("DOM{}", n.rsplit(' ').next().unwrap_or("")) })
            }
            Mode::Thor => {
                let n = self.s.thor.spec().name;
                ("THOR", if n.ends_with("Micro") { "THOR-M".to_string() } else { squash(n) })
            }
            Mode::Throb => {
                let n = self.s.throb.spec().name;
                ("THRB", if n.starts_with("ThrobX") { format!("THRBX{}", n.rsplit(' ').next().unwrap_or("")) } else { squash(n) })
            }
            Mode::Navtex => ("TOR", "NAVTEX".to_string()),
            Mode::Packet => ("PKT", String::new()),
            Mode::Fsq => ("MFSK", "FSQCALL".to_string()),
            Mode::Ifkp => ("MFSK", String::new()),
        };
        (mode.to_string(), sub, app)
    }

    /// Fill a new QSO from what the app already knows.
    fn new_qso_draft(&self) -> Qso {
        let (y, mo, d, h, mi, sec) = utc_now();
        let (mode, submode, app_mode) = self.adif_mode();
        // Dial frequency plus the audio offset (minus it on lower sideband), when a radio is connected.
        let rf_hz = self.rig.as_ref().and_then(|r| {
            let st = r.status();
            let dial = st.freq_hz? as f64;
            let lsb = st.flex.as_ref().and_then(|f| f.main_slice().map(|sl| sl.mode.to_uppercase().contains("DIGL") || sl.mode.to_uppercase() == "LSB")).unwrap_or(false);
            Some(if lsb { dial - self.s.freq as f64 } else { dial + self.s.freq as f64 })
        });
        let (freq_mhz, band) = match rf_hz {
            Some(f) => (format!("{:.6}", f / 1e6), qsolog::band_for(f / 1e6).to_string()),
            None => (String::new(), String::new()),
        };
        let rst = "599";
        Qso {
            date: format!("{y:04}{mo:02}{d:02}"),
            time_on: format!("{h:02}{mi:02}{sec:02}"),
            call: self.s.his_call.trim().to_uppercase(),
            freq_mhz,
            band,
            mode,
            submode,
            app_mode,
            rst_sent: rst.into(),
            rst_rcvd: rst.into(),
            name: String::new(),
            qth: String::new(),
            comment: String::new(),
            station_call: self.s.my_call.trim().to_uppercase(),
        }
    }

    /// The most recent callsign-looking word in the received text (not our own).
    fn last_heard_call(&self) -> Option<String> {
        let mine = self.s.my_call.to_uppercase();
        let rx: String = self.log.iter().filter(|(k, _)| *k == Kind::Rx).map(|(_, t)| t.as_str()).collect::<Vec<_>>().join(" ");
        // a word still arriving (no space after it yet) may be cut short, so skip it
        let words = if rx.ends_with(|c: char| c.is_whitespace()) { rx.as_str() } else { rx.rsplit_once(|c: char| c.is_whitespace()).map(|x| x.0).unwrap_or("") };
        words
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '/'))
            .rev()
            .map(|w| w.to_uppercase())
            .find(|w| w != &mine && looks_like_call(w))
    }

    fn start_rig(&mut self) {
        let net = self.s.rig.method == Method::Flex && self.s.rig.net_audio;
        self.audio.set_net(net, &self.s.input, &self.s.output);
        self.rig = Some(Rig::start(self.s.rig.clone(), net.then(|| self.audio.io())));
    }

    /// Drop the rig first (that un-keys the radio and stops network audio), then bring the sound card back.
    fn stop_rig(&mut self) {
        self.rig = None;
        self.ptt_on = false;
        self.audio.set_net(false, &self.s.input, &self.s.output);
    }

    /// Stop sending: drop queued audio, and empty the radio's CW buffer if its keyer is sending.
    fn abort_tx(&mut self) {
        self.audio.tx.lock().unwrap().clear();
        if self.cwx_until.take().is_some() {
            if let Some(r) = &self.rig {
                r.flex("cwx clear");
            }
        }
    }

    fn start_tx(&mut self, text: &str) {
        let text = self.expand(text);
        if text.trim().is_empty() || !self.audio.output_ok() {
            return;
        }
        if self.test_ptt {
            return;
        }
        // A Flex slice in CW mode keys itself from its own keyer and ignores audio: hand it the text instead
        if self.s.mode == Mode::Cw && self.s.rig.method == Method::Flex {
            let st = self.rig.as_ref().map(|r| r.status());
            let cw_slice = st
                .as_ref()
                .and_then(|s| s.flex.as_ref())
                .and_then(|f| f.main_slice().map(|sl| sl.mode.eq_ignore_ascii_case("CW")))
                .unwrap_or(false);
            if st.as_ref().map(|s| s.connected).unwrap_or(false) && cw_slice {
                let cmds = cwx_commands(&text, self.s.cw_wpm);
                if cmds.is_empty() {
                    return;
                }
                for c in cmds {
                    self.rig.as_ref().unwrap().flex(c);
                }
                let secs = cw::Modulator::new(self.s.cw_wpm, 700.0).transmit_text(&text, 0.1).len() as f32 / 8000.0;
                self.cwx_until = Some(Instant::now() + Duration::from_secs_f32(secs + 0.6));
                self.notice = None;
                self.append(Kind::Tx, &text);
                self.transmitting = true;
                return;
            }
        }
        let txf = self.tx_hz();
        let mut audio = match self.s.mode {
            Mode::Psk31 => psk31::make_mod(self.s.psk_kind(), self.s.psk_speed, txf).transmit_text(&text, self.s.tx_level),
            Mode::Rtty => rtty::Modulator::new(self.s.rtty, txf).transmit_text(&text, self.s.tx_level),
            Mode::Olivia => olivia::Modulator::new(self.s.olivia, txf).transmit_text(&text, self.s.tx_level, 1),
            Mode::Contestia => olivia::Modulator::new(self.s.contestia, txf).transmit_text(&text, self.s.tx_level, 1),
            Mode::Cw => cw::Modulator::new(self.s.cw_wpm, txf).transmit_text(&text, self.s.tx_level),
            Mode::Mfsk => mfsk::Modulator::new(self.s.mfsk, txf).transmit_text(&text, self.s.tx_level),
            Mode::Domino => dominoex::Modulator::new(self.s.domino, txf).transmit_text(&text, self.s.tx_level),
            Mode::Thor => thor::Modulator::new(self.s.thor, txf).transmit_text(&text, self.s.tx_level),
            Mode::Fsq => fsq::Modulator::new(self.s.fsq, txf, &self.s.my_call).transmit_text(&text, self.s.tx_level),
            Mode::Ifkp => ifkp::Modulator::new(txf).transmit_text(&text, self.s.tx_level),
            Mode::Navtex => navtex::Modulator::new(txf).transmit_text(&text, self.s.tx_level),
            Mode::Throb => throb::Modulator::new(self.s.throb, txf).transmit_text(&text, self.s.tx_level),
            Mode::Packet => packet::Modulator::new(self.s.packet, txf, &self.s.my_call).transmit_text(&text, self.s.tx_level),
        };
        if self.s.rig.method != Method::None {
            let st = self.rig.as_ref().map(|r| r.status());
            if !st.as_ref().map(|s| s.connected).unwrap_or(false) {
                self.notice = Some("Radio is not connected: connect it in the Radio card, or set PTT to None (VOX).".into());
                return;
            }
            if self.audio.net && !st.and_then(|s| s.net).map(|n| n.ready).unwrap_or(false) {
                self.notice = Some("Network audio is not ready yet (DAX streams are still being created). Open a slice and wait a moment.".into());
                return;
            }
            // key the radio first; silence before and after keeps audio inside the keyed window
            self.rig.as_ref().unwrap().ptt(true);
            self.ptt_on = true;
            let lead = (self.s.rig.lead_ms as usize) * 8;
            let tail = (self.s.rig.tail_ms as usize) * 8;
            audio.splice(0..0, std::iter::repeat(0.0).take(lead));
            audio.extend(std::iter::repeat(0.0).take(tail));
        }
        self.notice = None;
        self.audio.tx.lock().unwrap().extend(audio);
        self.append(Kind::Tx, &text);
        self.transmitting = true;
    }

    fn process_audio(&mut self) {
        let mut samples: Vec<f32> = std::mem::take(&mut *self.audio.rx.lock().unwrap());
        if let Some(d) = &mut self.demo {
            samples = d.pull();
        }
        if let Some(r) = &mut self.recording {
            if r.len() < 8000 * 600 {
                r.extend_from_slice(&samples);
            }
        }
        if !self.transmitting {
            self.audio.monitor(&samples, self.s.monitor_vol * 4.0);
        }
        let peak = samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        self.level = (self.level * 0.9).max(peak);
        let (floor, ceil) = (self.s.floor_db, self.s.ceil_db);
        self.wf.feed(&samples, floor, ceil);
        {
            // list the carriers on the waterfall; in the PSK modes also decode each one
            let how = if !self.s.sections.signals || self.transmitting {
                Decode::Off
            } else {
                match self.s.mode {
                    Mode::Psk31 => Decode::Psk(self.s.psk_kind(), self.s.psk_speed),
                    Mode::Cw => Decode::Cw(self.s.cw_wpm),
                    Mode::Rtty => Decode::Rtty(self.s.rtty),
                    _ => Decode::Off,
                }
            };
            self.browser.scanner.min_snr = self.s.squelch_db;
        self.browser.cw_squelch_db = self.s.cw_squelch_db;
        self.cw.squelch_db = self.s.cw_squelch_db;
        self.browser.update(&self.wf.last_row_db, &samples, how, std::time::Instant::now());
        }

        if self.cwx_until.map_or(false, |t| Instant::now() >= t) {
            self.cwx_until = None;
        }
        let tx_busy = !self.audio.tx.lock().unwrap().is_empty() || self.cwx_until.is_some();
        if self.transmitting && !tx_busy {
            self.transmitting = false;
        }
        if self.ptt_on && !tx_busy {
            if let Some(r) = &self.rig {
                r.ptt(false);
            }
            self.ptt_on = false;
        }
        if !self.transmitting {
            let mut out = String::new();
            match self.s.mode {
                Mode::Psk31 => self.psk.process(&samples, &mut out),
                Mode::Rtty => self.rtty.process(&samples, &mut out),
                Mode::Olivia => self.olivia.process(&samples, &mut out),
                Mode::Contestia => self.contestia.process(&samples, &mut out),
                Mode::Cw => self.cw.process(&samples, &mut out),
                Mode::Mfsk => self.mfsk.process(&samples, &mut out),
                Mode::Domino => self.domino.process(&samples, &mut out),
                Mode::Thor => self.thor.process(&samples, &mut out),
                Mode::Packet => self.packet.process(&samples, &mut out),
                Mode::Throb => self.throb.process(&samples, &mut out),
                Mode::Navtex => self.navtex.process(&samples, &mut out),
                Mode::Ifkp => self.ifkp.process(&samples, &mut out),
                Mode::Fsq => self.fsq.process(&samples, &mut out),
            }
            self.append(Kind::Rx, &out);
        }
    }
}

impl eframe::App for App {
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        if self.demo.is_some() {
            return; // never overwrite real settings from demo mode
        }
        eframe::set_value(storage, "settings", &self.s);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.audio.tx.lock().unwrap().clear();
        self.rig = None; // Drop un-keys the radio and removes the DAX streams
    }

    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.persist_settings(frame);
        if std::mem::take(&mut self.shot_log_dialog) {
            self.qso_draft = Some(self.new_qso_draft());
        }
        // F1..F12 send macros 1..12, Esc aborts a transmission
        {
            const FK: [egui::Key; 12] = [
                egui::Key::F1, egui::Key::F2, egui::Key::F3, egui::Key::F4, egui::Key::F5, egui::Key::F6,
                egui::Key::F7, egui::Key::F8, egui::Key::F9, egui::Key::F10, egui::Key::F11, egui::Key::F12,
            ];
            let pressed = ctx.input(|i| FK.iter().position(|k| i.key_pressed(*k)));
            if let Some(n) = pressed {
                if let Some((_, t)) = self.s.macros.get(n).cloned() {
                    self.start_tx(&t);
                }
            }
            if self.qso_draft.is_none() && ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::L)) {
                self.qso_draft = Some(self.new_qso_draft());
            }
            if self.transmitting && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.abort_tx();
            }
        }
        self.process_audio();
        ctx.request_repaint_after(Duration::from_millis(30));

        // ---------------------------------------------------------- top bar
        egui::TopBottomPanel::top("top").frame(egui::Frame::none().fill(PANEL).inner_margin(10.0)).show(ctx, |ui| {
            ui.horizontal(|ui| {
                let logo = self.logo.get_or_insert_with(|| {
                    let img = egui::ColorImage::from_rgba_unmultiplied([128, 128], include_bytes!("../assets/icon-128.rgba"));
                    ctx.load_texture("logo", img, egui::TextureOptions::LINEAR)
                });
                ui.image((logo.id(), egui::vec2(30.0, 30.0)));
                ui.label(RichText::new("DIGI").strong().size(20.0).color(ACCENT));
                ui.label(RichText::new("RS").size(20.0).color(Color32::GRAY));
                ui.add_space(18.0);
                let afc = if self.s.mode == Mode::Psk31 && self.s.afc {
                    format!("  ({:+.1} Hz AFC)", self.psk.afc_offset())
                } else {
                    String::new()
                };
                if self.s.split {
                    ui.label(RichText::new(format!("RX {:.0} Hz{afc}", self.s.freq)).monospace().size(18.0));
                    ui.label(RichText::new(format!("TX {:.0} Hz", self.s.tx_freq)).monospace().size(18.0).color(TX_RED));
                } else {
                    ui.label(RichText::new(format!("{:.0} Hz{afc}", self.s.freq)).monospace().size(18.0));
                }
                if self.s.mode == Mode::Cw {
                    let (txt, col) = if self.cw.locked() {
                        (format!("• signal  ~{:.0} wpm", self.cw.wpm_est), Color32::from_rgb(70, 200, 120))
                    } else {
                        ("• no signal".to_string(), Color32::GRAY)
                    };
                    ui.label(RichText::new(txt).small().color(col));
                }
                if self.s.mode == Mode::Mfsk {
                    let (txt, col) = if self.mfsk.locked() {
                        (format!("• signal  {:.0}%", self.mfsk.quality() * 100.0), Color32::from_rgb(70, 200, 120))
                    } else {
                        ("• no signal".to_string(), Color32::GRAY)
                    };
                    ui.label(RichText::new(txt).small().color(col));
                }
                if self.s.mode == Mode::Fsq {
                    let (txt, col) = if self.fsq.locked() { ("• signal".to_string(), Color32::from_rgb(70, 200, 120)) } else { ("• no signal".to_string(), Color32::GRAY) };
                    ui.label(RichText::new(txt).small().color(col));
                }
                if self.s.mode == Mode::Ifkp {
                    let (txt, col) = if self.ifkp.locked() { ("• signal".to_string(), Color32::from_rgb(70, 200, 120)) } else { ("• no signal".to_string(), Color32::GRAY) };
                    ui.label(RichText::new(txt).small().color(col));
                }
                if self.s.mode == Mode::Navtex {
                    let (txt, col) = if self.navtex.locked() { ("• in sync".to_string(), Color32::from_rgb(70, 200, 120)) } else { ("• no sync".to_string(), Color32::GRAY) };
                    ui.label(RichText::new(txt).small().color(col));
                }
                if self.s.mode == Mode::Throb {
                    let (txt, col) = if self.throb.locked() { ("• signal".to_string(), Color32::from_rgb(70, 200, 120)) } else { ("• no signal".to_string(), Color32::GRAY) };
                    ui.label(RichText::new(txt).small().color(col));
                }
                if self.s.mode == Mode::Packet {
                    let (txt, col) = if self.packet.locked() { ("• receiving frame".to_string(), Color32::from_rgb(70, 200, 120)) } else { (format!("{} frames ok, {} bad", self.packet.frames_ok, self.packet.frames_bad), Color32::GRAY) };
                    ui.label(RichText::new(txt).small().color(col));
                }
                if self.s.mode == Mode::Thor {
                    let (txt, col) = if self.thor.locked() {
                        (format!("• signal  {:.0}%", self.thor.quality() * 100.0), Color32::from_rgb(70, 200, 120))
                    } else {
                        ("• no signal".to_string(), Color32::GRAY)
                    };
                    ui.label(RichText::new(txt).small().color(col));
                }
                if self.s.mode == Mode::Domino {
                    let (txt, col) = if self.domino.locked() {
                        (format!("• signal  {:.0}%", self.domino.quality() * 100.0), Color32::from_rgb(70, 200, 120))
                    } else {
                        ("• no signal".to_string(), Color32::GRAY)
                    };
                    ui.label(RichText::new(txt).small().color(col));
                }
                if self.s.mode == Mode::Rtty {
                    let (txt, col) = if self.rtty.locked() { ("• signal", Color32::from_rgb(70, 200, 120)) } else { ("• no signal", Color32::GRAY) };
                    ui.label(RichText::new(txt).small().color(col));
                }
                if matches!(self.s.mode, Mode::Olivia | Mode::Contestia) {
                    let d = if self.s.mode == Mode::Olivia { &self.olivia } else { &self.contestia };
                    let (txt, col) = if d.locked() {
                        (format!("• sync  S/N {:.1}  {:+.0} Hz", d.snr(), d.freq_offset_hz()), Color32::from_rgb(70, 200, 120))
                    } else {
                        ("• no sync".to_string(), Color32::GRAY)
                    };
                    ui.label(RichText::new(txt).small().color(col));
                }
                if self.s.mode == Mode::Psk31 {
                    let (txt, col) = if self.psk.locked() { ("• signal", Color32::from_rgb(70, 200, 120)) } else { ("• no signal", Color32::GRAY) };
                    ui.label(RichText::new(txt).small().color(col));
                }
                if let Some(f) = self.rig.as_ref().and_then(|r| r.status().freq_hz) {
                    ui.add_space(14.0);
                    ui.label(
                        RichText::new(format!("{}.{:03}.{:03} MHz", f / 1_000_000, (f / 1000) % 1000, f % 1000))
                            .monospace()
                            .size(18.0)
                            .color(ACCENT),
                    );
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let (txt, col) = if self.transmitting { ("  TX  ", TX_RED) } else { ("  RX  ", Color32::from_rgb(70, 200, 120)) };
                    ui.label(RichText::new(txt).strong().size(16.0).color(Color32::BLACK).background_color(col));
                    ui.add_space(12.0);
                    let (r, _) = ui.allocate_exact_size(egui::vec2(110.0, 10.0), Sense::hover());
                    ui.painter().rect_filled(r, 5.0, CARD);
                    let w = (self.level.min(1.0).sqrt()) * r.width();
                    let col = if self.level > 0.9 { TX_RED } else { ACCENT };
                    ui.painter().rect_filled(Rect::from_min_size(r.min, egui::vec2(w, r.height())), 5.0, col);
                    ui.label(RichText::new("IN").small().color(Color32::GRAY));
                    ui.add_space(14.0);
                    let (_, _, _, h, mi, sec) = utc_now();
                    ui.label(RichText::new(format!("{h:02}:{mi:02}:{sec:02} UTC")).monospace().size(15.0).color(Color32::GRAY));
                });
            });
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                for m in Mode::ALL {
                    if ui.selectable_label(self.s.mode == m, RichText::new(self.mode_label(m)).size(14.0)).clicked() {
                        self.select_mode(m);
                    }
                }
            });
        });

        // --------------------------------------------------------- settings
        egui::SidePanel::right("side")
            .exact_width(270.0)
            .frame(egui::Frame::none().fill(PANEL).inner_margin(12.0))
            .show(ctx, |ui| {
                let mut scroll = egui::ScrollArea::vertical();
                if self.demo.is_some() {
                    scroll = scroll.vertical_scroll_offset(0.0); // eframe restores a saved scroll position; screenshots want the top
                }
                scroll.show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.menu_button("Panels", |ui| {
                            let sec = &mut self.s.sections;
                            ui.checkbox(&mut sec.mode, "Mode");
                            ui.checkbox(&mut sec.radio, "Radio (CAT / PTT)");
                            ui.checkbox(&mut sec.flex, "FlexRadio");
                            ui.checkbox(&mut sec.receive, "Receive / waterfall");
                            ui.checkbox(&mut sec.station, "Station");
                            ui.checkbox(&mut sec.audio, "Audio");
                            ui.checkbox(&mut sec.macros, "Macros");
                            ui.checkbox(&mut sec.signals, "Signal list");
                        });
                        if ui.button("Mode settings…").clicked() {
                            self.settings_open = true;
                            self.settings_tab = self.s.mode.index();
                        }
                    });
                    ui.add_space(8.0);
                    if self.s.sections.mode {
                        let m = self.s.mode;
                        card(ui, &format!("{} settings", self.mode_label(m)), |ui| {
                            self.mode_controls(ui, m, "card", false);
                        });
                    }
                    let rig_status = self.rig.as_ref().map(|r| r.status());
                    let (mut connect, mut disconnect, mut scan) = (false, false, false);
                    let mut find_clicked = false;
                    let mut pick_addr: Option<String> = None;
                    let mut test_toggled = false;
                    if self.s.sections.radio {
                    card(ui, "Radio (CAT / PTT)", |ui| {
                        egui::ComboBox::from_id_source("ptt_method")
                            .width(ui.available_width() - 8.0)
                            .selected_text(self.s.rig.method.label())
                            .show_ui(ui, |ui| {
                                for m in Method::ALL {
                                    ui.selectable_value(&mut self.s.rig.method, m, m.label());
                                }
                            });
                        let m = self.s.rig.method;
                        if m.needs_port() {
                            ui.label("Serial port");
                            let shown = if self.s.rig.port.is_empty() { "Select port…".to_string() } else { self.s.rig.port.clone() };
                            egui::ComboBox::from_id_source("rig_port")
                                .width(ui.available_width() - 8.0)
                                .selected_text(shown)
                                .show_ui(ui, |ui| {
                                    for p in &self.rig_ports {
                                        ui.selectable_value(&mut self.s.rig.port, p.clone(), p);
                                    }
                                });
                            if ui.small_button("Rescan ports").clicked() {
                                scan = true;
                            }
                        }
                        if m.is_cat() {
                            egui::ComboBox::from_id_source("rig_baud")
                                .selected_text(format!("{} baud", self.s.rig.baud))
                                .show_ui(ui, |ui| {
                                    for b in [4800u32, 9600, 19200, 38400, 57600, 115200] {
                                        ui.selectable_value(&mut self.s.rig.baud, b, b.to_string());
                                    }
                                });
                        }
                        if m == Method::Rigctld {
                            ui.label("rigctld address");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.s.rig.addr)
                                    .hint_text("127.0.0.1:4532")
                                    .desired_width(ui.available_width() - 8.0),
                            );
                            ui.label(RichText::new("Start e.g.: rigctld -m <model> -r <port>").small().weak());
                        }
                        if m == Method::Flex {
                            ui.label("Radio IP address");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.s.rig.addr)
                                    .hint_text("192.168.1.50  (or Find radios)")
                                    .desired_width(ui.available_width() - 8.0),
                            );
                            if ui.add_enabled(!self.scanning, egui::Button::new(if self.scanning { "Searching…" } else { "Find radios on LAN" })).clicked() {
                                find_clicked = true;
                            }
                            ui.checkbox(&mut self.s.rig.net_audio, "Carry audio over the network (no DAX driver)");
                            ui.label(RichText::new("Takes effect on the next Connect.").small().weak());
                            match &*self.found.lock().unwrap() {
                                Some(Ok(list)) if list.is_empty() => {
                                    ui.label(RichText::new("No radios heard. Type the IP shown in SmartSDR.").small().weak());
                                }
                                Some(Ok(list)) => {
                                    for f in list {
                                        if ui.button(format!("{} {}  {}", f.model, f.nickname, f.ip)).clicked() {
                                            pick_addr = Some(format!("{}:{}", f.ip, f.port));
                                        }
                                    }
                                }
                                Some(Err(e)) => {
                                    ui.colored_label(TX_RED, e);
                                }
                                None => {}
                            }
                        }
                        if m != Method::None {
                            ui.add(egui::Slider::new(&mut self.s.rig.lead_ms, 0..=800).text("PTT lead ms"));
                            ui.add(egui::Slider::new(&mut self.s.rig.tail_ms, 0..=800).text("PTT tail ms"));
                            ui.checkbox(&mut self.s.rig.auto_connect, "Connect on startup");
                            ui.horizontal(|ui| {
                                let connected = rig_status.as_ref().map(|s| s.connected).unwrap_or(false);
                                if connected || self.rig.is_some() {
                                    if ui.button("Disconnect").clicked() {
                                        disconnect = true;
                                    }
                                } else if ui.button("Connect").clicked() {
                                    connect = true;
                                }
                                if connected {
                                    ui.colored_label(Color32::from_rgb(70, 200, 120), "• connected");
                                } else if self.rig.is_some() {
                                    ui.colored_label(Color32::YELLOW, "• connecting…");
                                }
                            });
                            if let Some(e) = rig_status.as_ref().and_then(|s| s.error.as_ref()) {
                                ui.colored_label(TX_RED, e);
                            }
                            let connected = rig_status.as_ref().map(|s| s.connected).unwrap_or(false);
                            let label = if self.test_ptt { "Release PTT (test)" } else { "Test PTT (keys the radio!)" };
                            if ui.add_enabled(connected && !self.transmitting, egui::Button::new(label)).clicked() {
                                test_toggled = true;
                            }
                        }
                    });
                    }
                    if scan {
                        self.rig_ports = rig::list_ports();
                    }
                    if let Some(a) = pick_addr {
                        // choosing a radio from the list connects to it straight away
                        self.s.rig.addr = a;
                        self.stop_rig();
                        self.start_rig();
                    }
                    // look for radios by itself once at startup
                    if self.s.rig.method == Method::Flex && self.rig.is_none() && !self.auto_scanned && !self.scanning && self.demo.is_none() {
                        self.auto_scanned = true;
                        self.auto_pending = true;
                        find_clicked = true;
                    }
                    if find_clicked {
                        self.scanning = true;
                        *self.found.lock().unwrap() = None;
                        let slot = self.found.clone();
                        std::thread::spawn(move || {
                            *slot.lock().unwrap() = Some(flex::discover(4));
                        });
                    }
                    if self.scanning && self.found.lock().unwrap().is_some() {
                        self.scanning = false;
                        if std::mem::take(&mut self.auto_pending) && self.rig.is_none() && self.s.rig.method == Method::Flex {
                            // connect to the only radio heard, or to the saved one when several answer
                            let target = match &*self.found.lock().unwrap() {
                                Some(Ok(list)) if list.len() == 1 => Some(format!("{}:{}", list[0].ip, list[0].port)),
                                Some(Ok(list)) => list
                                    .iter()
                                    .map(|f| format!("{}:{}", f.ip, f.port))
                                    .find(|a| a.split(':').next() == self.s.rig.addr.split(':').next()),
                                _ => None,
                            };
                            if let Some(a) = target {
                                self.s.rig.addr = a;
                                self.start_rig();
                            }
                        }
                    }

                    // ---- FlexRadio controls
                    let mut cmds: Vec<String> = Vec::new();
                    let mut use_dax = false;
                    if self.s.rig.method == Method::Flex && self.s.sections.flex {
                        if let Some(fx) = rig_status.as_ref().and_then(|s| s.flex.clone()) {
                            let title = if fx.nickname.is_empty() { "FlexRadio".to_string() } else { format!("FlexRadio · {}", fx.nickname) };
                            card(ui, &title, |ui| {
                                let busy = fx.interlock == "TRANSMITTING";
                                if !fx.interlock.is_empty() {
                                    let col = if busy { TX_RED } else { Color32::GRAY };
                                    ui.label(RichText::new(format!("Interlock: {}", fx.interlock)).small().color(col));
                                }
                                let mode = self.s.mode;
                                let dials = mode.dial_mhz();
                                if fx.slices.is_empty() {
                                    ui.label("No slices open.");
                                    if ui.button(format!("Create slice ({:.3} DIGU)", dials[3])).clicked() {
                                        cmds.push(format!("slice create freq={:.6} mode=digu", dials[3]));
                                    }
                                    ui.label(RichText::new(format!("Or open a slice on a band ({} frequencies)", self.mode_label(mode))).small().weak());
                                    ui.horizontal_wrapped(|ui| {
                                        for (i, (name, _, _)) in BANDS.iter().enumerate() {
                                            if ui.button(*name).on_hover_text(format!("{:.3} MHz", dials[i])).clicked() {
                                                cmds.push(format!("slice create freq={:.6} mode=digu", dials[i]));
                                            }
                                        }
                                    });
                                }
                                for sl in fx.slices.values() {
                                    ui.separator();
                                    ui.horizontal(|ui| {
                                        ui.label(RichText::new(format!("Slice {}", flex::slice_letter(sl.index))).strong());
                                        if sl.tx {
                                            ui.label(RichText::new(" TX ").small().color(Color32::BLACK).background_color(TX_RED));
                                        } else if ui.small_button("Make TX").clicked() {
                                            cmds.push(format!("slice set {} tx=1", sl.index));
                                        }
                                    });
                                    let mut khz = sl.freq_mhz * 1000.0;
                                    let r = ui.add(egui::DragValue::new(&mut khz).speed(0.1).fixed_decimals(3).suffix(" kHz"));
                                    if (r.lost_focus() || r.drag_stopped()) && (khz - sl.freq_mhz * 1000.0).abs() > 1e-6 {
                                        cmds.push(format!("slice tune {} {:.6}", sl.index, khz / 1000.0));
                                    }
                                    ui.label(RichText::new(format!("Band ({} frequencies)", self.mode_label(mode))).small().weak());
                                    ui.horizontal_wrapped(|ui| {
                                        for (i, (name, lo, hi)) in BANDS.iter().enumerate() {
                                            let here = sl.freq_mhz >= *lo && sl.freq_mhz <= *hi;
                                            if ui.selectable_label(here, *name).on_hover_text(format!("{:.3} MHz", dials[i])).clicked() {
                                                cmds.push(format!("slice tune {} {:.6}", sl.index, dials[i]));
                                                if !sl.mode.to_ascii_uppercase().starts_with("DIG") {
                                                    cmds.push(format!("slice set {} mode=digu", sl.index));
                                                }
                                            }
                                        }
                                    });
                                    ui.horizontal(|ui| {
                                        for (label, d) in [("-1k", -1.0), ("-100", -0.1), ("+100", 0.1), ("+1k", 1.0)] {
                                            if ui.small_button(label).clicked() {
                                                cmds.push(format!("slice tune {} {:.6}", sl.index, (sl.freq_mhz * 1000.0 + d) / 1000.0));
                                            }
                                        }
                                    });
                                    egui::ComboBox::from_id_source(("flex_mode", sl.index)).selected_text(&sl.mode).show_ui(ui, |ui| {
                                        for m in flex::MODES {
                                            if ui.selectable_label(sl.mode.eq_ignore_ascii_case(m), m).clicked() {
                                                cmds.push(format!("slice set {} mode={}", sl.index, m.to_lowercase()));
                                            }
                                        }
                                    });
                                }
                                ui.separator();
                                if let Some(c) = held_slider(ui, &mut self.rf_edit, fx.rfpower, "RF power %", "rfpower") {
                                    cmds.push(c);
                                }
                                if let Some(c) = held_slider(ui, &mut self.tune_edit, fx.tunepower, "Tune power %", "tunepower") {
                                    cmds.push(c);
                                }
                                let tune_label = if fx.tuning { "Stop TUNE" } else { "TUNE (keys the radio)" };
                                if ui.add_enabled(!self.transmitting, egui::Button::new(tune_label)).clicked() {
                                    cmds.push(format!("transmit tune {}", if fx.tuning { "off" } else { "on" }));
                                }
                                let mut dax = fx.dax_tx.unwrap_or(false);
                                if ui.checkbox(&mut dax, "Use DAX as TX audio source").changed() {
                                    cmds.push(format!("transmit set dax={}", dax as u8));
                                }
                                match rig_status.as_ref().and_then(|s| s.net.as_ref()) {
                                    Some(n) if n.ready => {
                                        ui.colored_label(
                                            Color32::from_rgb(70, 200, 120),
                                            format!("• network audio  RX {} pkts · TX {} pkts", n.rx_packets, n.tx_packets),
                                        );
                                        if n.rx_packets == 0 {
                                            ui.label(
                                                RichText::new("No audio received yet: allow DigiRS through the firewall (UDP).").small().color(Color32::YELLOW),
                                            );
                                        }
                                    }
                                    Some(_) => {
                                        ui.colored_label(Color32::YELLOW, "• network audio: setting up DAX streams…");
                                    }
                                    None => {
                                        if ui.small_button("Select DAX audio devices").clicked() {
                                            use_dax = true;
                                        }
                                    }
                                }
                            });
                        } else if self.rig.is_some() {
                            ui.label(RichText::new("Waiting for radio…").weak());
                        } else {
                            card(ui, "FlexRadio", |ui| {
                                ui.label("Not connected. Press Connect in the Radio card above; frequency, band buttons and slice controls appear here once the radio answers.");
                            });
                        }
                    }
                    if let Some(r) = &self.rig {
                        for c in cmds {
                            r.flex(c);
                        }
                    }
                    if use_dax {
                        let pick = |devs: &[String], want: &str| {
                            devs.iter().find(|d| d.to_lowercase().contains("dax") && d.to_lowercase().contains(want)).cloned()
                        };
                        if let Some(d) = pick(&self.in_devs, "rx") {
                            self.s.input = d;
                            self.audio.open_input(&self.s.input);
                        }
                        if let Some(d) = pick(&self.out_devs, "tx") {
                            self.s.output = d;
                            self.audio.open_output(&self.s.output);
                        }
                    }
                    if disconnect || (connect && self.rig.is_some()) {
                        self.stop_rig(); // Drop un-keys
                        self.test_ptt = false;
                    }
                    if connect {
                        self.start_rig();
                    }
                    if test_toggled {
                        self.test_ptt = !self.test_ptt;
                        if let Some(r) = &self.rig {
                            r.ptt(self.test_ptt);
                        }
                    }

if self.s.sections.station {
                    card(ui, "Station", |ui| {
                        egui::Grid::new("station").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
                            for (label, val) in [
                                ("My call", &mut self.s.my_call),
                                ("Name", &mut self.s.my_name),
                                ("QTH", &mut self.s.my_qth),
                                ("Their call", &mut self.s.his_call),
                            ] {
                                ui.label(label);
                                ui.add(egui::TextEdit::singleline(val).desired_width(140.0));
                                ui.end_row();
                            }
                        });
                        ui.horizontal(|ui| {
                            let heard = self.last_heard_call();
                            let label = match &heard {
                                Some(c) => format!("Use {c} from RX"),
                                None => "No call heard yet".to_string(),
                            };
                            if ui.add_enabled(heard.is_some(), egui::Button::new(label)).clicked() {
                                if let Some(c) = heard {
                                    self.s.his_call = c;
                                }
                            }
                        });
                        let prev = self.logbook.worked(&self.s.his_call);
                        if let Some(last) = prev.last() {
                            ui.label(
                                RichText::new(format!(
                                    "Worked before: {} QSO{}, last {}-{}-{} {} {}",
                                    prev.len(),
                                    if prev.len() == 1 { "" } else { "s" },
                                    &last.date.get(0..4).unwrap_or(""),
                                    &last.date.get(4..6).unwrap_or(""),
                                    &last.date.get(6..8).unwrap_or(""),
                                    last.band,
                                    if last.submode.is_empty() { &last.mode } else { &last.submode },
                                ))
                                .small()
                                .color(Color32::from_rgb(240, 190, 70)),
                            );
                        }
                    });

}
if self.s.sections.audio {
                    card(ui, "Audio", |ui| {
                        let mut changed_in = false;
                        let mut changed_out = false;
                        if self.audio.net {
                            ui.colored_label(
                                Color32::from_rgb(70, 200, 120),
                                "Audio is carried over the network by the Flex connection. No sound card or DAX driver is used.",
                            );
                        } else {
                            ui.label("Input (receiver audio)");
                            device_combo(ui, "in", &self.in_devs, &mut self.s.input, &mut changed_in);
                            ui.label("Output (to transmitter)");
                            device_combo(ui, "out", &self.out_devs, &mut self.s.output, &mut changed_out);
                        }
                        if changed_in {
                            self.audio.open_input(&self.s.input);
                        }
                        if changed_out {
                            self.audio.open_output(&self.s.output);
                        }
                        if let Some(e) = &self.audio.in_error {
                            ui.colored_label(TX_RED, format!("Input: {e}"));
                        }
                        if let Some(e) = &self.audio.out_error {
                            ui.colored_label(TX_RED, format!("Output: {e}"));
                        }
                        if !self.audio.net && ui.small_button("Rescan devices").clicked() {
                            self.in_devs = audio::input_devices();
                            self.out_devs = audio::output_devices();
                        }
                        ui.separator();
                        let mut mon_changed = ui.checkbox(&mut self.s.monitor, "Hear received audio on speakers").changed();
                        if self.s.monitor {
                            ui.label("Speakers / headphones");
                            device_combo(ui, "mon", &self.out_devs, &mut self.s.monitor_dev, &mut mon_changed);
                            ui.add(egui::Slider::new(&mut self.s.monitor_vol, 0.0..=1.0).text("Volume"));
                        }
                        if mon_changed {
                            self.audio.open_monitor(self.s.monitor, &self.s.monitor_dev);
                        }
                        if let Some(e) = &self.audio.mon_error {
                            ui.colored_label(TX_RED, format!("Speakers: {e}"));
                        }
                        ui.separator();
                        ui.add(egui::Slider::new(&mut self.s.tx_level, 0.02..=1.0).text("TX level"));
                        ui.label(RichText::new("Keep TX level low: ALC should barely move.").small().weak());
                    });

}
if self.s.sections.receive {
                    card(ui, "Receive", |ui| {
                        let mut f = self.s.freq;
                        if ui.add(egui::Slider::new(&mut f, 200.0..=2800.0).text("Hz")).changed() {
                            self.set_freq(f);
                        }
                        ui.add(egui::Slider::new(&mut self.s.floor_db, -130.0..=-40.0).text("Floor dB"));
                        ui.add(egui::Slider::new(&mut self.s.ceil_db, -80.0..=0.0).text("Ceiling dB"));
                        if ui.button("Auto-range waterfall").clicked() {
                            let (f, c) = self.wf.auto_range();
                            self.s.floor_db = f;
                            self.s.ceil_db = c;
                        }
                        ui.horizontal(|ui| {
                            if self.recording.is_none() {
                                if ui.button("Record received audio").clicked() {
                                    self.recording = Some(Vec::new());
                                    self.rec_note.clear();
                                }
                            } else if ui.button("Stop and save").clicked() {
                                let data = self.recording.take().unwrap_or_default();
                                self.rec_note = save_wav(&data);
                            }
                            if let Some(r) = &self.recording {
                                ui.colored_label(TX_RED, format!("recording {:.0} s", r.len() as f32 / 8000.0));
                            }
                        });
                        if !self.rec_note.is_empty() {
                            ui.label(RichText::new(&self.rec_note).small().weak());
                        }
                    });

}
if self.s.sections.macros {
                    egui::CollapsingHeader::new("Macros").show(ui, |ui| {
                        ui.label(RichText::new("{MYCALL} {CALL} {MYNAME} {MYQTH} {UTC} {DATE} {FREQ}  -  F1..F12 send the first twelve").small().weak());
                        let mut del = None;
                        for (i, (label, text)) in self.s.macros.iter_mut().enumerate() {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(format!("F{}", i + 1)).small().weak());
                                ui.add(egui::TextEdit::singleline(label).desired_width(80.0));
                                if ui.small_button("Delete").clicked() {
                                    del = Some(i);
                                }
                            });
                            ui.add(egui::TextEdit::multiline(text).desired_rows(2).desired_width(f32::INFINITY));
                            ui.add_space(4.0);
                        }
                        if let Some(i) = del {
                            self.s.macros.remove(i);
                        }
                        if ui.button("Add macro").clicked() {
                            self.s.macros.push(("New".into(), String::new()));
                        }
                    });
}
                });
            });

        // ------------------------------------------------------- Log QSO dialog
        if self.qso_draft.is_some() {
            let mut open = true;
            let mut save = false;
            let mut cancel = false;
            egui::Window::new("Log QSO").open(&mut open).collapsible(false).resizable(false).default_width(380.0).show(ctx, |ui| {
                let prev = self.qso_draft.as_ref().map(|q| self.logbook.worked(&q.call).len()).unwrap_or(0);
                if let Some(q) = self.qso_draft.as_mut() {
                    egui::Grid::new("qso_form").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
                        ui.label("Call");
                        ui.add(egui::TextEdit::singleline(&mut q.call).desired_width(160.0));
                        ui.end_row();
                        ui.label("Date (UTC)");
                        ui.add(egui::TextEdit::singleline(&mut q.date).desired_width(100.0).hint_text("YYYYMMDD"));
                        ui.end_row();
                        ui.label("Time on (UTC)");
                        ui.add(egui::TextEdit::singleline(&mut q.time_on).desired_width(100.0).hint_text("HHMMSS"));
                        ui.end_row();
                        ui.label("Frequency (MHz)");
                        let r = ui.add(egui::TextEdit::singleline(&mut q.freq_mhz).desired_width(120.0).hint_text("14.070"));
                        if r.changed() {
                            q.band = q.freq_mhz.trim().parse::<f64>().map(|f| qsolog::band_for(f).to_string()).unwrap_or_default();
                        }
                        ui.end_row();
                        ui.label("Band");
                        ui.label(RichText::new(if q.band.is_empty() { "-" } else { &q.band }).monospace());
                        ui.end_row();
                        ui.label("Mode");
                        ui.label(RichText::new(if q.submode.is_empty() { q.mode.clone() } else { format!("{} / {}", q.mode, q.submode) }).monospace());
                        ui.end_row();
                        ui.label("RST sent / rcvd");
                        ui.horizontal(|ui| {
                            ui.add(egui::TextEdit::singleline(&mut q.rst_sent).desired_width(50.0));
                            ui.add(egui::TextEdit::singleline(&mut q.rst_rcvd).desired_width(50.0));
                        });
                        ui.end_row();
                        ui.label("Name");
                        ui.add(egui::TextEdit::singleline(&mut q.name).desired_width(200.0));
                        ui.end_row();
                        ui.label("QTH");
                        ui.add(egui::TextEdit::singleline(&mut q.qth).desired_width(200.0));
                        ui.end_row();
                        ui.label("Comment");
                        ui.add(egui::TextEdit::singleline(&mut q.comment).desired_width(200.0));
                        ui.end_row();
                    });
                    if prev > 0 {
                        ui.label(RichText::new(format!("Worked {} time{} before", prev, if prev == 1 { "" } else { "s" })).small().color(Color32::from_rgb(240, 190, 70)));
                    }
                    if q.freq_mhz.trim().is_empty() {
                        ui.label(RichText::new("No radio frequency known: type it in, or leave it blank.").small().weak());
                    }
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui.add_enabled(!q.call.trim().is_empty(), egui::Button::new(RichText::new("Save QSO").strong()).fill(ACCENT.gamma_multiply(0.5))).clicked() {
                            save = true;
                        }
                        if ui.button("Cancel").clicked() {
                            cancel = true;
                        }
                    });
                }
            });
            if save {
                if let Some(q) = self.qso_draft.take() {
                    let call = q.call.clone();
                    self.notice = Some(match self.logbook.add(q) {
                        Ok(()) => format!("Logged {call}"),
                        Err(e) => format!("Could not save the log: {e}"),
                    });
                }
            } else if cancel || !open {
                self.qso_draft = None;
            }
        }

        // ------------------------------------------------------- QSO log window
        if self.log_open {
            let mut open = true;
            egui::Window::new(format!("QSO log ({})", self.logbook.qsos.len())).open(&mut open).default_size([640.0, 360.0]).show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if let Some(p) = self.logbook.path() {
                        ui.label(RichText::new(p.display().to_string()).small().weak());
                        if ui.small_button("Show in folder").clicked() {
                            #[cfg(windows)]
                            {
                                let _ = std::process::Command::new("explorer").arg(format!("/select,{}", p.display())).spawn();
                            }
                            #[cfg(not(windows))]
                            {
                                if let Some(dir) = p.parent() {
                                    let _ = std::process::Command::new("xdg-open").arg(dir).spawn();
                                }
                            }
                        }
                    } else {
                        ui.label(RichText::new("Demo mode: not saved").small().weak());
                    }
                });
                ui.label(RichText::new("Standard ADIF file: import it into any logger, LoTW, QRZ or eQSL.").small().weak());
                ui.separator();
                egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
                    egui::Grid::new("qso_table").striped(true).spacing([14.0, 4.0]).show(ui, |ui| {
                        for h in ["Date", "UTC", "Call", "Band", "Mode", "Sent", "Rcvd", "Name", "QTH", "Comment"] {
                            ui.label(RichText::new(h).strong());
                        }
                        ui.end_row();
                        for q in self.logbook.qsos.iter().rev() {
                            let d = format!("{}-{}-{}", q.date.get(0..4).unwrap_or(""), q.date.get(4..6).unwrap_or(""), q.date.get(6..8).unwrap_or(""));
                            ui.label(RichText::new(d).monospace());
                            ui.label(RichText::new(q.time_on.get(0..4).unwrap_or(&q.time_on)).monospace());
                            ui.label(RichText::new(&q.call).monospace().strong());
                            ui.label(&q.band);
                            ui.label(if q.submode.is_empty() { &q.mode } else { &q.submode });
                            ui.label(&q.rst_sent);
                            ui.label(&q.rst_rcvd);
                            ui.label(&q.name);
                            ui.label(&q.qth);
                            ui.label(&q.comment);
                            ui.end_row();
                        }
                    });
                });
            });
            if !open {
                self.log_open = false;
            }
        }

        // ------------------------------------------------------- settings window
        if self.settings_open {
            let mut open = true;
            egui::Window::new("Mode settings").open(&mut open).default_width(380.0).collapsible(false).show(ctx, |ui| {
                ui.horizontal(|ui| {
                    for m in Mode::ALL {
                        if ui.selectable_label(self.settings_tab == m.index(), self.mode_label(m)).clicked() {
                            self.settings_tab = m.index();
                        }
                    }
                    if ui.selectable_label(self.settings_tab == Mode::ALL.len(), "Panels").clicked() {
                        self.settings_tab = Mode::ALL.len();
                    }
                });
                ui.separator();
                if self.settings_tab < Mode::ALL.len() {
                    let m = Mode::ALL[self.settings_tab];
                    ui.label(RichText::new(format!("{} settings, whichever mode is active", self.mode_label(m))).small().weak());
                    ui.add_space(4.0);
                    self.mode_controls(ui, m, "win", true);
                    if m != self.s.mode && ui.button(format!("Switch to {}", self.mode_label(m))).clicked() {
                        self.select_mode(m);
                    }
                } else {
                    ui.label("Choose which cards appear in the right-hand panel.");
                    let sec = &mut self.s.sections;
                    ui.checkbox(&mut sec.mode, "Mode");
                    ui.checkbox(&mut sec.radio, "Radio (CAT / PTT)");
                    ui.checkbox(&mut sec.flex, "FlexRadio");
                    ui.checkbox(&mut sec.receive, "Receive / waterfall");
                    ui.checkbox(&mut sec.station, "Station");
                    ui.checkbox(&mut sec.audio, "Audio");
                    ui.checkbox(&mut sec.macros, "Macros");
                            ui.checkbox(&mut sec.signals, "Signal list");
                }
            });
            self.settings_open = open;
        }

        // ------------------------------------------------------------- TX
        egui::TopBottomPanel::bottom("tx").frame(egui::Frame::none().fill(PANEL).inner_margin(12.0)).show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                let macros = self.s.macros.clone();
                for (n, (label, text)) in macros.into_iter().enumerate() {
                    let hint = if n < 12 { format!("F{}", n + 1) } else { String::new() };
                    let b = ui.add(egui::Button::new(RichText::new(&label).size(14.0)).min_size(egui::vec2(64.0, 28.0)));
                    if !hint.is_empty() {
                        b.clone().on_hover_text(format!("{hint}  -  {}", self.expand(&text).trim()));
                    }
                    if b.clicked() {
                        self.start_tx(&text);
                    }
                }
            });
            ui.add_space(6.0);
            let mut send = false;
            let resp = ui.add(
                egui::TextEdit::multiline(&mut self.tx_text)
                    .font(FontId::monospace(15.0))
                    .desired_rows(3)
                    .desired_width(f32::INFINITY)
                    .hint_text("Type here, then Send (Ctrl+Enter)"),
            );
            if resp.has_focus() && ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Enter)) {
                send = true;
            }
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(!self.transmitting, egui::Button::new(RichText::new("Send").strong()).fill(ACCENT.gamma_multiply(0.5)))
                    .clicked()
                {
                    send = true;
                }
                if ui.add_enabled(self.transmitting, egui::Button::new("Abort").fill(TX_RED.gamma_multiply(0.5))).clicked() {
                    self.abort_tx();
                }
                if ui.button("Clear RX").clicked() {
                    self.log.clear();
                }
                let mut split = self.s.split;
                if ui
                    .checkbox(&mut split, "Split")
                    .on_hover_text("Transmit on a different audio frequency than you receive.\nRight-click the waterfall to set the TX frequency.")
                    .changed()
                {
                    self.set_split(split);
                }
                if self.s.split && ui.small_button("TX = RX").on_hover_text("Move the TX frequency onto the receive frequency").clicked() {
                    self.s.tx_freq = self.s.freq;
                }
                if ui.button(RichText::new("Log QSO").strong()).on_hover_text("Record this contact in your ADIF log (Ctrl+L)").clicked() {
                    self.qso_draft = Some(self.new_qso_draft());
                }
                if ui.button("Save text").on_hover_text("Write the RX/TX window to a text file in your user folder").clicked() {
                    let body: String = self.log.iter().map(|(k, t)| if *k == Kind::Rx { t.clone() } else { format!("[TX] {t}") }).collect();
                    let name = format!("digirs-text-{}.txt", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0));
                    let path = dirs_dir().join(name);
                    self.notice = Some(match std::fs::write(&path, body) {
                        Ok(()) => format!("Saved {}", path.display()),
                        Err(e) => format!("Could not save: {e}"),
                    });
                }
                if let Some(n) = &self.notice {
                    ui.colored_label(TX_RED, n);
                }
            });
            if send {
                let t = std::mem::take(&mut self.tx_text);
                self.start_tx(&t);
            }
        });

        // ---------------------------------------------------- RX + waterfall
        egui::CentralPanel::default().frame(egui::Frame::none().fill(Color32::from_rgb(10, 12, 18)).inner_margin(12.0)).show(ctx, |ui| {
            let avail = ui.available_height();
            egui::Frame::none().fill(CARD).rounding(8.0).inner_margin(10.0).show(ui, |ui| {
                ui.set_height((avail * 0.42).max(120.0));
                ui.set_width(ui.available_width());
                egui::ScrollArea::vertical().stick_to_bottom(true).auto_shrink([false, false]).show(ui, |ui| {
                    let mut job = egui::text::LayoutJob::default();
                    job.wrap.max_width = ui.available_width();
                    for (kind, text) in &self.log {
                        let color = if *kind == Kind::Rx { RX_TEXT } else { TX_TEXT };
                        job.append(
                            text,
                            0.0,
                            egui::TextFormat { font_id: FontId::monospace(15.0), color, ..Default::default() },
                        );
                    }
                    ui.label(job);
                });
            });
            if self.s.sections.signals {
                ui.add_space(6.0);
                self.signal_list(ui);
            }
            ui.add_space(10.0);
            self.waterfall_widget(ui);
        });
    }
}

impl App {
    /// Carriers on the waterfall: click one to tune to it. In the PSK modes each shows what it is sending.
    fn signal_list(&mut self, ui: &mut egui::Ui) {
        let psk = matches!(self.s.mode, Mode::Psk31 | Mode::Cw | Mode::Rtty);
        let rows: Vec<(f32, f32, String)> = if psk {
            self.browser
                .chans
                .iter()
                .map(|c| {
                    let mut info = c.wpm().map(|w| format!("{:>2.0} wpm  ", w)).unwrap_or_default();
                    if let Some(rev) = c.reversed() {
                        info = if rev { "rev  ".into() } else { "norm ".into() };
                    }
                    (c.freq(), c.snr, format!("{info}{}", c.tail(90)))
                })
                .collect()
        } else {
            self.browser.scanner.peaks(10, Decode::Off).into_iter().map(|p| (p.hz, p.snr, String::new())).collect()
        };
        let mut tune = None;
        egui::Frame::none().fill(CARD).rounding(8.0).inner_margin(egui::Margin::symmetric(10.0, 6.0)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let title = if psk { "Signals (decoding each carrier; click to tune)" } else { "Signals (click to tune)" };
            ui.horizontal(|ui| {
                ui.label(RichText::new(title).small().color(Color32::GRAY));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add(egui::Slider::new(&mut self.s.squelch_db, 6.0..=30.0).suffix(" dB").fixed_decimals(0).show_value(true))
                        .on_hover_text("Squelch: how far a signal must stand above the noise around it to be listed and decoded. Raise it on a noisy band; lower it to dig out weak stations.");
                    ui.label(RichText::new("Squelch").small().color(Color32::GRAY));
                });
            });
            if rows.is_empty() {
                ui.label(RichText::new("No signals above the noise").small().weak());
                return;
            }
            egui::ScrollArea::vertical().max_height(112.0).auto_shrink([false, true]).show(ui, |ui| {
                for (hz, snr, text) in &rows {
                    let here = (hz - self.s.freq).abs() < 12.0;
                    let line = format!("{:>5.0} Hz  {:>+3.0} dB  {}", hz, snr, text);
                    let col = if here { ACCENT } else { RX_TEXT };
                    let r = ui.add(egui::Label::new(RichText::new(line).monospace().size(13.0).color(col)).sense(Sense::click()));
                    if r.clicked() {
                        tune = Some(*hz);
                    }
                    r.on_hover_cursor(egui::CursorIcon::PointingHand);
                }
            });
        });
        if let Some(hz) = tune {
            self.set_freq(hz);
        }
    }

    fn waterfall_widget(&mut self, ui: &mut egui::Ui) {
        if self.tex.is_none() || self.wf.dirty {
            let img = self.wf.image();
            match &mut self.tex {
                Some(t) => t.set(img, TextureOptions::LINEAR),
                None => self.tex = Some(ui.ctx().load_texture("waterfall", img, TextureOptions::LINEAR)),
            }
            self.wf.dirty = false;
        }
        let size = ui.available_size();
        let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
        let painter = ui.painter_at(rect);
        let axis_h = 20.0;
        let img_rect = Rect::from_min_max(rect.min + egui::vec2(0.0, axis_h), rect.max);
        painter.rect_filled(rect, 8.0, Color32::from_rgb(5, 7, 18));
        if let Some(t) = &self.tex {
            let uv = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
            painter.image(t.id(), img_rect, uv, Color32::WHITE);
        }
        let hz_to_x = |hz: f32| img_rect.min.x + hz / MAX_HZ * img_rect.width();
        let _ = BINS;

        // frequency axis
        for hz in (0..=(MAX_HZ as i32)).step_by(250) {
            let x = hz_to_x(hz as f32);
            let major = hz % 500 == 0;
            painter.line_segment(
                [egui::pos2(x, rect.min.y + if major { 10.0 } else { 15.0 }), egui::pos2(x, rect.min.y + axis_h)],
                Stroke::new(1.0_f32, Color32::from_gray(90)),
            );
            if major && hz > 0 && hz < MAX_HZ as i32 {
                painter.text(
                    egui::pos2(x + 3.0, rect.min.y + 1.0),
                    Align2::LEFT_TOP,
                    format!("{hz}"),
                    FontId::proportional(10.0),
                    Color32::from_gray(150),
                );
            }
        }

        // carrier marker
        let f = self.s.freq;
        let col = Color32::from_rgba_unmultiplied(255, 255, 255, 200);
        match self.s.mode {
            Mode::Psk31 => {
                let (a, b) = (hz_to_x(f - psk31::baud(self.s.psk_speed) / 2.0), hz_to_x(f + psk31::baud(self.s.psk_speed) / 2.0));
                painter.rect_filled(
                    Rect::from_min_max(egui::pos2(a, img_rect.min.y), egui::pos2(b, img_rect.max.y)),
                    0.0,
                    Color32::from_rgba_unmultiplied(70, 160, 255, 40),
                );
                painter.line_segment([egui::pos2(hz_to_x(f), img_rect.min.y), egui::pos2(hz_to_x(f), img_rect.max.y)], Stroke::new(1.0_f32, col));
            }
            Mode::Cw => {
                let (a, b) = (hz_to_x(f - 50.0), hz_to_x(f + 50.0));
                painter.rect_filled(
                    Rect::from_min_max(egui::pos2(a, img_rect.min.y), egui::pos2(b, img_rect.max.y)),
                    0.0,
                    Color32::from_rgba_unmultiplied(70, 160, 255, 40),
                );
                painter.line_segment([egui::pos2(hz_to_x(f), img_rect.min.y), egui::pos2(hz_to_x(f), img_rect.max.y)], Stroke::new(1.0_f32, col));
            }
            Mode::Fsq => {
                let half = self.s.fsq.bandwidth() / 2.0;
                let (a, b) = (hz_to_x(f - half), hz_to_x(f + half));
                painter.rect_filled(
                    Rect::from_min_max(egui::pos2(a, img_rect.min.y), egui::pos2(b, img_rect.max.y)),
                    0.0,
                    Color32::from_rgba_unmultiplied(70, 160, 255, 40),
                );
                painter.line_segment([egui::pos2(hz_to_x(f), img_rect.min.y), egui::pos2(hz_to_x(f), img_rect.max.y)], Stroke::new(1.0_f32, col));
            }
            Mode::Ifkp => {
                let half = ifkp::bandwidth() / 2.0;
                let (a, b) = (hz_to_x(f - half), hz_to_x(f + half));
                painter.rect_filled(
                    Rect::from_min_max(egui::pos2(a, img_rect.min.y), egui::pos2(b, img_rect.max.y)),
                    0.0,
                    Color32::from_rgba_unmultiplied(70, 160, 255, 40),
                );
                painter.line_segment([egui::pos2(hz_to_x(f), img_rect.min.y), egui::pos2(hz_to_x(f), img_rect.max.y)], Stroke::new(1.0_f32, col));
            }
            Mode::Navtex => {
                for off in [-85.0, 85.0] {
                    let x = hz_to_x(f + off);
                    painter.line_segment([egui::pos2(x, img_rect.min.y), egui::pos2(x, img_rect.max.y)], Stroke::new(1.0_f32, col));
                }
            }
            Mode::Throb => {
                let half = self.s.throb.bandwidth() / 2.0;
                let (a, b) = (hz_to_x(f - half), hz_to_x(f + half));
                painter.rect_filled(
                    Rect::from_min_max(egui::pos2(a, img_rect.min.y), egui::pos2(b, img_rect.max.y)),
                    0.0,
                    Color32::from_rgba_unmultiplied(70, 160, 255, 40),
                );
                painter.line_segment([egui::pos2(hz_to_x(f), img_rect.min.y), egui::pos2(hz_to_x(f), img_rect.max.y)], Stroke::new(1.0_f32, col));
            }
            Mode::Packet => {
                let half = self.s.packet.shift() / 2.0;
                for off in [-half, half] {
                    let x = hz_to_x(f + off);
                    painter.line_segment([egui::pos2(x, img_rect.min.y), egui::pos2(x, img_rect.max.y)], Stroke::new(1.0_f32, col));
                }
            }
            Mode::Thor => {
                let half = self.s.thor.bandwidth() / 2.0;
                let (a, b) = (hz_to_x(f - half), hz_to_x(f + half));
                painter.rect_filled(
                    Rect::from_min_max(egui::pos2(a, img_rect.min.y), egui::pos2(b, img_rect.max.y)),
                    0.0,
                    Color32::from_rgba_unmultiplied(70, 160, 255, 40),
                );
                painter.line_segment([egui::pos2(hz_to_x(f), img_rect.min.y), egui::pos2(hz_to_x(f), img_rect.max.y)], Stroke::new(1.0_f32, col));
            }
            Mode::Domino => {
                let half = self.s.domino.bandwidth() / 2.0;
                let (a, b) = (hz_to_x(f - half), hz_to_x(f + half));
                painter.rect_filled(
                    Rect::from_min_max(egui::pos2(a, img_rect.min.y), egui::pos2(b, img_rect.max.y)),
                    0.0,
                    Color32::from_rgba_unmultiplied(70, 160, 255, 40),
                );
                painter.line_segment([egui::pos2(hz_to_x(f), img_rect.min.y), egui::pos2(hz_to_x(f), img_rect.max.y)], Stroke::new(1.0_f32, col));
            }
            Mode::Mfsk => {
                let half = self.s.mfsk.bandwidth() / 2.0;
                let (a, b) = (hz_to_x(f - half), hz_to_x(f + half));
                painter.rect_filled(
                    Rect::from_min_max(egui::pos2(a, img_rect.min.y), egui::pos2(b, img_rect.max.y)),
                    0.0,
                    Color32::from_rgba_unmultiplied(70, 160, 255, 40),
                );
                painter.line_segment([egui::pos2(hz_to_x(f), img_rect.min.y), egui::pos2(hz_to_x(f), img_rect.max.y)], Stroke::new(1.0_f32, col));
            }
            Mode::Olivia | Mode::Contestia => {
                let cfg = if self.s.mode == Mode::Olivia { self.s.olivia } else { self.s.contestia };
                let half = cfg.bandwidth as f32 / 2.0;
                let (a, b) = (hz_to_x(f - half), hz_to_x(f + half));
                painter.rect_filled(
                    Rect::from_min_max(egui::pos2(a, img_rect.min.y), egui::pos2(b, img_rect.max.y)),
                    0.0,
                    Color32::from_rgba_unmultiplied(70, 160, 255, 40),
                );
                painter.line_segment([egui::pos2(hz_to_x(f), img_rect.min.y), egui::pos2(hz_to_x(f), img_rect.max.y)], Stroke::new(1.0_f32, col));
            }
            Mode::Rtty => {
                for off in [-self.s.rtty.shift / 2.0, self.s.rtty.shift / 2.0] {
                    let x = hz_to_x(f + off);
                    painter.line_segment([egui::pos2(x, img_rect.min.y), egui::pos2(x, img_rect.max.y)], Stroke::new(1.0_f32, col));
                }
            }
        }

        if self.s.split {
            let x = hz_to_x(self.s.tx_freq);
            painter.line_segment([egui::pos2(x, img_rect.min.y), egui::pos2(x, img_rect.max.y)], Stroke::new(2.0_f32, TX_RED));
            painter.text(egui::pos2(x + 4.0, img_rect.min.y + 2.0), Align2::LEFT_TOP, "TX", FontId::proportional(12.0), TX_RED);
        }
        // left click/drag: receive frequency (and transmit too, unless split). right click: transmit frequency.
        if resp.clicked() || resp.dragged_by(egui::PointerButton::Primary) {
            if let Some(p) = resp.interact_pointer_pos() {
                let hz = (p.x - img_rect.min.x) / img_rect.width() * MAX_HZ;
                self.set_freq(hz);
            }
        }
        if resp.secondary_clicked() {
            if let Some(p) = resp.interact_pointer_pos() {
                let hz = (p.x - img_rect.min.x) / img_rect.width() * MAX_HZ;
                self.set_tx_freq(hz);
            }
        }
        if resp.hovered() {
            // mouse wheel tunes: 1 Hz per notch, 10 Hz with Shift, 100 Hz with Ctrl
            let (dy, shift, ctrl) = ui.input(|i| (if i.raw_scroll_delta.y != 0.0 { i.raw_scroll_delta.y } else { i.raw_scroll_delta.x }, i.modifiers.shift, i.modifiers.ctrl)); // Shift+wheel can arrive as horizontal
            if dy != 0.0 {
                let notches = (dy / 50.0).round();
                let notches = if notches == 0.0 { dy.signum() } else { notches };
                let step = if ctrl { 100.0 } else if shift { 10.0 } else { 1.0 };
                self.set_freq(self.s.freq + notches * step);
            }
        }
        if resp.hovered() {
            if let Some(p) = resp.hover_pos() {
                let hz = (p.x - img_rect.min.x) / img_rect.width() * MAX_HZ;
                painter.text(
                    egui::pos2(rect.max.x - 8.0, rect.min.y + 4.0),
                    Align2::RIGHT_TOP,
                    format!("{hz:.0} Hz"),
                    FontId::monospace(12.0),
                    Color32::WHITE,
                );
            }
        }
        let _ = waterfall::ROWS;
    }
}

fn card(ui: &mut egui::Ui, title: &str, body: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::none().fill(CARD).rounding(8.0).inner_margin(10.0).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(title).strong().color(ACCENT));
        ui.add_space(4.0);
        body(ui);
    });
    ui.add_space(10.0);
}

fn device_combo(ui: &mut egui::Ui, id: &str, devs: &[String], current: &mut String, changed: &mut bool) {
    let shown = if current.is_empty() { "System default".to_string() } else { current.clone() };
    egui::ComboBox::from_id_source(id).width(ui.available_width() - 8.0).selected_text(shown).show_ui(ui, |ui| {
        if ui.selectable_label(current.is_empty(), "System default").clicked() {
            current.clear();
            *changed = true;
        }
        for d in devs {
            if ui.selectable_label(current == d, d).clicked() {
                *current = d.clone();
                *changed = true;
            }
        }
    });
}

fn setup_style(ctx: &egui::Context) {
    let mut v = egui::Visuals::dark();
    v.panel_fill = PANEL;
    v.window_fill = PANEL;
    v.extreme_bg_color = Color32::from_rgb(10, 12, 18);
    v.selection.bg_fill = ACCENT.gamma_multiply(0.6);
    v.hyperlink_color = ACCENT;
    let r = egui::Rounding::same(6.0);
    v.widgets.noninteractive.rounding = r;
    v.widgets.inactive.rounding = r;
    v.widgets.hovered.rounding = r;
    v.widgets.active.rounding = r;
    v.widgets.inactive.weak_bg_fill = Color32::from_rgb(36, 42, 58);
    v.widgets.hovered.weak_bg_fill = Color32::from_rgb(48, 58, 82);
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(34, 40, 54));
    ctx.set_visuals(v);
    ctx.style_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 7.0);
        s.spacing.button_padding = egui::vec2(10.0, 5.0);
        for (_, f) in s.text_styles.iter_mut() {
            f.size *= 1.08;
        }
    });
}

#[cfg(test)]
mod ui_tests {
    use super::*;

    #[test]
    fn cwx_commands_for_the_radio_keyer() {
        let c = cwx_commands("  cq cq de w1aw \"k\"\n", 18);
        assert_eq!(c, vec!["cw wpm 18".to_string(), format!("cwx send \"CQ{0}CQ{0}DE{0}W1AW{0}K\"", '\u{7f}')]);
        assert!(cwx_commands("   ", 20).is_empty());
        assert_eq!(cwx_commands("e", 3)[0], "cw wpm 5");
    }

    #[test]
    fn callsign_detection() {
        for c in ["W1AW", "K1ABC", "G3XYZ", "9A1AA", "VE3XYZ/P", "DL1ABC", "JA1YPA"] {
            assert!(looks_like_call(c), "{c}");
        }
        for c in ["HELLO", "CQ", "DE", "599", "THE", "73", "2024", "A1", "ABCDEFGH"] {
            assert!(!looks_like_call(c), "{c}");
        }
    }

    #[test]
    fn split_selects_tx_frequency() {
        let mut s = Settings::default();
        s.freq = 1000.0;
        assert_eq!(s.tx_hz(), 1000.0, "no split: transmit where we receive");
        s.split = true;
        s.tx_freq = 0.0;
        assert_eq!(s.tx_hz(), 1000.0, "split with no TX frequency yet falls back to RX");
        s.tx_freq = 1650.0;
        assert_eq!(s.tx_hz(), 1650.0);
        s.freq = 1200.0; // retuning the receiver must not move the transmitter
        assert_eq!(s.tx_hz(), 1650.0);
    }

    #[test]
    fn utc_is_sane() {
        let (y, m, d, h, mi, s) = utc_now();
        assert!(y >= 2024 && (1..=12).contains(&m) && (1..=31).contains(&d) && h < 24 && mi < 60 && s < 60);
    }
}
