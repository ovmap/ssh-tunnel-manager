//! 原生 SSH（russh）：连接/认证与错误分类。
//! 错误分类返回中文展示串（i18n 在展示时翻译），内部匹配串保持稳定。

use std::sync::Arc;
use std::time::Duration;

use russh::client::{self, Handle, Handler};
use russh::keys::agent::client::AgentClient;
use russh::keys::{load_secret_key, HashAlg, PrivateKeyWithHashAlg};
use tokio::net::TcpStream;

use crate::config::TunnelConfig;
use crate::security;

/// TCP 连接 + SSH 握手各自的超时（对齐旧版 ConnectTimeout=8）。
const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);

/// russh 客户端回调：接受主机密钥、处理远程转发的入站连接、上报断线原因。
pub struct ClientHandler {
    /// 远程转发 (-R) 的本机侧目标；L/D 为 None。
    pub remote_target: Option<(String, u16)>,
    /// 会话断开时把分类后的错误串发回隧道任务。
    pub disconnect_tx: tokio::sync::mpsc::UnboundedSender<String>,
}

impl Handler for ClientHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        _server_public_key: &russh::keys::PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        // 沿用旧版 StrictHostKeyChecking=no 行为：接受任意主机密钥
        Ok(true)
    }

    async fn server_channel_open_forwarded_tcpip(
        &mut self,
        channel: russh::Channel<client::Msg>,
        _connected_address: &str,
        _connected_port: u32,
        _originator_address: &str,
        _originator_port: u32,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        reply.accept().await;
        if let Some((host, port)) = self.remote_target.clone() {
            tokio::spawn(async move {
                if let Ok(mut local) = TcpStream::connect((host.as_str(), port)).await {
                    let mut remote = channel.into_stream();
                    let _ = tokio::io::copy_bidirectional(&mut remote, &mut local).await;
                }
                // 连不上本机目标 => drop channel，服务器侧连接随之关闭
            });
        }
        Ok(())
    }

    async fn disconnected(
        &mut self,
        reason: client::DisconnectReason<Self::Error>,
    ) -> Result<(), Self::Error> {
        let msg = match reason {
            client::DisconnectReason::ReceivedDisconnect(_) => "连接断开".to_string(),
            client::DisconnectReason::Error(e) => classify_russh_error(&e),
        };
        let _ = self.disconnect_tx.send(msg);
        Ok(())
    }
}

/// 建立 TCP + SSH 会话并完成认证（密钥或口令）。Err 为分类后的中文错误串。
pub async fn connect_and_auth(
    cfg: &TunnelConfig,
    remote_target: Option<(String, u16)>,
    disconnect_tx: tokio::sync::mpsc::UnboundedSender<String>,
) -> Result<Handle<ClientHandler>, String> {
    // DNS 单独解析，便于给出明确的"域名解析失败"
    let addr = tokio::net::lookup_host((cfg.ssh_host.as_str(), cfg.ssh_port))
        .await
        .map_err(|_| "域名解析失败".to_string())?
        .next()
        .ok_or_else(|| "域名解析失败".to_string())?;

    let socket = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(addr))
        .await
        .map_err(|_| "连接超时".to_string())?
        .map_err(|e| classify_io_error(&e))?;
    let _ = socket.set_nodelay(true);

    let config = Arc::new(client::Config {
        // 对齐旧版 ServerAliveInterval=3 / ServerAliveCountMax=10：死链 ~30s 内检出
        keepalive_interval: Some(Duration::from_secs(3)),
        keepalive_max: 10,
        nodelay: true,
        ..Default::default()
    });
    let handler = ClientHandler {
        remote_target,
        disconnect_tx,
    };
    let mut handle = tokio::time::timeout(
        CONNECT_TIMEOUT,
        client::connect_stream(config, socket, handler),
    )
    .await
    .map_err(|_| "连接超时".to_string())?
    .map_err(|e| classify_russh_error(&e))?;

    authenticate(&mut handle, cfg).await?;
    Ok(handle)
}

