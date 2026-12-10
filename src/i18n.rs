//! 轻量 i18n：以中文字面量为 key，英文查静态表；未命中回退原文。
//! 只翻译用户可见文案；内部日志与 classify_error/is_unrecoverable 的匹配串保持中文。

use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Zh,
    En,
}

static LANG: AtomicU8 = AtomicU8::new(0);

pub fn set_lang(l: Lang) {
    LANG.store(match l { Lang::Zh => 0, Lang::En => 1 }, Ordering::Relaxed);
}

pub fn lang() -> Lang {
    if LANG.load(Ordering::Relaxed) == 1 { Lang::En } else { Lang::Zh }
}

/// 中文 -> 英文字典（key 必须与代码中的中文字面量完全一致）。
static EN: &[(&str, &str)] = &[
    // 窗口/托盘
    ("SSH 隧道管理器", "SSH Tunnel Manager"),
    ("显示主界面", "Show main window"),
    // 状态
    ("已停止", "Stopped"),
    ("连接中", "Connecting"),
    ("已连接", "Connected"),
    ("重连中", "Reconnecting"),
    ("失败", "Failed"),
    ("断网", "Network lost"),
    // 操作按钮/提示
    ("启动", "Start"),
    ("停止", "Stop"),
    ("编辑", "Edit"),
    ("删除", "Delete"),
    ("重连", "Reconnect"),
    ("取消", "Cancel"),
    ("保存", "Save"),
    ("退出", "Quit"),
    ("新建隧道", "New tunnel"),
    ("全部启动", "Start all"),
    ("全部停止", "Stop all"),
    ("复制全部", "Copy all"),
    ("浏览...", "Browse..."),
    ("复制", "Duplicate"),
    ("已复制", "Duplicated"),
    ("{} (副本)", "{} (copy)"),
    // 转发类型
    ("本地转发 (-L)", "Local forward (-L)"),
    ("远程转发 (-R)", "Remote forward (-R)"),
    ("动态 SOCKS (-D)", "Dynamic SOCKS (-D)"),
    ("本地 (-L)", "Local (-L)"),
    ("远程 (-R)", "Remote (-R)"),
    ("SOCKS (-D)", "SOCKS (-D)"),
    ("本地 {}:{} -> {}:{} (经服务器)", "Local {}:{} -> {}:{} (via server)"),
    ("服务器 {}:{} -> 本机侧 {}:{}", "Server {}:{} -> local side {}:{}"),
    ("SOCKS 代理 {}:{}", "SOCKS proxy {}:{}"),
    // 校验错误
    ("名称不能为空", "Name cannot be empty"),
    ("SSH 服务器地址不能为空", "SSH host cannot be empty"),
    ("SSH 用户名不能为空", "SSH username cannot be empty"),
    ("SSH 端口不能为 0", "SSH port cannot be 0"),
    ("监听地址不能为空", "Listen address cannot be empty"),
    ("本地监听端口不能为 0", "Local listen port cannot be 0"),
    ("目标主机不能为空", "Target host cannot be empty"),
    ("目标端口不能为 0", "Target port cannot be 0"),
    ("远程绑定地址不能为空", "Remote bind address cannot be empty"),
    ("远程端口不能为 0", "Remote port cannot be 0"),
    ("SOCKS 监听端口不能为 0", "SOCKS listen port cannot be 0"),
    // 错误分类（classify_error 的返回值，仅展示时翻译）
    ("端口转发失败（端口被占用）", "Port forwarding failed (port in use)"),
    ("连接超时", "Connection timed out"),
    ("连接被拒绝", "Connection refused"),
    ("认证失败", "Authentication failed"),
    ("连接被重置", "Connection reset"),
    ("连接中断 (broken pipe)", "Connection broken (broken pipe)"),
    ("连接中断 (keepalive 超时)", "Connection lost (keepalive timeout)"),
    ("密钥读取失败", "Failed to read private key"),
    ("密码解密失败", "Failed to decrypt password"),
    ("未找到可用的 SSH 密钥", "No usable SSH key found"),
    (
        "SSH 隧道管理器已在运行，请勿重复启动。",
        "SSH Tunnel Manager is already running.",
    ),
    (
        "所有渲染后端均启动失败，详见 exe 旁 tunnel-rs.log。",
        "All render backends failed to start. See tunnel-rs.log next to the exe.",
    ),
    ("无路由到主机", "No route to host"),
    ("域名解析失败", "DNS resolution failed"),
    ("连接断开", "Connection closed"),
    // 主界面
    ("已保存", "Saved"),
    ("已删除", "Deleted"),
    ("确认删除", "Confirm deletion"),
    ("删除隧道「{}」？运行中的连接会被停止。", "Delete tunnel \"{}\"? Running connections will be stopped."),
    ("双击行编辑；关闭窗口最小化到托盘", "Double-click a row to edit; closing the window minimizes to tray"),
    ("已连接 {} / 共 {}", "Connected {} / total {}"),
    ("日志", "Logs"),
    ("（最近 200 条，拖选后 Ctrl+C 复制；完整日志见 exe 旁 tunnel-rs.log）", "(last 200 entries; drag to select, Ctrl+C to copy; full log: tunnel-rs.log next to the exe)"),
    ("日志已复制到剪贴板", "Logs copied to clipboard"),
    ("未选中隧道", "No tunnel selected"),
    ("服务器: {}@{}:{}    认证: {}", "Server: {}@{}:{}    Auth: {}"),
    ("默认 (~/.ssh 密钥 / agent)", "Default (~/.ssh keys / agent)"),
    ("密码已保存", "Password saved"),
    ("转发: {}", "Forward: {}"),
    ("自动重连: {}    启动时开启: {}", "Auto reconnect: {}    Start on launch: {}"),
    ("是", "Yes"),
    ("否", "No"),
    ("最后错误: {}", "Last error: {}"),
    ("提示: 绑定非回环地址需服务器开启 GatewayPorts", "Note: binding a non-loopback address requires GatewayPorts on the server"),
    ("还没有隧道，点下方「新建隧道」创建一条", "No tunnels yet. Click \"New tunnel\" below to create one"),
    ("类型", "Type"),
    ("状态", "State"),
    ("名称", "Name"),
    ("转发端口", "Fwd port"),
    ("SSH 服务器", "SSH server"),
    ("SSH 登录", "SSH user"),
    ("SSH 端口", "SSH port"),
    ("操作", "Actions"),
    // 图形指示（拓扑图）
    ("本地电脑", "Local PC"),
    ("远程服务器", "Remote server"),
    ("SSH 隧道", "SSH tunnel"),
    ("转发流量", "Forwarded traffic"),
    ("监听/目标端口", "Listen/target port"),
    ("目标端口 {}", "Target port {}"),
    ("远程端口 {}", "Remote port {}"),
    ("任意目标", "Any target"),
    ("任意主机", "Any host"),
    ("{}s 后重试（第 {} 次）", "retry in {}s (attempt {})"),
    ("已失败 {} 次", "failed {} time(s)"),
    ("{}天 {}", "{}d {}"),
    ("保存配置失败: {}", "Failed to save config: {}"),
    // 表单
    ("编辑隧道", "Edit tunnel"),
    ("转发类型:", "Forward type:"),
    ("SSH 用户", "SSH user"),
    ("密钥路径 (可空)", "Key path (optional)"),
    ("留空使用默认 key / agent", "Leave empty to use default key / agent"),
    ("本地监听地址", "Local listen address"),
    ("本地监听端口", "Local listen port"),
    ("目标主机", "Target host"),
    ("目标端口", "Target port"),
    ("远程绑定地址", "Remote bind address"),
    ("远程端口", "Remote port"),
    ("监听地址", "Listen address"),
    ("监听端口", "Listen port"),
    ("断线自动重连", "Auto reconnect on disconnect"),
    ("程序启动时开启", "Start on app launch"),
    ("Esc 取消", "Esc to cancel"),
    ("SSH 密码", "SSH password"),
    ("无密钥时请输入密码", "Enter password when no key"),
    ("可空", "Optional"),
    ("密码将加密保存", "Password will be saved encrypted"),
    ("测试连接", "Test connection"),
    ("连接测试中...", "Testing connection..."),
    ("连接成功", "Connection succeeded"),
    ("连接失败: {}", "Connection failed: {}"),
    ("密码加密失败", "Failed to encrypt password"),
    // 内网穿透预设
    ("内网穿透", "NAT traversal"),
    ("内网服务", "LAN service"),
    ("公网用户", "Public user"),
    ("内网服务地址", "LAN service host"),
    ("内网服务端口", "LAN service port"),
    ("公网访问端口", "Public access port"),
    ("绑定地址固定 0.0.0.0", "Bind address fixed to 0.0.0.0"),
    ("SSH 隧道管理器 - Windows 内网穿透", "SSH Tunnel Manager - Windows NAT Traversal"),
    (
        "当前版本不包含渲染后端 {}，请移除 --renderer 参数或下载对应版本。",
        "This build does not include renderer {}. Remove --renderer or download the matching build.",
    ),
    // TUI
    ("转发", "Forward"),
    ("详情", "Details"),
    ("还没有隧道，按 a 新建", "No tunnels yet. Press 'a' to create one"),
    ("上下 选择  Enter 启停  a 新建  c 复制  e 编辑  d 删除  r 重连  q 退出", "Up/Dn select  Enter start/stop  a new  c duplicate  e edit  d delete  r reconnect  q quit"),
    ("上下/Tab 切字段  左右 切换类型/开关  Enter 保存  F2 测试连接  Esc 取消", "Up/Dn/Tab field  Left/Right type/toggle  Enter save  F2 test  Esc cancel"),
    ("y 确认删除  n/Esc 取消", "y confirm delete  n/Esc cancel"),
    // 认证失败凭据补充框
    ("输入 SSH 凭据", "SSH Credentials"),
    ("认证失败，请输入密码或密钥", "Authentication failed. Enter a password or key"),
    ("隧道「{}」认证失败，请输入密码或密钥后重试。", "Tunnel \"{}\" failed authentication. Enter a password or key, then retry."),
    ("连接", "Connect"),
    ("重新测试", "Retest"),
    ("上下/Tab 切字段  Enter 确认  Esc 取消", "Up/Dn/Tab field  Enter confirm  Esc cancel"),
];

