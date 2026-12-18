# Contributing

Thanks for looking. DigiRS is GPL-3.0-only, and contributions are accepted under the same license.

## Build and test

```
cargo build
cargo test
```

Linux needs `libasound2-dev libxkbcommon-dev libwayland-dev libx11-dev`. Please make sure `cargo test` passes before
sending a change: the same checks run on both Windows and Linux in CI.

## The most useful thing you can do

DigiRS's modems are checked against themselves, not against other software. If you have a way to compare, that is
the most valuable report there is:

- Decode a real signal and tell us which mode, what you heard and what DigiRS printed.
- Transmit a mode and see whether other software decodes it.
- Use **Record received audio** (Receive card) to save a WAV of a signal that decodes badly and attach it to an issue.

## Code

- Match the style of the surrounding code. Keep modems self-contained in their own file.
- A new or changed modem needs loopback tests (clean, noise, tuning offset, odd start times, and noise alone
  printing nothing).
- Where a mode is ported from another implementation, say so in the module comment and respect its license.
- Keep commits focused: one fix or feature each.

## Reporting problems

Open an issue with the mode, what you expected, what happened, your platform, and a recording if you can.
For Flex problems include the radio model and firmware version.
