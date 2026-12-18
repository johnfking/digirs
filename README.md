<p align="center">
  <img src="docs/banner.png" alt="DigiRS: modern digital modes for ham radio" width="100%">
</p>

<p align="center">
  <a href="https://github.com/johnfking/digirs/actions/workflows/build.yml"><img src="https://github.com/johnfking/digirs/actions/workflows/build.yml/badge.svg" alt="build"></a>
  <img src="https://img.shields.io/badge/license-GPL--3.0-blue" alt="GPL-3.0">
  <img src="https://img.shields.io/badge/Rust-stable-orange" alt="Rust">
  <img src="https://img.shields.io/badge/platform-Windows%20%7C%20Linux-lightgrey" alt="Windows and Linux">
</p>

**DigiRS** is a digital-modes terminal for amateur radio: the everyday core of Fldigi, rebuilt from scratch in
Rust with a modern interface, on Windows and Linux. It has first-class **FlexRadio** support, including
network audio, so a Flex needs no DAX driver and no virtual sound card.

<p align="center">
  <img src="docs/screenshot.png" alt="DigiRS receiving two BPSK31 signals" width="100%">
</p>

*Receive view in demo mode (`digirs --demo`), which feeds two synthetic PSK31 signals into the waterfall.*

## Why

Fldigi works, but it is a 1990s-style toolkit: dense, dated and hard to extend. DigiRS keeps the part you use
every day (waterfall, decoders, macros, rig control) in a single clean window. Each mode has a quick
panel for the settings you change on the air, and a settings window for everything else.

## Modes

| Family | Modes |
|---|---|
| PSK | BPSK 31 / 63 / 125 / 250 / 500, QPSK 31 / 63 / 125 / 250, **PSKR** (PSK63F, 125R, 250R, 500R) |
| Keyboard | RTTY (selectable baud and shift), CW (adaptive speed decoder) |
| Weak signal | **Olivia** and **Contestia** (4 to 256 tones, 125 to 2000 Hz), **MFSK** 4 / 8 / 16 / 31 / 32 / 64 / 128 and the long-interleave 64L / 128L |
| IFK | **DominoEX** (Micro, 4, 8, 16), **THOR** (Micro, 4, 8, 16, 25x4, 50x1, 50x2, 100), **IFKP**, **FSQ** (1.5 to 6 baud chat) |
| Other | **Throb** and ThrobX (1, 2, 4), **NAVTEX / SITOR-B**, **AX.25 packet** (1200 and 300 baud) |

All of them receive and transmit. MT63 is not implemented yet, and picture modes (SSTV, WEFAX, Hellschreiber) are
not planned. Details and per-mode notes are in [docs/modes.md](docs/modes.md).

## Features

- **Waterfall** with click and drag tuning, markers sized to the active mode, and PSK AFC
- **FlexRadio (SmartSDR API):** LAN discovery with automatic connect, slice frequency / mode / TX slice,
  band buttons that jump to each mode's calling frequency, RF and tune power, TUNE, PTT, and **audio carried
  over the network** (VITA-49 DAX streams). See [docs/flexradio.md](docs/flexradio.md)
- **Other rigs:** PTT through serial RTS/DTR, Kenwood / Elecraft or Yaesu CAT, or Hamlib `rigctld`
- **Sound card I/O** through `cpal` (WASAPI, ALSA, PipeWire, Pulse) for everything that is not a Flex
- **Receive monitor:** hear the received audio on your speakers or headphones, with its own device and volume
- **Per-mode settings:** a Mode card for the active mode plus a settings window with a tab for every mode
- **Panels:** show only the sections you use (Radio, Station, Audio, Receive, Macros)
- **Macros** with `{MYCALL}`, `{CALL}`, `{MYNAME}` and `{MYQTH}`; settings are remembered
- **Recorder:** save received audio to a WAV file, handy for bug reports and for testing decoders

<p align="center">
  <img src="docs/mode-settings.png" alt="The mode settings window" width="100%">
</p>

## Status

DigiRS is young. Be clear about what has been checked:

- Every modem passes **loopback tests**: clean, with noise, with tuning error, and from arbitrary start times.
  That proves the transmitter and receiver agree with each other. It does **not** prove they agree with other
  software, which is the thing to watch when you try a mode on the air. Reports are welcome.
- The CW decoder has been tried on real off-air Morse and the Flex receive path on a real FLEX-8400.
- **Nothing has been transmitted on the air yet.** The transmit path (keying, power control) exists but has not
  been tested with a real radio. Use a dummy load and low power first.

## Install

Download the latest build for Windows or Linux from [Releases](https://github.com/johnfking/digirs/releases).
Every change to `main` is built and published automatically, numbered build-1, build-2 and so on. On Linux the
binary needs the ALSA and X11 or Wayland libraries that a desktop already has.

Or build it yourself:

```
cargo run --release
```

- **Linux** needs `libasound2-dev libxkbcommon-dev libwayland-dev libx11-dev` (Debian and Ubuntu names).
- **Windows:** allow DigiRS through the firewall (UDP) so Flex network audio can reach it.

Then read [docs/getting-started.md](docs/getting-started.md).

## Trying it without a radio

```
digirs --demo               two synthetic PSK31 signals on the waterfall
digirs --demo --fake-flex   connect to a simulated FlexRadio (run `cargo run --example fake_flex` first)
```

## Documentation

- [Getting started](docs/getting-started.md): first run, audio, rig control, making a contact
- [Modes](docs/modes.md): what each mode is for and how it behaves
- [FlexRadio](docs/flexradio.md): connection, network audio, power and safety
- [Architecture](docs/architecture.md): how the code is laid out, for contributors
- [Contributing](CONTRIBUTING.md)

## Credits and license

GPL-3.0-only. See [LICENSE](LICENSE).

DigiRS stands on the shoulders of the amateur-radio digital-mode community. Most modems are Rust ports of the
algorithms as implemented in [Fldigi](https://github.com/w1hkj/fldigi) (GPL), and the designs belong to their
authors: Olivia (Pawel Jalocha, SP9VRC), MFSK and DominoEX (Murray Greenman, ZL1BPU), the MFSK varicode (IZ8BLY),
and THOR, Throb, IFKP and FSQ. Thanks to everyone who published their work.
