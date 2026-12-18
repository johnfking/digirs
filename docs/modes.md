# Modes

All modes use an 8 kHz internal sample rate. Every modem has been checked by loopback tests (clean, noisy, with tuning
error and from arbitrary start times). None has been compared against signals from other software yet, so
treat on-air interoperability as unproven and please report what you find.

| Mode | Character | Notes |
|---|---|---|
| **BPSK 31 to 500** | Single carrier, 31 to 500 baud | The workhorse chat mode. AFC follows drifting signals. Faster speeds need a clean, strong signal. |
| **QPSK 31 to 250** | BPSK plus error correction | A few dB better than BPSK at the same speed, but needs accurate tuning. |
| **PSKR** (63F, 125R, 250R, 500R) | BPSK with strong FEC and an interleaver | Copes with noise and fading much better than plain BPSK. Slower to start decoding, because it fills its interleaver first. |
| **RTTY** | 45 baud default, selectable baud and shift | Classic two-tone FSK. 50 baud with 85 Hz shift is unreliable. |
| **CW** | Morse, adaptive speed | The decoder finds the sender's speed. Click on the tone to put the marker on it. Tested on real off-air Morse. |
| **Olivia / Contestia** | Many-tone MFSK with strong FEC | Works well below the noise. Choose tones (4 to 256) and bandwidth (125 to 2000 Hz). No reversed tone order or 8-bit characters. |
| **MFSK 4 to 128, 64L, 128L** | Multi-tone FSK with FEC | MFSK16 is the usual one. No AFC, so tune accurately. |
| **DominoEX** (Micro, 4, 8, 16) | Incremental frequency keying | Tolerant of drift and multipath. |
| **THOR** (Micro to 100) | IFK with FEC | Faster variants use a longer code. |
| **IFKP** | 33-tone IFK, about 4 baud | Text only; no pictures. |
| **FSQ** (1.5, 2, 3, 4.5, 6 baud) | 33-tone IFK for chat | Plain chat; no directed commands, relaying or pictures. Messages carry your callsign. |
| **Throb / ThrobX** (1, 2, 4) | One or two tones from a small set | Very slow, upper case only. Tune to within about a hertz. |
| **NAVTEX / SITOR-B** | 100 baud, 170 Hz shift FSK with repeat | Every character is sent twice and a damaged one is repaired from its repeat. Real NAVTEX is on 518 and 490 kHz, which the band buttons do not reach. |
| **Packet** | AX.25 UI frames, 1200 baud (1200/2200 Hz) or 300 baud HF | Plain-text view of UI frames with CRC checking. |

## Not included

- **MT63**: not implemented yet.
- **Picture modes** (SSTV, WEFAX, Hellschreiber): not planned.
- 11025 Hz variants of some modes, PSK1000R, the 8PSK and multi-carrier PSK modes.

## Known limitations

- Only one signal is decoded at a time, at the marker.
- THOR and QPSK use hard decisions. Throb has no AFC, and MFSK has no AFC.
- Dial frequencies for the band buttons are approximate for many modes. Check your band plan.
