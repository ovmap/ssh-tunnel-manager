//! Windows 平台层：单实例锁、原生文件选择对话框、提示框。
//! 非 Windows 平台为空实现，保证跨平台可编译。

#[cfg(windows)]
mod imp {
    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// 单实例锁：命名 Mutex 已存在则返回 false。
    /// 句柄进程级持有、故意不关闭，进程退出（含崩溃）时 OS 自动释放。
    pub fn acquire_single_instance() -> bool {
        use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
        use windows_sys::Win32::System::Threading::CreateMutexW;
        let name = wide("Local\\ssh-tunnel-manager-singleton");
        unsafe {
            let h = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
            if h.is_null() {
                // 创建失败（极少见）不阻塞启动
                return true;
            }
            GetLastError() != ERROR_ALREADY_EXISTS
        }
    }

    /// 模态提示框（单实例冲突时告知用户）。
    pub fn show_message(text: &str) {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            MessageBoxW, MB_ICONINFORMATION, MB_OK,
        };
        let t = wide(text);
        let title = wide("SSH Tunnel Manager");
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                t.as_ptr(),
                title.as_ptr(),
                MB_OK | MB_ICONINFORMATION,
            );
        }
    }

    /// 原生"打开文件"对话框（选择 SSH 私钥）。取消返回 None。
    /// 模态对话框自带消息循环会阻塞调用线程，GUI 里放独立线程调用。
    pub fn pick_file(current: &str) -> Option<String> {
        use windows_sys::Win32::UI::Controls::Dialogs::{
            GetOpenFileNameW, OPENFILENAMEW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR,
            OFN_PATHMUSTEXIST,
        };
        let mut buf = vec![0u16; 4096];
        // 预填当前路径，对话框直接定位到已选文件
        for (i, u) in current.encode_utf16().take(4095).enumerate() {
            buf[i] = u;
        }
        // wide() 末尾补 0，恰好形成过滤器要求的双 NUL 结尾
        let filter = wide("所有文件 (*.*)\0*.*\0");
        let title = wide("选择 SSH 私钥文件");
        let initial_dir = std::env::var_os("USERPROFILE")
            .map(|p| std::path::PathBuf::from(p).join(".ssh"))
            .filter(|p| p.is_dir())
            .map(|p| wide(&p.to_string_lossy()));
        unsafe {
            let mut ofn: OPENFILENAMEW = std::mem::zeroed();
            ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
            ofn.lpstrFilter = filter.as_ptr() as _;
            ofn.lpstrFile = buf.as_mut_ptr();
            ofn.nMaxFile = buf.len() as u32;
            ofn.lpstrTitle = title.as_ptr() as _;
            ofn.lpstrInitialDir = initial_dir
                .as_ref()
                .map(|v| v.as_ptr() as _)
                .unwrap_or(std::ptr::null_mut());
            ofn.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
            if GetOpenFileNameW(&mut ofn) == 0 {
                return None;
            }
            let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            Some(String::from_utf16_lossy(&buf[..end]))
        }
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn acquire_single_instance() -> bool {
        true
    }
    pub fn show_message(_text: &str) {}
    pub fn pick_file(_current: &str) -> Option<String> {
        None
    }
}

pub use imp::*;
