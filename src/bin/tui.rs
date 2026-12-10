//! 终端版（TUI）：无图形依赖，任意终端/SSH 会话可用。
//! 与 GUI 共享 配置/SSH/manager/表单模型；快捷键操作，配置同样存 exe 旁 tunnels.json。

use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{
    self, Event as TermEvent, KeyCode, KeyEvent, KeyEventKind, KeyModifiers,
};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Cell, Paragraph, Row, Table, TableState};
use ratatui::{Frame, Terminal};

use ssh_tunnel_manager::config::{ConfigFile, TunnelConfig};
use ssh_tunnel_manager::events::{Command, Event, TunnelState, TunnelStatus};
use ssh_tunnel_manager::form::{sanitize_port, FormState, Kind, TestState};
use ssh_tunnel_manager::i18n::{tr, tr_error, trf};
use ssh_tunnel_manager::logger::Logger;
use ssh_tunnel_manager::{manager, platform_win, security, ssh};

enum Mode {
    List,
    Edit { form: FormState, field: usize },
    ConfirmDelete { id: String, name: String },
    /// 认证失败时的凭据补充框：只含密码/密钥。
    /// tunnel_id 为 None 表示来自编辑表单的测试连接，edit 保存被中断的表单。
    Auth {
        tunnel_id: Option<String>,
        name: String,
        key_path: String,
        password: String,
        field: usize,
        edit: Option<(FormState, usize)>,
    },
}

struct App {
    configs: Vec<TunnelConfig>,
    config_path: PathBuf,
    language: String,
    statuses: HashMap<String, TunnelStatus>,
    table: TableState,
    mode: Mode,
    notice: Option<(String, Instant)>,
    log: Arc<Logger>,
    log_cache: Vec<String>,
    log_version: u64,
    cmd_tx: Sender<Command>,
    event_rx: Receiver<Event>,
    test_tx: Sender<Result<(), String>>,
    test_rx: Receiver<Result<(), String>>,
}

/// 编辑表单的字段顺序（随转发类型变化）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Name,
    Kind,
    SshHost,
    SshPort,
    SshUser,
    SshKey,
    SshPassword,
    BindAddr,
    ListenPort,
    RemotePort,
    TargetHost,
    TargetPort,
    AutoReconnect,
    Enabled,
}

fn fields_for(kind: Kind) -> Vec<Field> {
    let mut v = vec![
        Field::Name,
        Field::Kind,
        Field::SshHost,
        Field::SshPort,
        Field::SshUser,
        Field::SshKey,
        Field::SshPassword,
    ];
    v.extend(match kind {
        Kind::Local => vec![
            Field::BindAddr,
            Field::ListenPort,
            Field::TargetHost,
            Field::TargetPort,
        ],
        Kind::Remote => vec![
            Field::TargetHost,
            Field::TargetPort,
            Field::BindAddr,
            Field::RemotePort,
        ],
        Kind::Nat => vec![Field::TargetHost, Field::TargetPort, Field::RemotePort],
        Kind::Dynamic => vec![Field::BindAddr, Field::ListenPort],
    });
    v.push(Field::AutoReconnect);
    v.push(Field::Enabled);
    v
}

