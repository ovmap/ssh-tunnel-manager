//! 隧道运行时管理：状态机 + 指数退避重连 + 断网检测。
//! UI 命令走 std mpsc（150ms 轮询）；每条隧道是一个 tokio 任务（原生 russh），
//! 任务结果经 std mpsc 回传，渲染侧零锁。

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Local};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::config::{ForwardSpec, TunnelConfig};
use crate::events::{Command, Event, TunnelState, TunnelStatus};
use crate::logger::Logger;
use crate::ssh::{self, classify_io_error};

/// 可调参数（测试里注入小值加速验证）。
#[derive(Debug, Clone)]
pub struct Options {
    pub backoff_base: Duration,
    pub backoff_max: Duration,
    pub net_check: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            backoff_base: Duration::from_secs(5),
            backoff_max: Duration::from_secs(60),
            net_check: true,
        }
    }
}

/// tokio 任务 -> manager 循环的结果消息。
struct TaskMsg {
    id: String,
    generation: u64,
    kind: TaskKind,
}

enum TaskKind {
    /// 认证 + 转发建立成功
    Connected,
    /// 连接/转发失败或会话断开（分类后的中文错误串）
    Failed(String),
}

/// 单条隧道的运行时。
struct Runtime {
    cfg: TunnelConfig,
    /// 任务代号：过滤上一轮任务残留的结果消息
    generation: u64,
    task: Option<tokio::task::JoinHandle<()>>,
    state: TunnelState,
    want_running: bool,
    /// 本轮是否成功连上过（连上后首次断开重置退避）
    was_connected: bool,
    attempt: u32,
    retry_at: Option<Instant>,
    since: Option<DateTime<Local>>,
    last_error: Option<String>,
}

impl Runtime {
    fn new(cfg: TunnelConfig) -> Runtime {
        Runtime {
            cfg,
            generation: 0,
            task: None,
            state: TunnelState::Stopped,
            want_running: false,
            was_connected: false,
            attempt: 0,
            retry_at: None,
            since: None,
            last_error: None,
        }
    }
}

/// 终止任务并作废其代号（残留消息按 generation 过滤）。
fn abort_task(rt: &mut Runtime, gen_counter: &mut u64) {
    if let Some(t) = rt.task.take() {
        t.abort();
    }
    *gen_counter += 1;
    rt.generation = *gen_counter;
}

fn abort_all(runtimes: &mut HashMap<String, Runtime>, gen_counter: &mut u64) {
    for rt in runtimes.values_mut() {
        abort_task(rt, gen_counter);
    }
}

/// 指数退避：base * 2^(attempt-1)，封顶 max。
fn backoff_delay(attempt: u32, opts: &Options) -> Duration {
    let exp = attempt.saturating_sub(1).min(10);
    let mult = 2u32.saturating_pow(exp);
    opts.backoff_base.saturating_mul(mult).min(opts.backoff_max)
}

/// UDP connect 只查路由表不发包，适合每 3s 轻量探测。
fn network_available() -> bool {
    std::net::UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| s.connect("8.8.8.8:53"))
        .is_ok()
}

