//! UI <-> manager 消息协议（状态以事件推送，UI 持只读镜像，渲染零锁）。

use chrono::{DateTime, Local};

use crate::config::TunnelConfig;

/// 隧道运行状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TunnelState {
    Stopped,
    Connecting,
    Connected,
    Reconnecting,
    Failed,
    NetworkLost,
}

/// manager 推给 UI 的状态快照。倒计时/运行时长由 UI 按时间字段自算。
#[derive(Debug, Clone)]
pub struct TunnelStatus {
    pub id: String,
    pub state: TunnelState,
    pub last_error: Option<String>,
    /// 连续失败次数（连上即清零）
    pub attempt: u32,
    /// 进入当前状态的时间
    pub since: Option<DateTime<Local>>,
    /// Reconnecting 时的下次重试时间
    pub retry_at: Option<DateTime<Local>>,
}

/// UI -> manager 命令。
#[derive(Debug)]
pub enum Command {
    /// 启动；若已在运行则停止后按新配置重启（编辑热重启也走这里）
    Start(TunnelConfig),
    Stop(String),
    /// 删除：终止任务并移除运行时（UI 侧自行移除配置与镜像）
    Remove(String),
    /// 立即重连（重置退避）
    Reconnect(String),
    /// 退出：终止全部隧道任务后结束线程
    Shutdown,
}

/// manager -> UI 事件。
#[derive(Debug)]
pub enum Event {
    Status(TunnelStatus),
}