impl Field {
    /// 标签复用 GUI 的 i18n 词条（按类型选择对应叫法）。
    fn label(self, kind: Kind) -> &'static str {
        match self {
            Field::Name => tr("名称"),
            Field::Kind => tr("转发类型:"),
            Field::SshHost => tr("SSH 服务器"),
            Field::SshPort => tr("SSH 端口"),
            Field::SshUser => tr("SSH 用户"),
            Field::SshKey => tr("密钥路径 (可空)"),
            Field::SshPassword => tr("SSH 密码"),
            Field::BindAddr => tr(match kind {
                Kind::Remote => "远程绑定地址",
                Kind::Dynamic => "监听地址",
                _ => "本地监听地址",
            }),
            Field::ListenPort => tr(match kind {
                Kind::Dynamic => "监听端口",
                _ => "本地监听端口",
            }),
            Field::RemotePort => tr(if kind == Kind::Nat {
                "公网访问端口"
            } else {
                "远程端口"
            }),
            Field::TargetHost => tr(if kind == Kind::Nat {
                "内网服务地址"
            } else {
                "目标主机"
            }),
            Field::TargetPort => tr(if kind == Kind::Nat {
                "内网服务端口"
            } else {
                "目标端口"
            }),
            Field::AutoReconnect => tr("断线自动重连"),
            Field::Enabled => tr("程序启动时开启"),
        }
    }

    fn is_digit(self) -> bool {
        matches!(
            self,
            Field::SshPort | Field::ListenPort | Field::RemotePort | Field::TargetPort
        )
    }

    /// 文本字段的可变引用；Kind/布尔字段返回 None（由 ←→ 处理）。
    fn text<'a>(self, form: &'a mut FormState) -> Option<&'a mut String> {
        match self {
            Field::Name => Some(&mut form.name),
            Field::SshHost => Some(&mut form.ssh_host),
            Field::SshPort => Some(&mut form.ssh_port),
            Field::SshUser => Some(&mut form.ssh_user),
            Field::SshKey => Some(&mut form.ssh_key),
            Field::SshPassword => Some(&mut form.ssh_password),
            Field::BindAddr => Some(&mut form.bind_addr),
            Field::ListenPort => Some(&mut form.listen_port),
            Field::RemotePort => Some(&mut form.remote_port),
            Field::TargetHost => Some(&mut form.target_host),
            Field::TargetPort => Some(&mut form.target_port),
            _ => None,
        }
    }
}

fn kind_label(kind: Kind) -> &'static str {
    tr(match kind {
        Kind::Nat => "内网穿透",
        Kind::Local => "本地 (-L)",
        Kind::Remote => "远程 (-R)",
        Kind::Dynamic => "SOCKS (-D)",
    })
}

const KIND_CYCLE: [Kind; 4] = [Kind::Nat, Kind::Local, Kind::Remote, Kind::Dynamic];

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

fn state_color(state: TunnelState) -> Color {
    match state {
        TunnelState::Stopped => Color::Gray,
        TunnelState::Connecting => Color::Yellow,
        TunnelState::Connected => Color::Green,
        TunnelState::Reconnecting => Color::Rgb(255, 165, 0),
        TunnelState::Failed => Color::Red,
        TunnelState::NetworkLost => Color::DarkGray,
    }
}

fn yes_no(b: bool) -> &'static str {
    tr(if b { "是" } else { "否" })
}

impl App {
    fn selected(&self) -> Option<&TunnelConfig> {
        self.table.selected().and_then(|i| self.configs.get(i))
    }

    fn state_of(&self, id: &str) -> TunnelState {
        self.statuses
            .get(id)
            .map(|s| s.state)
            .unwrap_or(TunnelState::Stopped)
    }

    fn save_configs(&mut self) {
        let f = ConfigFile {
            version: 1,
            language: self.language.clone(),
            tunnels: self.configs.clone(),
        };
        if let Err(e) = f.save(&self.config_path) {
            self.notice = Some((trf("保存配置失败: {}", &[&e.to_string()]), Instant::now()));
        }
    }

    fn toggle_selected(&mut self) {
        let Some(cfg) = self.selected().cloned() else {
            return;
        };
        let cmd = match self.state_of(&cfg.id) {
            TunnelState::Stopped | TunnelState::Failed | TunnelState::NetworkLost => {
                Command::Start(cfg)
            }
            _ => Command::Stop(cfg.id),
        };
        let _ = self.cmd_tx.send(cmd);
    }

