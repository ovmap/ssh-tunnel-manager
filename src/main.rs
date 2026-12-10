//! 程序入口：组装 日志/配置/manager 线程/托盘/egui GUI，退出时统一清理。
#![cfg_attr(windows, windows_subsystem = "windows")]

use ssh_tunnel_manager::{config, events, i18n, icon, logger, manager, platform_win, tray, ui};

use std::sync::mpsc;
use std::time::{Duration, Instant};

use config::ConfigFile;
use eframe::egui;
use events::Command;
use logger::Logger;

/// 加载系统中文字体（eframe 内置字体不含 CJK）。
/// skrifa 支持 ttc 集合（取 index 0），按常见程度依次尝试。
fn load_cjk_font(ctx: &egui::Context) {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
    let fonts_dir = std::path::Path::new(&root).join("Fonts");
    for name in ["msyh.ttc", "msyh.ttf", "simhei.ttf", "deng.ttf", "simsun.ttc"] {
        if let Ok(bytes) = std::fs::read(fonts_dir.join(name)) {
            let mut defs = egui::FontDefinitions::default();
            defs.font_data
                .insert("cjk".into(), egui::FontData::from_owned(bytes).into());
            for fam in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                defs.families.entry(fam).or_default().insert(0, "cjk".into());
            }
            ctx.set_fonts(defs);
            return;
        }
    }
}

