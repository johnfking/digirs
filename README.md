# DigiRS

A modern, cross-platform (Windows + Linux) digital-mode terminal for ham radio, written in Rust.
A from-scratch replacement for Fldigi's core workflow, with first-class FlexRadio support.

![DigiRS receiving two BPSK31 signals](docs/screenshot.png)

*Receive view: demo mode (digirs --demo) feeds two synthetic PSK31 signals into the waterfall.*

![FlexRadio controls](docs/flex.png)

*Flex controls against the simulated radio in examples/fake_flex.rs (digirs --demo --fake-flex). Not a real radio.*

## Features
- **Modes:** BPSK at 31-500 baud, QPSK at 31-250 baud, PSKR (PSK63F, 125R, 250R, 500R), RTTY (selectable baud and shift), CW (adaptive speed), MFSK (4, 8, 16, 31, 32, 64, 128 and the long-interleave 64L/128L), DominoEX (Micro, 4, 8, 16), THOR (Micro, 4, 8, 16, 25x4, 50x1, 50x2, 100), AX.25 packet (1200 and 300 baud AFSK), Throb and ThrobX (1, 2, 4), NAVTEX / SITOR-B, IFKP, FSQ, Olivia MFSK and Contestia (4-256 tones, 125-2000 Hz), receive and transmit
- **Waterfall:** live, click/drag to tune, PSK31 AFC
- **FlexRadio (SmartSDR API):** LAN discovery, slice frequency/mode/TX-slice control, RF and tune power,
  TUNE, PTT, and audio carried over the network (VITA-49 DAX streams), so no DAX driver or sound card is needed
- **Other rigs:** PTT via serial RTS/DTR, Kenwood/Elecraft or Yaesu CAT, or Hamlib `rigctld`
- **Sound card I/O** via `cpal` (WASAPI / ALSA / PipeWire / Pulse) for non-Flex setups
- Macros with `{MYCALL} {CALL} {MYNAME} {MYQTH}`, persisted settings

## Status
Early. The modems are covered by loopback tests (including noise and frequency offset) and the Flex
protocol by tests against a fake radio. **The Flex path has not yet been verified against real hardware**;
test with a dummy load at low power first.

## Not yet
Logging/ADIF, QPSK/PSK63+, Olivia/MFSK, type-ahead TX, Icom CI-V.

## Build
    cargo run --release

Linux needs: `libasound2-dev libxkbcommon-dev libwayland-dev libx11-dev` (Debian/Ubuntu names).
Windows: allow DigiRS through the firewall (UDP) so Flex network audio can reach it.

## Tests
    cargo test

## License
GPL-3.0-only. See [LICENSE](LICENSE).

The Olivia modem is a Rust port of the algorithm by Pawel Jalocha (SP9VRC) as implemented in Fldigi (GPL). It is verified by loopback tests only so far, not yet against signals from other Olivia software. Reversed tone order, Contestia and 8-bit characters are not implemented.