    /// 保存表单：落盘 + 运行中的隧道热重启；成功返回 true（退出编辑模式）。
    fn save_form(&mut self, form: &mut FormState) -> bool {
        let Some(cfg) = form.to_config() else {
            return false;
        };
        let running = matches!(
            self.state_of(&cfg.id),
            TunnelState::Connecting | TunnelState::Connected | TunnelState::Reconnecting
        );
        let is_new = !self.configs.iter().any(|c| c.id == cfg.id);
        if let Some(slot) = self.configs.iter_mut().find(|c| c.id == cfg.id) {
            *slot = cfg.clone();
        } else {
            self.configs.push(cfg.clone());
        }
        self.save_configs();
        if running || (is_new && cfg.enabled) {
            let _ = self.cmd_tx.send(Command::Start(cfg));
        }
        self.notice = Some((tr("已保存").to_string(), Instant::now()));
        true
    }

    fn start_test(&mut self, form: &mut FormState) {
        let Some(cfg) = form.to_config() else {
            return;
        };
        form.test_state = Some(TestState::Testing);
        let tx = self.test_tx.clone();
        // 与 GUI 相同：独立线程 + 独立 tokio 运行时，避免阻塞界面
        std::thread::spawn(move || {
            let (disc_tx, _rx) = tokio::sync::mpsc::unbounded_channel::<String>();
            let rt = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    let _ = tx.send(Err(format!("tokio 运行时创建失败: {e}")));
                    return;
                }
            };
            let result = rt
                .block_on(ssh::connect_and_auth(&cfg, None, disc_tx))
                .map(|_| ());
            let _ = tx.send(result);
        });
    }

    /// 认证失败：弹出凭据补充框（预填现有密钥/解密后的密码）。
    fn open_auth(&mut self, id: &str) {
        let Some(cfg) = self.configs.iter().find(|c| c.id == id) else {
            return;
        };
        let password = cfg
            .ssh_password
            .as_deref()
            .and_then(|s| security::decrypt_password(s).ok())
            .unwrap_or_default();
        self.mode = Mode::Auth {
            tunnel_id: Some(id.to_string()),
            name: cfg.name.clone(),
            key_path: cfg.ssh_key.clone().unwrap_or_default(),
            password,
            field: 0,
            edit: None,
        };
    }

    /// 凭据框确认：加密保存凭据；隧道场景重启连接，表单场景回填并重测。
    fn submit_auth(
        &mut self,
        tunnel_id: Option<String>,
        key_path: String,
        password: String,
        edit: Option<(FormState, usize)>,
    ) {
        let key_path = key_path.trim().to_string();
        let password = password.trim().to_string();
        let enc = if password.is_empty() {
            None
        } else {
            match security::encrypt_password(&password) {
                Ok(s) => Some(s),
                Err(e) => {
                    self.notice =
                        Some((format!("{}: {e}", tr("密码加密失败")), Instant::now()));
                    return;
                }
            }
        };
        match tunnel_id {
            Some(id) => {
                let Some(cfg) = self.configs.iter_mut().find(|c| c.id == id) else {
                    return;
                };
                cfg.ssh_key = if key_path.is_empty() { None } else { Some(key_path) };
                cfg.ssh_password = enc;
                let cfg = cfg.clone();
                self.save_configs();
                let _ = self.cmd_tx.send(Command::Start(cfg));
            }
            None => {
                if let Some((mut form, field)) = edit {
                    form.ssh_key = key_path;
                    form.ssh_password = password;
                    self.start_test(&mut form);
                    self.mode = Mode::Edit { form, field };
                }
            }
        }
    }

    /// 返回 true 表示退出程序。
    fn handle_key(&mut self, key: KeyEvent) -> bool {
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return true;
        }
        // 取出 mode 独占处理，避免 form/id 借用与 self 可变借用冲突
        let mode = std::mem::replace(&mut self.mode, Mode::List);
        match mode {
            Mode::List => match key.code {
                KeyCode::Char('q') => return true,
                KeyCode::Up | KeyCode::Char('k') => {
                    if !self.configs.is_empty() {
                        let i = self.table.selected().unwrap_or(0);
                        let n = self.configs.len();
                        self.table.select(Some((i + n - 1) % n));
                    }
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    if !self.configs.is_empty() {
                        let i = self.table.selected().unwrap_or(0);
                        self.table
                            .select(Some((i + 1) % self.configs.len()));
                    }
                }
                KeyCode::Enter | KeyCode::Char(' ') => self.toggle_selected(),
                KeyCode::Char('a') => {
                    self.mode = Mode::Edit {
                        form: FormState::new_blank(),
                        field: 0,
                    };
                }
                KeyCode::Char('e') => {
                    if let Some(cfg) = self.selected() {
                        self.mode = Mode::Edit {
                            form: FormState::from_config(cfg),
                            field: 0,
                        };
                    }
                }
                KeyCode::Char('c') => {
                    if let Some(cfg) = self.selected() {
                        let copy = cfg.duplicated();
                        self.configs.push(copy);
                        self.save_configs();
                        self.table.select(Some(self.configs.len() - 1));
                        self.notice = Some((tr("已复制").to_string(), Instant::now()));
                    }
                }
                KeyCode::Char('d') => {
                    if let Some(cfg) = self.selected() {
                        self.mode = Mode::ConfirmDelete {
                            id: cfg.id.clone(),
                            name: cfg.name.clone(),
                        };
                    }
                }
                KeyCode::Char('r') => {
                    if let Some(cfg) = self.selected() {
                        let _ = self.cmd_tx.send(Command::Reconnect(cfg.id.clone()));
                    }
                }
                _ => {}
            },
            Mode::Edit { mut form, mut field } => {
                let fields = fields_for(form.kind);
                field = field.min(fields.len() - 1);
                let cur = fields[field];
                let mut keep = true;
                match key.code {
                    KeyCode::Esc => keep = false,
                    KeyCode::Enter => {
                        if self.save_form(&mut form) {
                            keep = false;
                        }
                    }
                    KeyCode::F(2) => self.start_test(&mut form),
                    KeyCode::Up | KeyCode::BackTab => {
                        field = (field + fields.len() - 1) % fields.len();
                    }
                    KeyCode::Down | KeyCode::Tab => {
                        field = (field + 1) % fields.len();
                    }
                    KeyCode::Left | KeyCode::Right => match cur {
                        Field::Kind => {
                            let pos = KIND_CYCLE
                                .iter()
                                .position(|k| *k == form.kind)
                                .unwrap_or(0);
                            let n = KIND_CYCLE.len();
                            form.kind = if key.code == KeyCode::Right {
                                KIND_CYCLE[(pos + 1) % n]
                            } else {
                                KIND_CYCLE[(pos + n - 1) % n]
                            };
                        }
                        Field::AutoReconnect => form.auto_reconnect = !form.auto_reconnect,
                        Field::Enabled => form.enabled = !form.enabled,
                        _ => {}
                    },
                    KeyCode::Backspace => {
                        if let Some(s) = cur.text(&mut form) {
                            s.pop();
                        }
                    }
                    KeyCode::Char(c) => {
                        if !key
                            .modifiers
                            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                        {
                            if let Some(s) = cur.text(&mut form) {
                                s.push(c);
                                if cur.is_digit() {
                                    sanitize_port(s);
                                }
                            }
                        }
                    }
                    _ => {}
                }
                if keep {
                    self.mode = Mode::Edit { form, field };
                }
            }
            Mode::ConfirmDelete { id, name } => match key.code {
                KeyCode::Char('y') => {
                    let _ = self.cmd_tx.send(Command::Remove(id.clone()));
                    self.configs.retain(|c| c.id != id);
                    self.statuses.remove(&id);
                    self.save_configs();
                    let n = self.configs.len();
                    self.table
                        .select(if n == 0 { None } else { Some(self.table.selected().unwrap_or(0).min(n - 1)) });
                    self.notice = Some((tr("已删除").to_string(), Instant::now()));
                }
                KeyCode::Char('n') | KeyCode::Esc => {}
                _ => self.mode = Mode::ConfirmDelete { id, name },
            },
            Mode::Auth {
                tunnel_id,
                name,
                mut key_path,
                mut password,
                mut field,
                edit,
            } => {
                match key.code {
                    KeyCode::Esc => {
                        if let Some((form, f)) = edit {
                            self.mode = Mode::Edit { form, field: f };
                        }
                        return false;
                    }
                    KeyCode::Enter => {
                        self.submit_auth(tunnel_id, key_path, password, edit);
                        return false;
                    }
                    KeyCode::Up | KeyCode::Down | KeyCode::Tab | KeyCode::BackTab => {
                        field = 1 - field;
                    }
                    KeyCode::Backspace => {
                        if field == 0 {
                            password.pop();
                        } else {
                            key_path.pop();
                        }
                    }
                    KeyCode::Char(c) => {
                        if !key
                            .modifiers
                            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                        {
                            if field == 0 {
                                password.push(c);
                            } else {
                                key_path.push(c);
                            }
                        }
                    }
                    _ => {}
                }
                self.mode = Mode::Auth {
                    tunnel_id,
                    name,
                    key_path,
                    password,
                    field,
                    edit,
                };
            }
        }
        false
    }
}

