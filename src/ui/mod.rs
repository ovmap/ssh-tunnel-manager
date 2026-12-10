//! egui 主界面：工具栏 + 隧道表格 + 详情 + 日志面板 + 状态栏。
//! App 持只读状态镜像：logic() 排空事件（窗口隐藏时也会跑），ui() 只渲染。
//! 关闭窗口 => 藏进托盘；托盘"退出"或工具栏"退出"才真正结束进程。

pub mod form;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui;

use crate::config::{ConfigFile, ForwardSpec, TunnelConfig};
use crate::events::{Command, Event, TunnelState, TunnelStatus};
use crate::i18n::{lang, set_lang, tr, tr_error, trf, Lang};
use crate::logger::Logger;
use crate::ssh::{is_auth_error, truncate_chars};
use crate::tray::TrayCommand;
use crate::form::{FormState, TestState};
use form::{AuthAction, AuthPrompt, FormAction};

pub struct App {
    configs: Vec<TunnelConfig>,
    selected: Option<String>,
    statuses: HashMap<String, TunnelStatus>,
    dialog: Option<FormState>,
    confirm_delete: Option<String>,
    auth_prompt: Option<AuthPrompt>,
    notice: Option<(String, Instant)>,
    config_path: PathBuf,
    log: Arc<Logger>,
    log_cache: Vec<String>,
    log_version: u64,
    cmd_tx: Sender<Command>,
    event_rx: Receiver<Event>,
    tray_rx: Option<Receiver<TrayCommand>>,
    browse_tx: Sender<String>,
    browse_rx: Receiver<String>,
    test_tx: Sender<Result<(), String>>,
    test_rx: Receiver<Result<(), String>>,
    /// 与托盘桥接线程共享：true 时允许窗口真正关闭
    quitting: Arc<AtomicBool>,
}

fn state_label(state: TunnelState) -> &'static str {
    tr(match state {
        TunnelState::Stopped => "已停止",
        TunnelState::Connecting => "连接中",
        TunnelState::Connected => "已连接",
        TunnelState::Reconnecting => "重连中",
        TunnelState::Failed => "失败",
        TunnelState::NetworkLost => "断网",
    })
}

fn state_color(state: TunnelState) -> egui::Color32 {
    match state {
        TunnelState::Stopped => egui::Color32::GRAY,
        TunnelState::Connecting => egui::Color32::from_rgb(220, 180, 40),
        TunnelState::Connected => egui::Color32::from_rgb(80, 200, 120),
        TunnelState::Reconnecting => egui::Color32::from_rgb(255, 165, 0),
        TunnelState::Failed => egui::Color32::from_rgb(230, 80, 80),
        TunnelState::NetworkLost => egui::Color32::from_rgb(160, 160, 160),
    }
}

/// 类型徽章颜色：L 蓝 / R 紫 / D 绿。
fn kind_color(f: &ForwardSpec) -> egui::Color32 {
    match f {
        ForwardSpec::Local { .. } => egui::Color32::from_rgb(70, 130, 220),
        ForwardSpec::Remote { .. } => egui::Color32::from_rgb(150, 90, 220),
        ForwardSpec::Dynamic { .. } => egui::Color32::from_rgb(40, 170, 120),
    }
}

/// 转发端口列显示的端口号（Local/Dynamic 显本地监听，Remote 显远程端口）。
fn forward_port(f: &ForwardSpec) -> u16 {
    match f {
        ForwardSpec::Local { listen_port, .. } | ForwardSpec::Dynamic { listen_port, .. } => {
            *listen_port
        }
        ForwardSpec::Remote { remote_port, .. } => *remote_port,
    }
}

/// 行内操作按钮的点击结果。
enum RowAct {
    Start(String),
    Stop(String),
    Edit(String),
    Duplicate(String),
    Delete(String),
}

#[derive(Clone, Copy)]
enum RowIcon {
    Play,
    Stop,
    Pencil,
    Copy,
    Trash,
}

/// 矢量小图标：msyh 字体缺图形符号，统一用 painter 画。
fn paint_play(p: &egui::Painter, c: egui::Pos2, color: egui::Color32) {
    p.add(egui::Shape::convex_polygon(
        vec![
            c + egui::vec2(-4.0, -6.0),
            c + egui::vec2(-4.0, 6.0),
            c + egui::vec2(6.0, 0.0),
        ],
        color,
        egui::Stroke::NONE,
    ));
}

fn paint_stop(p: &egui::Painter, c: egui::Pos2, color: egui::Color32) {
    p.rect_filled(
        egui::Rect::from_center_size(c, egui::vec2(10.0, 10.0)),
        2.0,
        color,
    );
}

fn paint_pencil(p: &egui::Painter, c: egui::Pos2) {
    // 橙色笔身 + 浅色笔尖
    p.add(egui::Shape::convex_polygon(
        vec![
            c + egui::vec2(0.0, -2.0),
            c + egui::vec2(5.0, -7.0),
            c + egui::vec2(7.0, -5.0),
            c + egui::vec2(2.0, 0.0),
        ],
        egui::Color32::from_rgb(240, 170, 60),
        egui::Stroke::NONE,
    ));
    p.add(egui::Shape::convex_polygon(
        vec![
            c + egui::vec2(-4.0, 4.0),
            c + egui::vec2(0.0, -2.0),
            c + egui::vec2(2.0, 0.0),
        ],
        egui::Color32::from_rgb(230, 200, 150),
        egui::Stroke::NONE,
    ));
}

/// 复制图标：两个错位叠加的方框；fill 为前框底色（盖住后框被遮挡部分）。
fn paint_copy(p: &egui::Painter, c: egui::Pos2, color: egui::Color32, fill: egui::Color32) {
    let stroke = egui::Stroke::new(1.4, color);
    let back = egui::Rect::from_min_max(c + egui::vec2(-6.0, -6.0), c + egui::vec2(2.0, 2.0));
    let front = egui::Rect::from_min_max(c + egui::vec2(-2.0, -2.0), c + egui::vec2(6.0, 6.0));
    p.rect_stroke(back, 1.5, stroke, egui::StrokeKind::Middle);
    p.rect_filled(front, 1.5, fill);
    p.rect_stroke(front, 1.5, stroke, egui::StrokeKind::Middle);
}

