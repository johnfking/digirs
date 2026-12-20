# Getting started

## 1. Run it

```
cargo run --release
```

On first start DigiRS opens with PSK31 selected, the waterfall on the left and the settings cards on the right.
`digirs --demo` runs with two synthetic signals so you can look around without a radio.

## 2. Tell it who you are

In the **Station** card enter your callsign, name and QTH. These feed the macros (`{MYCALL}`, `{MYNAME}`,
`{MYQTH}`) and are put in front of FSQ and packet transmissions.

## 3. Get audio in and out

### FlexRadio
Use the **Radio** card: DigiRS looks for radios on your network, and clicking yours connects. Audio then travels
over the network and the **Audio** card says so. No DAX driver or virtual cable is needed.
See [flexradio.md](flexradio.md).

### Any other radio
In the **Audio** card pick the input (receiver audio) and output (to the transmitter) sound devices. A USB
sound interface or the radio's built-in USB codec both work. Pick the radio under **Radio (CAT / PTT)**:

- **None (VOX)**: the radio keys itself from the audio.
- **Serial RTS or DTR**: PTT on a serial port.
- **Kenwood / Elecraft** or **Yaesu** CAT over a serial port.
- **Hamlib rigctld**: point DigiRS at a running `rigctld`.

### Hear it
Tick **Hear received audio on speakers** in the Audio card and choose your speakers or headphones. This is a
separate output from the one that goes to your transmitter. If you hear nothing, check that the waterfall
is moving: with no received audio there is nothing to play.

## 4. Pick a mode

The row of buttons under the title selects the mode. The **Mode** card on the right holds the settings you
change on the air (speed, variant). **Mode settings...** opens a window with a tab per mode, so you can set up
all of them without switching.

The **Panels** menu hides cards you rarely need.

## 5. Tune

Click on a signal in the waterfall. The marker shows the audio frequency and the width of the active mode.
Decoded text appears in the large receive pane. Most modes show a signal indicator beside the frequency.

Tips:

- On a Flex, use a **digital (DIGU) or USB slice** for audio modes. In a CW slice the radio shifts the
  signal to your CW pitch, so look for the trace near that pitch.
- **Sending CW on a Flex:** with the slice in **CW** mode, DigiRS hands the text to the radio's own CW keyer (CWX), so the radio keys itself at the speed you set, and **Abort**/Esc empties the radio's buffer. In a DIGU or USB slice it sends an audio tone instead.
- For narrow modes such as Throb, tune within about a hertz of the other station.
- Not all calling frequencies are the same everywhere. The band buttons use common ones: check your band plan.

## 6. Transmit

Type in the box at the bottom and click **Send** (Ctrl+Enter). The macro buttons (CQ, Answer, Exchange, BTU, 73)
fill in your details. **Abort** stops a transmission.

**Keep the TX level low.** The audio level (Audio card) should barely move the ALC. Overdriving a digital signal
splatters across the band. Test with a dummy load first.

## Signal list

Between the text window and the waterfall, the **Signal list** shows every carrier it can see, with its audio frequency and how far it is above the noise. Click one to tune to it. In the PSK modes, CW and RTTY, DigiRS also decodes **each carrier at the same time** and shows the latest text from every one (with the sending speed for CW, and the detected polarity for RTTY; an RTTY signal is found as a pair of tones one shift apart and listed at the centre), so you can read the whole band segment and pick a conversation. Hide the list from **Panels**.

**Squelch.** The slider in the list's header sets how far a signal must stand above the noise right around it (default 10 dB) before it is listed and decoded. You never need to touch the radio for this: static, a tilted noise floor and neighbouring stations are handled in software, and on a very noisy band you can simply raise the squelch.

**CW squelch.** In CW mode the **Squelch** slider (CW settings, right panel) keeps static from printing letters. DigiRS watches how the tone's level swings: noise alone barely does, a keyed signal swings enormously, and only then does decoding open (it stays open a few seconds between words). If a noisy band still prints stray letters, raise it; to read very weak stations, lower it.

## Split: separate receive and transmit frequency

Left-click the waterfall to tune the receiver (the transmitter follows). To answer a station while listening elsewhere, tick **Split** in the bottom bar and **right-click** the waterfall where you want to transmit. A red **TX** marker and a red TX frequency in the top bar show where you will transmit. **TX = RX** puts them back together. Switching mode starts the new mode unsplit.

## Logging contacts

Press **Log QSO** (or Ctrl+L) after a contact. The form is pre-filled with the time (UTC), the call from the Station card, the mode and, with a connected radio, the RF frequency and band. Edit anything, then **Save QSO**.

Contacts are appended to `digirs-log.adi` in your user folder. It is a standard ADIF file, so it imports into any logger, LoTW, QRZ or eQSL. The **Log (n)** button shows the list. If you have worked a callsign before, the Station card and the form say so.

Other keys: F1 to F12 send macros 1 to 12, and Esc aborts a transmission. Macros can use `{MYCALL} {CALL} {MYNAME} {MYQTH} {UTC} {DATE} {FREQ}`.

## Recording audio

The **Receive** card has **Record received audio**. It saves a WAV file (8 kHz, mono) in your user folder.
Attach it to a bug report, or decode it offline.

## Command line

| Option | Meaning |
|---|---|
| `--demo` | Synthetic signals, no radio needed |
| `--fake-flex` | With `--demo`: connect to the simulated radio in `examples/fake_flex.rs` (no audio) |
| `--mode <name>` | Start in `rtty`, `olivia`, `contestia`, `cw`, `mfsk`, `domino`, `thor`, `packet`, `throb`, `navtex`, `ifkp` or `fsq` (demo helper) |
| `--settings-window` | Open the mode settings window (demo helper) |