fn render_list(f: &mut Frame, app: &mut App) {
    let chunks = Layout::vertical([
        Constraint::Min(6),
        Constraint::Length(6),
        Constraint::Min(5),
        Constraint::Length(1),
    ])
    .split(f.area());

    // 隧道表格
    let header = Row::new(
        [tr("名称"), tr("类型"), tr("SSH 服务器"), tr("转发"), tr("状态")]
            .map(|h| Cell::from(h.to_string())),
    )
    .style(Style::default().add_modifier(Modifier::BOLD));
    let rows: Vec<Row> = app
        .configs
        .iter()
        .map(|cfg| {
            let st = app.state_of(&cfg.id);
            Row::new(vec![
                Cell::from(cfg.name.clone()),
                Cell::from(cfg.forward.badge()),
                Cell::from(format!("{}:{}", cfg.ssh_host, cfg.ssh_port)),
                Cell::from(cfg.forward.summary()),
                Cell::from(state_label(st)).style(Style::default().fg(state_color(st))),
            ])
        })
        .collect();
    let widths = [
        Constraint::Length(18),
        Constraint::Length(4),
        Constraint::Length(24),
        Constraint::Min(20),
        Constraint::Length(10),
    ];
    let connected = app
        .statuses
        .values()
        .filter(|s| matches!(s.state, TunnelState::Connected))
        .count();
    let title = trf(
        "已连接 {} / 共 {}",
        &[&connected.to_string(), &app.configs.len().to_string()],
    );
    let table = Table::new(rows, widths)
        .header(header)
        .block(Block::bordered().title(format!(" {} - {} ", tr("SSH 隧道管理器"), title)))
        .row_highlight_style(
            Style::default()
                .bg(Color::Rgb(45, 50, 60))
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("> ");
    f.render_stateful_widget(table, chunks[0], &mut app.table);

    // 详情
    let detail: Vec<Line> = if let Some(cfg) = app.selected() {
        let auth = if let Some(key) = cfg.ssh_key.as_deref().filter(|s| !s.is_empty()) {
            key.to_string()
        } else if cfg.ssh_password.as_deref().is_some_and(|s| !s.is_empty()) {
            tr("密码已保存").to_string()
        } else {
            tr("默认 (~/.ssh 密钥 / agent)").to_string()
        };
        let mut lines = vec![
            Line::from(trf(
                "服务器: {}@{}:{}    认证: {}",
                &[&cfg.ssh_user, &cfg.ssh_host, &cfg.ssh_port.to_string(), &auth],
            )),
            Line::from(trf("转发: {}", &[&cfg.forward.summary()])),
            Line::from(trf(
                "自动重连: {}    启动时开启: {}",
                &[yes_no(cfg.auto_reconnect), yes_no(cfg.enabled)],
            )),
        ];
        if let Some(st) = app.statuses.get(&cfg.id) {
            if let Some(err) = &st.last_error {
                lines.push(
                    Line::from(trf("最后错误: {}", &[&tr_error(err)]))
                        .style(Style::default().fg(Color::Red)),
                );
            } else if let Some(at) = st.retry_at {
                let secs = (at - chrono::Local::now()).num_seconds().max(0);
                lines.push(Line::from(trf(
                    "{}s 后重试（第 {} 次）",
                    &[&secs.to_string(), &st.attempt.to_string()],
                )));
            }
        }
        lines
    } else {
        vec![Line::from(tr("还没有隧道，按 a 新建"))]
    };
    f.render_widget(
        Paragraph::new(detail).block(Block::bordered().title(format!(" {} ", tr("详情")))),
        chunks[1],
    );

    // 日志（按版本号缓存，避免每帧重读）
    let ver = app.log.version();
    if ver != app.log_version {
        app.log_cache = app.log.tail(200);
        app.log_version = ver;
    }
    let h = chunks[2].height.saturating_sub(2) as usize;
    let skip = app.log_cache.len().saturating_sub(h);
    let log_lines: Vec<Line> = app.log_cache[skip..].iter().map(|s| Line::from(s.clone())).collect();
    f.render_widget(
        Paragraph::new(log_lines).block(Block::bordered().title(format!(" {} ", tr("日志")))),
        chunks[2],
    );

    // 帮助/提示行
    let help = if let Some((msg, at)) = &app.notice {
        if at.elapsed() < Duration::from_secs(3) {
            Span::styled(msg.clone(), Style::default().fg(Color::Green))
        } else {
            Span::raw(tr("上下 选择  Enter 启停  a 新建  c 复制  e 编辑  d 删除  r 重连  q 退出"))
        }
    } else {
        Span::raw(tr("上下 选择  Enter 启停  a 新建  c 复制  e 编辑  d 删除  r 重连  q 退出"))
    };
    f.render_widget(Paragraph::new(Line::from(help)), chunks[3]);
}

fn render_edit(f: &mut Frame, form: &FormState, selected: usize) {
    let area = f.area();
    let fields = fields_for(form.kind);
    let mut lines: Vec<Line> = Vec::new();
    for (i, field) in fields.iter().enumerate() {
        let value = match field {
            Field::Kind => kind_label(form.kind).to_string(),
            Field::AutoReconnect => yes_no(form.auto_reconnect).to_string(),
            Field::Enabled => yes_no(form.enabled).to_string(),
            Field::SshPassword => "*".repeat(form.ssh_password.chars().count()),
            _ => field_value(form, *field),
        };
        let mark = if i == selected { "> " } else { "  " };
        let style = if i == selected {
            Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)
        } else {
            Style::default()
        };
        lines.push(Line::from(vec![
            Span::styled(format!("{mark}{:<14}", field.label(form.kind)), style),
            Span::styled(value, style),
        ]));
    }
    if let Some(err) = &form.error {
        lines.push(Line::from(Span::styled(
            tr(err),
            Style::default().fg(Color::Red),
        )));
    }
    match &form.test_state {
        Some(TestState::Testing) => lines.push(Line::from(tr("连接测试中..."))),
        Some(TestState::Success) => lines.push(Line::from(Span::styled(
            tr("连接成功"),
            Style::default().fg(Color::Green),
        ))),
        Some(TestState::Failed(e)) => lines.push(Line::from(Span::styled(
            trf("连接失败: {}", &[&tr_error(e)]),
            Style::default().fg(Color::Red),
        ))),
        None => {}
    }
    let title = if form.editing_id.is_some() {
        tr("编辑隧道")
    } else {
        tr("新建隧道")
    };
    let chunks = Layout::vertical([Constraint::Min(5), Constraint::Length(1)]).split(area);
    f.render_widget(
        Paragraph::new(lines).block(Block::bordered().title(format!(" {title} "))),
        chunks[0],
    );
    f.render_widget(
        Paragraph::new(tr("上下/Tab 切字段  左右 切换类型/开关  Enter 保存  F2 测试连接  Esc 取消")),
        chunks[1],
    );
}

