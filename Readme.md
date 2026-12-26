# Clipvault

A fast Windows clipboard manager written in Rust.

It is split into three small pieces:
- `clipvault-ui` — UI for searching and viewing history
- `clipvaultd` — background daemon that records clipboard changes
- `clipvault` — CLI for terminal workflows

> Windows only. It leans on Win32, Direct2D, and Named Pipes, so it won't run natively on macOS or Linux.

## Screenshot
![Clipvault UI](clipvault-ss.png)

## Quick Start

Grab all three binaries from the [Releases](https://github.com/Aayush-Kandel/clipvault/releases) page:
- `clipvault-ui.exe`
- `clipvaultd.exe`
- `clipvault.exe`

Put them in the same folder (or add them to `PATH`), then:
1. Start `clipvaultd.exe` so clipboard capture is actually running.
2. Open `clipvault-ui.exe` to browse history.
3. Run `clipvault.exe` whenever you want CLI access.

To stop it for now, close the UI and end `clipvaultd.exe` from Task Manager.

## Building from Source

You'll need Git and a stable Rust toolchain ([rustup](https://rustup.rs/)).

```powershell
git clone [https://github.com/Aayush-Kandel/clipvault.git](https://github.com/Aayush-Kandel/clipvault.git)
cd clipvault
cargo build --release
