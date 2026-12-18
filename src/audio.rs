//! Cross-platform sound-card I/O via cpal (WASAPI on Windows, ALSA/Pulse/PipeWire on Linux).

use crate::dsp::{Downsampler, Upsampler};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, FromSample, Sample, SampleFormat, SizedSample, Stream, StreamConfig};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

pub struct Audio {
    /// 8 kHz mono samples captured since the UI last drained them.
    pub rx: Arc<Mutex<Vec<f32>>>,
    /// 8 kHz mono samples queued for transmission.
    pub tx: Arc<Mutex<VecDeque<f32>>>,
    /// 8 kHz audio queued for the speakers (receive monitor).
    pub mon: Arc<Mutex<VecDeque<f32>>>,
    mon_stream: Option<Stream>,
    pub mon_error: Option<String>,
    in_stream: Option<Stream>,
    out_stream: Option<Stream>,
    pub in_error: Option<String>,
    pub out_error: Option<String>,
    /// When true, audio is carried over the network (Flex) and the sound card is not used.
    pub net: bool,
}

pub fn input_devices() -> Vec<String> {
    let host = cpal::default_host();
    host.input_devices().map(|d| d.filter_map(|d| d.name().ok()).collect()).unwrap_or_default()
}

pub fn output_devices() -> Vec<String> {
    let host = cpal::default_host();
    host.output_devices().map(|d| d.filter_map(|d| d.name().ok()).collect()).unwrap_or_default()
}

fn find(devs: impl Iterator<Item = Device>, name: &str) -> Option<Device> {
    if name.is_empty() {
        return None;
    }
    devs.into_iter().find(|d| d.name().map(|n| n == name).unwrap_or(false))
}

impl Audio {
    pub fn new() -> Self {
        Self {
            rx: Arc::new(Mutex::new(Vec::new())),
            tx: Arc::new(Mutex::new(VecDeque::new())),
            mon: Arc::new(Mutex::new(VecDeque::new())),
            mon_stream: None,
            mon_error: None,
            in_stream: None,
            out_stream: None,
            in_error: None,
            out_error: None,
            net: false,
        }
    }

    pub fn io(&self) -> crate::netaudio::NetIo {
        crate::netaudio::NetIo { rx: self.rx.clone(), tx: self.tx.clone() }
    }

    /// Switch between sound-card audio and network audio. Leaving network mode reopens the devices.
    pub fn set_net(&mut self, on: bool, input: &str, output: &str) {
        if on == self.net {
            return;
        }
        self.tx.lock().unwrap().clear();
        self.rx.lock().unwrap().clear();
        if on {
            self.in_stream = None;
            self.out_stream = None;
            self.in_error = None;
            self.out_error = None;
            self.net = true;
        } else {
            self.net = false;
            self.open_input(input);
            self.open_output(output);
        }
    }

    pub fn open_input(&mut self, name: &str) {
        if self.net {
            return;
        }
        self.in_stream = None;
        self.in_error = None;
        match self.try_open_input(name) {
            Ok(s) => self.in_stream = Some(s),
            Err(e) => self.in_error = Some(e),
        }
    }

    pub fn open_output(&mut self, name: &str) {
        if self.net {
            return;
        }
        self.out_stream = None;
        self.out_error = None;
        match self.try_open_output(name) {
            Ok(s) => self.out_stream = Some(s),
            Err(e) => self.out_error = Some(e),
        }
    }

    /// Open (or close, with `enable == false`) the speaker monitor on the named output device.
    pub fn open_monitor(&mut self, enable: bool, name: &str) {
        self.mon_stream = None;
        self.mon_error = None;
        self.mon.lock().unwrap().clear();
        if !enable {
            return;
        }
        match self.try_open_monitor(name) {
            Ok(s) => self.mon_stream = Some(s),
            Err(e) => self.mon_error = Some(e),
        }
    }

    pub fn monitor_on(&self) -> bool {
        self.mon_stream.is_some()
    }

    /// Queue received audio for the speakers, keeping at most half a second buffered.
    pub fn monitor(&self, samples: &[f32], gain: f32) {
        if self.mon_stream.is_none() {
            return;
        }
        if let Ok(mut q) = self.mon.lock() {
            q.extend(samples.iter().map(|x| (x * gain).clamp(-1.0, 1.0)));
            if q.len() > 4000 {
                let drop = q.len() - 4000;
                q.drain(..drop);
            }
        }
    }