/// manager 主循环。命令 150ms 超时轮询，保证重连/断网定时精度。
pub fn run(
    cmd_rx: Receiver<Command>,
    event_tx: Sender<Event>,
    log: Arc<Logger>,
    opts: Options,
) {
    let tokio_rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("创建 tokio 运行时失败");
    let tokio_handle = tokio_rt.handle().clone();

    let (task_tx, task_rx) = mpsc::channel::<TaskMsg>();
    let mut runtimes: HashMap<String, Runtime> = HashMap::new();
    let mut gen_counter: u64 = 0;
    let mut network_ok = true;
    let mut net_restore_at: Option<Instant> = None;
    let mut last_net_check = Instant::now();

    loop {
        match cmd_rx.recv_timeout(Duration::from_millis(150)) {
            Ok(Command::Shutdown) => {
                abort_all(&mut runtimes, &mut gen_counter);
                break;
            }
            Ok(cmd) => handle_command(
                cmd,
                &mut runtimes,
                &mut gen_counter,
                &task_tx,
                &event_tx,
                &log,
                &tokio_handle,
                network_ok,
            ),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                abort_all(&mut runtimes, &mut gen_counter);
                break;
            }
        }

        // 排空任务结果（generation 不匹配的陈旧消息直接丢弃）
        while let Ok(msg) = task_rx.try_recv() {
            handle_task_msg(msg, &mut runtimes, &event_tx, &log, &opts, network_ok);
        }

        // 断网检测：掉线杀全部运行中隧道；恢复后等 5s 再统一重连
        if opts.net_check && last_net_check.elapsed() >= Duration::from_secs(3) {
            last_net_check = Instant::now();
            let ok = network_available();
            if ok && !network_ok {
                network_ok = true;
                net_restore_at = Some(Instant::now() + Duration::from_secs(5));
                log.success("网络已恢复，5 秒后自动重连");
            } else if !ok && network_ok {
                network_ok = false;
                net_restore_at = None;
                log.warn("检测到网络断开，暂停所有隧道");
                for rt in runtimes.values_mut() {
                    if rt.want_running {
                        abort_task(rt, &mut gen_counter);
                        set_state(rt, TunnelState::NetworkLost, &event_tx, None);
                    }
                }
            }
        }

        let now = Instant::now();
        for rt in runtimes.values_mut() {
            tick_one(
                rt,
                now,
                network_ok,
                net_restore_at,
                &mut gen_counter,
                &task_tx,
                &event_tx,
                &log,
                &tokio_handle,
            );
        }
    }
    drop(tokio_rt);
}

#[allow(clippy::too_many_arguments)]
fn handle_command(
    cmd: Command,
    runtimes: &mut HashMap<String, Runtime>,
    gen_counter: &mut u64,
    task_tx: &Sender<TaskMsg>,
    event_tx: &Sender<Event>,
    log: &Arc<Logger>,
    tokio_handle: &tokio::runtime::Handle,
    network_ok: bool,
) {
    match cmd {
        Command::Start(cfg) => {
            let name = cfg.name.clone();
            let rt = runtimes
                .entry(cfg.id.clone())
                .or_insert_with(|| Runtime::new(cfg.clone()));
            abort_task(rt, gen_counter);
            rt.cfg = cfg;
            rt.want_running = true;
            rt.attempt = 0;
            rt.was_connected = false;
            rt.last_error = None;
            log.info(&format!("启动隧道 [{name}]"));
            if network_ok {
                spawn(rt, gen_counter, task_tx, event_tx, tokio_handle);
            } else {
                set_state(rt, TunnelState::NetworkLost, event_tx, None);
            }
        }
        Command::Stop(id) => {
            if let Some(rt) = runtimes.get_mut(&id) {
                abort_task(rt, gen_counter);
                rt.want_running = false;
                log.info(&format!("停止隧道 [{}]", rt.cfg.name));
                set_state(rt, TunnelState::Stopped, event_tx, None);
            }
        }
        Command::Remove(id) => {
            if let Some(mut rt) = runtimes.remove(&id) {
                abort_task(&mut rt, gen_counter);
                log.info(&format!("删除隧道 [{}]", rt.cfg.name));
            }
        }
        Command::Reconnect(id) => {
            if let Some(rt) = runtimes.get_mut(&id) {
                abort_task(rt, gen_counter);
                rt.want_running = true;
                rt.attempt = 0;
                rt.last_error = None;
                log.info(&format!("手动重连 [{}]", rt.cfg.name));
                if network_ok {
                    spawn(rt, gen_counter, task_tx, event_tx, tokio_handle);
                } else {
                    set_state(rt, TunnelState::NetworkLost, event_tx, None);
                }
            }
        }
        Command::Shutdown => unreachable!(),
    }
}

/// 处理隧道任务回传的结果。
fn handle_task_msg(
    msg: TaskMsg,
    runtimes: &mut HashMap<String, Runtime>,
    event_tx: &Sender<Event>,
    log: &Arc<Logger>,
    opts: &Options,
    network_ok: bool,
) {
    let Some(rt) = runtimes.get_mut(&msg.id) else {
        return;
    };
    if rt.generation != msg.generation {
        return;
    }
    match msg.kind {
        TaskKind::Connected => {
            rt.attempt = 0;
            rt.was_connected = true;
            rt.last_error = None;
            log.success(&format!("[{}] 转发建立成功", rt.cfg.name));
            set_state(rt, TunnelState::Connected, event_tx, None);
        }
        TaskKind::Failed(err) => {
            rt.task = None;
            rt.last_error = Some(err);
            if !rt.want_running {
                set_state(rt, TunnelState::Stopped, event_tx, None);
            } else if !network_ok {
                set_state(rt, TunnelState::NetworkLost, event_tx, None);
            } else {
                schedule_failure(rt, event_tx, log, opts);
            }
        }
    }
}