fn paint_trash(p: &egui::Painter, c: egui::Pos2, color: egui::Color32) {
    let stroke = egui::Stroke::new(1.4, color);
    // 盖 + 提手
    p.line_segment([c + egui::vec2(-6.0, -5.0), c + egui::vec2(6.0, -5.0)], stroke);
    p.line_segment([c + egui::vec2(-2.0, -7.0), c + egui::vec2(2.0, -7.0)], stroke);
    // 桶身 + 内筋
    p.rect_stroke(
        egui::Rect::from_min_max(c + egui::vec2(-5.0, -4.0), c + egui::vec2(5.0, 7.0)),
        1.0,
        stroke,
        egui::StrokeKind::Middle,
    );
    p.line_segment([c + egui::vec2(-1.5, -1.0), c + egui::vec2(-1.5, 4.0)], stroke);
    p.line_segment([c + egui::vec2(1.5, -1.0), c + egui::vec2(1.5, 4.0)], stroke);
}

/// 转发端口列的插口小图标。
fn paint_port_icon(p: &egui::Painter, c: egui::Pos2) {
    let stroke = egui::Stroke::new(1.3, egui::Color32::from_rgb(110, 150, 210));
    p.rect_stroke(
        egui::Rect::from_min_max(c + egui::vec2(-6.0, -2.0), c + egui::vec2(6.0, 5.0)),
        1.0,
        stroke,
        egui::StrokeKind::Middle,
    );
    p.line_segment([c + egui::vec2(-3.0, -6.0), c + egui::vec2(-3.0, -2.0)], stroke);
    p.line_segment([c + egui::vec2(3.0, -6.0), c + egui::vec2(3.0, -2.0)], stroke);
}

/// 显示器图标（本地电脑）。
pub(crate) fn paint_monitor(p: &egui::Painter, c: egui::Pos2, stroke: egui::Stroke) {
    p.rect_stroke(
        egui::Rect::from_center_size(c + egui::vec2(0.0, -3.0), egui::vec2(26.0, 17.0)),
        1.5,
        stroke,
        egui::StrokeKind::Middle,
    );
    p.line_segment([c + egui::vec2(0.0, 5.5), c + egui::vec2(0.0, 9.0)], stroke);
    p.line_segment([c + egui::vec2(-6.0, 9.0), c + egui::vec2(6.0, 9.0)], stroke);
}

/// 机箱图标（SSH / 远程服务器）。
pub(crate) fn paint_server(p: &egui::Painter, c: egui::Pos2, stroke: egui::Stroke) {
    let r = egui::Rect::from_center_size(c, egui::vec2(16.0, 24.0));
    p.rect_stroke(r, 1.5, stroke, egui::StrokeKind::Middle);
    for dy in [8.0, 16.0] {
        p.line_segment(
            [r.left_top() + egui::vec2(0.0, dy), r.right_top() + egui::vec2(0.0, dy)],
            stroke,
        );
    }
    for dy in [4.0, 12.0] {
        p.circle_filled(egui::pos2(r.right() - 4.0, r.top() + dy), 1.5, stroke.color);
    }
}

pub(crate) fn arrow_head(p: &egui::Painter, tip: egui::Pos2, dir: egui::Vec2, color: egui::Color32) {
    let d = dir.normalized();
    let n = egui::vec2(-d.y, d.x);
    p.add(egui::Shape::convex_polygon(
        vec![tip, tip - d * 7.0 + n * 3.5, tip - d * 7.0 - n * 3.5],
        color,
        egui::Stroke::NONE,
    ));
}

pub(crate) fn dashed_line(p: &egui::Painter, a: egui::Pos2, b: egui::Pos2, stroke: egui::Stroke) {
    let len = (b - a).length();
    if len <= 0.0 {
        return;
    }
    let d = (b - a) / len;
    let mut t = 0.0;
    while t < len {
        p.line_segment([a + d * t, a + d * (t + 5.0).min(len)], stroke);
        t += 9.0;
    }
}

