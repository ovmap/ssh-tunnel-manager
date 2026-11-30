//! 新建/编辑隧道对话框（egui 版）：纯 String 字段 + 类型单选。
//! 端口输入只收数字（最多 5 位），密钥路径支持原生"打开文件"对话框选择。

use std::sync::mpsc::Sender;

use eframe::egui;

use crate::config::{ForwardSpec, TunnelConfig};
use crate::i18n::tr;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Local,
    Remote,
    Dynamic,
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

fn port_edit(ui: &mut egui::Ui, v: &mut String) {
    let r = ui.add(egui::TextEdit::singleline(v).desired_width(80.0));
    if r.changed() {
        sanitize_port(v);
    }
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
            bind_addr: "127.0.0.1".into(),
            listen_port: "8080".into(),
            remote_port: "2222".into(),
            target_host: "127.0.0.1".into(),
            target_port: "80".into(),
            auto_reconnect: true,
            enabled: false,
            error: None,
        }
    }

    pub fn from_config(cfg: &TunnelConfig) -> FormState {
        let mut f = FormState {
            editing_id: Some(cfg.id.clone()),
            kind: Kind::Local,
            name: cfg.name.clone(),
            ssh_host: cfg.ssh_host.clone(),
            ssh_port: cfg.ssh_port.to_string(),
            ssh_user: cfg.ssh_user.clone(),
            ssh_key: cfg.ssh_key.clone().unwrap_or_default(),
            bind_addr: String::new(),
            listen_port: String::new(),
            remote_port: String::new(),
            target_host: String::new(),
            target_port: String::new(),
            auto_reconnect: cfg.auto_reconnect,
            enabled: cfg.enabled,
            error: None,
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
                f.kind = Kind::Remote;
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
            Kind::Remote => ForwardSpec::Remote {
                bind_addr: self.bind_addr.trim().to_string(),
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
            forward,
            auto_reconnect: self.auto_reconnect,
            enabled: self.enabled,
        }
    }

    /// 校验通过返回配置，失败把错误写进 self.error。
    pub fn to_config(&mut self) -> Option<TunnelConfig> {
        let cfg = self.build_config();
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

    /// 居中模态对话框。browse_tx 用于把"浏览"线程选出的密钥路径回传。
    pub fn render(&mut self, ctx: &egui::Context, browse_tx: &Sender<String>) -> FormAction {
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
                ui.set_min_width(460.0);
                ui.horizontal(|ui| {
                    ui.label(tr("转发类型:"));
                    ui.radio_value(&mut self.kind, Kind::Local, tr("本地 (-L)"));
                    ui.radio_value(&mut self.kind, Kind::Remote, tr("远程 (-R)"));
                    ui.radio_value(&mut self.kind, Kind::Dynamic, tr("SOCKS (-D)"));
                });
                ui.separator();
                egui::Grid::new("tunnel_form")
                    .num_columns(2)
                    .spacing([12.0, 6.0])
                    .show(ui, |ui| {
                        ui.label(tr("名称"));
                        ui.text_edit_singleline(&mut self.name);
                        ui.end_row();
                        ui.label(tr("SSH 服务器"));
                        ui.text_edit_singleline(&mut self.ssh_host);
                        ui.end_row();
                        ui.label(tr("SSH 端口"));
                        port_edit(ui, &mut self.ssh_port);
                        ui.end_row();
                        ui.label(tr("SSH 用户"));
                        ui.text_edit_singleline(&mut self.ssh_user);
                        ui.end_row();
                        ui.label(tr("密钥路径 (可空)"));
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut self.ssh_key)
                                    .desired_width(280.0)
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
                        ui.end_row();

                        match self.kind {
                            Kind::Local => {
                                ui.label(tr("本地监听地址"));
                                ui.text_edit_singleline(&mut self.bind_addr);
                                ui.end_row();
                                ui.label(tr("本地监听端口"));
                                port_edit(ui, &mut self.listen_port);
                                ui.end_row();
                                ui.label(tr("目标主机"));
                                ui.text_edit_singleline(&mut self.target_host);
                                ui.end_row();
                                ui.label(tr("目标端口"));
                                port_edit(ui, &mut self.target_port);
                                ui.end_row();
                            }
                            Kind::Remote => {
                                ui.label(tr("远程绑定地址"));
                                ui.text_edit_singleline(&mut self.bind_addr);
                                ui.end_row();
                                ui.label(tr("远程端口"));
                                port_edit(ui, &mut self.remote_port);
                                ui.end_row();
                                ui.label(tr("目标主机"));
                                ui.text_edit_singleline(&mut self.target_host);
                                ui.end_row();
                                ui.label(tr("目标端口"));
                                port_edit(ui, &mut self.target_port);
                                ui.end_row();
                            }
                            Kind::Dynamic => {
                                ui.label(tr("监听地址"));
                                ui.text_edit_singleline(&mut self.bind_addr);
                                ui.end_row();
                                ui.label(tr("监听端口"));
                                port_edit(ui, &mut self.listen_port);
                                ui.end_row();
                            }
                        }
                    });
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
                    if ui.button(tr("取消")).clicked() {
                        action = FormAction::Cancel;
                    }
                    ui.weak(tr("Esc 取消"));
                });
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
}