/// 更新状态并推送事件。retry_at 传 Instant，事件里换算成墙钟时间给 UI。
fn set_state(
    rt: &mut Runtime,
    state: TunnelState,
    event_tx: &Sender<Event>,
    retry_at: Option<Instant>,
) {
    rt.state = state;
    rt.since = Some(Local::now());
    rt.retry_at = if state == TunnelState::Reconnecting {
        retry_at
    } else {
        None
    };
    let retry_local = rt.retry_at.map(|t| {
        let remain = t.saturating_duration_since(Instant::now());
        Local::now() + chrono::TimeDelta::from_std(remain).unwrap_or_default()
    });
    let _ = event_tx.send(Event::Status(TunnelStatus {
        id: rt.cfg.id.clone(),
        state,
        last_error: rt.last_error.clone(),
        attempt: rt.attempt,
        since: rt.since,
        retry_at: retry_local,
    }));
}

/// 启动隧道 tokio 任务。
fn spawn(
    rt: &mut Runtime,
    gen_counter: &mut u64,
    task_tx: &Sender<TaskMsg>,
    event_tx: &Sender<Event>,
    tokio_handle: &tokio::runtime::Handle,
) {
    *gen_counter += 1;
    let generation = *gen_counter;
    rt.generation = generation;

    let cfg = rt.cfg.clone();
    let id = cfg.id.clone();
    let tx = task_tx.clone();
    rt.task = Some(tokio_handle.spawn(async move {
        run_tunnel(cfg, id, generation, tx).await;
    }));
    set_state(rt, TunnelState::Connecting, event_tx, None);
}