/// MobaXterm 式拓扑图：本地电脑 ⇄ SSH 服务器 → 远程服务器。
/// 蓝色虚线双向箭头 = SSH 隧道；绿色实线箭头 = 转发方向（Remote 为反向监听）；
/// 节点下方小字为地址/端口，绿色 = 监听/目标端口；右下角图例。
pub fn paint_tunnel_diagram(
    ui: &mut egui::Ui,
    forward: &ForwardSpec,
    ssh_host: &str,
    ssh_port: u16,
) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 104.0), egui::Sense::hover());
    let p = ui.painter();
    let blue = egui::Color32::from_rgb(70, 130, 220);
    let green = egui::Color32::from_rgb(60, 180, 90);
    let icon_stroke = egui::Stroke::new(1.5, egui::Color32::from_rgb(140, 160, 190));
    let weak = ui.visuals().weak_text_color();
    let text = ui.visuals().text_color();
    let small = egui::FontId::proportional(11.0);
    let cy = rect.top() + 24.0;
    let x_local = rect.left() + width * 0.15;
    let x_ssh = rect.left() + width * 0.5;
    let x_remote = rect.left() + width * 0.85;

    paint_monitor(p, egui::pos2(x_local, cy), icon_stroke);
    paint_server(p, egui::pos2(x_ssh, cy), icon_stroke);
    paint_server(p, egui::pos2(x_remote, cy), icon_stroke);

    // 左段：SSH 隧道（蓝色虚线双向箭头）
    let a = egui::pos2(x_local + 18.0, cy);
    let b = egui::pos2(x_ssh - 14.0, cy);
    let d = (b - a).normalized();
    dashed_line(p, a + d * 7.0, b - d * 7.0, egui::Stroke::new(1.4, blue));
    arrow_head(p, b, d, blue);
    arrow_head(p, a, -d, blue);
    p.text(
        egui::pos2((x_local + x_ssh) / 2.0, cy + 12.0),
        egui::Align2::CENTER_CENTER,
        tr("SSH 隧道"),
        small.clone(),
        blue,
    );

    // 右段：转发方向（绿色实线箭头）；Remote 是远程监听回流，方向相反
    let (a, b, label) = match forward {
        ForwardSpec::Remote { remote_port, .. } => (
            egui::pos2(x_remote - 14.0, cy),
            egui::pos2(x_ssh + 14.0, cy),
            trf("远程端口 {}", &[&remote_port.to_string()]),
        ),
        ForwardSpec::Local { target_port, .. } => (
            egui::pos2(x_ssh + 14.0, cy),
            egui::pos2(x_remote - 18.0, cy),
            trf("目标端口 {}", &[&target_port.to_string()]),
        ),
        ForwardSpec::Dynamic { .. } => (
            egui::pos2(x_ssh + 14.0, cy),
            egui::pos2(x_remote - 18.0, cy),
            tr("任意目标").to_string(),
        ),
    };
    p.arrow(a, b - a, egui::Stroke::new(1.6, green));
    p.text(
        egui::pos2((x_ssh + x_remote) / 2.0, cy + 12.0),
        egui::Align2::CENTER_CENTER,
        label,
        small.clone(),
        green,
    );

    // 节点名称 + 地址/端口
    let (local_addr, local_color) = match forward {
        ForwardSpec::Local { bind_addr, listen_port, .. }
        | ForwardSpec::Dynamic { bind_addr, listen_port } => {
            (format!("{bind_addr}:{listen_port}"), green)
        }
        ForwardSpec::Remote { target_host, target_port, .. } => {
            (format!("{target_host}:{target_port}"), green)
        }
    };
    let remote_addr = match forward {
        ForwardSpec::Local { target_host, .. } => target_host.clone(),
        ForwardSpec::Remote { bind_addr, .. } => bind_addr.clone(),
        ForwardSpec::Dynamic { .. } => tr("任意主机").to_string(),
    };
    for (x, name) in [
        (x_local, tr("本地电脑")),
        (x_ssh, tr("SSH 服务器")),
        (x_remote, tr("远程服务器")),
    ] {
        p.text(
            egui::pos2(x, cy + 30.0),
            egui::Align2::CENTER_CENTER,
            name,
            egui::FontId::proportional(12.0),
            text,
        );
    }
    for (x, addr, color) in [
        (x_local, local_addr, local_color),
        (x_ssh, format!("{ssh_host}:{ssh_port}"), weak),
        (x_remote, remote_addr, weak),
    ] {
        p.text(
            egui::pos2(x, cy + 44.0),
            egui::Align2::CENTER_CENTER,
            addr,
            small.clone(),
            color,
        );
    }

    // 右下角图例：虚线=SSH 隧道，绿箭头=转发流量，绿点=监听/目标端口
    let entries: [(u8, &str); 3] = [
        (0, tr("SSH 隧道")),
        (1, tr("转发流量")),
        (2, tr("监听/目标端口")),
    ];
    let font = small;
    let mut total = 0.0;
    let sizes: Vec<f32> = entries
        .iter()
        .map(|(_, t)| p.layout_no_wrap(t.to_string(), font.clone(), text).size().x)
        .collect();
    for (i, w) in sizes.iter().enumerate() {
        total += w + if i == 2 { 8.0 } else { 22.0 } + 4.0;
        if i < 2 {
            total += 12.0;
        }
    }
    let mut x = rect.right() - total;
    let ly = rect.bottom() - 8.0;
    for (i, (kind, t)) in entries.iter().enumerate() {
        let color = if *kind == 0 { blue } else { green };
        match kind {
            0 => dashed_line(
                p,
                egui::pos2(x, ly),
                egui::pos2(x + 22.0, ly),
                egui::Stroke::new(1.4, blue),
            ),
            1 => p.arrow(
                egui::pos2(x, ly),
                egui::vec2(22.0, 0.0),
                egui::Stroke::new(1.4, green),
            ),
            _ => {
                p.circle_filled(egui::pos2(x + 4.0, ly), 3.0, green);
            }
        }
        x += if *kind == 2 { 8.0 } else { 22.0 } + 4.0;
        p.text(
            egui::pos2(x, ly),
            egui::Align2::LEFT_CENTER,
            *t,
            font.clone(),
            color,
        );
        x += sizes[i] + 12.0;
    }
}

/// 行内小图标按钮：悬停/按下有底色，带提示文本。
fn icon_button(ui: &mut egui::Ui, rect: egui::Rect, id: egui::Id, icon: RowIcon) -> egui::Response {
    let resp = ui.interact(rect, id, egui::Sense::click());
    let bg = if resp.is_pointer_button_down_on() {
        ui.visuals().widgets.active.bg_fill
    } else if resp.hovered() {
        ui.visuals().widgets.hovered.bg_fill
    } else {
        egui::Color32::TRANSPARENT
    };
    if bg != egui::Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, 4.0, bg);
    }
    let c = rect.center();
    let p = ui.painter();
    let tip = match icon {
        RowIcon::Play => {
            paint_play(p, c, egui::Color32::from_rgb(60, 180, 90));
            "启动"
        }
        RowIcon::Stop => {
            paint_stop(p, c, egui::Color32::from_rgb(230, 80, 80));
            "停止"
        }
        RowIcon::Pencil => {
            paint_pencil(p, c);
            "编辑"
        }
        RowIcon::Copy => {
            paint_copy(
                p,
                c,
                egui::Color32::from_rgb(120, 160, 220),
                ui.visuals().panel_fill,
            );
            "复制"
        }
        RowIcon::Trash => {
            paint_trash(p, c, egui::Color32::from_rgb(220, 90, 90));
            "删除"
        }
    };
    resp.on_hover_text(tr(tip))
}

