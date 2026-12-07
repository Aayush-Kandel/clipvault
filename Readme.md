# Clipvault 📋

A modern, fast, and secure clipboard manager for Windows. 

Clipvault is designed as a multi-component system:
*   **`clipvault-ui`**: The graphical user interface to view and search your clipboard.
*   **`clipvaultd`**: The background daemon that monitors and saves your clipboard history.
*   **`clipvault`**: A command-line interface (CLI) for power users.

> **⚠️ Platform Notice:** Clipvault is built specifically for **Windows**. It relies heavily on Windows APIs (Win32, Direct2D, Named Pipes) and will not run natively on Linux or macOS.

---

## 🚀 How to Run (For Testers / End Users)

You do not need to install Rust or compile any code to test the graphical interface. 

### 1. Download the UI
1. Go to the **[Releases](https://github.com/Aayush-Kandel/clipvault/releases)** page on this repository.
2. Download the latest `clipvault-ui.exe` file from the "Assets" section.

### 2. Start the Application
1. **Open the UI:** Double-click `clipvault-ui.exe` to open the graphical interface. 
2. **Start the Daemon (Required for full functionality):** The UI alone will not record your clipboard. To enable clipboard history capture, you must also run the background daemon (`clipvaultd.exe`). 
   * *Note:* The daemon is not currently included in the Releases. If you are a tester and need the daemon, please build it from source using the instructions below, or contact the developer.
3. **Use the CLI (Optional):** The command-line tool (`clipvault.exe`) is also not included in the current release and must be built from source.

*(To stop the app, simply close the UI and end the `clipvaultd.exe` process via Task Manager).*

---

## 🛠️ Build from Source (For Developers)

If you are a developer and want to compile the entire suite (UI, daemon, and CLI) yourself, follow the steps below.

### Prerequisites
*   [Rust](https://rustup.rs/) (Stable toolchain)
*   Git

### Building on Windows
If you are on a Windows machine, building is straightforward:
```bash
git clone https://github.com/Aayush-Kandel/clipvault.git
cd clipvault
cargo build --release