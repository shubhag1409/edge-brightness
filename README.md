# Edge Brightness

A tiny native Rust background utility for Windows 10/11 laptops with a Precision Touchpad.

**How it works:**
- **Double-tap on the right edge** of your trackpad (near the middle).
- **Slide your finger UP** to increase screen brightness.
- **Slide your finger DOWN** to decrease screen brightness.
- Works whether you keep your finger down on the 2nd tap or lift briefly and slide within `1.2s`.
- Shows a sleek translucent vertical pill indicator along the right edge of your screen.
- Locks the mouse cursor while actively dragging so your pointer stays right where you left it.
- Multi-finger gestures (two-finger scroll, pinch, etc.) cancel immediately.

## Quick Run
The prebuilt native binary (`edge-brightness.exe`, `~0.38 MB`) is right in the root folder — just double-click it to run silently in the system tray.

Right-click the sun icon in the system tray to toggle **Start with Windows**, pause/resume, edit settings, or exit.

## Build From Source

```powershell
cargo build --release
Copy-Item .\target\release\edge-brightness.exe .\edge-brightness.exe -Force
```

### Flags
- `--debug` (`-d`): Print live normalized trackpad coordinates, gesture state transitions, and WMI brightness updates.
- `--test-wmi`: Verify reading and briefly nudging screen brightness via WMI, then restore it.

## System Tray Menu
Right-click the sun icon in the system tray to:
- **Enabled** — pause or resume gesture detection
- **Lock Cursor While Adjusting** — toggle cursor locking during active slides
- **Show On-Screen Indicator** — toggle the floating brightness pill
- **Open Config File** — edit `%APPDATA%\edge-brightness\config.ini` (zone size, sensitivity, tap timing, brightness bounds)
- **Start with Windows** — add/remove from `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`
- **Exit**
