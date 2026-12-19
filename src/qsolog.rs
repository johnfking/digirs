//! QSO log stored as a standard ADIF (.adi) file, so it imports into any logger, LoTW, QRZ, eQSL and so on.
//! The file is the only copy: it is read when the app starts and one record is appended per logged contact.

use std::io::Write;
use std::path::PathBuf;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Qso {
    /// YYYYMMDD (UTC)
    pub date: String,
    /// HHMMSS (UTC)
    pub time_on: String,
    pub call: String,
    /// MHz as text, e.g. "14.070000"; may be empty
    pub freq_mhz: String,
    pub band: String,
    pub mode: String,
    pub submode: String,
    /// DigiRS's own name for the mode (kept in an APP_ field, so nothing is lost where ADIF has no match)
    pub app_mode: String,
    pub rst_sent: String,
    pub rst_rcvd: String,
    pub name: String,
    pub qth: String,
    pub comment: String,
    pub station_call: String,
}

/// ADIF band name for a frequency in MHz (empty when outside the amateur bands).
pub fn band_for(mhz: f64) -> &'static str {
    const BANDS: [(&str, f64, f64); 15] = [
        ("160m", 1.8, 2.0),
        ("80m", 3.5, 4.0),
        ("60m", 5.06, 5.45),
        ("40m", 7.0, 7.3),
        ("30m", 10.1, 10.15),
        ("20m", 14.0, 14.35),
        ("17m", 18.068, 18.168),
        ("15m", 21.0, 21.45),
        ("12m", 24.89, 24.99),
        ("10m", 28.0, 29.7),
        ("6m", 50.0, 54.0),
        ("2m", 144.0, 148.0),
        ("1.25m", 222.0, 225.0),
        ("70cm", 420.0, 450.0),
        ("23cm", 1240.0, 1300.0),
    ];
    BANDS.iter().find(|(_, lo, hi)| mhz >= *lo && mhz <= *hi).map(|b| b.0).unwrap_or("")
}

fn clean(v: &str) -> String {
    v.chars().map(|c| if c.is_ascii() && !c.is_control() { c } else if c.is_whitespace() { ' ' } else { '?' }).collect::<String>().trim().to_string()
}

fn field(out: &mut String, name: &str, value: &str) {
    let v = clean(value);
    if !v.is_empty() {
        out.push_str(&format!("<{name}:{}>{v} ", v.chars().count()));
    }
}

pub fn to_adif(q: &Qso) -> String {
    let mut s = String::new();
    field(&mut s, "CALL", &q.call.to_uppercase());
    field(&mut s, "QSO_DATE", &q.date);
    field(&mut s, "TIME_ON", &q.time_on);
    field(&mut s, "BAND", &q.band);
    field(&mut s, "FREQ", &q.freq_mhz);
    field(&mut s, "MODE", &q.mode);
    field(&mut s, "SUBMODE", &q.submode);
    field(&mut s, "RST_SENT", &q.rst_sent);
    field(&mut s, "RST_RCVD", &q.rst_rcvd);
    field(&mut s, "NAME", &q.name);
    field(&mut s, "QTH", &q.qth);
    field(&mut s, "COMMENT", &q.comment);
    field(&mut s, "STATION_CALLSIGN", &q.station_call.to_uppercase());
    field(&mut s, "APP_DIGIRS_MODE", &q.app_mode);
    s.push_str("<EOR>\n");
    s
}

/// Read every record from ADIF text. Tolerates a header, any tag case, and unknown fields.
pub fn parse_adif(text: &str) -> Vec<Qso> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = vec![];
    let mut cur = Qso::default();
    let mut any = false;
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '<' {
            i += 1;
            continue;
        }
        let Some(end) = chars[i..].iter().position(|&c| c == '>') else { break };
        let tag: String = chars[i + 1..i + end].iter().collect();
        i += end + 1;
        let mut parts = tag.split(':');
        let name = parts.next().unwrap_or("").to_ascii_uppercase();
        match name.as_str() {
            "EOH" => {
                cur = Qso::default();
                any = false;
            }
            "EOR" => {
                if any {
                    out.push(std::mem::take(&mut cur));
                }
                any = false;
            }
            _ => {
                let len: usize = parts.next().and_then(|l| l.trim().parse().ok()).unwrap_or(0);
                let val: String = chars[i..(i + len).min(chars.len())].iter().collect();
                i = (i + len).min(chars.len());
                let slot = match name.as_str() {
                    "CALL" => Some(&mut cur.call),
                    "QSO_DATE" => Some(&mut cur.date),
                    "TIME_ON" => Some(&mut cur.time_on),
                    "BAND" => Some(&mut cur.band),
                    "FREQ" => Some(&mut cur.freq_mhz),
                    "MODE" => Some(&mut cur.mode),
                    "SUBMODE" => Some(&mut cur.submode),
                    "RST_SENT" => Some(&mut cur.rst_sent),
                    "RST_RCVD" => Some(&mut cur.rst_rcvd),
                    "NAME" => Some(&mut cur.name),
                    "QTH" => Some(&mut cur.qth),
                    "COMMENT" => Some(&mut cur.comment),
                    "STATION_CALLSIGN" => Some(&mut cur.station_call),
                    "APP_DIGIRS_MODE" => Some(&mut cur.app_mode),
                    _ => None,
                };
                if let Some(slot) = slot {
                    *slot = val;
                    any = true;
                }
            }
        }
    }
    out
}

