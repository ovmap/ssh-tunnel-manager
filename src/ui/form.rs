//! 新建/编辑隧道对话框（egui 版）：纯 String 字段 + 类型单选。
//! 端口输入只收数字（最多 5 位），密钥路径支持原生"打开文件"对话框选择。

use std::sync::mpsc::Sender;

use eframe::egui;

use crate::config::{ForwardSpec, TunnelConfig};
use crate::i18n::{tr, tr_error, trf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Local,
    Remote,
    Dynamic,
    /// 内网穿透：Remote 的小白预设，绑定地址固定 0.0.0.0。
    Nat,
}

/// 表单字段全部用 String 保存，切换类型时公共值天然保留。
#[derive(Debug, Clone)]
pub struct FormState {
    pub editing_id: Option<String>,
    pub kind: Kind,
    pub name: String,
    pub ssh_host: String,
    pub ssh_port: String,
    pub ssh_user: String,
    pub ssh_key: String,
    /// 明文口令（仅编辑期内存驻留，保存时经 DPAPI 加密落盘；输入框掩码显示）。
    pub ssh_password: String,
    pub bind_addr: String,
    /// Local/Dynamic 的本地监听端口
    pub listen_port: String,
    /// Remote 的远程端口
    pub remote_port: String,
    pub target_host: String,
    pub target_port: String,
    pub auto_reconnect: bool,
    pub enabled: bool,
    pub error: Option<String>,
    /// 连接测试的进行中/结果状态。
    pub test_state: Option<TestState>,
}

/// 「测试连接」的即时状态。
#[derive(Debug, Clone)]
pub enum TestState {
    Testing,
    Success,
    Failed(String),
}

pub enum FormAction {
    None,
    Cancel,
    Save(TunnelConfig),
}

/// 端口输入过滤：只留 ASCII 数字，最多 5 位。
fn sanitize_port(s: &mut String) {
    s.retain(|c| c.is_ascii_digit());
    s.truncate(5);
}

#[derive(Clone, Copy)]
enum NodeIcon {
    Monitor,
    Server,
}

/// 在指定坐标放一个「标签 + 输入框」组合；digits 为 true 时只收数字。
fn field_line(
    ui: &mut egui::Ui,
    x: f32,
    y: f32,
    w: f32,
    label: &str,
    val: &mut String,
    digits: bool,
) {
    let weak = ui.visuals().weak_text_color();
    // 子 UI 流式布局：标签与输入框由 egui 保证间距，杜绝 painter/put 坐标重叠
    let rect = egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, 40.0));
    let mut cui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    cui.set_width(w);
    cui.label(egui::RichText::new(label).size(10.5).color(weak));
    cui.add_space(2.0);
    let r = cui.add(egui::TextEdit::singleline(val).desired_width(w));
    if digits && r.changed() {
        sanitize_port(val);
    }
}

/// 节点图标 + 节点名（画到拓扑图上）。
fn draw_node(
    p: &egui::Painter,
    x: f32,
    icon_y: f32,
    title_y: f32,
    title: &str,
    icon: NodeIcon,
    stroke: egui::Stroke,
    text_color: egui::Color32,
) {
    let c = egui::pos2(x, icon_y);
    match icon {
        NodeIcon::Monitor => super::paint_monitor(p, c, stroke),
        NodeIcon::Server => super::paint_server(p, c, stroke),
    }
    p.text(
        egui::pos2(x, title_y),
        egui::Align2::CENTER_CENTER,
        title,
        egui::FontId::proportional(12.0),
        text_color,
    );
}

/// 输入卡片的底框。
fn draw_card(p: &egui::Painter, rect: egui::Rect, stroke_color: egui::Color32) {
    p.rect_filled(rect, 6.0, egui::Color32::from_black_alpha(10));
    p.rect_stroke(
        rect,
        6.0,
        egui::Stroke::new(1.0, stroke_color),
        egui::StrokeKind::Inside,
    );
}

