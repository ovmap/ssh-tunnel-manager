//! 隧道配置数据模型与 tunnels.json 持久化（tmp+rename 原子写）。

use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::i18n::{tr, trf};

/// 转发类型：对应 ssh 的 -L / -R / -D。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum ForwardSpec {
    /// -L 本地转发：本地 bind:listen_port -> target_host:target_port（target 由服务端解析）
    Local {
        bind_addr: String,
        listen_port: u16,
        target_host: String,
        target_port: u16,
    },
    /// -R 远程转发：服务端 bind:remote_port -> target_host:target_port（target 由本机解析）
    Remote {
        bind_addr: String,
        remote_port: u16,
        target_host: String,
        target_port: u16,
    },
    /// -D 动态转发：本地 SOCKS4/5 代理
    Dynamic {
        bind_addr: String,
        listen_port: u16,
    },
}

impl ForwardSpec {
    /// 列表徽章：L / R / D
    pub fn badge(&self) -> &'static str {
        match self {
            ForwardSpec::Local { .. } => "L",
            ForwardSpec::Remote { .. } => "R",
            ForwardSpec::Dynamic { .. } => "D",
        }
    }

    pub fn kind_name(&self) -> &'static str {
        tr(match self {
            ForwardSpec::Local { .. } => "本地转发 (-L)",
            ForwardSpec::Remote { .. } => "远程转发 (-R)",
            ForwardSpec::Dynamic { .. } => "动态 SOCKS (-D)",
        })
    }

    /// 人类可读摘要（详情页/列表用）
    pub fn summary(&self) -> String {
        match self {
            ForwardSpec::Local {
                bind_addr,
                listen_port,
                target_host,
                target_port,
            } => trf(
                "本地 {}:{} -> {}:{} (经服务器)",
                &[
                    bind_addr.as_str(),
                    &listen_port.to_string(),
                    target_host.as_str(),
                    &target_port.to_string(),
                ],
            ),
            ForwardSpec::Remote {
                bind_addr,
                remote_port,
                target_host,
                target_port,
            } => trf(
                "服务器 {}:{} -> 本机侧 {}:{}",
                &[
                    bind_addr.as_str(),
                    &remote_port.to_string(),
                    target_host.as_str(),
                    &target_port.to_string(),
                ],
            ),
            ForwardSpec::Dynamic {
                bind_addr,
                listen_port,
            } => trf(
                "SOCKS 代理 {}:{}",
                &[bind_addr.as_str(), &listen_port.to_string()],
            ),
        }
    }
}

/// 一条隧道配置。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TunnelConfig {
    pub id: String,
    pub name: String,
    pub ssh_host: String,
    pub ssh_port: u16,
    pub ssh_user: String,
    /// None => 使用 ~/.ssh 默认密钥 / ssh-agent
    #[serde(default)]
    pub ssh_key: Option<String>,
    /// 加密后的 SSH 口令（DPAPI 十六进制密文）；None => 无口令。
    #[serde(default)]
    pub ssh_password: Option<String>,
    pub forward: ForwardSpec,
    pub auto_reconnect: bool,
    /// 程序启动时自动开启
    pub enabled: bool,
}

impl TunnelConfig {
    /// 复制隧道：沿用全部参数，新 id、名称加副本后缀。
    /// enabled 置 false，避免副本带着原端口在下次启动时自动开启造成冲突。
    pub fn duplicated(&self) -> TunnelConfig {
        let mut c = self.clone();
        c.id = uuid::Uuid::new_v4().to_string();
        c.name = trf("{} (副本)", &[&self.name]);
        c.enabled = false;
        c
    }

    /// 保存前校验，返回第一条错误。
    pub fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty() {
            return Err(tr("名称不能为空").into());
        }
        if self.ssh_host.trim().is_empty() {
            return Err(tr("SSH 服务器地址不能为空").into());
        }
        if self.ssh_user.trim().is_empty() {
            return Err(tr("SSH 用户名不能为空").into());
        }
        if self.ssh_port == 0 {
            return Err(tr("SSH 端口不能为 0").into());
        }
        match &self.forward {
            ForwardSpec::Local {
                bind_addr,
                listen_port,
                target_host,
                target_port,
            } => {
                if bind_addr.trim().is_empty() {
                    return Err(tr("监听地址不能为空").into());
                }
                if *listen_port == 0 {
                    return Err(tr("本地监听端口不能为 0").into());
                }
                if target_host.trim().is_empty() {
                    return Err(tr("目标主机不能为空").into());
                }
                if *target_port == 0 {
                    return Err(tr("目标端口不能为 0").into());
                }
            }
            ForwardSpec::Remote {
                bind_addr,
                remote_port,
                target_host,
                target_port,
            } => {
                if bind_addr.trim().is_empty() {
                    return Err(tr("远程绑定地址不能为空").into());
                }
                if *remote_port == 0 {
                    return Err(tr("远程端口不能为 0").into());
                }
                if target_host.trim().is_empty() {
                    return Err(tr("目标主机不能为空").into());
                }
                if *target_port == 0 {
                    return Err(tr("目标端口不能为 0").into());
                }
            }
            ForwardSpec::Dynamic {
                bind_addr,
                listen_port,
            } => {
                if bind_addr.trim().is_empty() {
                    return Err(tr("监听地址不能为空").into());
                }
                if *listen_port == 0 {
                    return Err(tr("SOCKS 监听端口不能为 0").into());
                }
            }
        }
        Ok(())
    }
}

