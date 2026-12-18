# FlexRadio

DigiRS talks to a FlexRadio over the **SmartSDR API** (TCP port 4992) and carries audio over the network as
**VITA-49 DAX streams** (UDP). It was developed against a FLEX-8400 on firmware 4.2.20.

## What works

- **Discovery:** radios on the LAN are found by their UDP broadcasts on port 4992. Clicking a radio connects.
  Discovery shares the port, so SmartSDR can run at the same time.
- **Slice control:** frequency, mode, and the TX slice. Band buttons move to each mode's calling frequency.
- **Power:** RF power and tune power sliders, and a TUNE button.
- **PTT** through the API.
- **Network audio:** received audio arrives as a DAX stream and transmit audio goes back as one, so no DAX
  driver, virtual cable or sound card is involved. The Audio card shows when this is active.

## Connecting

1. Radio and PC on the same network.
2. Open DigiRS. The **Radio** card lists radios it hears.
3. Click yours. It connects and switches audio to the network.

On Windows, allow DigiRS through the firewall for **UDP**, or the audio stream cannot reach it.

SmartSDR can stay open next to DigiRS. Changes made in either one show up in the other.

## Recommended slice setup

- Use a **DIGU or USB** slice for the audio modes. Use CW only for the CW decoder, where the radio shifts
  the signal to your CW pitch.
- Open the slice filter wide enough for the mode: around 3 kHz is simplest, and several hundred hertz is the minimum for wide modes such as MFSK.
- Turn off processing (compression, equalizer) on the transmit side while you are on digital modes.

## Safety

- **Nothing has been transmitted from DigiRS on the air.** Transmit control exists and has been checked against
  a simulated radio only. Start with a dummy load and low power.
- DigiRS **never changes the radio's maximum power limit.** The RF power and tune power sliders move the normal
  settings only.
- Keep the **TX level** in the Audio card low: the ALC should barely move.

## Notes on behavior

Some details differ between firmware versions. On the tested firmware the radio does not push a new slice
frequency after a tune command, so DigiRS re-reads it. The `client program` reply is informational. If
you see something different on your firmware, please open an issue with the version number.

## No radio? Use the simulator

```
cargo run --example fake_flex               # in one terminal (listens on 127.0.0.1:4992)
cargo run --release -- --demo --fake-flex   # in another
```

The simulator speaks enough of the SmartSDR API to exercise status, slice tuning, power, TUNE and PTT. It does
**not** stream audio. It is a development aid, not a replacement for testing against a real radio.