/// 认证：显式密钥 > ~/.ssh 默认密钥 > ssh-agent > 口令（保存的加密密码）。
async fn authenticate(handle: &mut Handle<ClientHandler>, cfg: &TunnelConfig) -> Result<(), String> {
    let user = cfg.ssh_user.trim().to_string();

    // 1) 显式指定密钥：读取失败/认证失败都直接报错
    if let Some(path) = cfg.ssh_key.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let secret = load_secret_key(path, None).map_err(|_| "密钥读取失败".to_string())?;
        let hash_alg = if secret.algorithm().is_rsa() {
            Some(HashAlg::Sha256)
        } else {
            None
        };
        let kp = PrivateKeyWithHashAlg::new(Arc::new(secret), hash_alg);
        return match handle.authenticate_publickey(user, kp).await {
            Ok(r) if r.success() => Ok(()),
            Ok(_) => Err("认证失败".into()),
            Err(e) => Err(classify_auth_error(&e)),
        };
    }

    // 2) 默认密钥：加密/损坏的跳过（对齐旧版 BatchMode 非交互语义）
    let mut tried = false;
    if let Some(home) = home_dir() {
        for name in ["id_ed25519", "id_ecdsa", "id_rsa"] {
            let path = home.join(".ssh").join(name);
            if !path.is_file() {
                continue;
            }
            let Ok(secret) = load_secret_key(&path, None) else {
                continue;
            };
            let hash_alg = if secret.algorithm().is_rsa() {
                Some(HashAlg::Sha256)
            } else {
                None
            };
            let kp = PrivateKeyWithHashAlg::new(Arc::new(secret), hash_alg);
            tried = true;
            match handle.authenticate_publickey(user.clone(), kp).await {
                Ok(r) if r.success() => return Ok(()),
                Ok(_) => {}
                Err(e) => Err(classify_auth_error(&e))?,
            }
        }
    }

    // 3) ssh-agent：Windows 走 OpenSSH 命名管道，其次 Pageant；Unix 走 SSH_AUTH_SOCK
    #[cfg(windows)]
    {
        if let Ok(mut agent) = AgentClient::connect_named_pipe(r"\\.\pipe\openssh-ssh-agent").await {
            match agent_auth(handle, &user, &mut agent).await {
                AgentOutcome::Success => return Ok(()),
                AgentOutcome::Failed => tried = true,
                AgentOutcome::Unavailable => {}
            }
        }
        if let Ok(mut agent) = AgentClient::connect_pageant().await {
            match agent_auth(handle, &user, &mut agent).await {
                AgentOutcome::Success => return Ok(()),
                AgentOutcome::Failed => tried = true,
                AgentOutcome::Unavailable => {}
            }
        }
    }
    #[cfg(not(windows))]
    {
        if let Ok(mut agent) = AgentClient::connect_env().await {
            match agent_auth(handle, &user, &mut agent).await {
                AgentOutcome::Success => return Ok(()),
                AgentOutcome::Failed => tried = true,
                AgentOutcome::Unavailable => {}
            }
        }
    }

    // 4) 口令认证：无可用密钥/agent 时，用保存的加密口令兜底
    if let Some(enc) = cfg.ssh_password.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let password = security::decrypt_password(enc).map_err(|_| "密码解密失败".to_string())?;
        return match handle.authenticate_password(user, password).await {
            Ok(r) if r.success() => Ok(()),
            Ok(_) => Err("认证失败".into()),
            Err(e) => Err(classify_auth_error(&e)),
        };
    }

    Err(if tried {
        "认证失败".into()
    } else {
        "未找到可用的 SSH 密钥".into()
    })
}

enum AgentOutcome {
    /// agent 不可用或没有身份
    Unavailable,
    /// 尝试过但全部失败
    Failed,
    Success,
}

async fn agent_auth<R>(
    handle: &mut Handle<ClientHandler>,
    user: &str,
    agent: &mut AgentClient<R>,
) -> AgentOutcome
where
    R: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send,
{
    let Ok(identities) = agent.request_identities().await else {
        return AgentOutcome::Unavailable;
    };
    if identities.is_empty() {
        return AgentOutcome::Unavailable;
    }
    for id in &identities {
        let pub_key = id.public_key().into_owned();
        let hash_alg = if pub_key.algorithm().is_rsa() {
            Some(HashAlg::Sha256)
        } else {
            None
        };
        match handle
            .authenticate_publickey_with(user, pub_key, hash_alg, agent)
            .await
        {
            Ok(r) if r.success() => return AgentOutcome::Success,
            Ok(_) => {}
            Err(_) => return AgentOutcome::Failed,
        }
    }
    AgentOutcome::Failed
}

fn home_dir() -> Option<std::path::PathBuf> {
    #[cfg(windows)]
    let v = std::env::var_os("USERPROFILE");
    #[cfg(not(windows))]
    let v = std::env::var_os("HOME");
    v.map(std::path::PathBuf::from)
}

/// io 错误分类（TCP 连接/监听/转发阶段）。
pub fn classify_io_error(e: &std::io::Error) -> String {
    use std::io::ErrorKind;
    match e.kind() {
        ErrorKind::ConnectionRefused => "连接被拒绝".into(),
        ErrorKind::TimedOut => "连接超时".into(),
        ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted | ErrorKind::UnexpectedEof => {
            "连接被重置".into()
        }
        ErrorKind::BrokenPipe => "连接中断 (broken pipe)".into(),
        ErrorKind::HostUnreachable | ErrorKind::NetworkUnreachable => "无路由到主机".into(),
        ErrorKind::AddrInUse => "端口转发失败（端口被占用）".into(),
        _ => format!("错误: {}", truncate_chars(&e.to_string(), 80)),
    }
}