/// 只读取文本字段值（渲染用，避免可变借用）。
fn field_value(form: &FormState, field: Field) -> String {
    match field {
        Field::Name => form.name.clone(),
        Field::SshHost => form.ssh_host.clone(),
        Field::SshPort => form.ssh_port.clone(),
        Field::SshUser => form.ssh_user.clone(),
        Field::SshKey => form.ssh_key.clone(),
        Field::BindAddr => form.bind_addr.clone(),
        Field::ListenPort => form.listen_port.clone(),
        Field::RemotePort => form.remote_port.clone(),
        Field::TargetHost => form.target_host.clone(),
        Field::TargetPort => form.target_port.clone(),
        _ => String::new(),
    }
}

fn render_confirm(f: &mut Frame, name: &str) {
    let area = f.area();
    let v = Layout::vertical([
        Constraint::Fill(1),
        Constraint::Length(5),
        Constraint::Fill(1),
    ])
    .split(area);
    let h = Layout::horizontal([
        Constraint::Fill(1),
        Constraint::Length(60),
        Constraint::Fill(1),
    ])
    .split(v[1]);
    let box_area: Rect = h[1];
    let text = vec![
        Line::from(trf("删除隧道「{}」？运行中的连接会被停止。", &[name])),
        Line::from(tr("y 确认删除  n/Esc 取消")),
    ];
    f.render_widget(
        Paragraph::new(text).block(
            Block::bordered()
                .title(format!(" {} ", tr("确认删除")))
                .border_style(Style::default().fg(Color::Red)),
        ),
        box_area,
    );
}