fn default_lang() -> String {
    "zh".into()
}

/// tunnels.json 顶层结构。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfigFile {
    pub version: u32,
    /// 界面语言："zh" / "en"（旧配置文件缺省为 zh）
    #[serde(default = "default_lang")]
    pub language: String,
    pub tunnels: Vec<TunnelConfig>,
}

impl Default for ConfigFile {
    fn default() -> Self {
        ConfigFile {
            version: 1,
            language: default_lang(),
            tunnels: Vec::new(),
        }
    }
}

impl ConfigFile {
    /// 文件不存在 => 空配置；解析失败 => Err（由调用方决定降级策略）。
    pub fn load(path: &Path) -> Result<ConfigFile> {
        if !path.exists() {
            return Ok(ConfigFile::default());
        }
        let text =
            fs::read_to_string(path).with_context(|| format!("读取配置失败: {}", path.display()))?;
        let cfg: ConfigFile = serde_json::from_str(&text)
            .with_context(|| format!("解析配置失败: {}", path.display()))?;
        Ok(cfg)
    }

    /// tmp + rename 原子写，避免长期运行中掉电/崩溃损坏配置。
    pub fn save(&self, path: &Path) -> Result<()> {
        let tmp = path.with_extension("json.tmp");
        let text = serde_json::to_string_pretty(self)?;
        fs::write(&tmp, text).with_context(|| format!("写入临时配置失败: {}", tmp.display()))?;
        fs::rename(&tmp, path).with_context(|| format!("替换配置失败: {}", path.display()))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(kind: ForwardSpec) -> TunnelConfig {
        TunnelConfig {
            id: "test-id".into(),
            name: "测试隧道".into(),
            ssh_host: "1.2.3.4".into(),
            ssh_port: 2222,
            ssh_user: "root".into(),
            ssh_key: Some("C:\\keys\\id_ed25519".into()),
            ssh_password: None,
            forward: kind,
            auto_reconnect: true,
            enabled: false,
        }
    }

    #[test]
    fn serde_roundtrip_all_kinds() {
        let file = ConfigFile {
            version: 1,
            language: "zh".into(),
            tunnels: vec![
                sample(ForwardSpec::Local {
                    bind_addr: "127.0.0.1".into(),
                    listen_port: 8080,
                    target_host: "10.0.0.5".into(),
                    target_port: 80,
                }),
                sample(ForwardSpec::Remote {
                    bind_addr: "0.0.0.0".into(),
                    remote_port: 2222,
                    target_host: "127.0.0.1".into(),
                    target_port: 22,
                }),
                sample(ForwardSpec::Dynamic {
                    bind_addr: "127.0.0.1".into(),
                    listen_port: 1080,
                }),
            ],
        };
        let json = serde_json::to_string(&file).unwrap();
        let back: ConfigFile = serde_json::from_str(&json).unwrap();
        assert_eq!(file, back);
        // internally-tagged 格式检查
        assert!(json.contains("\"kind\":\"Local\""));
        assert!(json.contains("\"kind\":\"Remote\""));
        assert!(json.contains("\"kind\":\"Dynamic\""));
    }

    #[test]
    fn validate_rejects_bad_input() {
        let mut c = sample(ForwardSpec::Dynamic {
            bind_addr: "127.0.0.1".into(),
            listen_port: 1080,
        });
        assert!(c.validate().is_ok());
        c.name = "  ".into();
        assert!(c.validate().is_err());
        c.name = "ok".into();
        c.forward = ForwardSpec::Dynamic {
            bind_addr: "127.0.0.1".into(),
            listen_port: 0,
        };
        assert!(c.validate().is_err());
    }

    #[test]
    fn duplicate_keeps_params_but_new_identity() {
        let mut cfg = sample(ForwardSpec::Local {
            bind_addr: "0.0.0.0".into(),
            listen_port: 8080,
            target_host: "db.internal".into(),
            target_port: 3306,
        });
        cfg.enabled = true;
        let copy = cfg.duplicated();
        assert_ne!(copy.id, cfg.id);
        assert_eq!(copy.name, "测试隧道 (副本)");
        assert!(!copy.enabled);
        assert_eq!(copy.forward, cfg.forward);
        assert_eq!(copy.ssh_host, cfg.ssh_host);
        assert_eq!(copy.ssh_port, cfg.ssh_port);
        assert_eq!(copy.ssh_key, cfg.ssh_key);
        assert_eq!(copy.auto_reconnect, cfg.auto_reconnect);
    }

    #[test]
    fn save_load_atomic_roundtrip() {
        let dir = std::env::temp_dir().join(format!("stm-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tunnels.json");
        let file = ConfigFile {
            version: 1,
            language: "zh".into(),
            tunnels: vec![sample(ForwardSpec::Dynamic {
                bind_addr: "127.0.0.1".into(),
                listen_port: 1080,
            })],
        };
        file.save(&path).unwrap();
        // 再保存一次覆盖（Windows rename 覆盖已存在目标）
        file.save(&path).unwrap();
        let back = ConfigFile::load(&path).unwrap();
        assert_eq!(file, back);
        assert!(!path.with_extension("json.tmp").exists());
        std::fs::remove_dir_all(&dir).ok();
    }
}
