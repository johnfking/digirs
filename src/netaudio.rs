//! Flex DAX audio over the network (VITA-49 over UDP). Replaces the sound card entirely:
//! RX packets (24 kHz mono) are downsampled to the 8 kHz modem rate; the TX queue is upsampled
//! and sent to the radio at real-time pace.

use crate::dsp::{Downsampler, Upsampler};
use crate::flex;
use std::collections::VecDeque;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Shared sample queues owned by the app's Audio object.
#[derive(Clone)]
pub struct NetIo {
    pub rx: Arc<Mutex<Vec<f32>>>,
    pub tx: Arc<Mutex<VecDeque<f32>>>,
}

pub struct NetAudio {
    pub port: u16,
    pub rx_stream: Arc<AtomicU32>,
    pub tx_stream: Arc<AtomicU32>,
    pub rx_packets: Arc<AtomicU64>,
    pub tx_packets: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    handles: Vec<JoinHandle<()>>,
}

impl NetAudio {
    pub fn start(radio: IpAddr, io: NetIo) -> Result<NetAudio, String> {
        let sock = UdpSocket::bind("0.0.0.0:0").map_err(|e| format!("UDP bind: {e}"))?;
        let port = sock.local_addr().map_err(|e| e.to_string())?.port();
        sock.set_read_timeout(Some(Duration::from_millis(100))).ok();
        let dest = SocketAddr::new(radio, 4991);
        let tx_sock = sock.try_clone().map_err(|e| e.to_string())?;

        let stop = Arc::new(AtomicBool::new(false));
        let rx_stream = Arc::new(AtomicU32::new(0));
        let tx_stream = Arc::new(AtomicU32::new(0));
        let rx_packets = Arc::new(AtomicU64::new(0));
        let tx_packets = Arc::new(AtomicU64::new(0));

        // ---- RX thread
        let rx_handle = {
            let (stop, sid, cnt, io) = (stop.clone(), rx_stream.clone(), rx_packets.clone(), io.clone());
            std::thread::spawn(move || {
                let mut buf = [0u8; 2048];
                let mut ds = Downsampler::new(flex::DAX_RATE);
                let (mut pcm, mut out) = (Vec::new(), Vec::new());
                while !stop.load(Relaxed) {
                    let Ok((n, _)) = sock.recv_from(&mut buf) else { continue };
                    let Some(v) = flex::parse_vita(&buf[..n]) else { continue };
                    let want = sid.load(Relaxed);
                    if v.class_id != flex::DAX_REDUCED_CLASS || (want != 0 && v.stream_id != want) {
                        continue;
                    }
                    cnt.fetch_add(1, Relaxed);
                    pcm.clear();
                    out.clear();
                    flex::pcm_to_f32(v.payload, &mut pcm);
                    for &s in &pcm {
                        ds.push(s, &mut out);
                    }
                    if let Ok(mut q) = io.rx.lock() {
                        q.extend_from_slice(&out);
                        if q.len() > 8000 * 10 {
                            let drop = q.len() - 8000 * 10;
                            q.drain(..drop);
                        }
                    }
                }
            })
        };

        // ---- TX thread (always drains the queue so a transmission can never hang the PTT)
        let tx_handle = {
            let (stop, sid, cnt) = (stop.clone(), tx_stream.clone(), tx_packets.clone());
            std::thread::spawn(move || {
                let mut up = Upsampler::new(flex::DAX_RATE);
                let period = Duration::from_secs_f64(flex::DAX_PKT_SAMPLES as f64 / flex::DAX_RATE as f64);
                let mut next = Instant::now();
                let mut count: u8 = 0;
                let mut samples: Vec<i16> = Vec::with_capacity(flex::DAX_PKT_SAMPLES);
                while !stop.load(Relaxed) {
                    let now = Instant::now();
                    if next > now {
                        std::thread::sleep(next - now);
                    }
                    samples.clear();
                    {
                        let mut q = io.tx.lock().unwrap();
                        if q.is_empty() {
                            drop(q);
                            next = Instant::now() + period; // idle: no packets, just poll
                            continue;
                        }
                        let mut src = || q.pop_front();
                        while samples.len() < flex::DAX_PKT_SAMPLES {
                            match up.next(&mut src) {
                                Some(y) => samples.push((y.clamp(-1.0, 1.0) * 32767.0) as i16),
                                None => break,
                            }
                        }
                    }
                    samples.resize(flex::DAX_PKT_SAMPLES, 0);
                    let id = sid.load(Relaxed);
                    if id != 0 {
                        let pkt = flex::build_tx_packet(id, count, &samples);
                        if tx_sock.send_to(&pkt, dest).is_ok() {
                            cnt.fetch_add(1, Relaxed);
                        }
                    }
                    count = (count + 1) & 0x0f;
                    next += period;
                    if next + period * 4 < Instant::now() {
                        next = Instant::now(); // fell far behind: resync rather than burst
                    }
                }
            })
        };

        Ok(NetAudio { port, rx_stream, tx_stream, rx_packets, tx_packets, stop, handles: vec![rx_handle, tx_handle] })
    }

    pub fn ready(&self) -> bool {
        self.rx_stream.load(Relaxed) != 0 && self.tx_stream.load(Relaxed) != 0
    }
}

impl Drop for NetAudio {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        for h in self.handles.drain(..) {
            let _ = h.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Loopback: pretend to be the radio. TX packets sent by NetAudio must arrive at a fake radio
    /// socket carrying the right stream id; packets sent back must land in the RX queue at 8 kHz.
    #[test]
    fn udp_loopback() {
        let radio = UdpSocket::bind("127.0.0.1:4991");
        let Ok(radio) = radio else {
            eprintln!("port 4991 busy (SmartSDR running?); skipping");
            return;
        };
        radio.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let io = NetIo { rx: Arc::new(Mutex::new(Vec::new())), tx: Arc::new(Mutex::new(VecDeque::new())) };
        let na = NetAudio::start("127.0.0.1".parse().unwrap(), io.clone()).unwrap();
        na.tx_stream.store(0x8400_0001, Relaxed);
        na.rx_stream.store(0x0400_0002, Relaxed);
        io.tx.lock().unwrap().extend((0..800).map(|i| (i as f32 * 0.05).sin() * 0.5)); // 100 ms @ 8 kHz

        let mut buf = [0u8; 2048];
        let (n, from) = radio.recv_from(&mut buf).expect("tx packet");
        let v = flex::parse_vita(&buf[..n]).unwrap();
        assert_eq!((v.stream_id, v.class_id, v.payload.len()), (0x8400_0001, flex::DAX_REDUCED_CLASS, 256));

        // radio -> client audio: 3 packets of constant 0.25 (24 kHz) => 128 samples ~ 42.7 @ 8k each
        let mut p = flex::build_tx_packet(0x0400_0002, 0, &[8192; 128]);
        p[0] = 0x38; // ext data with stream id, as the radio sends
        for _ in 0..3 {
            radio.send_to(&p, SocketAddr::new("127.0.0.1".parse().unwrap(), from.port())).unwrap();
        }
        std::thread::sleep(Duration::from_millis(300));
        let got = io.rx.lock().unwrap().clone();
        assert!(got.len() >= 120 && got.len() <= 130, "got {}", got.len());
        assert!((got[10] - 0.25).abs() < 0.01);
        assert!(na.rx_packets.load(Relaxed) == 3);
        assert!(io.tx.lock().unwrap().len() < 800, "tx queue should drain");
    }
}