fn main() -> anyhow::Result<()> {
    // 配置与日志跟随 exe 所在目录，绿色便携
    let exe_dir = std::env::current_exe()?
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    let log = Logger::new(exe_dir.join("tunnel-rs.log"));
    let config_path = exe_dir.join("tunnels.json");
    let configs = match ConfigFile::load(&config_path) {
        Ok(f) => {
            // 语言先于托盘/界面初始化生效
            i18n::set_lang(if f.language == "en" { i18n::Lang::En } else { i18n::Lang::Zh });
            f.tunnels
        }
        Err(e) => {
            log.error(&format!("加载配置失败，使用空配置: {e}"));
            Vec::new()
        }
    };
    // 单实例：已有实例在运行则提示后退出（语言已随配置生效）
    if !platform_win::acquire_single_instance() {
        log.warn("检测到已有实例在运行，本实例退出");
        platform_win::show_message(&i18n::tr("SSH 隧道管理器已在运行，请勿重复启动。"));
        return Ok(());
    }
    log.info("SSH 隧道管理器 (Rust GUI) 启动");

    // windows 子系统下 panic 默认静默闪退：先写日志再 unwind，
    // 让渲染后端回退逻辑能接住崩溃并尝试下一个后端。
    {
        let plog = log.clone();
        std::panic::set_hook(Box::new(move |info| {
            plog.error(&format!("panic: {info}"));
        }));
    }

    let (cmd_tx, cmd_rx) = mpsc::channel();
    let (event_tx, event_rx) = mpsc::channel();
    let mgr_log = log.clone();
    let mgr = std::thread::spawn(move || {
        manager::run(cmd_rx, event_tx, mgr_log, manager::Options::default());
    });

    let (tray_rx, mut tray_handle) = tray::spawn();

    // 启动时开启的隧道
    for cfg in configs.iter().filter(|c| c.enabled) {
        let _ = cmd_tx.send(Command::Start(cfg.clone()));
    }

    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([900.0, 640.0])
        .with_min_inner_size([720.0, 480.0]);
    if let Some(rgba) = icon::render_rgba(128) {
        viewport = viewport.with_icon(std::sync::Arc::new(egui::IconData {
            rgba,
            width: 128,
            height: 128,
        }));
    }
    let ui_log = log.clone();
    let ui_cmd_tx = cmd_tx.clone();
    let title = i18n::tr("SSH 隧道管理器 - Windows 内网穿透");
    // 渲染后端随编译版本而定：gui-wgpu 版仅 wgpu（DX12/WARP，远程桌面/虚拟机可用），
    // gui-glow 版仅 glow（OpenGL，体积小）；两者都启用时 wgpu 失败自动回退 glow。
    // --renderer=glow|wgpu 或 STM_RENDERER 环境变量可强制指定（需版本包含该后端）。
    let forced = std::env::args()
        .find_map(|a| a.strip_prefix("--renderer=").map(str::to_string))
        .or_else(|| std::env::var("STM_RENDERER").ok());
    let candidates: Vec<eframe::Renderer> = match forced.as_deref() {
        #[cfg(feature = "gui-glow")]
        Some("glow") => vec![eframe::Renderer::Glow],
        #[cfg(feature = "gui-wgpu")]
        Some("wgpu") => vec![eframe::Renderer::Wgpu],
        Some(other) => {
            platform_win::show_message(&i18n::trf(
                "当前版本不包含渲染后端 {}，请移除 --renderer 参数或下载对应版本。",
                &[other],
            ));
            return Ok(());
        }
        None => {
            let mut v = Vec::new();
            #[cfg(feature = "gui-wgpu")]
            v.push(eframe::Renderer::Wgpu);
            #[cfg(feature = "gui-glow")]
            v.push(eframe::Renderer::Glow);
            v
        }
    };
    let mut pending = Some((configs, config_path, ui_log, ui_cmd_tx, event_rx, tray_rx));
    let mut outcome = None;
    for (i, renderer) in candidates.iter().enumerate() {
        log.info(&format!("GUI 渲染后端: {renderer}"));
        #[allow(unused_mut)]
        let mut options = eframe::NativeOptions {
            viewport: viewport.clone(),
            renderer: *renderer,
            ..Default::default()
        };
        #[cfg(feature = "gui-wgpu")]
        if *renderer == eframe::Renderer::Wgpu {
            // 虚拟机/远程桌面里损坏的 Vulkan ICD 是 wgpu panic 的常见来源；
            // Windows 上限定 DX12（含 WARP 软件适配器，无显卡也可用）。
            if let eframe::egui_wgpu::WgpuSetup::CreateNew(setup) =
                &mut options.wgpu_options.wgpu_setup
            {
                setup.instance_descriptor.backends = eframe::egui_wgpu::wgpu::Backends::DX12;
            }
        }
        let last = i + 1 == candidates.len();
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            eframe::run_native(
                &title,
                options,
                Box::new(|cc| {
                    let (configs, config_path, ui_log, ui_cmd_tx, event_rx, tray_rx) =
                        pending.take().expect("creator 只应被调用一次");
                    load_cjk_font(&cc.egui_ctx);
                    let mut app =
                        ui::App::new(configs, config_path, ui_log, ui_cmd_tx, event_rx, tray_rx);
                    app.spawn_tray_bridge(cc.egui_ctx.clone());
                    Ok(Box::new(app))
                }),
            )
        }));
        match caught {
            Ok(Ok(())) => {
                outcome = Some(Ok(()));
                break;
            }
            Ok(Err(e)) => {
                log.error(&format!("渲染后端 {renderer} 失败: {e}"));
                if last {
                    outcome = Some(Err(e));
                }
            }
            Err(_) => {
                // panic 详情已由 panic hook 写入日志
                log.error(&format!("渲染后端 {renderer} 发生 panic"));
                if last {
                    platform_win::show_message(&i18n::tr(
                        "所有渲染后端均启动失败，详见 exe 旁 tunnel-rs.log。",
                    ));
                    std::process::exit(1);
                }
            }
        }
    }
    let result = outcome.expect("至少有一个渲染后端候选");

    // 退出清理：停 manager（终止全部隧道任务）-> 收托盘
    let _ = cmd_tx.send(Command::Shutdown);
    let deadline = Instant::now() + Duration::from_secs(3);
    while !mgr.is_finished() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    if let Some(t) = tray_handle.as_mut() {
        t.stop();
    }
    log.info("程序退出");
    result.map_err(|e| anyhow::anyhow!("GUI 运行失败: {e}"))?;
    Ok(())
}