fn render_auth(
    f: &mut Frame,
    for_form: bool,
    name: &str,
    key_path: &str,
    password: &str,
    selected: usize,
) {
    let area = f.area();
    let v = Layout::vertical([
        Constraint::Fill(1),
        Constraint::Length(8),
        Constraint::Fill(1),
    ])
    .split(area);
    let h = Layout::horizontal([
        Constraint::Fill(1),
        Constraint::Length(64),
        Constraint::Fill(1),
    ])
    .split(v[1]);
    let msg = if for_form {
        tr("认证失败，请输入密码或密钥").to_string()
    } else {
        trf("隧道「{}」认证失败，请输入密码或密钥后重试。", &[name])
    };
    let mut lines = vec![
        Line::from(Span::styled(msg, Style::default().fg(Color::Red))),
        Line::from(""),
    ];
    for (i, (label, value)) in [
        (tr("SSH 密码"), "*".repeat(password.chars().count())),
        (tr("密钥路径 (可空)"), key_path.to_string()),
    ]
    .into_iter()
    .enumerate()
    {
        let mark = if i == selected { "> " } else { "  " };
        let style = if i == selected {
            Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)
        } else {
            Style::default()
        };
        lines.push(Line::from(vec![
            Span::styled(format!("{mark}{:<14}", label), style),
            Span::styled(value, style),
        ]));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(tr("上下/Tab 切字段  Enter 确认  Esc 取消")));
    f.render_widget(
        Paragraph::new(lines).block(
            Block::bordered()
                .title(format!(" {} ", tr("输入 SSH 凭据")))
                .border_style(Style::default().fg(Color::Red)),
        ),
        h[1],
    );
}

