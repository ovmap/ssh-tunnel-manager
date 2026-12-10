//! 共享核心库：GUI 与 TUI 两个 bin 复用同一套 配置/SSH/manager/日志 逻辑。

pub mod config;
pub mod events;
pub mod form;
pub mod i18n;
pub mod logger;
pub mod manager;
pub mod platform_win;
pub mod security;
pub mod ssh;

#[cfg(feature = "gui")]
pub mod icon;
#[cfg(any(feature = "gui", feature = "tui"))]
pub mod tray;
#[cfg(feature = "gui")]
pub mod ui;
