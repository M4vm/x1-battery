# x1-battery

Tray app for the Attack Shark X1 wireless mouse, written in Rust.

The tray icon shows the battery percentage as a number. Left-click it to open a flyout with:

- battery level, plus whether the mouse is connected, asleep or on the USB cable
- current DPI and all DPI stages, with the active stage highlighted
- polling rate, active profile, debounce, lift-off distance, angle snapping, sleep timer, firmware version

Right-click the icon for **Refresh now**, **Start with Windows** and **Exit**. When the battery drops to 15% or below, you get one Windows notification per discharge.

## Build and run

Requires Windows 10 or 11 and a Rust toolchain ([rustup.rs](https://rustup.rs)). No extra driver is needed: the app talks to the receiver through the standard Windows HID driver.

```powershell
cargo build --release
.\target\release\mouse-battery.exe
```

To print one reading to the console without starting the tray:

```powershell
.\target\release\mouse-battery.exe --dump
```

## How it talks to the mouse

There is no public documentation for this protocol. It was worked out from the official *Attack Shark Driver* by logging the HID traffic its backend (`iot_driver.exe`) sends. The details are in [src/device.rs](src/device.rs). In short:

- **Receiver:** VID `0x3151`, PID `0x5031`. Interface 2, vendor usage page `0xFFFF`, usage `0x0002`. 64-byte feature reports with no report ID. Byte numbers below count from 0 within those 64 bytes.
- **`F7` (receiver status):** answered by the receiver itself, without using the radio. In the reply, byte 0 is 1 when a reply from the mouse is waiting, byte 2 is the mouse battery in %, and byte 4 is non-zero when the mouse is asleep or off.
- **`F6 0A`:** sets the relay packet length. The official driver sends it once before talking to the mouse, and the mouse doesn't answer without it.
- **Mouse commands** are checksummed (byte 7 = `0xFF` − sum of bytes 0–6) and relayed over the radio. The steps: send the command, poll `F7` until byte 0 of its reply is 1, send `FC` to fetch the mouse's reply, then read it back. The reply starts with the command byte.
  - `80`: firmware version
  - `84`: polling rate
  - `D3`: settings (profile, debounce, sleep timer, lift-off, angle snapping)
  - `D4 <profile>`: DPI stages and the active stage

The tray icon refreshes by itself every 5 minutes, and when a device is plugged in or out, by checking the battery. That comes from the receiver's own status and doesn't keep the mouse awake. DPI and the other settings are read only when you open the flyout or click Refresh, because each of those reads restarts the mouse's sleep timer. A DPI change made while the flyout is open shows up after the next Refresh.

Cable mode (PID `0x5032`): the same mouse commands are answered directly, without the relay steps. No way to read the battery level over the cable was found: `83` (named as a battery query in the official driver) and `F7` return no data. While plugged in, the app shows the last level seen over 2.4 GHz, or no level if it was started with the cable in.

## License

MIT. See [LICENSE](LICENSE).

## Disclaimer

This is an unofficial project. It is not affiliated with or endorsed by Attack Shark.