/// russh 协议错误分类。
pub fn classify_russh_error(e: &russh::Error) -> String {
    match e {
        russh::Error::IO(io) => classify_io_error(io),
        russh::Error::ConnectionTimeout | russh::Error::Elapsed(_) => "连接超时".into(),
        russh::Error::KeepaliveTimeout | russh::Error::InactivityTimeout => {
            "连接中断 (keepalive 超时)".into()
        }
        russh::Error::HUP | russh::Error::Disconnect | russh::Error::SendError => "连接断开".into(),
        russh::Error::RequestDenied => "端口转发失败（端口被占用）".into(),
        russh::Error::CouldNotReadKey | russh::Error::Keys(_) => "密钥读取失败".into(),
        russh::Error::NoAuthMethod | russh::Error::NotAuthenticated => "认证失败".into(),
        _ => format!("错误: {}", truncate_chars(&e.to_string(), 80)),
    }
}

/// 认证阶段的错误分类：服务器在认证期间直接断开（拒绝/超过尝试次数）
/// 一律按认证失败处理，让上层弹凭据补充框，而不是盲目重试。
fn classify_auth_error(e: &russh::Error) -> String {
    match e {
        russh::Error::HUP
        | russh::Error::Disconnect
        | russh::Error::SendError
        | russh::Error::NoAuthMethod
        | russh::Error::NotAuthenticated => "认证失败".into(),
        _ => classify_russh_error(e),
    }
}

/// 不可恢复错误：直接 Failed，不自动重试（拒绝/超时通常意味着服务器没了或端口关了）。
pub fn is_unrecoverable(err: &str) -> bool {
    matches!(err, "连接被拒绝" | "连接超时")
}

/// 认证类错误：凭据（密码/密钥）缺失或错误，可通过补充凭据解决。
pub fn is_auth_error(err: &str) -> bool {
    matches!(
        err,
        "认证失败" | "密钥读取失败" | "未找到可用的 SSH 密钥" | "密码解密失败"
    )
}

/// 按字符（而非字节）截断，避免 UTF-8 中文被切坏。
pub fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let t: String = s.chars().take(max_chars).collect();
        format!("{t}…")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_io_known_errors() {
        let mk = |k: std::io::ErrorKind| std::io::Error::new(k, "x");
        assert_eq!(
            classify_io_error(&mk(std::io::ErrorKind::ConnectionRefused)),
            "连接被拒绝"
        );
        assert_eq!(classify_io_error(&mk(std::io::ErrorKind::TimedOut)), "连接超时");
        assert_eq!(
            classify_io_error(&mk(std::io::ErrorKind::ConnectionReset)),
            "连接被重置"
        );
        assert_eq!(
            classify_io_error(&mk(std::io::ErrorKind::UnexpectedEof)),
            "连接被重置"
        );
        assert_eq!(
            classify_io_error(&mk(std::io::ErrorKind::AddrInUse)),
            "端口转发失败（端口被占用）"
        );
        assert!(classify_io_error(&mk(std::io::ErrorKind::Other)).starts_with("错误: "));
    }

    #[test]
    fn auth_phase_disconnect_is_auth_error() {
        for e in [
            russh::Error::HUP,
            russh::Error::Disconnect,
            russh::Error::SendError,
            russh::Error::NotAuthenticated,
        ] {
            let s = classify_auth_error(&e);
            assert_eq!(s, "认证失败");
            assert!(is_auth_error(&s));
        }
        // 非断开类错误仍走通用分类
        assert_eq!(classify_auth_error(&russh::Error::ConnectionTimeout), "连接超时");
    }

    #[test]
    fn classify_russh_known_errors() {
        assert_eq!(classify_russh_error(&russh::Error::ConnectionTimeout), "连接超时");
        assert_eq!(
            classify_russh_error(&russh::Error::KeepaliveTimeout),
            "连接中断 (keepalive 超时)"
        );
        assert_eq!(classify_russh_error(&russh::Error::HUP), "连接断开");
        assert_eq!(
            classify_russh_error(&russh::Error::RequestDenied),
            "端口转发失败（端口被占用）"
        );
        assert_eq!(classify_russh_error(&russh::Error::CouldNotReadKey), "密钥读取失败");
        assert_eq!(
            classify_russh_error(&russh::Error::IO(std::io::Error::new(
                std::io::ErrorKind::ConnectionRefused,
                "x"
            ))),
            "连接被拒绝"
        );
        assert!(classify_russh_error(&russh::Error::Kex).starts_with("错误: "));
    }

    #[test]
    fn unrecoverable_exact_match() {
        assert!(is_unrecoverable("连接被拒绝"));
        assert!(is_unrecoverable("连接超时"));
        assert!(!is_unrecoverable("连接被重置"));
        assert!(!is_unrecoverable("认证失败"));
    }

    #[test]
    fn truncate_multibyte_safe() {
        let s = "中文日志内容测试".repeat(100);
        let t = truncate_chars(&s, 512);
        assert_eq!(t.chars().count(), 513); // 512 + 省略号
        assert!(t.ends_with('…'));
        assert_eq!(truncate_chars("short", 512), "short");
    }
}