# Edge Brightness

A tiny native Rust background utility for Windows 10/11 laptops with a Precision Touchpad.

**How it works (`0.50 in` edge zones):**
- **Right edge double-tap + slide up/down:** Adjusts **screen brightness** (`1–100%`) via native Windows WMI.
- **Right edge triple-tap + slide up/down:** Adjusts **speaker volume** (`0–100%`) via native Windows Core Audio.
- **Left edge double-tap + slide up/down:** Adjusts **keyboard backlight** (`Off` / `Low` / `High`, or `Auto` if `kbd_max_level=3`) via Lenovo `\\.\EnergyDrv`.
- Works whether you keep your finger down on the 2nd tap or lift briefly and slide within `1.2s`.
- **Completely silent by default:** no brightness pop-up, no floating logo, and no system tray icon — it just runs invisibly in the background.
- Locks the mouse cursor while actively dragging so your pointer stays right where you left it.
- Multi-finger gestures (two-finger scroll, pinch, etc.) cancel immediately.

## Quick Run
The prebuilt native binary (`edge-brightness.exe`, `~0.38 MB`) is right in the root folder — just double-click it to run silently in the background.

### Optional UI & Flags
By default, both `show_osd` and `show_tray` are `false` in `%APPDATA%\edge-brightness\config.ini`.
- `--tray`: Show the sun icon in the system tray (with pause/resume, config, autostart, and exit).
- `--osd`: Show the translucent vertical brightness pill on the right edge.
- `--debug` (`-d`): Print live normalized trackpad coordinates, gesture state transitions, and WMI brightness updates.
- `--test-wmi`: Verify reading and briefly nudging screen brightness via WMI, then restore it.
- `--test-kbd`: Verify reading and briefly stepping keyboard backlight via `\\.\EnergyDrv`, then restore it.
- `--test-vol`: Verify reading and briefly nudging speaker volume via Core Audio, then restore it.

To stop it when running silently, end `edge-brightness.exe` in Task Manager (or run `Stop-Process -Name edge-brightness`).

## Build From Source

```powershell
cargo build --release
Copy-Item .\target\release\edge-brightness.exe .\edge-brightness.exe -Force
```