/// 秒数 -> "HH:MM:SS"（超过一天带天数）。
fn fmt_dur(secs: u64) -> String {
    let d = secs / 86400;
    let h = (secs % 86400) / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if d > 0 {
        trf("{}天 {}", &[&d.to_string(), &format!("{h:02}:{m:02}:{s:02}")])
    } else {
        format!("{h:02}:{m:02}:{s:02}")
    }
}

/// 状态附加信息：已连接显运行时长；重连中显倒计时与次数。
fn runtime_info(s: &TunnelStatus) -> String {
    let now = chrono::Local::now();
    match s.state {
        TunnelState::Connected => {
            if let Some(since) = s.since {
                let secs = (now - since).num_seconds().max(0) as u64;
                return fmt_dur(secs);
            }
        }
        TunnelState::Reconnecting => {
            let remain = s
                .retry_at
                .map(|t| (t - now).num_seconds().max(0))
                .unwrap_or(0);
            return trf(
                "{}s 后重试（第 {} 次）",
                &[&remain.to_string(), &s.attempt.to_string()],
            );
        }
        TunnelState::Failed | TunnelState::NetworkLost => {
            if s.attempt > 0 {
                return trf("已失败 {} 次", &[&s.attempt.to_string()]);
            }
        }
        _ => {}
    }
    String::new()
}

impl App {
    pub fn new(
        configs: Vec<TunnelConfig>,
        config_path: PathBuf,
        log: Arc<Logger>,
        cmd_tx: Sender<Command>,
        event_rx: Receiver<Event>,
        tray_rx: Receiver<TrayCommand>,
    ) -> App {
        let (browse_tx, browse_rx) = mpsc::channel();
        let (test_tx, test_rx) = mpsc::channel();
        App {
            configs,
            selected: None,
            statuses: HashMap::new(),
            dialog: None,
            confirm_delete: None,
            auth_prompt: None,
            notice: None,
            config_path,
            log,
            log_cache: Vec::new(),
            log_version: u64::MAX, // 首帧强制拉取
            cmd_tx,
            event_rx,
            tray_rx: Some(tray_rx),
            browse_tx,
            browse_rx,
            test_tx,
            test_rx,
            quitting: Arc::new(AtomicBool::new(false)),
        }
    }

    /// 托盘桥接线程：托盘事件直接转成 viewport 命令并唤醒 egui，
    /// 保证窗口隐藏（无渲染循环）时也能立即响应。
    pub fn spawn_tray_bridge(&mut self, ctx: egui::Context) {
        let Some(tray_rx) = self.tray_rx.take() else {
            return;
        };
        let quitting = self.quitting.clone();
        std::thread::spawn(move || {
            while let Ok(cmd) = tray_rx.recv() {
                match cmd {
                    TrayCommand::Show => {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                        ctx.request_repaint();
                    }
                    TrayCommand::Quit => {
                        quitting.store(true, Ordering::Relaxed);
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        ctx.request_repaint();
                        break;
                    }
                }
            }
        });
    }

    fn set_notice(&mut self, msg: impl Into<String>) {
        self.notice = Some((msg.into(), Instant::now()));
    }

    fn persist(&mut self) {
        let file = ConfigFile {
            version: 1,
            language: match lang() { Lang::Zh => "zh", Lang::En => "en" }.into(),
            tunnels: self.configs.clone(),
        };
        if let Err(e) = file.save(&self.config_path) {
            self.log.error(&format!("保存配置失败: {e}"));
            self.set_notice(trf("保存配置失败: {}", &[&e.to_string()]));
        }
    }

    fn selected_cfg(&self) -> Option<&TunnelConfig> {
        let id = self.selected.as_ref()?;
        self.configs.iter().find(|c| &c.id == id)
    }

    fn save_tunnel(&mut self, cfg: TunnelConfig) {
        let id = cfg.id.clone();
        let editing = self.configs.iter().any(|c| c.id == id);
        if let Some(pos) = self.configs.iter().position(|c| c.id == id) {
            self.configs[pos] = cfg.clone();
        } else {
            self.configs.push(cfg.clone());
        }
        self.selected = Some(id.clone());
        self.persist();
        // 编辑运行中的隧道 => 热重启；新建不自动启动
        if editing {
            let running = self
                .statuses
                .get(&id)
                .map(|s| s.state != TunnelState::Stopped)
                .unwrap_or(false);
            if running {
                let _ = self.cmd_tx.send(Command::Start(cfg));
            }
        }
        self.set_notice(tr("已保存"));
    }

    fn delete_tunnel(&mut self, id: &str) {
        let _ = self.cmd_tx.send(Command::Remove(id.to_string()));
        self.configs.retain(|c| c.id != id);
        self.statuses.remove(id);
        if self.selected.as_deref() == Some(id) {
            self.selected = None;
        }
        self.persist();
        self.set_notice(tr("已删除"));
    }

    fn refresh_log(&mut self) {
        let v = self.log.version();
        if v != self.log_version {
            self.log_version = v;
            self.log_cache = self.log.tail(200);
        }
    }

    /// 打开凭据补充框：id 为 None 时取编辑表单当前值（测试连接场景）。
    fn open_auth_prompt(&mut self, id: Option<&str>) {
        let (name, key, password) = match id {
            Some(id) => {
                let Some(cfg) = self.configs.iter().find(|c| c.id == id) else {
                    return;
                };
                (
                    cfg.name.clone(),
                    cfg.ssh_key.clone().unwrap_or_default(),
                    cfg.ssh_password
                        .as_deref()
                        .and_then(|e| crate::security::decrypt_password(e).ok())
                        .unwrap_or_default(),
                )
            }
            None => {
                let Some(form) = &self.dialog else {
                    return;
                };
                (String::new(), form.ssh_key.clone(), form.ssh_password.clone())
            }
        };
        self.auth_prompt = Some(AuthPrompt {
            tunnel_id: id.map(str::to_string),
            tunnel_name: name,
            key,
            password,
        });
    }