    fn try_open_monitor(&self, name: &str) -> Result<Stream, String> {
        let host = cpal::default_host();
        let dev = find(host.output_devices().map_err(|e| e.to_string())?, name)
            .or_else(|| host.default_output_device())
            .ok_or("no output device")?;
        let cfg = dev.default_output_config().map_err(|e| e.to_string())?;
        let fmt = cfg.sample_format();
        let config: StreamConfig = cfg.into();
        let shared = self.mon.clone();
        let s = match fmt {
            SampleFormat::F32 => build_out::<f32>(&dev, &config, shared),
            SampleFormat::I16 => build_out::<i16>(&dev, &config, shared),
            SampleFormat::U16 => build_out::<u16>(&dev, &config, shared),
            SampleFormat::I32 => build_out::<i32>(&dev, &config, shared),
            f => Err(format!("unsupported sample format {f:?}")),
        }?;
        s.play().map_err(|e| e.to_string())?;
        Ok(s)
    }

    pub fn output_ok(&self) -> bool {
        self.net || self.out_stream.is_some()
    }

    fn try_open_input(&self, name: &str) -> Result<Stream, String> {
        let host = cpal::default_host();
        let dev = find(host.input_devices().map_err(|e| e.to_string())?, name)
            .or_else(|| host.default_input_device())
            .ok_or("no input device")?;
        let cfg = dev.default_input_config().map_err(|e| e.to_string())?;
        let fmt = cfg.sample_format();
        let config: StreamConfig = cfg.into();
        let shared = self.rx.clone();
        let s = match fmt {
            SampleFormat::F32 => build_in::<f32>(&dev, &config, shared),
            SampleFormat::I16 => build_in::<i16>(&dev, &config, shared),
            SampleFormat::U16 => build_in::<u16>(&dev, &config, shared),
            SampleFormat::I32 => build_in::<i32>(&dev, &config, shared),
            f => Err(format!("unsupported sample format {f:?}")),
        }?;
        s.play().map_err(|e| e.to_string())?;
        Ok(s)
    }

    fn try_open_output(&self, name: &str) -> Result<Stream, String> {
        let host = cpal::default_host();
        let dev = find(host.output_devices().map_err(|e| e.to_string())?, name)
            .or_else(|| host.default_output_device())
            .ok_or("no output device")?;
        let cfg = dev.default_output_config().map_err(|e| e.to_string())?;
        let fmt = cfg.sample_format();
        let config: StreamConfig = cfg.into();
        let shared = self.tx.clone();
        let s = match fmt {
            SampleFormat::F32 => build_out::<f32>(&dev, &config, shared),
            SampleFormat::I16 => build_out::<i16>(&dev, &config, shared),
            SampleFormat::U16 => build_out::<u16>(&dev, &config, shared),
            SampleFormat::I32 => build_out::<i32>(&dev, &config, shared),
            f => Err(format!("unsupported sample format {f:?}")),
        }?;
        s.play().map_err(|e| e.to_string())?;
        Ok(s)
    }
}

fn build_in<T>(dev: &Device, cfg: &StreamConfig, shared: Arc<Mutex<Vec<f32>>>) -> Result<Stream, String>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let ch = cfg.channels as usize;
    let mut ds = Downsampler::new(cfg.sample_rate.0 as f32);
    let mut scratch: Vec<f32> = Vec::new();
    dev.build_input_stream(
        cfg,
        move |data: &[T], _| {
            scratch.clear();
            for frame in data.chunks(ch) {
                let mut s = 0.0;
                for &x in frame {
                    s += f32::from_sample(x);
                }
                ds.push(s / ch as f32, &mut scratch);
            }
            if let Ok(mut q) = shared.lock() {
                q.extend_from_slice(&scratch);
                if q.len() > 8000 * 10 {
                    let drop = q.len() - 8000 * 10;
                    q.drain(..drop);
                }
            }
        },
        |e| eprintln!("audio input error: {e}"),
        None,
    )
    .map_err(|e| e.to_string())
}

fn build_out<T>(dev: &Device, cfg: &StreamConfig, shared: Arc<Mutex<VecDeque<f32>>>) -> Result<Stream, String>
where
    T: SizedSample + FromSample<f32>,
{
    let ch = cfg.channels as usize;
    let mut up = Upsampler::new(cfg.sample_rate.0 as f32);
    dev.build_output_stream(
        cfg,
        move |data: &mut [T], _| {
            let mut q = shared.lock().unwrap();
            for frame in data.chunks_mut(ch) {
                let y = up.next(&mut || q.pop_front()).unwrap_or(0.0);
                let v = T::from_sample(y);
                for o in frame.iter_mut() {
                    *o = v;
                }
            }
        },
        |e| eprintln!("audio output error: {e}"),
        None,
    )
    .map_err(|e| e.to_string())
}
