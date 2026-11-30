//! 生成 exe 内嵌图标：cargo run --release --example make_ico
//! 从内嵌 SVG（src/icon.rs）渲染多尺寸位图，写成项目根目录 icon.ico（BMP 条目，兼容性最好）。

#[path = "../src/icon.rs"]
#[allow(dead_code)] // 只用 render_rgba，tray_icon 供主程序使用
mod icon;

fn main() {
    let sizes: [u32; 7] = [16, 24, 32, 48, 64, 128, 256];
    let mut images: Vec<(u32, Vec<u8>)> = Vec::new();
    for &n in &sizes {
        let rgba = icon::render_rgba(n).expect("SVG 渲染失败");
        images.push((n, to_dib(&rgba, n)));
    }

    let mut out = Vec::new();
    // ICONDIR：保留字 0 + 类型 1(图标) + 条目数
    out.extend_from_slice(&[0, 0, 1, 0]);
    out.extend_from_slice(&(images.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * images.len() as u32;
    for (n, dib) in &images {
        let b = if *n >= 256 { 0u8 } else { *n as u8 }; // 256 记为 0
        out.extend_from_slice(&[b, b, 0, 0]);
        out.extend_from_slice(&1u16.to_le_bytes()); // planes
        out.extend_from_slice(&32u16.to_le_bytes()); // bpp
        out.extend_from_slice(&(dib.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += dib.len() as u32;
    }
    for (_, dib) in &images {
        out.extend_from_slice(dib);
    }
    std::fs::write("icon.ico", &out).expect("写 icon.ico 失败");
    println!("已生成 icon.ico（{} 字节，{} 个尺寸）", out.len(), images.len());
}

/// RGBA -> ICO 的 BMP 条目：BITMAPINFOHEADER(高度×2) + 底向上 BGRA + 全 0 AND 掩码
fn to_dib(rgba: &[u8], n: u32) -> Vec<u8> {
    let mut v = Vec::new();
    v.extend_from_slice(&40u32.to_le_bytes()); // header 大小
    v.extend_from_slice(&n.to_le_bytes()); // 宽
    v.extend_from_slice(&(n * 2).to_le_bytes()); // 高（XOR+AND 两倍）
    v.extend_from_slice(&1u16.to_le_bytes()); // planes
    v.extend_from_slice(&32u16.to_le_bytes()); // bpp
    v.extend_from_slice(&[0u8; 20]); // BI_RGB + 其余字段置 0
    for y in (0..n).rev() {
        for x in 0..n {
            let i = ((y * n + x) * 4) as usize;
            v.extend_from_slice(&[rgba[i + 2], rgba[i + 1], rgba[i], rgba[i + 3]]);
        }
    }
    // AND 掩码全 0（32bpp 用 alpha 通道），每行按 32 位对齐
    let row = ((n + 31) / 32) * 4;
    v.resize(v.len() + (row * n) as usize, 0);
    v
}