    /// 凭据补充框确认：隧道场景保存凭据并重启；表单场景回填并重测。
    fn apply_auth(&mut self, p: AuthPrompt) {
        let key = p.key.trim().to_string();
        let password = p.password.trim().to_string();
        let enc = if password.is_empty() {
            None
        } else {
            match crate::security::encrypt_password(&password) {
                Ok(enc) => Some(enc),
                Err(e) => {
                    self.set_notice(format!("{}: {e}", tr("密码加密失败")));
                    return;
                }
            }
        };
        match p.tunnel_id {
            Some(id) => {
                let mut updated = None;
                if let Some(cfg) = self.configs.iter_mut().find(|c| c.id == id) {
                    cfg.ssh_key = if key.is_empty() { None } else { Some(key) };
                    cfg.ssh_password = enc;
                    updated = Some(cfg.clone());
                }
                if let Some(cfg) = updated {
                    self.persist();
                    let _ = self.cmd_tx.send(Command::Start(cfg));
                }
            }
            None => {
                if let Some(form) = &mut self.dialog {
                    form.ssh_key = key;
                    form.ssh_password = password;
                    form.start_test(&self.test_tx);
                }
            }
        }
    }

    fn reconnect_selected(&mut self) {
        let Some(cfg) = self.selected_cfg().cloned() else {
            return;
        };
        if self.statuses.contains_key(&cfg.id) {
            let _ = self.cmd_tx.send(Command::Reconnect(cfg.id));
        } else {
            let _ = self.cmd_tx.send(Command::Start(cfg));
        }
    }
}

impl eframe::App for App {
    /// 事件排空 + 关闭拦截。窗口隐藏时 eframe 也会按需调用本方法。
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        while let Ok(Event::Status(s)) = self.event_rx.try_recv() {
            // 已删除隧道的迟到事件直接丢弃
            if self.configs.iter().any(|c| c.id == s.id) {
                // 认证失败：停掉无谓的自动重试，弹凭据补充框
                if self.auth_prompt.is_none()
                    && matches!(s.state, TunnelState::Failed | TunnelState::Reconnecting)
                    && s.last_error.as_deref().is_some_and(is_auth_error)
                {
                    let _ = self.cmd_tx.send(Command::Stop(s.id.clone()));
                    self.open_auth_prompt(Some(&s.id));
                }
                self.statuses.insert(s.id.clone(), s);
            }
        }
        while let Ok(path) = self.browse_rx.try_recv() {
            // 凭据框叠在编辑对话框之上，优先回填凭据框
            if let Some(p) = &mut self.auth_prompt {
                p.key = path;
            } else if let Some(form) = &mut self.dialog {
                form.ssh_key = path;
            }
        }
        while let Ok(result) = self.test_rx.try_recv() {
            if let Some(form) = &mut self.dialog {
                form.test_state = Some(match &result {
                    Ok(()) => TestState::Success,
                    Err(e) => TestState::Failed(e.clone()),
                });
            }
            // 测试连接认证失败：弹凭据补充框（回填表单场景）
            if let Err(e) = &result {
                if is_auth_error(e) && self.auth_prompt.is_none() {
                    self.open_auth_prompt(None);
                }
            }
        }
        // 点 X => 藏进托盘；只有 quitting（托盘退出/工具栏退出）才放行
        if ctx.input(|i| i.viewport().close_requested())
            && !self.quitting.load(Ordering::Relaxed)
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        }
        // 500ms 节拍：刷新重连倒计时/运行时长/日志
        ctx.request_repaint_after(Duration::from_millis(500));
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.refresh_log();
        if let Some((_, at)) = &self.notice {
            if at.elapsed() >= Duration::from_secs(4) {
                self.notice = None;
            }
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.dialog = None;
            self.confirm_delete = None;
            self.auth_prompt = None;
        }

        self.statusbar(ui);
        self.log_panel(ui);
        self.detail_panel(ui);
        self.action_bar(ui);
        egui::CentralPanel::default().show(ui, |ui| self.table(ui));

        // 编辑对话框
        let action = if let Some(form) = &mut self.dialog {
            Some(form.render(&ctx, &self.browse_tx, &self.test_tx))
        } else {
            None
        };
        match action {
            Some(FormAction::Cancel) => self.dialog = None,
            Some(FormAction::Save(cfg)) => {
                self.dialog = None;
                self.save_tunnel(cfg);
            }
            _ => {}
        }

        // 凭据补充框（认证失败时弹出，叠在编辑对话框之上）
        let auth_action = if let Some(p) = &mut self.auth_prompt {
            Some(p.render(&ctx, &self.browse_tx))
        } else {
            None
        };
        match auth_action {
            Some(AuthAction::Cancel) => self.auth_prompt = None,
            Some(AuthAction::Submit) => {
                if let Some(p) = self.auth_prompt.take() {
                    self.apply_auth(p);
                }
            }
            _ => {}
        }

        // 删除确认
        if let Some(id) = self.confirm_delete.clone() {
            let name = self
                .configs
                .iter()
                .find(|c| c.id == id)
                .map(|c| c.name.clone())
                .unwrap_or_default();
            let mut del = false;
            let mut cancel = false;
            egui::Window::new(tr("确认删除"))
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(&ctx, |ui| {
                    ui.label(trf("删除隧道「{}」？运行中的连接会被停止。", &[&name]));
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if ui.button(tr("删除")).clicked() {
                            del = true;
                        }
                        if ui.button(tr("取消")).clicked() {
                            cancel = true;
                        }
                    });
                });
            if del {
                self.confirm_delete = None;
                self.delete_tunnel(&id);
            } else if cancel {
                self.confirm_delete = None;
            }
        }
    }
}

