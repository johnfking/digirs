//! A tiny simulated FlexRadio for development without hardware.
//!
//!     cargo run --example fake_flex          # listens on 127.0.0.1:4992
//!     cargo run --release -- --demo --fake-flex
//!
//! It speaks just enough of the SmartSDR TCP API (status lines, replies, slice tune/set, power,
//! tune, xmit) to exercise the Flex controls. It does NOT stream audio.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};

struct Radio {
    freq: f64,
    mode: String,
    rfpower: u32,
    tunepower: u32,
    tuning: bool,
    dax: bool,
}

fn status(r: &Radio) -> String {
    format!(
        "S0|slice 0 in_use=1 RF_frequency={:.6} mode={} tx=1 active=1\n\
         S0|transmit rfpower={} tunepower={} dax={} tune={}\n",
        r.freq,
        r.mode,
        r.rfpower,
        r.tunepower,
        r.dax as u8,
        r.tuning as u8
    )
}

fn serve(mut s: TcpStream) -> std::io::Result<()> {
    let mut r = Radio { freq: 14.070, mode: "DIGU".into(), rfpower: 25, tunepower: 10, tuning: false, dax: false };
    s.write_all(b"V1.4.0.0\nH0A1B2C3D\n")?;
    let mut rd = BufReader::new(s.try_clone()?);
    let mut line = String::new();
    while rd.read_line(&mut line)? > 0 {
        let cmd = line.trim().to_string();
        line.clear();
        let Some((seq, body)) = cmd.split_once('|') else { continue };
        let seq = seq.trim_start_matches('C');
        let mut w: Vec<&str> = body.split_whitespace().collect();
        let mut out = format!("R{seq}|0|\n");
        match w.as_slice() {
            ["sub", "slice", "all"] => {
                out.push_str(&status(&r));
                out.push_str("S0|radio nickname=Shack_Flex\nS0|interlock state=READY\n");
            }
            ["slice", "tune", _, f, ..] => {
                r.freq = f.parse().unwrap_or(r.freq);
                out.push_str(&status(&r));
            }
            ["slice", "set", _, kv, ..] => {
                if let Some(m) = kv.strip_prefix("mode=") {
                    r.mode = m.to_uppercase();
                }
                out.push_str(&status(&r));
            }
            ["transmit", "set", kv, ..] => {
                if let Some(v) = kv.strip_prefix("rfpower=") {
                    r.rfpower = v.parse().unwrap_or(r.rfpower);
                } else if let Some(v) = kv.strip_prefix("tunepower=") {
                    r.tunepower = v.parse().unwrap_or(r.tunepower);
                } else if let Some(v) = kv.strip_prefix("dax=") {
                    r.dax = v == "1";
                }
                out.push_str(&status(&r));
            }
            ["transmit", "tune", v] => {
                r.tuning = matches!(*v, "on" | "1");
                out.push_str(&status(&r));
                out.push_str(&format!("S0|interlock state={}\n", if r.tuning { "TRANSMITTING" } else { "READY" }));
            }
            ["xmit", v] => out.push_str(&format!("S0|interlock state={}\n", if *v == "1" { "TRANSMITTING" } else { "READY" })),
            _ => {}
        }
        w.clear();
        s.write_all(out.as_bytes())?;
    }
    Ok(())
}

fn main() -> std::io::Result<()> {
    let l = TcpListener::bind("127.0.0.1:4992")?;
    println!("fake Flex listening on 127.0.0.1:4992 (Ctrl+C to stop)");
    for s in l.incoming() {
        let s = s?;
        std::thread::spawn(move || {
            let _ = serve(s);
        });
    }
    Ok(())
}
