# Clipvault 📋

A modern, fast, and secure clipboard manager for Windows. 

Clipvault consists of three main components:
*   **`clipvaultd`**: The background daemon that monitors and saves your clipboard history.
*   **`clipvault-ui`**: The graphical user interface to view and search your clipboard.
*   **`clipvault`**: A command-line interface (CLI) for power users.

> **⚠️ Platform Notice:** Clipvault is built specifically for **Windows**. It relies heavily on Windows APIs (Win32, Direct2D, Named Pipes) and will not run natively on Linux or macOS.

---

## 🚀 How to Run (For Testers / End Users)

You do not need to install Rust or compile any code to test Clipvault. 

### 1. Download the App
1. Go to the **[Releases](https://github.com/aayush-kandel/clipvault/releases)** page on the right side of this GitHub repository.
2. Download the latest `.zip` file (e.g., `clipvault-windows-v1.0.zip`) from the "Assets" section.
3. Extract the `.zip` file into a folder on your Windows computer.

### 2. Start the Application
1. **Start the Daemon:** Double-click `clipvaultd.exe`. This runs silently in the background and starts recording your clipboard history. *(Note: If you open the UI first, it may start the daemon for you automatically).*
2. **Open the UI:** Double-click `clipvault-ui.exe` to open the graphical interface.
3. **Use the CLI (Optional):** Open Command Prompt or PowerShell and run `clipvault.exe` to use the command-line tools.

*(To stop the app, simply close the UI and end the `clipvaultd.exe` process via Task Manager).*

---

## 🛠️ Build from Source (For Developers)

If you are a developer and want to compile the code yourself, follow the steps below.

### Prerequisites
*   [Rust](https://rustup.rs/) (Stable toolchain)
*   Git

### Building on Windows
If you are on a Windows machine, building is straightforward:
```bash
git clone https://github.com/Aayush-Kandel/clipvault.git
cd clipvault
cargo build --release