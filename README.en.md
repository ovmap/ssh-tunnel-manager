# SSH Tunnel Manager

**Windows NAT traversal · Graphical SSH tunnel management**

[中文](README.md)

A Windows SSH tunneling (port forwarding) manager written in Rust + egui, with a UI inspired by MobaXterm Tunneling. SSH is implemented natively in-process via [russh](https://crates.io/crates/russh) — **no system `ssh.exe` required**, fast startup, no child processes. Single portable executable — config and logs live next to the exe, no installation required.

## Features

- **Native SSH**: in-process implementation on russh + tokio, no OpenSSH client needed; each tunnel is a lightweight async task
- **Three forwarding types**: local `-L`, remote `-R`, and dynamic SOCKS proxy `-D` (SOCKS4/4a/5), with IPv6 bind address support
- **NAT traversal preset**: a beginner-friendly wrapper around remote forwarding — expose a LAN service to the internet by filling in just the service address/port and a public port (requires GatewayPorts on the server; in-app guidance included)
- **MobaXterm-style list**: type badge, status indicator, name, forwarding port, SSH server, SSH login and SSH port at a glance; per-row icon buttons for start/stop, edit and delete
- **Password authentication**: falls back to password login when all public keys fail; passwords are stored encrypted with Windows DPAPI
- **Connection test**: one-click SSH connectivity test in the tunnel editor; MobaXterm-style forwarding topology diagram in the editor and details panel
- **Bulk actions**: bottom action bar with New Tunnel / Start All / Stop All
- **Auto reconnect**: transient failures (connection reset, broken pipe, etc.) reconnect automatically with exponential backoff; "connection refused" and "connection timeout" are treated as unrecoverable — marked failed immediately instead of pointless retries
- **System tray**: closing the window minimizes to tray; double-click the tray icon to restore, right-click menu to show/quit
- **Log panel**: latest 200 log lines, drag-select to copy plus a one-click "copy all" button; full log written to `tunnel-rs.log` next to the exe
- **Chinese / English UI**: switch instantly, language preference persisted with the config
- **Clean exit**: all tunnels run inside the main process — quitting the app closes every connection, no leftover ssh child processes
- **Auto-start tunnels**: each tunnel can be individually marked to start when the app launches

## Requirements

- Windows 10/11 (no OpenSSH client installation needed)
- SSH authentication, tried in this order:
  1. The private key file explicitly set in the tunnel editor
  2. Default keys `~/.ssh/id_ed25519`, `id_ecdsa`, `id_rsa` (encrypted keys are skipped)
  3. ssh-agent (Windows OpenSSH named pipe / Pageant)
  4. Password authentication (entered in the editor, stored encrypted with DPAPI)
- Interactive prompts are not supported; `~/.ssh/config` is not read — enter host/port/user in the UI
- Host keys are accepted automatically (equivalent to `StrictHostKeyChecking=no`); no `known_hosts` verification

## Download

Pick the build that matches your environment from [Releases](https://github.com/ovmap/ssh-tunnel-manager/releases), extract it to any writable folder and run it:

| Zip suffix | Rendering | Best for | Size |
|------|------|------|------|
| `-wgpu.zip` (default) | wgpu (DX12/WARP) | Remote desktop, VMs, machines without a GPU / with broken drivers | Larger |
| `-glow.zip` | glow (OpenGL) | Regular desktop PCs | Small |
| `-tui.zip` | Terminal UI (TUI) | Any terminal / SSH session / headless environment, most robust | Smallest |

GUI builds run `ssh-tunnel-manager.exe`; the TUI build runs `ssh-tunnel-manager-tui.exe` (keyboard-driven, hints shown at the bottom). All three builds share the same `tunnels.json` config format.

The TUI build also supports the system tray: press `q` to minimize to the tray while tunnels keep running; double-click the tray icon to restore the UI, and use the tray menu's "Quit" to actually exit. Note the TUI is attached to its terminal window — after minimizing, keep the window open (minimized is fine); closing it terminates the process.

## Build & Run

```powershell
# GUI wgpu build (default)
cargo build --release
# GUI glow build (smaller)
cargo build --release --no-default-features --features gui-glow
# TUI build
cargo build --release --no-default-features --features tui
.\target\release\ssh-tunnel-manager.exe
```

On first run, click "New Tunnel" and fill in your server details. Configuration is saved automatically to `tunnels.json` next to the exe.

## Files

| File | Description |
|------|-------------|
| `src/` | Application source (GUI, tunnel manager, native SSH, tray) |
| `tunnels.json` | Tunnel configs + language setting (created at runtime) |
| `tunnel-rs.log` | Full runtime log (created at runtime) |

## Tips

- Clicking the window's X only hides it to the tray; the process keeps running. To quit completely, use "Quit" in the tray menu or the bottom "Quit" button
- "Connection refused / timeout" usually means the server is down or the port is closed; the app will not retry automatically — fix the issue and press the green ▶ to start again
- Keepalives are sent every 3 seconds; 10 unanswered keepalives (~30 s) mark the link dead, then the backoff reconnect policy kicks in

## FAQ

**Blank window or instant exit on startup?** Usually happens on remote-desktop sessions, VMs, or machines without proper GPU drivers (Windows exposes only OpenGL 1.1 or none). Download the `-wgpu.zip` build (DX12/WARP rendering, works without a GPU); regular desktops can use `-glow.zip`. If neither works, use the `-tui.zip` terminal build — it needs no graphics environment at all.

Self-built binaries with both backends enabled can force one manually:

```powershell
ssh-tunnel-manager.exe --renderer=glow
ssh-tunnel-manager.exe --renderer=wgpu
```

Or set the environment variable `STM_RENDERER=glow|wgpu` (each release zip contains a single backend; requesting a missing one shows a message). The backend actually used is logged in `tunnel-rs.log` next to the exe (line "GUI 渲染后端").

## License

[MIT](LICENSE)
