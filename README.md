# SSH 隧道管理器

**Windows 内网穿透 · 图形化 SSH 隧道管理**

[English](README.en.md)

一个 Windows 下的 SSH 隧道（端口转发）管理工具，Rust + egui 编写，界面参考 MobaXterm Tunneling。SSH 协议由 [russh](https://crates.io/crates/russh) 在进程内原生实现，**不依赖系统 `ssh.exe`**，启动快、无子进程。单文件绿色便携，配置与日志跟随 exe 所在目录，无需安装。

## 功能

- **原生 SSH**：基于 russh + tokio 的进程内实现，无需安装 OpenSSH 客户端；每条隧道是一个异步任务，开销极低
- **三种转发类型**：本地转发 `-L`、远程转发 `-R`、动态 SOCKS 代理 `-D`（SOCKS4/4a/5），支持 IPv6 绑定地址
- **内网穿透预设**：面向新手的远程转发包装，只需填内网服务地址/端口和公网访问端口，即可把内网服务暴露到公网（服务器需开启 GatewayPorts，界面内置指引）
- **MobaXterm 风格列表**：类型徽章、状态指示、名称、转发端口、SSH 服务器、SSH 登录、SSH 端口一目了然；每行内置 启动/停止、编辑、删除 小图标按钮
- **密码认证**：公钥全部失败后回退到口令登录，口令经 Windows DPAPI 加密后落盘
- **测试连接**：编辑对话框内一键测试 SSH 连通性；对话框与详情面板附 MobaXterm 风格转发拓扑图
- **批量操作**：底部按钮栏支持 新建隧道 / 全部启动 / 全部停止
- **自动重连**：瞬时故障（连接被重置、管道断开等）按指数退避自动重连；「连接被拒绝」「连接超时」视为不可恢复，直接标记失败、不做无谓重试
- **系统托盘**：关闭窗口最小化到托盘，双击托盘恢复主界面，右键菜单可显示/退出
- **日志面板**：最近 200 条运行日志，支持拖选复制与一键复制全部；完整日志写入 exe 旁的 `tunnel-rs.log`
- **中英文界面**：设置即时切换，语言选择随配置持久化
- **干净退出**：所有隧道都在主进程内运行，程序退出即全部断开，不会残留 ssh 子进程
- **开机自启隧道**：每条隧道可单独设置「程序启动时自动开启」

## 系统要求

- Windows 10/11（无需安装 OpenSSH 客户端）
- SSH 认证按以下顺序尝试：
  1. 隧道编辑界面显式指定的私钥文件
  2. `~/.ssh/id_ed25519`、`id_ecdsa`、`id_rsa` 默认密钥（加密私钥会跳过）
  3. ssh-agent（Windows OpenSSH 命名管道 / Pageant）
  4. 口令认证（在编辑界面填写，DPAPI 加密保存）
- 不支持交互式输入；不读取 `~/.ssh/config`，服务器地址/端口/用户名请在界面中填写
- 主机密钥自动接受（等同 `StrictHostKeyChecking=no`），不做 `known_hosts` 校验

## 下载

前往 [Releases](https://github.com/ovmap/ssh-tunnel-manager/releases) 按环境选择版本，解压到任意可写目录后直接运行：

| 压缩包后缀 | 渲染方式 | 适用环境 | 体积 |
|------|------|------|------|
| `-wgpu.zip`（默认） | wgpu（DX12/WARP） | 远程桌面、虚拟机、无显卡/驱动异常的机器 | 较大 |
| `-glow.zip` | glow（OpenGL） | 普通桌面电脑 | 小 |
| `-tui.zip` | 终端界面（TUI） | 任意终端 / SSH 会话 / 无图形环境，最稳 | 最小 |

GUI 版运行 `ssh-tunnel-manager.exe`；TUI 版运行 `ssh-tunnel-manager-tui.exe`（快捷键操作，界面底部有提示）。三个版本共用同一份 `tunnels.json` 配置格式。

TUI 版同样支持系统托盘：按 `q` 收起到托盘后隧道继续运行，双击托盘图标恢复界面，托盘菜单「退出」才结束进程。注意 TUI 依附终端窗口，收起后请最小化而不是关闭终端（关闭窗口会结束进程）。

## 构建与运行

```powershell
# GUI wgpu 版（默认）
cargo build --release
# GUI glow 版（体积更小）
cargo build --release --no-default-features --features gui-glow
# TUI 终端版
cargo build --release --no-default-features --features tui
.\target\release\ssh-tunnel-manager.exe
```

首次运行后在界面中「新建隧道」填写服务器信息即可，配置自动保存到 exe 旁的 `tunnels.json`。

## 文件说明

| 文件 | 说明 |
|------|------|
| `src/` | 主程序源码（GUI、隧道管理、原生 SSH、托盘） |
| `tunnels.json` | 隧道配置 + 语言设置（运行时生成） |
| `tunnel-rs.log` | 完整运行日志（运行时生成） |

## 使用提示

- 点窗口右上角 X 只是隐藏到托盘，进程不退出；要彻底退出请用托盘右键菜单「退出」或底部「退出」按钮
- 「连接被拒绝 / 连接超时」通常意味着服务器关机或端口关闭，程序不会自动重试，可修复后手动点绿色 ▶ 重新启动
- 连接保活为 3 秒一次、连续 10 次无响应判定断线（约 30 秒），断线后按退避策略自动重连

## 常见问题

**打开后窗口一片空白或闪退？** 多发生在远程桌面、虚拟机或显卡驱动缺失的机器上（系统只提供 OpenGL 1.1 或无 OpenGL）。请下载 `-wgpu.zip` 版本（DX12/WARP 渲染，无显卡也可用）；普通桌面电脑用 `-glow.zip` 即可。仍不行就用 `-tui.zip` 终端版，不依赖任何图形环境。

同时启用两个渲染后端的自构建版本支持手动指定：

```powershell
ssh-tunnel-manager.exe --renderer=glow
ssh-tunnel-manager.exe --renderer=wgpu
```

也可设置环境变量 `STM_RENDERER=glow|wgpu`（发布版每个包只含一个后端，指定不存在的后端会提示）。实际使用的后端记录在 exe 旁的 `tunnel-rs.log`（"GUI 渲染后端"一行）。

## 许可证

[MIT](LICENSE)
