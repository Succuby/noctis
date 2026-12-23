# Noctis

A file manager, task manager and control panel for Windows 11 in one program, written in Rust.
Black and dark blue.

The idea comes from [Arke](https://github.com/Koimsurai/Arke). Noctis is written
from scratch and contains none of Arke's code.

## What it does

**Files**
- Tabs, two panes side by side, details and thumbnail views
- Copy, move, rename, delete and undo, using Windows' own file operations
- The Recycle Bin as a page of its own: search, restore, delete, empty
- Preview of pictures and text, ZIP compress and extract
- Search in a folder or the whole PC: words, `*.ext`, `ext:jpg,png`, `size:>10mb`, `size:<1gb`
- Windows' own right-click menu, under "More options"

**Task manager** (Ctrl+Shift+M)
- Processes: end, end tree, suspend, priority, efficiency mode, processor cores
- Performance: CPU per core, memory, disks, GPUs, network. CPU, memory and GPU always show in the sidebar
- Startup programs, services, network connections, signed-in users
- Shortcuts to Windows' admin tools, and power options
- "Restart as administrator" for what needs it, such as services

**Control Panel** (Ctrl+Shift+P, or `noctis.exe --control`)
- Live controls: volume, volume of each program, speakers and microphone to use,
  brightness, resolution, Wi-Fi, Bluetooth, power mode, sleep times, dark mode,
  taskbar, mouse, keyboard, notifications
- A new screen mode goes back by itself after 15 seconds unless you keep it
- Pages of its own, with nothing opening in another window: system, network, Wi-Fi,
  devices, printers, disks, Windows Update, security, privacy, accounts, scheduled
  tasks, events, environment variables, Windows features
- Installed programs and Store apps in one list. Most are removed in the
  background; some only come with their own uninstaller window
- What needs administrator rights asks for them through Windows' usual question,
  for that one change
- One search over all of it. What only Windows has is offered separately

## Install

Download `Noctis-Setup.exe` from the [latest release](https://github.com/Succuby/noctis/releases/latest)
and run it. It installs for your account only and needs no
administrator rights. Tick **Replace File Explorer as my default file manager**
to have folders open in Noctis. You can change this later in Noctis settings.

The programs are not signed, so Windows SmartScreen may warn the first time.

Without a window:

```powershell
.\Noctis-Setup.exe --quiet --default --win-e --desktop
```

Each option is optional. An update keeps what is on now. `--uninstall --quiet`
removes Noctis again, and `--remove-settings` takes your settings with it.
Close Noctis before you uninstall it.

## What replacing File Explorer changes

Only settings of your own account in the registry:

- `HKCU\Software\Classes`: what opens folders and drives, and Win+E
- `HKCU\Software\Noctis\FolderHandlerBackup`: what was there before
- `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`: only with the Win+E helper

File Explorer stays installed and keeps running the taskbar and the desktop.

To go back, use any one of these:

- untick it in Noctis settings
- uninstall Noctis from Windows' Settings > Apps
- run `noctis.exe --restore-explorer`

### What still opens File Explorer

- Programs that call `explorer.exe` themselves, for example some "Show in folder" buttons
- The File Explorer icon on the taskbar; unpin it and pin Noctis instead
- Programs running as administrator
- Open and Save windows, which belong to Windows

Newer Windows versions may ignore the registry for Win+E. The "Win+E opens
Noctis" option covers that with a small helper.

## Other limits

- Startup entries of Microsoft Store apps are not listed.
- Brightness works for a laptop's own screen, not for external monitors.
- Night light, default apps, pairing Bluetooth devices, passwords and new accounts
  can only be managed in Windows' own windows. The search offers to open them.
- Defender's real-time protection can only be switched in Windows Security.
- If the Recycle Bin is switched off for a drive, deleting is permanent. Noctis
  says so and asks first.

## Build

Needs Rust 1.95 or later with the MSVC tools.

```powershell
.\build.ps1 -Test
```

This runs the tests and puts `noctis.exe` and `noctis-setup.exe` in `dist\`.

Two more tests write to this PC's settings: the values already there, and small
changes that are taken back at once. They only run when asked for:

```powershell
cargo test -p noctis quick::tests -- --ignored --test-threads=1
```

| Folder | Contents |
| --- | --- |
| `crates/noctis` | the program |
| `crates/noctis-shell` | theme and the File Explorer replacement, shared by both |
| `crates/noctis-setup` | installer and uninstaller |

## License

Copyright 2026 Succuby. Licensed under the [Apache License 2.0](LICENSE).
The libraries inside the programs have their own licenses, in [THIRD-PARTY-NOTICES.txt](THIRD-PARTY-NOTICES.txt).