pub struct Logbook {
    pub qsos: Vec<Qso>,
    path: Option<PathBuf>,
}

impl Logbook {
    /// `None` keeps the log in memory only (demo mode).
    pub fn open(path: Option<PathBuf>) -> Self {
        let qsos = path.as_ref().and_then(|p| std::fs::read_to_string(p).ok()).map(|t| parse_adif(&t)).unwrap_or_default();
        Self { qsos, path }
    }

    pub fn path(&self) -> Option<&PathBuf> {
        self.path.as_ref()
    }

    pub fn add(&mut self, q: Qso) -> Result<(), String> {
        if let Some(p) = &self.path {
            let new_file = !p.exists();
            let mut f = std::fs::OpenOptions::new().create(true).append(true).open(p).map_err(|e| format!("{}: {e}", p.display()))?;
            if new_file {
                let hdr = "DigiRS QSO log\n<ADIF_VER:5>3.1.5 <PROGRAMID:6>DigiRS <EOH>\n";
                f.write_all(hdr.as_bytes()).map_err(|e| e.to_string())?;
            }
            f.write_all(to_adif(&q).as_bytes()).map_err(|e| e.to_string())?;
        }
        self.qsos.push(q);
        Ok(())
    }

    /// Earlier contacts with this callsign (ignoring a /P, /M... suffix on either side), oldest first.
    pub fn worked(&self, call: &str) -> Vec<&Qso> {
        let base = |c: &str| c.split('/').max_by_key(|p| p.len()).unwrap_or(c).to_uppercase();
        let want = base(call.trim());
        if want.is_empty() {
            return vec![];
        }
        self.qsos.iter().filter(|q| base(&q.call) == want).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Qso {
        Qso {
            date: "20261219".into(),
            time_on: "153000".into(),
            call: "k1abc".into(),
            freq_mhz: "14.070000".into(),
            band: "20m".into(),
            mode: "PSK".into(),
            submode: "PSK31".into(),
            app_mode: "BPSK31".into(),
            rst_sent: "599".into(),
            rst_rcvd: "579".into(),
            name: "Hiram".into(),
            qth: "Newington, CT".into(),
            comment: "tnx for the QSO\nnice signal".into(),
            station_call: "w1aw".into(),
        }
    }

    #[test]
    fn adif_roundtrip() {
        let q = sample();
        let text = format!("hdr\n<ADIF_VER:5>3.1.5 <EOH>\n{}{}", to_adif(&q), to_adif(&q));
        let back = parse_adif(&text);
        assert_eq!(back.len(), 2);
        assert_eq!(back[0].call, "K1ABC");
        assert_eq!(back[0].submode, "PSK31");
        assert_eq!(back[0].qth, "Newington, CT");
        assert_eq!(back[0].comment, "tnx for the QSO nice signal");
        assert_eq!(back[0].station_call, "W1AW");
    }

    #[test]
    fn parses_other_programs_output() {
        let t = "<adif_ver:5>3.1.0\n<programid:4>fldigi\n<eoh>\n<call:4>W1AW <qso_date:8>20200101 <time_on:4>1200 <mode:4>RTTY <freq:8>14.08300 <app_fldigi_x:3>abc <eor>\n";
        let q = parse_adif(t);
        assert_eq!(q.len(), 1);
        assert_eq!((q[0].call.as_str(), q[0].mode.as_str(), q[0].time_on.as_str()), ("W1AW", "RTTY", "1200"));
    }

    #[test]
    fn bands() {
        assert_eq!(band_for(14.070), "20m");
        assert_eq!(band_for(7.0475), "40m");
        assert_eq!(band_for(3.5805), "80m");
        assert_eq!(band_for(14.4), "");
    }

    #[test]
    fn file_append_and_reload_and_worked_before() {
        let p = std::env::temp_dir().join(format!("digirs-qsolog-test-{}.adi", std::process::id()));
        let _ = std::fs::remove_file(&p);
        let mut l = Logbook::open(Some(p.clone()));
        assert!(l.qsos.is_empty());
        l.add(sample()).unwrap();
        let mut q2 = sample();
        q2.call = "G3XYZ/P".into();
        l.add(q2).unwrap();
        let again = Logbook::open(Some(p.clone()));
        assert_eq!(again.qsos.len(), 2);
        assert_eq!(again.worked("K1ABC").len(), 1);
        assert_eq!(again.worked("k1abc/m").len(), 1, "portable suffix must not hide an earlier contact");
        assert_eq!(again.worked("G3XYZ").len(), 1);
        assert!(again.worked("W9ZZZ").is_empty());
        let body = std::fs::read_to_string(&p).unwrap();
        assert!(body.starts_with("DigiRS QSO log"));
        assert_eq!(body.matches("<EOH>").count(), 1);
        let _ = std::fs::remove_file(&p);
    }
}