impl App {
    /// 表格下方的按钮栏（参考 MobaXterm）：新建/全部启动/全部停止，右侧退出。
    fn action_bar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::bottom("action_bar").show(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.button(tr("新建隧道")).clicked() {
                    self.dialog = Some(FormState::new_blank());
                }
                if ui.button(tr("全部启动")).clicked() {
                    for cfg in &self.configs {
                        let _ = self.cmd_tx.send(Command::Start(cfg.clone()));
                    }
                }
                if ui.button(tr("全部停止")).clicked() {
                    for cfg in &self.configs {
                        let _ = self.cmd_tx.send(Command::Stop(cfg.id.clone()));
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(tr("退出")).clicked() {
                        self.quitting.store(true, Ordering::Relaxed);
                        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    // 语言切换：选项用原生文案，不随语言翻译；标签双语，方便英语用户识别
                    let mut cur = lang();
                    egui::ComboBox::from_id_salt("lang_combo")
                        .selected_text(match cur { Lang::Zh => "中文", Lang::En => "English" })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut cur, Lang::Zh, "中文");
                            ui.selectable_value(&mut cur, Lang::En, "English");
                        });
                    ui.weak("语言 / Language");
                    if cur != lang() {
                        set_lang(cur);
                        self.persist();
                        crate::tray::refresh_texts();
                        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Title(
                            tr("SSH 隧道管理器 - Windows 内网穿透").to_string(),
                        ));
                        ui.ctx().request_repaint();
                    }
                });
            });
            ui.add_space(4.0);
        });
    }

    fn statusbar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::bottom("statusbar").show(ui, |ui| {
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                let running = self
                    .configs
                    .iter()
                    .filter(|c| {
                        self.statuses
                            .get(&c.id)
                            .map(|s| s.state == TunnelState::Connected)
                            .unwrap_or(false)
                    })
                    .count();
                if let Some((msg, _)) = &self.notice {
                    ui.colored_label(egui::Color32::from_rgb(220, 180, 40), msg);
                } else {
                    ui.weak(tr("双击行编辑；关闭窗口最小化到托盘"));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.weak(trf(
                        "已连接 {} / 共 {}",
                        &[&running.to_string(), &self.configs.len().to_string()],
                    ));
                });
            });
            ui.add_space(2.0);
        });
    }

    fn log_panel(&mut self, ui: &mut egui::Ui) {
        egui::Panel::bottom("log")
            .resizable(true)
            .default_size(150.0)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.strong(tr("日志"));
                    ui.weak(tr("（最近 200 条，拖选后 Ctrl+C 复制；完整日志见 exe 旁 tunnel-rs.log）"));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button(tr("复制全部")).clicked() {
                            ui.ctx().copy_text(self.log_cache.join("\n"));
                            self.set_notice(tr("日志已复制到剪贴板"));
                        }
                    });
                });
                // 只读 TextEdit（&str 缓冲）：原生支持拖选 / Ctrl+C / Ctrl+A
                let joined = self.log_cache.join("\n");
                let mut text = joined.as_str();
                egui::ScrollArea::vertical()
                    .id_salt("log_scroll")
                    .stick_to_bottom(true)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut text)
                                .font(egui::TextStyle::Monospace)
                                .desired_width(f32::INFINITY)
                                .frame(egui::Frame::NONE),
                        );
                    });
            });
    }

    fn detail_panel(&mut self, ui: &mut egui::Ui) {
        egui::Panel::bottom("detail").show(ui, |ui| {
            ui.add_space(4.0);
            let Some(cfg) = self.selected_cfg().cloned() else {
                ui.weak(tr("未选中隧道"));
                ui.add_space(4.0);
                return;
            };
            ui.horizontal(|ui| {
                ui.strong(&cfg.name);
                ui.weak(cfg.forward.kind_name());
            });
            paint_tunnel_diagram(ui, &cfg.forward, &cfg.ssh_host, cfg.ssh_port);
            let auth = if let Some(k) = cfg.ssh_key.as_deref().filter(|k| !k.trim().is_empty()) {
                k.to_string()
            } else if cfg
                .ssh_password
                .as_deref()
                .map(|p| !p.trim().is_empty())
                .unwrap_or(false)
            {
                tr("密码已保存").to_string()
            } else {
                tr("默认 (~/.ssh 密钥 / agent)").to_string()
            };
            ui.label(trf(
                "服务器: {}@{}:{}    认证: {}",
                &[
                    cfg.ssh_user.as_str(),
                    cfg.ssh_host.as_str(),
                    &cfg.ssh_port.to_string(),
                    &auth,
                ],
            ));
            ui.label(trf("转发: {}", &[&cfg.forward.summary()]));
            ui.horizontal(|ui| {
                ui.label(trf(
                    "自动重连: {}    启动时开启: {}",
                    &[
                        tr(if cfg.auto_reconnect { "是" } else { "否" }),
                        tr(if cfg.enabled { "是" } else { "否" }),
                    ],
                ));
                let status = self.statuses.get(&cfg.id);
                let state = status.map(|s| s.state).unwrap_or(TunnelState::Stopped);
                ui.colored_label(state_color(state), state_label(state));
                if let Some(s) = status {
                    let info = runtime_info(s);
                    if !info.is_empty() {
                        ui.weak(info);
                    }
                }
                if ui.small_button(tr("重连")).clicked() {
                    self.reconnect_selected();
                }
            });
            if let Some(err) = self.statuses.get(&cfg.id).and_then(|s| s.last_error.as_deref()) {
                ui.colored_label(
                    egui::Color32::from_rgb(230, 80, 80),
                    trf("最后错误: {}", &[&tr_error(&truncate_chars(err, 90))]),
                );
            }
            if let ForwardSpec::Remote { bind_addr, .. } = &cfg.forward {
                let loopback = matches!(bind_addr.as_str(), "127.0.0.1" | "localhost" | "::1" | "[::1]");
                if !loopback {
                    ui.colored_label(
                        egui::Color32::from_rgb(220, 180, 40),
                        tr("提示: 绑定非回环地址需服务器开启 GatewayPorts"),
                    );
                }
            }
            ui.add_space(4.0);
        });
    }

    /// 手写表格（参考 MobaXterm）：类型/状态/名称/转发端口/SSH 服务器/登录/端口/操作。
    /// 整行可点（单击选中、双击编辑），行尾图标按钮：启动/停止、编辑、删除。
    fn table(&mut self, ui: &mut egui::Ui) {
        if self.configs.is_empty() {
            ui.add_space(8.0);
            ui.weak(tr("还没有隧道，点下方「新建隧道」创建一条"));
            return;
        }
        let mut clicked: Option<String> = None;
        let mut dbl: Option<String> = None;
        let mut act: Option<RowAct> = None;
        egui::ScrollArea::vertical()
            .id_salt("table_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let width = ui.available_width();
                let c_type = 92.0;
                // 英文状态词更长（Reconnecting），加宽状态列
                let c_state = if lang() == Lang::En { 100.0 } else { 76.0 };
                let c_port = 92.0;
                let c_user = 80.0;
                let c_sshport = 60.0;
                let c_act = 110.0;
                let rest = (width
                    - c_type
                    - c_state
                    - c_port
                    - c_user
                    - c_sshport
                    - c_act
                    - 8.0)
                    .max(160.0);
                let c_name = rest * 0.45;
                let c_server = rest - c_name;
                let row_h = 28.0;

                // 表头
                let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 20.0), egui::Sense::hover());
                let mut x = rect.left() + 4.0;
                for (w, t) in [
                    (c_type, tr("类型")),
                    (c_state, tr("状态")),
                    (c_name, tr("名称")),
                    (c_port, tr("转发端口")),
                    (c_server, tr("SSH 服务器")),
                    (c_user, tr("SSH 登录")),
                    (c_sshport, tr("SSH 端口")),
                    (c_act, tr("操作")),
                ] {
                    let r = egui::Rect::from_min_size(
                        egui::pos2(x, rect.top() + 2.0),
                        egui::vec2(w - 4.0, 16.0),
                    );
                    ui.put(r, egui::Label::new(egui::RichText::new(t).weak()).truncate());
                    x += w;
                }
                ui.separator();

                for cfg in &self.configs {
                    let (rect, resp) =
                        ui.allocate_exact_size(egui::vec2(width, row_h), egui::Sense::click());
                    let selected = self.selected.as_deref() == Some(cfg.id.as_str());
                    let hovered = resp.hovered()
                        || ui
                            .input(|i| i.pointer.hover_pos())
                            .map(|p| rect.contains(p))
                            .unwrap_or(false);
                    if selected {
                        ui.painter()
                            .rect_filled(rect, 2.0, ui.visuals().selection.bg_fill);
                    } else if hovered {
                        ui.painter()
                            .rect_filled(rect, 2.0, ui.visuals().widgets.hovered.bg_fill);
                    }
                    let state = self
                        .statuses
                        .get(&cfg.id)
                        .map(|s| s.state)
                        .unwrap_or(TunnelState::Stopped);
                    let running = !matches!(state, TunnelState::Stopped | TunnelState::Failed);
                    let text_color = if selected {
                        ui.visuals().selection.stroke.color
                    } else {
                        ui.visuals().text_color()
                    };
                    let cy = rect.center().y;
                    let mut x = rect.left() + 4.0;
                    let cell = |x: f32, w: f32| {
                        egui::Rect::from_min_size(egui::pos2(x, cy - 8.0), egui::vec2(w - 4.0, 16.0))
                    };

                    // 类型：彩色徽章 + 名称
                    let badge =
                        egui::Rect::from_min_size(egui::pos2(x, cy - 8.0), egui::vec2(16.0, 16.0));
                    ui.painter().rect_filled(badge, 3.0, kind_color(&cfg.forward));
                    ui.painter().text(
                        badge.center(),
                        egui::Align2::CENTER_CENTER,
                        cfg.forward.badge(),
                        egui::FontId::proportional(10.0),
                        egui::Color32::WHITE,
                    );
                    let type_text = match cfg.forward {
                        ForwardSpec::Local { .. } => "Local",
                        ForwardSpec::Remote { .. } => "Remote",
                        ForwardSpec::Dynamic { .. } => "Dynamic",
                    };
                    ui.put(
                        cell(x + 20.0, c_type - 20.0),
                        egui::Label::new(egui::RichText::new(type_text).color(text_color)).truncate(),
                    );
                    x += c_type;
                    // 状态：圆点 + 文本
                    ui.painter()
                        .circle_filled(egui::pos2(x + 4.0, cy), 4.0, state_color(state));
                    ui.put(
                        cell(x + 12.0, c_state - 12.0),
                        egui::Label::new(
                            egui::RichText::new(state_label(state))
                                .color(state_color(state))
                                .strong(),
                        )
                        .truncate(),
                    );
                    x += c_state;
                    // 名称
                    ui.put(
                        cell(x, c_name),
                        egui::Label::new(egui::RichText::new(&cfg.name).color(text_color).strong())
                            .truncate(),
                    );
                    x += c_name;
                    // 转发端口：插口图标 + 端口号
                    paint_port_icon(ui.painter(), egui::pos2(x + 7.0, cy));
                    ui.put(
                        cell(x + 18.0, c_port - 18.0),
                        egui::Label::new(
                            egui::RichText::new(forward_port(&cfg.forward).to_string())
                                .color(text_color),
                        )
                        .truncate(),
                    );
                    x += c_port;
                    // SSH 服务器 / 登录 / 端口
                    ui.put(
                        cell(x, c_server),
                        egui::Label::new(egui::RichText::new(&cfg.ssh_host).color(text_color))
                            .truncate(),
                    );
                    x += c_server;
                    ui.put(
                        cell(x, c_user),
                        egui::Label::new(egui::RichText::new(&cfg.ssh_user).color(text_color))
                            .truncate(),
                    );
                    x += c_user;
                    ui.put(
                        cell(x, c_sshport),
                        egui::Label::new(
                            egui::RichText::new(cfg.ssh_port.to_string()).color(text_color),
                        )
                        .truncate(),
                    );
                    x += c_sshport;
                    // 操作：启动/停止、编辑、删除
                    let btn = |i: usize| {
                        egui::Rect::from_center_size(
                            egui::pos2(x + 11.0 + i as f32 * 26.0, cy),
                            egui::vec2(22.0, 22.0),
                        )
                    };
                    let r0 = icon_button(
                        ui,
                        btn(0),
                        egui::Id::unique(("act", cfg.id.as_str(),0)),
                        if running { RowIcon::Stop } else { RowIcon::Play },
                    );
                    if r0.clicked() {
                        act = Some(if running {
                            RowAct::Stop(cfg.id.clone())
                        } else {
                            RowAct::Start(cfg.id.clone())
                        });
                    }
                    let r1 = icon_button(
                        ui,
                        btn(1),
                        egui::Id::unique(("act", cfg.id.as_str(),1)),
                        RowIcon::Pencil,
                    );
                    if r1.clicked() {
                        act = Some(RowAct::Edit(cfg.id.clone()));
                    }
                    let r2 = icon_button(
                        ui,
                        btn(2),
                        egui::Id::unique(("act", cfg.id.as_str(),2)),
                        RowIcon::Copy,
                    );
                    if r2.clicked() {
                        act = Some(RowAct::Duplicate(cfg.id.clone()));
                    }
                    let r3 = icon_button(
                        ui,
                        btn(3),
                        egui::Id::unique(("act", cfg.id.as_str(),3)),
                        RowIcon::Trash,
                    );
                    if r3.clicked() {
                        act = Some(RowAct::Delete(cfg.id.clone()));
                    }

                    let resp = resp.on_hover_text(cfg.forward.summary());
                    if resp.double_clicked() {
                        dbl = Some(cfg.id.clone());
                    } else if resp.clicked() {
                        clicked = Some(cfg.id.clone());
                    }
                }
            });
        if let Some(id) = clicked {
            self.selected = Some(id);
        }
        if let Some(id) = dbl {
            self.selected = Some(id.clone());
            if let Some(cfg) = self.configs.iter().find(|c| c.id == id) {
                self.dialog = Some(FormState::from_config(cfg));
            }
        }
        match act {
            Some(RowAct::Start(id)) => {
                if let Some(cfg) = self.configs.iter().find(|c| c.id == id) {
                    let _ = self.cmd_tx.send(Command::Start(cfg.clone()));
                }
            }
            Some(RowAct::Stop(id)) => {
                let _ = self.cmd_tx.send(Command::Stop(id));
            }
            Some(RowAct::Edit(id)) => {
                if let Some(cfg) = self.configs.iter().find(|c| c.id == id) {
                    self.dialog = Some(FormState::from_config(cfg));
                }
            }
            Some(RowAct::Duplicate(id)) => {
                if let Some(cfg) = self.configs.iter().find(|c| c.id == id) {
                    let copy = cfg.duplicated();
                    self.selected = Some(copy.id.clone());
                    self.configs.push(copy);
                    self.persist();
                    self.set_notice(tr("已复制"));
                }
            }
            Some(RowAct::Delete(id)) => {
                self.confirm_delete = Some(id);
            }
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_app() -> App {
        let (cmd_tx, _cmd_rx) = mpsc::channel();
        let (_event_tx, event_rx) = mpsc::channel();
        let (_tray_tx, tray_rx) = mpsc::channel();
        let log = Logger::new(
            std::env::temp_dir().join(format!("stm-ui-{}.log", uuid::Uuid::new_v4())),
        );
        App::new(
            Vec::new(),
            std::env::temp_dir().join(format!("stm-ui-{}.json", uuid::Uuid::new_v4())),
            log,
            cmd_tx,
            event_rx,
            tray_rx,
        )
    }

    fn sample_cfg(name: &str) -> TunnelConfig {
        TunnelConfig {
            id: uuid::Uuid::new_v4().to_string(),
            name: name.into(),
            ssh_host: "1.2.3.4".into(),
            ssh_port: 22,
            ssh_user: "root".into(),
            ssh_key: None,
            ssh_password: None,
            forward: ForwardSpec::Dynamic {
                bind_addr: "127.0.0.1".into(),
                listen_port: 1080,
            },
            auto_reconnect: true,
            enabled: false,
        }
    }

    #[test]
    fn save_and_delete_persist() {
        let mut app = make_app();
        let cfg = sample_cfg("测试隧道");
        let id = cfg.id.clone();
        app.save_tunnel(cfg);
        assert_eq!(app.configs.len(), 1);
        assert_eq!(app.selected.as_deref(), Some(id.as_str()));
        let saved = ConfigFile::load(&app.config_path).unwrap();
        assert_eq!(saved.tunnels.len(), 1);

        app.delete_tunnel(&id);
        assert!(app.configs.is_empty());
        assert!(app.selected.is_none());
        let saved = ConfigFile::load(&app.config_path).unwrap();
        assert!(saved.tunnels.is_empty());
        std::fs::remove_file(&app.config_path).ok();
    }

    #[test]
    fn diagram_renders_all_kinds_headless() {
        let ctx = egui::Context::default();
        for forward in [
            ForwardSpec::Local {
                bind_addr: "127.0.0.1".into(),
                listen_port: 8080,
                target_host: "db.internal".into(),
                target_port: 3306,
            },
            ForwardSpec::Remote {
                bind_addr: "0.0.0.0".into(),
                remote_port: 2222,
                target_host: "127.0.0.1".into(),
                target_port: 22,
            },
            ForwardSpec::Dynamic {
                bind_addr: "127.0.0.1".into(),
                listen_port: 1080,
            },
        ] {
            for width in [440.0, 900.0] {
                ctx.begin_pass(egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 300.0),
                    )),
                    ..Default::default()
                });
                egui::Window::new("diagram_test")
                    .fixed_size(egui::vec2(width, 140.0))
                    .show(&ctx, |ui| {
                        paint_tunnel_diagram(ui, &forward, "host.example", 22);
                    });
                let mut out = ctx.end_pass();
                // 无渲染后端：字体纹理 delta 无人消费，按 epaint 约定显式 clear
                out.textures_delta.clear();
                assert!(!out.shapes.is_empty());
            }
        }
    }

    #[test]
    fn fmt_dur_days() {
        assert_eq!(fmt_dur(0), "00:00:00");
        assert_eq!(fmt_dur(3661), "01:01:01");
        assert_eq!(fmt_dur(90061), "1天 01:01:01");
    }
}