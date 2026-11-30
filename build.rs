//! Windows 构建时把 icon.ico 嵌入 exe 资源（资源管理器/任务栏显示的文件图标）。
//! icon.ico 由 cargo run --release --example make_ico 生成。

fn main() {
    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=icon.ico");
        let mut res = winresource::WindowsResource::new();
        res.set_icon("icon.ico");
        res.compile().expect("嵌入 exe 图标失败");
    }
}
