//! 新建/编辑隧道的表单数据模型（与 UI 框架无关，GUI/TUI 共用）。
//! 纯 String 字段 + 类型枚举；保存时校验并经 DPAPI 加密口令。

use crate::config::{ForwardSpec, TunnelConfig};
use crate::i18n::tr;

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

/// 端口输入过滤：只留 ASCII 数字，最多 5 位。
pub fn sanitize_port(s: &mut String) {
    s.retain(|c| c.is_ascii_digit());
    s.truncate(5);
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