impl FormState {
    pub fn new_blank() -> FormState {
        FormState {
            editing_id: None,
            kind: Kind::Local,
            name: String::new(),
            ssh_host: String::new(),
            ssh_port: "22".into(),
            ssh_user: "root".into(),
            ssh_key: String::new(),
            ssh_password: String::new(),
            bind_addr: "127.0.0.1".into(),
            listen_port: "8080".into(),
            remote_port: "2222".into(),
            target_host: "127.0.0.1".into(),
            target_port: "80".into(),
            auto_reconnect: true,
            enabled: false,
            error: None,
            test_state: None,
        }
    }

    pub fn from_config(cfg: &TunnelConfig) -> FormState {
        let ssh_password = match cfg.ssh_password.as_deref().filter(|s| !s.trim().is_empty()) {
            Some(enc) => crate::security::decrypt_password(enc).unwrap_or_default(),
            None => String::new(),
        };
        let mut f = FormState {
            editing_id: Some(cfg.id.clone()),
            kind: Kind::Local,
            name: cfg.name.clone(),
            ssh_host: cfg.ssh_host.clone(),
            ssh_port: cfg.ssh_port.to_string(),
            ssh_user: cfg.ssh_user.clone(),
            ssh_key: cfg.ssh_key.clone().unwrap_or_default(),
            ssh_password,
            bind_addr: String::new(),
            listen_port: String::new(),
            remote_port: String::new(),
            target_host: String::new(),
            target_port: String::new(),
            auto_reconnect: cfg.auto_reconnect,
            enabled: cfg.enabled,
            error: None,
            test_state: None,
        };
        match &cfg.forward {
            ForwardSpec::Local {
                bind_addr,
                listen_port,
                target_host,
                target_port,
            } => {
                f.kind = Kind::Local;
                f.bind_addr = bind_addr.clone();
                f.listen_port = listen_port.to_string();
                f.target_host = target_host.clone();
                f.target_port = target_port.to_string();
            }
            ForwardSpec::Remote {
                bind_addr,
                remote_port,
                target_host,
                target_port,
            } => {
                f.kind = if bind_addr == "0.0.0.0" { Kind::Nat } else { Kind::Remote };
                f.bind_addr = bind_addr.clone();
                f.remote_port = remote_port.to_string();
                f.target_host = target_host.clone();
                f.target_port = target_port.to_string();
            }
            ForwardSpec::Dynamic {
                bind_addr,
                listen_port,
            } => {
                f.kind = Kind::Dynamic;
                f.bind_addr = bind_addr.clone();
                f.listen_port = listen_port.to_string();
            }
        }
        f
    }

    /// 表单 -> TunnelConfig（端口解析失败置 0，交给 validate 兜底报错）。
    fn build_config(&self) -> TunnelConfig {
        let port = |s: &str| -> u16 { s.trim().parse().unwrap_or(0) };
        let forward = match self.kind {
            Kind::Local => ForwardSpec::Local {
                bind_addr: self.bind_addr.trim().to_string(),
                listen_port: port(&self.listen_port),
                target_host: self.target_host.trim().to_string(),
                target_port: port(&self.target_port),
            },
            Kind::Remote | Kind::Nat => ForwardSpec::Remote {
                bind_addr: if self.kind == Kind::Nat {
                    "0.0.0.0".into()
                } else {
                    self.bind_addr.trim().to_string()
                },
                remote_port: port(&self.remote_port),
                target_host: self.target_host.trim().to_string(),
                target_port: port(&self.target_port),
            },
            Kind::Dynamic => ForwardSpec::Dynamic {
                bind_addr: self.bind_addr.trim().to_string(),
                listen_port: port(&self.listen_port),
            },
        };
        let key = self.ssh_key.trim().to_string();
        TunnelConfig {
            id: self
                .editing_id
                .clone()
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
            name: self.name.trim().to_string(),
            ssh_host: self.ssh_host.trim().to_string(),
            ssh_port: port(&self.ssh_port),
            ssh_user: self.ssh_user.trim().to_string(),
            ssh_key: if key.is_empty() { None } else { Some(key) },
            ssh_password: None,
            forward,
            auto_reconnect: self.auto_reconnect,
            enabled: self.enabled,
        }
    }

