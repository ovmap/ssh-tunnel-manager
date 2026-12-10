//! 系统托盘：专用线程跑 Win32 消息泵，菜单/双击事件转成 TrayCommand 发给 UI。
//! 创建失败不致命（返回 None），程序照常以前台 TUI 运行。

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread::JoinHandle;
use std::time::Duration;

/// 托盘线程 tid 与"文案需刷新"标记：MenuItem 内部是 Rc，只能在托盘线程上改文本。
static TRAY_TID: AtomicU32 = AtomicU32::new(0);
static TEXTS_DIRTY: AtomicBool = AtomicBool::new(false);

/// UI 切换语言时调用：置脏标记并投递线程消息唤醒消息泵，由托盘线程自行刷新文本。
pub fn refresh_texts() {
    #[cfg(windows)]
    {
        let tid = TRAY_TID.load(Ordering::Relaxed);
        if tid != 0 {
            TEXTS_DIRTY.store(true, Ordering::Relaxed);
            unsafe {
                use windows_sys::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_APP};
                PostThreadMessageW(tid, WM_APP + 1, 0, 0);
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    Show,
    Quit,
}

pub struct TrayHandle {
    tid: u32,
    thread: Option<JoinHandle<()>>,
}

impl TrayHandle {
    /// 通知消息泵退出并回收线程。
    pub fn stop(&mut self) {
        #[cfg(windows)]
        unsafe {
            use windows_sys::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_QUIT};
            PostThreadMessageW(self.tid, WM_QUIT, 0, 0);
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// 32×32 程序生成图标：蓝底白色双向箭头（⇄），免外部资源文件。
fn make_icon() -> Result<tray_icon::Icon, tray_icon::BadIcon> {
    const N: usize = 32;
    let mut px = vec![0u8; N * N * 4];
    for y in 0..N {
        for x in 0..N {
            let i = (y * N + x) * 4;
            let mut rgb = [24u8, 92, 200]; // 蓝底
            // 上箭头（向右）：杆 y=10..13，头 x=22..27
            let top_bar = (10..14).contains(&y) && (5..24).contains(&x);
            let top_head = (7..17).contains(&y) && (22..28).contains(&x)
                && (x as i32 - 22) >= (y as i32 - 12).abs() - 1;
            // 下箭头（向左）：杆 y=19..22，头 x=4..9
            let bot_bar = (19..23).contains(&y) && (8..27).contains(&x);
            let bot_head = (16..26).contains(&y) && (4..10).contains(&x)
                && (9 - x as i32) >= (y as i32 - 21).abs() - 1;
            if top_bar || top_head || bot_bar || bot_head {
                rgb = [255, 255, 255];
            }
            px[i..i + 4].copy_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
        }
    }
    tray_icon::Icon::from_rgba(px, N as u32, N as u32)
}

pub fn spawn() -> (Receiver<TrayCommand>, Option<TrayHandle>) {
    let (tx, rx) = mpsc::channel::<TrayCommand>();
    let (ready_tx, ready_rx) = mpsc::channel::<Option<u32>>();

    let thread = std::thread::spawn(move || {
        #[cfg(windows)]
        {
            use tray_icon::menu::{Menu, MenuEvent, MenuItem};
            use tray_icon::{TrayIconBuilder, TrayIconEvent};
            use windows_sys::Win32::System::Threading::GetCurrentThreadId;
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                DispatchMessageW, GetMessageW, TranslateMessage, MSG,
            };

            let tid = unsafe { GetCurrentThreadId() };
            TRAY_TID.store(tid, Ordering::Relaxed);
            let menu = Menu::new();
            let show_item = MenuItem::new(crate::i18n::tr("显示主界面"), true, None);
            let quit_item = MenuItem::new(crate::i18n::tr("退出"), true, None);
            let show_id = show_item.id().clone();
            let quit_id = quit_item.id().clone();
            let built = (|| -> anyhow::Result<tray_icon::TrayIcon> {
                menu.append(&show_item)?;
                menu.append(&quit_item)?;
                // 优先用 SVG 渲染的图标（仅 GUI 版带 resvg），失败回退程序生成图标
                #[cfg(feature = "gui")]
                let svg_icon = crate::icon::tray_icon();
                #[cfg(not(feature = "gui"))]
                let svg_icon: Option<tray_icon::Icon> = None;
                let icon = match svg_icon {
                    Some(i) => i,
                    None => make_icon()?,
                };
                Ok(TrayIconBuilder::new()
                    .with_tooltip(crate::i18n::tr("SSH 隧道管理器"))
                    .with_icon(icon)
                    .with_menu(Box::new(menu))
                    .build()?)
            })();
            let tray = match built {
                Ok(t) => t,
                Err(_) => {
                    let _ = ready_tx.send(None);
                    return;
                }
            };
            let _ = ready_tx.send(Some(tid));

            let menu_rx = MenuEvent::receiver();
            let tray_rx = TrayIconEvent::receiver();
            let mut msg: MSG = unsafe { std::mem::zeroed() };
            loop {
                // GetMessageW 阻塞等待窗口/线程消息；<=0 表示 WM_QUIT 或出错
                let r = unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) };
                if r <= 0 {
                    break;
                }
                unsafe {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                // 语言切换：在本线程刷新菜单与 tooltip 文本
                if TEXTS_DIRTY.swap(false, Ordering::Relaxed) {
                    show_item.set_text(crate::i18n::tr("显示主界面"));
                    quit_item.set_text(crate::i18n::tr("退出"));
                    let _ = tray.set_tooltip(Some(crate::i18n::tr("SSH 隧道管理器")));
                }
                let mut quit = false;
                while let Ok(ev) = menu_rx.try_recv() {
                    if ev.id == show_id {
                        let _ = tx.send(TrayCommand::Show);
                    } else if ev.id == quit_id {
                        let _ = tx.send(TrayCommand::Quit);
                        quit = true;
                    }
                }
                while let Ok(ev) = tray_rx.try_recv() {
                    if matches!(ev, TrayIconEvent::DoubleClick { .. }) {
                        let _ = tx.send(TrayCommand::Show);
                    }
                }
                if quit {
                    break;
                }
            }
            TRAY_TID.store(0, Ordering::Relaxed);
            // tray 在此 drop，托盘图标随之移除
        }
        #[cfg(not(windows))]
        {
            let _ = ready_tx.send(None);
            let _ = tx;
        }
    });

    match ready_rx.recv_timeout(Duration::from_secs(3)) {
        Ok(Some(tid)) => (
            rx,
            Some(TrayHandle {
                tid,
                thread: Some(thread),
            }),
        ),
        _ => (rx, None),
    }
}
