//! 新建/编辑隧道对话框（egui 渲染层）。数据模型见 crate::form。
//! 端口输入只收数字（最多 5 位），密钥路径支持原生"打开文件"对话框选择。

use std::sync::mpsc::Sender;

use eframe::egui;

use crate::config::TunnelConfig;
use crate::form::{sanitize_port, FormState, Kind, TestState};
use crate::i18n::{tr, tr_error, trf};

pub enum FormAction {
    None,
    Cancel,
    Save(TunnelConfig),
}

/// 认证失败时弹出的凭据补充框：只含密码/密钥，不进编辑对话框。
/// tunnel_id 为 None 表示来自编辑表单的"测试连接"，确认后回填表单并重测。
pub struct AuthPrompt {
    pub tunnel_id: Option<String>,
    pub tunnel_name: String,
    pub key: String,
    pub password: String,
}

pub enum AuthAction {
    None,
    Cancel,
    Submit,
}

impl AuthPrompt {
    pub fn render(&mut self, ctx: &egui::Context, browse_tx: &Sender<String>) -> AuthAction {
        let mut action = AuthAction::None;
        let for_form = self.tunnel_id.is_none();
        egui::Window::new(tr("输入 SSH 凭据"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_min_width(380.0);
                let msg = if for_form {
                    tr("认证失败，请输入密码或密钥").to_string()
                } else {
                    trf(
                        "隧道「{}」认证失败，请输入密码或密钥后重试。",
                        &[&self.tunnel_name],
                    )
                };
                ui.colored_label(egui::Color32::from_rgb(230, 80, 80), msg);
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(tr("SSH 密码"));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.password)
                            .password(true)
                            .desired_width(260.0),
                    );
                });
                ui.horizontal(|ui| {
                    ui.label(tr("密钥路径 (可空)"));
                    ui.add(egui::TextEdit::singleline(&mut self.key).desired_width(260.0));
                    if ui.button(tr("浏览...")).clicked() {
                        // 原生对话框阻塞，放线程里避免卡死 UI
                        let cur = self.key.clone();
                        let tx = browse_tx.clone();
                        std::thread::spawn(move || {
                            if let Some(p) = crate::platform_win::pick_file(&cur) {
                                let _ = tx.send(p);
                            }
                        });
                    }
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let btn = if for_form { tr("重新测试") } else { tr("连接") };
                    if ui.button(btn).clicked() {
                        action = AuthAction::Submit;
                    }
                    if ui.button(tr("取消")).clicked() {
                        action = AuthAction::Cancel;
                    }
                });
            });
        action
    }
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
    /// 后台线程 + 独立 tokio 运行时执行连接测试，避免卡死 UI。
    pub fn start_test(&mut self, test_tx: &Sender<Result<(), String>>) {
        let Some(cfg) = self.to_config() else {
            return;
        };
        self.test_state = Some(TestState::Testing);
        let tx = test_tx.clone();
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
                .block_on(crate::ssh::connect_and_auth(&cfg, None, disc_tx))
                .map(|_| ());
            let _ = tx.send(result);
        });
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
                        self.start_test(test_tx);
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
