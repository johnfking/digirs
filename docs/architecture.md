# Architecture

DigiRS is a single Rust binary built on [egui/eframe](https://github.com/emilk/egui) (UI), `cpal` (sound card
audio), `rustfft` (waterfall), `serialport` (CAT and PTT) and `socket2` (Flex networking). Source is in `src/`.

```
audio in ---> waterfall ----------------------> display
(sound card or   |
 Flex DAX)       +--> mode demodulator --> text --> receive pane
                 
text ---> mode modulator ---> audio out (sound card or Flex DAX) ---> radio
```

All signal processing runs at an **8 kHz** internal sample rate. `audio.rs` and `netaudio.rs` resample at the edges.

## Layout

| File | Role |
|---|---|
| `main.rs` | Window setup, module list |
| `app.rs` | The UI and the glue: modes, settings, macros, the top bar, the Mode card and settings window |
| `waterfall.rs` | FFT waterfall and auto-ranging |
| `audio.rs` | Sound card I/O and the speaker monitor |
| `netaudio.rs` | Flex DAX over UDP (VITA-49) |
| `flex.rs` | SmartSDR protocol: parsing, state, discovery |
| `rig.rs` | CAT and PTT worker (serial, Flex API, rigctld) |
| `dsp.rs` | Shared DSP helpers: complex type, resamplers |
| `fec.rs` | Convolutional encoder, soft Viterbi decoder and interleaver shared by several modes |
| `ifk.rs` | Receiver front end shared by the incremental-frequency-keying modes |
| `psk31.rs`, `rtty.rs`, `cw.rs`, `olivia.rs`, `mfsk.rs`, `dominoex.rs`, `thor.rs`, `throb.rs`, `ifkp.rs`, `fsq.rs`, `navtex.rs`, `packet.rs` | One modem each |
| `*_varicode.rs`, `varicode_table.rs` | Character code tables |

## What a modem looks like

Each modem has the same shape:

```rust
let mut tx = Modulator::new(config, audio_freq);
let samples: Vec<f32> = tx.transmit_text("CQ CQ DE K1ABC", amplitude);

let mut rx = Demodulator::new(config, audio_freq);
let mut text = String::new();
rx.process(&samples, &mut text);      // call repeatedly with each chunk of audio
```

`Demodulator::process` is fed the received audio in chunks and appends decoded text. A `locked()` method says
whether it currently sees a signal, which drives the indicator in the top bar.

## Tests

Every modem has loopback tests in its own file: transmit text, add noise and a tuning offset, start the
receiver at an arbitrary time, and require the text to come back. They also check that noise alone prints
nothing. Run them with `cargo test`.

The Flex code is tested against a fake radio, and `examples/fake_flex.rs` runs the same simulator for the UI.

## Adding a mode

1. Write `src/yourmode.rs` with `Modulator`, `Demodulator` and a `Config` if it has variants, plus loopback tests.
2. Add `mod yourmode;` to `main.rs`.
3. In `app.rs`, add the `Mode` variant (and to `Mode::ALL`), its label, default frequency and band-button
   frequencies, a settings field, the demodulator field, a `mode_controls` arm, the transmit and receive
   dispatch, the top-bar indicator and the waterfall marker.
4. Add it to `docs/modes.md` and the README.
