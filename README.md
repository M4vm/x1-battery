# x1-battery

Tray app for the Attack Shark X1 wireless mouse, written in Rust. Runs on Windows and on Linux (made for Fedora; other distributions should work too).

The tray icon shows the battery percentage as a number. Clicking it shows:

- battery level, plus whether the mouse is connected, asleep or on the USB cable
- current DPI and all DPI stages, with the active stage highlighted
- polling rate, active profile, debounce, lift-off distance, angle snapping, sleep timer, firmware version

When the battery drops to 15% or below, you get one desktop notification per discharge.

## Windows

Left-click the icon to open a flyout with the details. Right-click it for **Refresh now**, **Start with Windows** and **Exit**.

### Build and run

Requires Windows 10 or 11 and a Rust toolchain ([rustup.rs](https://rustup.rs)). No extra driver is needed: the app talks to the receiver through the standard Windows HID driver.

```powershell
cargo build --release
.\target\release\mouse-battery.exe
```

To print one reading to the console without starting the tray:

```powershell
.\target\release\mouse-battery.exe --dump
```

## Linux (Fedora)

The icon is a StatusNotifierItem, the tray standard used by KDE Plasma, and by GNOME through the AppIndicator extension. Clicking it (left or right) opens a menu with the details, **Refresh now**, **Start on login** and **Quit**. DPI and the other settings are read each time the menu opens, so they may show "Refreshing…" for a moment.

### Install

You need Rust 1.89 or newer and a linker. Fedora's own packages are recent enough:

```sh
sudo dnf install cargo gcc
```

No `-devel` packages are needed: the app talks to `/dev/hidraw*` directly and to the desktop over D-Bus, in pure Rust.

Then, from the repository folder:

```sh
sh linux/install.sh
```

It builds the release binary, installs it to `~/.local/bin/mouse-battery`, adds an entry to the app menu, and installs the udev rule. Start it from the app menu (*Attack Shark X1 Battery*) and tick **Start on login** in its menu to have it start with your session. That writes `~/.config/autostart/attack-shark-x1-battery.desktop`.

**GNOME (Fedora Workstation)** doesn't show tray icons out of the box. Install and enable the AppIndicator extension, then log out and back in:

```sh
sudo dnf install gnome-shell-extension-appindicator
gnome-extensions enable appindicatorsupport@rgcjonas.gmail.com
```

KDE Plasma (the Fedora KDE spin) shows the icon with no extra steps.

### Manual setup

`/dev/hidraw*` is readable only by root by default. [linux/70-attack-shark-x1.rules](linux/70-attack-shark-x1.rules) gives the user at the seat access to the receiver and the cable connection:

```sh
sudo cp linux/70-attack-shark-x1.rules /etc/udev/rules.d/
sudo udevadm control --reload-rules
sudo udevadm trigger --subsystem-match=hidraw --action=change
```

(Or unplug the receiver and plug it back in.) Without the rule the menu shows *no permission to open the receiver*.

Then build and run:

```sh
cargo build --release
./target/release/mouse-battery          # tray
./target/release/mouse-battery --dump   # print one reading and exit
```

## How it talks to the mouse

There is no public documentation for this protocol. It was worked out from the official *Attack Shark Driver* by logging the HID traffic its backend (`iot_driver.exe`) sends. The details are in [src/device.rs](src/device.rs), which both platforms share. On Linux the same feature reports go through hidraw. In short:

- **Receiver:** VID `0x3151`, PID `0x5031`. Interface 2, vendor usage page `0xFFFF`, usage `0x0002`. 64-byte feature reports with no report ID. Byte numbers below count from 0 within those 64 bytes.
- **`F7` (receiver status):** answered by the receiver itself, without using the radio. In the reply, byte 0 is 1 when a reply from the mouse is waiting, byte 2 is the mouse battery in %, and byte 4 is non-zero when the mouse is asleep or off.
- **`F6 0A`:** sets the relay packet length. The official driver sends it once before talking to the mouse, and the mouse doesn't answer without it.
- **Mouse commands** are checksummed (byte 7 = `0xFF` − sum of bytes 0–6) and relayed over the radio. The steps: send the command, poll `F7` until byte 0 of its reply is 1, send `FC` to fetch the mouse's reply, then read it back. The reply starts with the command byte.
  - `80`: firmware version
  - `84`: polling rate
  - `D3`: settings (profile, debounce, sleep timer, lift-off, angle snapping)
  - `D4 <profile>`: DPI stages and the active stage

The tray icon refreshes by itself every 5 minutes, and when a device is plugged in or out, by checking the battery. That comes from the receiver's own status and doesn't keep the mouse awake. DPI and the other settings are read only when you open the flyout (the menu on Linux) or click Refresh, because each of those reads restarts the mouse's sleep timer. A DPI change made while the flyout is open shows up after the next Refresh.

Cable mode (PID `0x5032`): the same mouse commands are answered directly, without the relay steps. No way to read the battery level over the cable was found: `83` (named as a battery query in the official driver) and `F7` return no data. While plugged in, the app shows the last level seen over 2.4 GHz, or no level if it was started with the cable in.

## License

MIT. See [LICENSE](LICENSE).

## Disclaimer

This is an unofficial project. It is not affiliated with or endorsed by Attack Shark.