    /// 校验通过返回配置，失败把错误写进 self.error。
    pub fn to_config(&mut self) -> Option<TunnelConfig> {
        let mut cfg = self.build_config();
        // 口令加密（DPAPI）：为空则不存口令；加密失败给出可翻译错误。
        let password = self.ssh_password.trim().to_string();
        if !password.is_empty() {
            match crate::security::encrypt_password(&password) {
                Ok(enc) => cfg.ssh_password = Some(enc),
                Err(e) => {
                    self.error = Some(format!("{}: {e}", tr("密码加密失败")));
                    return None;
                }
            }
        }
        match cfg.validate() {
            Ok(()) => {
                self.error = None;
                Some(cfg)
            }
            Err(e) => {
                self.error = Some(e);
                None
            }
        }
    }

    /// 居中模态对话框。browse_tx 回传"浏览"线程选出的密钥路径；
    /// test_tx 用于在后台线程完成"测试连接"后回传结果。
    pub fn render(
        &mut self,
        ctx: &egui::Context,
        browse_tx: &Sender<String>,
        test_tx: &Sender<Result<(), String>>,
    ) -> FormAction {
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            return FormAction::Cancel;
        }
        let mut action = FormAction::None;
        let title = if self.editing_id.is_some() {
            tr("编辑隧道")
        } else {
            tr("新建隧道")
        };
        egui::Window::new(title)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_min_width(640.0);

