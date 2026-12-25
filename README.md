![AI MinMax](gallery/cover.png)

See **which account has room left** and when its limits reset. Compare five-hour and weekly usage across Gemini, Claude and ChatGPT in one Windows dashboard.

The dashboard needs quota data, but it never needs a saved token. [Windows DPAPI](src-tauri/src/crypto.rs) protects stored credentials. A [database test](src-tauri/src/db.rs#L985) checks what reaches the interface, and the [scheduler](src-tauri/src/scheduler.rs) keeps repeated checks from sounding the same reset twice.

![Remaining capacity and reset countdowns across three providers](gallery/dashboard-1.png)

| Reset sounds and tray controls | Manual quota timer |
|:---|:---|
| ![Reset sounds and tray controls](gallery/dashboard-2.png) | ![Manual quota timer](gallery/dashboard-4.png) |

Switch between used and remaining capacity, set a sound for each reset window, or let the dashboard sleep in the tray. All accounts and usage figures shown here are fictional.

### Install on Windows

[Download AI MinMax for Windows x64](https://github.com/frilo369/Ai-MinMax/releases/latest/download/AI-MinMax-x64-setup.exe)

Run the setup file to install for your Windows user. The installer includes no saved accounts. Use **Add** to connect your own account or create a manual timer. If you already use AI MinMax, the app reuses your local data.

Weekly reset borders turn orange when 24 to 48 hours remain and red during the final 24 hours.

### Build from source

Install Node.js with Corepack, pnpm, Rust (MSVC), Visual Studio C++ Build Tools and WebView2. Run `corepack pnpm install --frozen-lockfile`, then `corepack pnpm dev`. To check the TypeScript and Rust code, use `corepack pnpm check`.

**Account access** · Choose **Add → Manual Timer** to enter limits yourself. Live tracking can read local provider profiles and contact provider services. Account switching can close provider apps and replace the active local session. Save your work first. Keep your app data, credential backups and logs private.
