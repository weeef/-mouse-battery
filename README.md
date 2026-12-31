# Mouse Battery

Shows your wireless gaming mouse's (and headset's) battery level right on the Windows taskbar, in the
same thin outline style as the Windows 11 tray icons:

```
🖱 93%   🖱 15%   🖱 64%⚡   🖱 100%✓
```

The look and behaviour follow [BatteryHub](https://github.com/krisgfx9/Wireless-Device-Battery-Monitor),
rebuilt in Rust around this app's own mouse readers.

- **Colours:** normal text on a dark or light taskbar, a **red** number when low, a **blue ⚡**
  while charging, a **green ✓** when fully charged and still plugged in, and **dimmed** text
  (last known value) while the mouse is asleep.
- **Battery style:** *Icon* (mouse outline + percentage), *Compact* (percentage only) or
  *Ring* (a ring that fills with the level). An optional **level bar** can go under each percentage.
- **Hover card:** hover the widget for each mouse's name, level, state and estimated time left.
- **Battery history:** click a mouse for a 24 hours / 7 days / 30 days chart, with charging
  shown in green and the low-battery threshold as a dashed line. History is kept for 31 days in
  `%LOCALAPPDATA%\MouseBattery\battery_history.tsv`, and the **time to empty** is estimated from it.
- **Alerts:** a low-battery notification at 20% (choose 5-40% or off), follow-ups at 10% and 5%,
  and an optional "fully charged" notification.
- The Beast X family reports 100% as soon as the cable goes in, so while charging the level
  is estimated from the last unplugged reading (about 90 minutes for a full charge).
- Several supported devices are shown side by side, and any of them can be hidden. A device
  that falls asleep leaves the taskbar until it answers again (*Settings > Battery style >
  Hide sleeping devices*, on by default; turn it off to keep it there, dimmed). Its last
  reading stays in the hover card.
- Hides itself while a fullscreen game or video is in front.
- A small tray icon is kept for notifications; click it for history, right-click for the menu.
- A single ~0.7 MB native exe written in Rust; no runtime to install. Only one copy runs at a time.

## Supported mice

| Mouse | Receiver (VID:PID) | Status |
|---|---|---|
| WLmouse Beast X Mini Pro | `36A7:A868` | Tested |
| WLmouse Beast X / Beast X Max | `36A7:A887` / `36A7:A880` | Same protocol, untested |
| Attack Shark X3 | `1D57:FA60` (dongle), `1D57:FA61` (cable) | Community protocol, untested |
| Pulsar X2H (also X2 V2 / X2A) | `3554:F508` / `3554:F509` (dongle), `3554:F507` (cable) | Receiver tested, battery reply untested |
| Glorious Series One PRO Wireless | `258A:2031` | Tested |
| Glorious Model O / D / O- / D- Wireless, Model O 2, Model D 2 PRO | `258A:2022`-`2025`, `2033`, `2034`, `2036` (receiver), `2011`-`2014`, `201A` (cable) | Same protocol, untested |

The Attack Shark only reports its battery while it is awake (about every 2-4 seconds), so
move the mouse if it shows `--%`. Its level comes in 10% steps. While it charges on the
cable the dongle goes quiet, so the last level is shown in blue.

## Supported headsets

| Headset | How | Status |
|---|---|---|
| Corsair HS80 RGB Wireless | receiver `1B1C:0A6B`, Bragi protocol | Tested |
| Other Corsair wireless headsets (Virtuoso, Void V2, HS80 MAX, HS70, Void / Void Pro / Void Elite) | Bragi or Void protocol, receiver PIDs `0Axx` / `2Axx` | Same protocols, untested |
| Fractal Scape | 2.4 GHz dongle `36BC:0001` or its USB cable `36BC:2001` | Tested on the dongle |
| Bluetooth headsets and headphones | the level Windows shows in Settings (hands-free profile) | Tested with a Fractal Scape |

A Bluetooth headset only shows while it is connected: Windows keeps its last level after it
disconnects. A Corsair receiver whose headset is off shows `--%`.

## Use

1. Run `MouseBattery.exe`.
2. The widget appears on the taskbar next to the tray icons. **Hover** for details,
   **click** a mouse for its battery history, **drag** to move it, **right-click** for the menu.
3. Right-click it (or the tray icon) and tick **Settings > Start with Windows**.

The right-click menu lists each mouse with its level (submenu: *Battery history...*,
*Show on taskbar*), then *Refresh now*, *Settings* (battery style, level bar, hide / dim sleeping devices,
low-battery alert, notify when fully charged, refresh interval, show on taskbar, start with
Windows, reset position, open history folder) and *Exit*.

### Command line

```
MouseBattery.exe --list    one line per mouse
MouseBattery.exe --json    machine-readable
MouseBattery.exe --text    one line such as "🖱 93%", for status bars
MouseBattery.exe --debug   receivers and raw reports
```

While the app runs it also keeps `%LOCALAPPDATA%\MouseBattery\status.json` up to date.

## Updating

The app checks this repo's GitHub Releases shortly after it starts and then once a day.
When a newer version is out you get a notification, and the menu shows
**Update to version X**. Click it and the app downloads the new exe, swaps it in and
restarts itself. **Check for updates** in the same menu checks right away.

To publish an update:

1. Bump `version` in `Cargo.toml` (for example `2.2.0` -> `2.3.0`), build once so
   `Cargo.lock` follows, and commit.
2. Tag it with the release notes as the tag message and push the tag:

   ```
   git tag -a v2.3.0 -F notes.md
   git push origin v2.3.0
   ```

   The [Release workflow](.github/workflows/release.yml) builds `MouseBattery.exe` on GitHub,
   runs the tests and publishes the release with the exe attached. It refuses a tag that does
   not match the `Cargo.toml` version. Releases marked as drafts or pre-releases are ignored
   by the updater.

The exe has to sit in a folder you can write to (not `Program Files`) for the swap to work.

## Build

Install [Rust](https://rustup.rs) with either the MSVC toolchain (needs the Visual Studio
C++ build tools) or the GNU toolchain plus a full MinGW-w64 on `PATH`
(`winget install BrechtSanders.WinLibs.POSIX.UCRT`, then
`rustup default stable-x86_64-pc-windows-gnu`). Then run `build_exe.bat`, or:

```
cargo build --release
```

The exe is `target\release\MouseBattery.exe`; `build_exe.bat` also copies it to `dist\`.
Run the tests with `cargo test`. To look at the drawing without running the app, set
`PREVIEW_DIR` to a folder and run `cargo test preview -- --ignored`; it writes BMP previews there.

## Not working?

- Close the mouse's own software / web driver first; it can keep the receiver busy.
- Run `debug.bat` (or `MouseBattery.exe --debug` from a terminal) and move the mouse while
  it runs. It lists the receivers it finds and the raw reports it receives, so please
  include that output when opening an issue.

## Adding a mouse

Each mouse family is a reader function in [`src/devices.rs`](src/devices.rs) that returns
`Reading { key, name, level, charging }`. Add one and call it from `read_all`.

## Project layout

```
src/
  main.rs        entry point, command-line modes, single-instance check
  ui.rs          widget, hover card, history window, tray icon, menu, polling thread
  devices.rs     HID battery readers for each mouse
  headsets.rs    Corsair (Bragi / Void) and Bluetooth headset readers
  state.rs       per-mouse state, alerts, status.json
  history.rs     battery history file, time-to-empty estimate
  render.rs      widget, card, chart and tray icon drawing
  win.rs         Win32 helpers
  config.rs      settings file
  startup.rs     "Start with Windows"
  update.rs      update check / download from GitHub Releases
```

Settings (style, alerts, refresh interval, position, hidden mice) live in `%APPDATA%\MouseBattery\settings.json`.

## Credits

Protocol details come from community reverse engineering:
- WLmouse: HaloBattery (MIT)
- Pulsar: the Linux kernel `hid-pulsar` driver
- Glorious: model list from [BatteryHub](https://github.com/krisgfx9/Wireless-Device-Battery-Monitor)
- Fractal Scape: protocol notes from BatteryHub's Fractal driver (from Fractal's Adjust Pro app)
- Corsair: protocol notes from BatteryHub's Corsair driver, which credits
  [HeadsetControl](https://github.com/Sapd/HeadsetControl) and [ckb-next](https://github.com/ckb-next/ckb-next)
- Attack Shark X3: [x3ctl](https://github.com/Elektrik1/x3ctl) and
  [attack-shark-mac-battery](https://github.com/renato-minuar/attack-shark-mac-battery)