                // 名称 + 转发类型（内网穿透置首；R/N 也可用拓扑图区的小开关切换）
                ui.horizontal(|ui| {
                    ui.label(tr("名称"));
                    ui.add(egui::TextEdit::singleline(&mut self.name).desired_width(170.0));
                    ui.separator();
                    ui.label(tr("转发类型:"));
                    ui.radio_value(&mut self.kind, Kind::Nat, tr("内网穿透"));
                    ui.radio_value(&mut self.kind, Kind::Local, tr("本地 (-L)"));
                    ui.radio_value(&mut self.kind, Kind::Remote, tr("远程 (-R)"));
                    ui.radio_value(&mut self.kind, Kind::Dynamic, tr("SOCKS (-D)"));
                });
                // SSH 认证（主机/端口在上方拓扑图的中间节点里）
                ui.horizontal(|ui| {
                    ui.label(tr("SSH 用户"));
                    ui.add(egui::TextEdit::singleline(&mut self.ssh_user).desired_width(120.0));
                    ui.label(tr("密钥路径 (可空)"));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.ssh_key)
                            .desired_width(220.0)
                            .hint_text(tr("留空使用默认 key / agent")),
                    );
                    if ui.button(tr("浏览...")).clicked() {
                        // 原生对话框阻塞，放线程里避免卡死 UI
                        let cur = self.ssh_key.clone();
                        let tx = browse_tx.clone();
                        std::thread::spawn(move || {
                            if let Some(p) = crate::platform_win::pick_file(&cur) {
                                let _ = tx.send(p);
                            }
                        });
                    }
                });
                // 口令：无密钥时的连接凭据，加密落盘
                ui.horizontal(|ui| {
                    ui.label(tr("SSH 密码"));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.ssh_password)
                            .desired_width(220.0)
                            .password(true)
                            .hint_text(if self.ssh_key.trim().is_empty() {
                                tr("无密钥时请输入密码")
                            } else {
                                tr("可空")
                            }),
                    );
                    ui.weak(tr("密码将加密保存"));
                });
                ui.separator();

                // 拓扑图编辑区：输入框直接画在节点图标上，仿 MobaXterm
                let width = ui.available_width().max(600.0);
                let (area, _) =
                    ui.allocate_exact_size(egui::vec2(width, 184.0), egui::Sense::hover());
                let node_w = 150.0;
                let gap = (width - 3.0 * node_w) / 2.0;
                let xs = [
                    area.left() + node_w / 2.0,
                    area.left() + node_w + gap + node_w / 2.0,
                    area.left() + 2.0 * (node_w + gap) + node_w / 2.0,
                ];
                let icon_y = area.top() + 20.0;
                let title_y = area.top() + 42.0;
                let card_top = area.top() + 52.0;
                let card_h = 108.0;
                let cx = |i: usize| xs[i] - node_w / 2.0 + 14.0;
                let cw = node_w - 28.0;

                {
                    let p = ui.painter();
                    let stroke = egui::Stroke::new(1.5, egui::Color32::from_rgb(140, 160, 190));
                    let card_stroke = ui.visuals().widgets.noninteractive.bg_stroke.color;
                    let text_color = ui.visuals().text_color();

                    // 卡片底框 + 图标 + 节点名
                    for x in xs {
                        let rect = egui::Rect::from_min_max(
                            egui::pos2(x - node_w / 2.0 + 4.0, card_top),
                            egui::pos2(x + node_w / 2.0 - 4.0, card_top + card_h),
                        );
                        draw_card(p, rect, card_stroke);
                    }
                    let left_title = if self.kind == Kind::Nat { tr("内网服务") } else { tr("本地电脑") };
                    let right_title = if self.kind == Kind::Nat { tr("公网用户") } else { tr("远程服务器") };
                    draw_node(p, xs[0], icon_y, title_y, left_title, NodeIcon::Monitor, stroke, text_color);
                    draw_node(p, xs[1], icon_y, title_y, tr("SSH 服务器"), NodeIcon::Server, stroke, text_color);
                    draw_node(p, xs[2], icon_y, title_y, right_title, NodeIcon::Server, stroke, text_color);

                    // 连接线：本地↔SSH 蓝色虚线双向；SSH↔远程 绿色实线（方向随类型）
                    let blue = egui::Color32::from_rgb(70, 130, 220);
                    let green = egui::Color32::from_rgb(60, 180, 90);
                    let a = egui::pos2(xs[0] + node_w / 2.0 - 4.0, icon_y);
                    let b = egui::pos2(xs[1] - node_w / 2.0 + 4.0, icon_y);
                    let d = (b - a).normalized();
                    super::dashed_line(p, a + d * 6.0, b - d * 6.0, egui::Stroke::new(1.4, blue));
                    super::arrow_head(p, b, d, blue);
                    super::arrow_head(p, a, -d, blue);
                    p.text(
                        egui::pos2((xs[0] + xs[1]) / 2.0, icon_y + 12.0),
                        egui::Align2::CENTER_CENTER,
                        tr("SSH 隧道"),
                        egui::FontId::proportional(11.0),
                        blue,
                    );
                    let (fa, fb) = match self.kind {
                        Kind::Remote | Kind::Nat => (
                            egui::pos2(xs[2] - node_w / 2.0 + 4.0, icon_y),
                            egui::pos2(xs[1] + node_w / 2.0 - 4.0, icon_y),
                        ),
                        _ => (
                            egui::pos2(xs[1] + node_w / 2.0 - 4.0, icon_y),
                            egui::pos2(xs[2] - node_w / 2.0 + 2.0, icon_y),
                        ),
                    };
                    p.arrow(fa, fb - fa, egui::Stroke::new(1.6, green));

                    if matches!(self.kind, Kind::Dynamic) {
                        p.text(
                            egui::pos2(xs[2], card_top + card_h / 2.0),
                            egui::Align2::CENTER_CENTER,
                            tr("任意主机"),
                            egui::FontId::proportional(12.0),
                            ui.visuals().weak_text_color(),
                        );
                    }
                }

                // SSH 节点（中间，固定）
                field_line(ui, cx(1), card_top + 8.0, cw, tr("SSH 服务器"), &mut self.ssh_host, false);
                field_line(ui, cx(1), card_top + 56.0, cw, tr("SSH 端口"), &mut self.ssh_port, true);

                match self.kind {
                    Kind::Local => {
                        field_line(ui, cx(0), card_top + 8.0, cw, tr("本地监听地址"), &mut self.bind_addr, false);
                        field_line(ui, cx(0), card_top + 56.0, cw, tr("本地监听端口"), &mut self.listen_port, true);
                        field_line(ui, cx(2), card_top + 8.0, cw, tr("目标主机"), &mut self.target_host, false);
                        field_line(ui, cx(2), card_top + 56.0, cw, tr("目标端口"), &mut self.target_port, true);
                    }
                    Kind::Remote => {
                        field_line(ui, cx(0), card_top + 8.0, cw, tr("目标主机"), &mut self.target_host, false);
                        field_line(ui, cx(0), card_top + 56.0, cw, tr("目标端口"), &mut self.target_port, true);
                        field_line(ui, cx(2), card_top + 8.0, cw, tr("远程绑定地址"), &mut self.bind_addr, false);
                        field_line(ui, cx(2), card_top + 56.0, cw, tr("远程端口"), &mut self.remote_port, true);
                    }
                    Kind::Nat => {
                        field_line(ui, cx(0), card_top + 8.0, cw, tr("内网服务地址"), &mut self.target_host, false);
                        field_line(ui, cx(0), card_top + 56.0, cw, tr("内网服务端口"), &mut self.target_port, true);
                        field_line(ui, cx(2), card_top + 8.0, cw, tr("公网访问端口"), &mut self.remote_port, true);
                        let wr = egui::Rect::from_min_size(
                            egui::pos2(cx(2), card_top + 56.0),
                            egui::vec2(cw, 20.0),
                        );
                        let mut wui = ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(wr)
                                .layout(egui::Layout::top_down(egui::Align::Min)),
                        );
                        wui.label(
                            egui::RichText::new(tr("绑定地址固定 0.0.0.0"))
                                .size(10.5)
                                .color(ui.visuals().weak_text_color()),
                        );
                    }
                    Kind::Dynamic => {
                        field_line(ui, cx(0), card_top + 8.0, cw, tr("监听地址"), &mut self.bind_addr, false);
                        field_line(ui, cx(0), card_top + 56.0, cw, tr("监听端口"), &mut self.listen_port, true);
                    }
                }

                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.auto_reconnect, tr("断线自动重连"));
                    ui.checkbox(&mut self.enabled, tr("程序启动时开启"));
                });
                if let Some(err) = &self.error {
                    ui.colored_label(egui::Color32::from_rgb(230, 80, 80), tr(err));
                }
                ui.separator();
                ui.horizontal(|ui| {
                    if ui.button(tr("保存")).clicked() {
                        if let Some(cfg) = self.to_config() {
                            action = FormAction::Save(cfg);
                        }
                    }
                    if ui.button(tr("测试连接")).clicked() {
                        if let Some(cfg) = self.to_config() {
                            self.test_state = Some(TestState::Testing);
                            let tx = test_tx.clone();
                            // 连接测试在独立线程 + 独立 tokio 运行时完成，避免卡死 UI
                            std::thread::spawn(move || {
                                let (disc_tx, _rx) =
                                    tokio::sync::mpsc::unbounded_channel::<String>();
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
                                    .block_on(crate::ssh::connect_and_auth(&cfg, None, disc_tx))
                                    .map(|_| ());
                                let _ = tx.send(result);
                            });
                        }
                    }
                    if ui.button(tr("取消")).clicked() {
                        action = FormAction::Cancel;
                    }
                    ui.weak(tr("Esc 取消"));
                });
                match &self.test_state {
                    Some(TestState::Testing) => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.weak(tr("连接测试中..."));
                        });
                    }
                    Some(TestState::Success) => {
                        ui.colored_label(egui::Color32::from_rgb(80, 200, 120), tr("连接成功"));
                    }
                    Some(TestState::Failed(e)) => {
                        let msg = tr_error(e);
                        ui.colored_label(
                            egui::Color32::from_rgb(230, 80, 80),
                            trf("连接失败: {}", &[&msg]),
                        );
                    }
                    None => {}
                }
            });
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_port_only_digits() {
        let mut s = String::from("2a2b2c2d9e9");
        sanitize_port(&mut s);
        assert_eq!(s, "22229");
    }

    #[test]
    fn blank_requires_name_and_host() {
        let mut form = FormState::new_blank();
        assert!(form.to_config().is_none());
        assert!(form.error.is_some());
        form.name = "测试".into();
        form.ssh_host = "1.2.3.4".into();
        let cfg = form.to_config().expect("应保存成功");
        assert_eq!(cfg.name, "测试");
        assert_eq!(cfg.ssh_port, 22);
        assert!(cfg.ssh_key.is_none());
        assert!(cfg.auto_reconnect);
        assert!(form.error.is_none());
    }

    #[test]
    fn switch_kind_keeps_common_values() {
        let mut form = FormState::new_blank();
        form.target_port = "3306".into();
        form.kind = Kind::Remote;
        let cfg = form.build_config();
        match cfg.forward {
            ForwardSpec::Remote {
                target_port,
                remote_port,
                ..
            } => {
                assert_eq!(target_port, 3306);
                assert_eq!(remote_port, 2222);
            }
            _ => panic!("应为 Remote"),
        }
        form.kind = Kind::Dynamic;
        assert!(matches!(form.build_config().forward, ForwardSpec::Dynamic { .. }));
        form.kind = Kind::Nat;
        assert!(matches!(form.build_config().forward, ForwardSpec::Remote { .. }));
        form.kind = Kind::Local;
        assert_eq!(form.target_port, "3306");
    }

    #[test]
    fn roundtrip_from_config_all_kinds() {
        let mut cfg = TunnelConfig {
            id: "id-1".into(),
            name: "回填".into(),
            ssh_host: "host.example".into(),
            ssh_port: 2222,
            ssh_user: "root".into(),
            ssh_key: Some("C:\\keys\\id_ed25519".into()),
            ssh_password: None,
            forward: ForwardSpec::Local {
                bind_addr: "0.0.0.0".into(),
                listen_port: 8080,
                target_host: "db.internal".into(),
                target_port: 3306,
            },
            auto_reconnect: false,
            enabled: true,
        };
        for forward in [
            cfg.forward.clone(),
            ForwardSpec::Remote {
                bind_addr: "127.0.0.1".into(),
                remote_port: 2222,
                target_host: "127.0.0.1".into(),
                target_port: 22,
            },
            ForwardSpec::Remote {
                bind_addr: "0.0.0.0".into(),
                remote_port: 2222,
                target_host: "127.0.0.1".into(),
                target_port: 80,
            },
            ForwardSpec::Dynamic {
                bind_addr: "0.0.0.0".into(),
                listen_port: 1081,
            },
        ] {
            cfg.forward = forward;
            let form = FormState::from_config(&cfg);
            assert_eq!(form.build_config(), cfg);
        }
    }

    #[test]
    fn nat_preset_forces_wildcard_bind() {
        let mut form = FormState::new_blank();
        form.kind = Kind::Nat;
        form.bind_addr = "127.0.0.1".into();
        match form.build_config().forward {
            ForwardSpec::Remote { bind_addr, remote_port, target_port, .. } => {
                assert_eq!(bind_addr, "0.0.0.0");
                assert_eq!(remote_port, 2222);
                assert_eq!(target_port, 80);
            }
            _ => panic!("应为 Remote"),
        }
    }

    #[test]
    fn remote_wildcard_backfills_as_nat() {
        let mut cfg = TunnelConfig {
            id: "id-nat".into(),
            name: "穿透".into(),
            ssh_host: "host.example".into(),
            ssh_port: 22,
            ssh_user: "root".into(),
            ssh_key: None,
            ssh_password: None,
            forward: ForwardSpec::Remote {
                bind_addr: "0.0.0.0".into(),
                remote_port: 2222,
                target_host: "127.0.0.1".into(),
                target_port: 80,
            },
            auto_reconnect: true,
            enabled: false,
        };
        assert_eq!(FormState::from_config(&cfg).kind, Kind::Nat);
        cfg.forward = ForwardSpec::Remote {
            bind_addr: "127.0.0.1".into(),
            remote_port: 2222,
            target_host: "127.0.0.1".into(),
            target_port: 80,
        };
        assert_eq!(FormState::from_config(&cfg).kind, Kind::Remote);
    }
}