/// 单条隧道任务：连接认证 -> 建立转发 -> 服务到断开，结果回传 manager。
async fn run_tunnel(cfg: TunnelConfig, id: String, generation: u64, tx: Sender<TaskMsg>) {
    let fail = |err: String| {
        let _ = tx.send(TaskMsg {
            id: id.clone(),
            generation,
            kind: TaskKind::Failed(err),
        });
    };
    let connected = || {
        let _ = tx.send(TaskMsg {
            id: id.clone(),
            generation,
            kind: TaskKind::Connected,
        });
    };

    let remote_target = match &cfg.forward {
        ForwardSpec::Remote {
            target_host,
            target_port,
            ..
        } => Some((target_host.clone(), *target_port)),
        _ => None,
    };
    let (disc_tx, mut disc_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let handle = match ssh::connect_and_auth(&cfg, remote_target, disc_tx).await {
        Ok(h) => Arc::new(h),
        Err(e) => return fail(e),
    };

    match &cfg.forward {
        ForwardSpec::Local {
            bind_addr,
            listen_port,
            target_host,
            target_port,
        } => {
            let listener = match bind_listener(bind_addr, *listen_port).await {
                Ok(l) => l,
                Err(e) => return fail(e),
            };
            connected();
            let err = serve_local(
                handle,
                listener,
                Some((target_host.clone(), *target_port)),
                &mut disc_rx,
            )
            .await;
            fail(err);
        }
        ForwardSpec::Dynamic {
            bind_addr,
            listen_port,
        } => {
            let listener = match bind_listener(bind_addr, *listen_port).await {
                Ok(l) => l,
                Err(e) => return fail(e),
            };
            connected();
            let err = serve_local(handle, listener, None, &mut disc_rx).await;
            fail(err);
        }
        ForwardSpec::Remote {
            bind_addr,
            remote_port,
            ..
        } => {
            if let Err(e) = handle
                .tcpip_forward(normalize_bind(bind_addr), *remote_port as u32)
                .await
            {
                return fail(ssh::classify_russh_error(&e));
            }
            connected();
            // 入站连接由 ClientHandler 处理，这里只等会话断开
            let err = disc_rx.recv().await.unwrap_or_else(|| "连接断开".into());
            fail(err);
        }
    }
}

/// 绑定地址归一化：去 IPv6 方括号、"*" 视为 0.0.0.0。
fn normalize_bind(addr: &str) -> String {
    let a = addr.trim().trim_start_matches('[').trim_end_matches(']');
    if a == "*" {
        "0.0.0.0".into()
    } else {
        a.to_string()
    }
}

async fn bind_listener(bind_addr: &str, port: u16) -> Result<TcpListener, String> {
    TcpListener::bind((normalize_bind(bind_addr).as_str(), port))
        .await
        .map_err(|e| classify_io_error(&e))
}

/// L/D 共用服务循环：accept 本地连接并转发；会话断开时返回错误串。
/// target 为 Some 时是 -L（固定目标），None 时是 -D（SOCKS4/4a/5）。
async fn serve_local(
    handle: Arc<russh::client::Handle<ssh::ClientHandler>>,
    listener: TcpListener,
    target: Option<(String, u16)>,
    disc_rx: &mut tokio::sync::mpsc::UnboundedReceiver<String>,
) -> String {
    loop {
        tokio::select! {
            err = disc_rx.recv() => {
                return err.unwrap_or_else(|| "连接断开".into());
            }
            acc = listener.accept() => {
                let (socket, peer) = match acc {
                    Ok(v) => v,
                    Err(e) => return classify_io_error(&e),
                };
                let h = handle.clone();
                let target = target.clone();
                tokio::spawn(async move {
                    let (host, port) = match target {
                        Some(t) => t,
                        None => {
                            let mut s = socket;
                            match socks_handshake(&mut s).await {
                                Some(t) => {
                                    forward(s, h, t.0, t.1, peer).await;
                                    return;
                                }
                                None => return,
                            }
                        }
                    };
                    forward(socket, h, host, port, peer).await;
                });
            }
        }
    }
}

/// 打开 direct-tcpip 通道并双向拷贝。
async fn forward(
    mut socket: TcpStream,
    handle: Arc<russh::client::Handle<ssh::ClientHandler>>,
    host: String,
    port: u16,
    peer: std::net::SocketAddr,
) {
    let channel = handle
        .channel_open_direct_tcpip(
            host,
            port as u32,
            peer.ip().to_string(),
            peer.port() as u32,
        )
        .await;
    if let Ok(ch) = channel {
        let mut remote = ch.into_stream();
        let _ = tokio::io::copy_bidirectional(&mut socket, &mut remote).await;
    }
    // 通道打不开 => drop socket，本地连接随之关闭
}

/// SOCKS4/4a/5 握手（仅 CONNECT、无认证），成功返回目标地址。
async fn socks_handshake(socket: &mut TcpStream) -> Option<(String, u16)> {
    let mut hdr = [0u8; 2];
    socket.read_exact(&mut hdr).await.ok()?;
    match hdr[0] {
        4 => {
            // SOCKS4/4a：VER CMD PORT(2) IP(4) USERID\0 [DOMAIN\0]
            let mut rest = [0u8; 6];
            socket.read_exact(&mut rest).await.ok()?;
            let port = u16::from_be_bytes([rest[0], rest[1]]);
            let ip = [rest[2], rest[3], rest[4], rest[5]];
            read_until_nul(socket).await?; // USERID
            let host = if ip[0] == 0 && ip[1] == 0 && ip[2] == 0 && ip[3] != 0 {
                read_until_nul(socket).await? // SOCKS4a 域名
            } else {
                format!("{}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3])
            };
            if hdr[1] != 1 {
                let _ = socket.write_all(&[0, 91, 0, 0, 0, 0, 0, 0]).await;
                return None;
            }
            socket.write_all(&[0, 90, 0, 0, 0, 0, 0, 0]).await.ok()?;
            Some((host, port))
        }
        5 => {
            let mut methods = vec![0u8; hdr[1] as usize];
            socket.read_exact(&mut methods).await.ok()?;
            if !methods.contains(&0) {
                let _ = socket.write_all(&[5, 0xFF]).await;
                return None;
            }
            socket.write_all(&[5, 0]).await.ok()?;
            let mut req = [0u8; 4];
            socket.read_exact(&mut req).await.ok()?;
            let fail_reply = [5, 1, 0, 1, 0, 0, 0, 0, 0, 0];
            if req[0] != 5 || req[1] != 1 {
                let _ = socket.write_all(&fail_reply).await;
                return None;
            }
            let host = match req[3] {
                1 => {
                    let mut b = [0u8; 4];
                    socket.read_exact(&mut b).await.ok()?;
                    format!("{}.{}.{}.{}", b[0], b[1], b[2], b[3])
                }
                3 => {
                    let len = socket.read_u8().await.ok()?;
                    let mut b = vec![0u8; len as usize];
                    socket.read_exact(&mut b).await.ok()?;
                    String::from_utf8(b).ok()?
                }
                4 => {
                    let mut b = [0u8; 16];
                    socket.read_exact(&mut b).await.ok()?;
                    std::net::Ipv6Addr::from(b).to_string()
                }
                _ => {
                    let _ = socket.write_all(&fail_reply).await;
                    return None;
                }
            };
            let mut p = [0u8; 2];
            socket.read_exact(&mut p).await.ok()?;
            let port = u16::from_be_bytes(p);
            socket
                .write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0])
                .await
                .ok()?;
            Some((host, port))
        }
        _ => None,
    }
}