fn ui(f: &mut Frame, app: &mut App) {
    match &app.mode {
        Mode::List => render_list(f, app),
        Mode::Edit { form, field } => render_edit(f, form, *field),
        Mode::ConfirmDelete { name, .. } => render_confirm(f, name),
        Mode::Auth {
            tunnel_id,
            name,
            key_path,
            password,
            field,
            ..
        } => render_auth(f, tunnel_id.is_none(), name, key_path, password, *field),
    }
}

fn restore_terminal() {
    let _ = disable_raw_mode();
    let _ = execute!(io::stdout(), LeaveAlternateScreen);
}

fn main() -> anyhow::Result<()> {
    let exe_dir = std::env::current_exe()?
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."));
    let log = Logger::new(exe_dir.join("tunnel-rs.log"));
    let config_path = exe_dir.join("tunnels.json");
    let (configs, language) = match ConfigFile::load(&config_path) {
        Ok(f) => {
            ssh_tunnel_manager::i18n::set_lang(if f.language == "en" {
                ssh_tunnel_manager::i18n::Lang::En
            } else {
                ssh_tunnel_manager::i18n::Lang::Zh
            });
            (f.tunnels, f.language)
        }
        Err(e) => {
            log.error(&format!("加载配置失败，使用空配置: {e}"));
            (Vec::new(), "zh".to_string())
        }
    };
    if !platform_win::acquire_single_instance() {
        eprintln!("{}", tr("SSH 隧道管理器已在运行，请勿重复启动。"));
        std::process::exit(1);
    }
    log.info("SSH 隧道管理器 (TUI) 启动");

    let (cmd_tx, cmd_rx) = mpsc::channel();
    let (event_tx, event_rx) = mpsc::channel();
    let mgr_log = log.clone();
    let mgr = std::thread::spawn(move || {
        manager::run(cmd_rx, event_tx, mgr_log, manager::Options::default());
    });
    for cfg in configs.iter().filter(|c| c.enabled) {
        let _ = cmd_tx.send(Command::Start(cfg.clone()));
    }

    // panic 时先还原终端，避免把用户 shell 留在 raw mode
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal();
        default_hook(info);
    }));
    enable_raw_mode()?;
    execute!(io::stdout(), EnterAlternateScreen)?;
    let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;

    let (test_tx, test_rx) = mpsc::channel();
    let mut app = App {
        table: TableState::default().with_selected(if configs.is_empty() { None } else { Some(0) }),
        configs,
        config_path,
        language,
        statuses: HashMap::new(),
        mode: Mode::List,
        notice: None,
        log: log.clone(),
        log_cache: Vec::new(),
        log_version: 0,
        cmd_tx: cmd_tx.clone(),
        event_rx,
        test_tx,
        test_rx,
    };

    loop {
        while let Ok(Event::Status(st)) = app.event_rx.try_recv() {
            // 认证类错误：先停掉无谓的自动重试，再弹凭据补充框
            if matches!(app.mode, Mode::List)
                && matches!(st.state, TunnelState::Failed | TunnelState::Reconnecting)
                && st.last_error.as_deref().is_some_and(ssh::is_auth_error)
                && app.configs.iter().any(|c| c.id == st.id)
            {
                let _ = app.cmd_tx.send(Command::Stop(st.id.clone()));
                app.open_auth(&st.id);
            }
            app.statuses.insert(st.id.clone(), st);
        }
        while let Ok(r) = app.test_rx.try_recv() {
            let auth_fail = r.as_ref().err().is_some_and(|e| ssh::is_auth_error(e));
            if let Mode::Edit { form, .. } = &mut app.mode {
                form.test_state = Some(match r {
                    Ok(()) => TestState::Success,
                    Err(e) => TestState::Failed(e),
                });
            }
            // 测试连接认证失败：暂存编辑表单，弹凭据补充框
            if auth_fail && matches!(app.mode, Mode::Edit { .. }) {
                let Mode::Edit { form, field } = std::mem::replace(&mut app.mode, Mode::List)
                else {
                    unreachable!()
                };
                app.mode = Mode::Auth {
                    tunnel_id: None,
                    name: form.name.clone(),
                    key_path: form.ssh_key.clone(),
                    password: form.ssh_password.clone(),
                    field: 0,
                    edit: Some((form, field)),
                };
            }
        }
        terminal.draw(|f| ui(f, &mut app))?;
        if event::poll(Duration::from_millis(150))? {
            if let TermEvent::Key(key) = event::read()? {
                if key.kind == KeyEventKind::Press && app.handle_key(key) {
                    break;
                }
            }
        }
    }

    restore_terminal();
    let _ = cmd_tx.send(Command::Shutdown);
    let deadline = Instant::now() + Duration::from_secs(3);
    while !mgr.is_finished() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    log.info("程序退出");
    Ok(())
}