/// 精确查表翻译；中文模式或未命中时原样返回。
pub fn tr(s: &str) -> &str {
    if lang() == Lang::Zh {
        return s;
    }
    for (k, v) in EN {
        if *k == s {
            return v;
        }
    }
    s
}

/// 带参句子：模板先查表，再按顺序替换 "{}" 占位符。
pub fn trf(template: &str, args: &[&str]) -> String {
    let t = tr(template);
    let mut out = String::with_capacity(t.len() + 16);
    let mut rest = t;
    let mut i = 0;
    while let Some(pos) = rest.find("{}") {
        out.push_str(&rest[..pos]);
        if i < args.len() {
            out.push_str(args[i]);
            i += 1;
        } else {
            out.push_str("{}");
        }
        rest = &rest[pos + 2..];
    }
    out.push_str(rest);
    out
}

/// 带动态尾巴的错误文案：先精确查表，再按已知前缀翻译（尾巴保持原样）。
pub fn tr_error(s: &str) -> String {
    if lang() == Lang::Zh {
        return s.to_string();
    }
    let exact = tr(s);
    if exact != s {
        return exact.to_string();
    }
    for (k, v) in [("错误: ", "Error: ")] {
        if let Some(rest) = s.strip_prefix(k) {
            return format!("{v}{rest}");
        }
    }
    s.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    // 注意：不要在这里 set_lang(En)，全局语言会影响并行运行的其他测试。
    #[test]
    fn zh_passthrough_and_trf() {
        assert_eq!(tr("已连接"), "已连接");
        assert_eq!(tr("不存在的词条"), "不存在的词条");
        assert_eq!(trf("已连接 {} / 共 {}", &["2", "5"]), "已连接 2 / 共 5");
        assert_eq!(tr_error("错误: some text"), "错误: some text");
    }
}