/// 读到 NUL 为止（SOCKS4 的 USERID/域名），上限 4096 防刷屏。
async fn read_until_nul(socket: &mut TcpStream) -> Option<String> {
    let mut buf = Vec::new();
    loop {
        let b = socket.read_u8().await.ok()?;
        if b == 0 {
            return String::from_utf8(buf).ok();
        }
        buf.push(b);
        if buf.len() > 4096 {
            return None;
        }
    }
}

/// 失败收尾：拒绝/超时直接 Failed；其余按退避安排重试。
fn schedule_failure(
    rt: &mut Runtime,
    event_tx: &Sender<Event>,
    log: &Arc<Logger>,
    opts: &Options,
) {
    let reason = rt.last_error.clone().unwrap_or_else(|| "连接断开".into());

    if ssh::is_unrecoverable(&reason) {
        log.error(&format!(
            "[{}] {reason}，停止自动重连（可手动重连）",
            rt.cfg.name
        ));
        set_state(rt, TunnelState::Failed, event_tx, None);
        return;
    }
    if !rt.cfg.auto_reconnect {
        log.warn(&format!("[{}] {reason}，自动重连已关闭", rt.cfg.name));
        set_state(rt, TunnelState::Failed, event_tx, None);
        return;
    }

    // 连上过的会话首次断开：重置退避从 base 重新开始
    if rt.was_connected {
        rt.attempt = 0;
        rt.was_connected = false;
    }
    rt.attempt += 1;
    let delay = backoff_delay(rt.attempt, opts);
    let retry_at = Instant::now() + delay;
    log.warn(&format!(
        "[{}] {reason}，{}s 后重连 (第 {} 次)",
        rt.cfg.name,
        delay.as_secs(),
        rt.attempt
    ));
    set_state(rt, TunnelState::Reconnecting, event_tx, Some(retry_at));
}

/// 每轮循环对单条隧道的定时处理：退避重试 / 断网恢复重连。
#[allow(clippy::too_many_arguments)]
fn tick_one(
    rt: &mut Runtime,
    now: Instant,
    network_ok: bool,
    net_restore_at: Option<Instant>,
    gen_counter: &mut u64,
    task_tx: &Sender<TaskMsg>,
    event_tx: &Sender<Event>,
    log: &Arc<Logger>,
    tokio_handle: &tokio::runtime::Handle,
) {
    if !rt.want_running {
        return;
    }
    // 退避重试
    if rt.state == TunnelState::Reconnecting {
        if let Some(at) = rt.retry_at {
            if now >= at {
                if network_ok {
                    log.info(&format!(
                        "[{}] 第 {} 次重连",
                        rt.cfg.name,
                        rt.attempt + 1
                    ));
                    spawn(rt, gen_counter, task_tx, event_tx, tokio_handle);
                } else {
                    set_state(rt, TunnelState::NetworkLost, event_tx, None);
                }
            }
        }
    }
    // 断网恢复后的统一重连
    if rt.state == TunnelState::NetworkLost {
        if let Some(at) = net_restore_at {
            if now >= at && network_ok {
                rt.attempt = 0;
                spawn(rt, gen_counter, task_tx, event_tx, tokio_handle);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ForwardSpec;

    fn test_cfg(port: u16) -> TunnelConfig {
        TunnelConfig {
            id: "t1".into(),
            name: "test".into(),
            ssh_host: "127.0.0.1".into(),
            ssh_port: port,
            ssh_user: "nobody".into(),
            ssh_key: None,
            ssh_password: None,
            forward: ForwardSpec::Local {
                bind_addr: "127.0.0.1".into(),
                listen_port: 18099,
                target_host: "127.0.0.1".into(),
                target_port: 80,
            },
            auto_reconnect: true,
            enabled: false,
        }
    }

    fn fast_opts() -> Options {
        Options {
            backoff_base: Duration::from_millis(100),
            backoff_max: Duration::from_millis(200),
            net_check: false,
        }
    }

    fn temp_logger() -> Arc<Logger> {
        let p = std::env::temp_dir().join(format!(
            "tunnel-rs-test-{}-{}.log",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        Logger::new(p)
    }

    /// 连接被拒绝：不重试，直接 Failed。
    #[test]
    fn refused_goes_failed_without_retry() {
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (ev_tx, ev_rx) = mpsc::channel();
        let log = temp_logger();
        let mgr = std::thread::spawn(move || {
            run(cmd_rx, ev_tx, log, fast_opts());
        });

        cmd_tx.send(Command::Start(test_cfg(1))).unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut saw_failed = false;
        while Instant::now() < deadline {
            match ev_rx.recv_timeout(Duration::from_millis(200)) {
                Ok(Event::Status(s)) => {
                    if s.state == TunnelState::Failed {
                        assert_eq!(s.last_error.as_deref(), Some("连接被拒绝"));
                        saw_failed = true;
                        break;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(_) => break,
            }
        }
        assert!(saw_failed, "应进入 Failed");
        // 再等 1s 确认没有自动重连
        std::thread::sleep(Duration::from_secs(1));
        let mut retried = false;
        while let Ok(Event::Status(s)) = ev_rx.try_recv() {
            if s.state == TunnelState::Connecting || s.state == TunnelState::Reconnecting {
                retried = true;
            }
        }
        assert!(!retried, "拒绝后不应自动重连");
        cmd_tx.send(Command::Shutdown).unwrap();
        mgr.join().unwrap();
    }

    /// 握手即断开：应进入退避重连，attempt 递增；Stop/Shutdown 干净退出。
    #[test]
    fn reset_backs_off_and_stops_cleanly() {
        // 接受连接后立刻关闭的假服务器 => 握手 EOF => 连接被重置（可恢复）
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let acceptor = std::thread::spawn(move || {
            for stream in listener.incoming() {
                match stream {
                    Ok(s) => drop(s),
                    Err(_) => break,
                }
            }
        });

        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (ev_tx, ev_rx) = mpsc::channel();
        let log = temp_logger();
        let mgr = std::thread::spawn(move || {
            run(cmd_rx, ev_tx, log, fast_opts());
        });

        cmd_tx.send(Command::Start(test_cfg(port))).unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut max_attempt = 0u32;
        while Instant::now() < deadline && max_attempt < 2 {
            match ev_rx.recv_timeout(Duration::from_millis(200)) {
                Ok(Event::Status(s)) => {
                    if s.state == TunnelState::Reconnecting {
                        max_attempt = max_attempt.max(s.attempt);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(_) => break,
            }
        }
        assert!(max_attempt >= 2, "退避 attempt 应递增到 >=2，实际 {max_attempt}");

        cmd_tx.send(Command::Stop("t1".into())).unwrap();
        std::thread::sleep(Duration::from_millis(500));
        cmd_tx.send(Command::Shutdown).unwrap();
        mgr.join().unwrap();
        drop(cmd_tx);
        drop(acceptor);
    }

    #[test]
    fn backoff_sequence() {
        let opts = Options {
            backoff_base: Duration::from_secs(5),
            backoff_max: Duration::from_secs(60),
            net_check: false,
        };
        assert_eq!(backoff_delay(1, &opts), Duration::from_secs(5));
        assert_eq!(backoff_delay(2, &opts), Duration::from_secs(10));
        assert_eq!(backoff_delay(3, &opts), Duration::from_secs(20));
        assert_eq!(backoff_delay(4, &opts), Duration::from_secs(40));
        assert_eq!(backoff_delay(5, &opts), Duration::from_secs(60));
        assert_eq!(backoff_delay(50, &opts), Duration::from_secs(60));
    }
}