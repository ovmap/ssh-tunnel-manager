//! 应用图标：内嵌 SVG 源码，用 resvg 栅格化。
//! 原 SVG 填充近黑，替换为白色后合成到蓝色圆角底上（与托盘旧图标配色一致）。

const SVG: &str = r##"<?xml version="1.0" standalone="no"?><!DOCTYPE svg PUBLIC "-//W3C//DTD SVG 1.1//EN" "http://www.w3.org/Graphics/SVG/1.1/DTD/svg11.dtd"><svg t="1795676975003" class="icon" viewBox="0 0 1024 1024" version="1.1" xmlns="http://www.w3.org/2000/svg" p-id="8289" data-spm-anchor-id="a313x.search_index.0.i2.7df23a81g9bzqH" xmlns:xlink="http://www.w3.org/1999/xlink" width="200" height="200"><path d="M359.3 899.8H99.5V124.2h259.8v144.4h35.6v-180h-331v846.7h330.9V764.5h-35.6v135.3zM629.2 88.7v180h35.6V124.2h259.8v775.6H664.7V764.5h-35.6v170.8H960V88.7H629.2z m135.9 473.5H236.5l113.3 131.3 26.9-23.2-62.6-72.5h451v-35.6zM241 461.8h528.6L656.3 330.5l-26.9 23.2 62.6 72.5H241v35.6z m45.5-283.4H172.2V214h114.3v-35.6z m569.9 0H732.9V214h123.4v-35.6zM284.5 815.1H174.3v35.6h110.2v-35.6z m569.8 0H735v35.6h119.3v-35.6z" fill="#231815" p-id="8290"></path></svg>"##;

/// 渲染 size×size 的 RGBA 图标（蓝底圆角 + 白色图形），失败返回 None。
pub fn render_rgba(size: u32) -> Option<Vec<u8>> {
    // 图形改白色，保证在蓝底上可见
    let svg = SVG.replace("#231815", "#ffffff");
    let tree = resvg::usvg::Tree::from_str(&svg, &resvg::usvg::Options::default()).ok()?;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(size, size)?;
    pixmap.fill(resvg::tiny_skia::Color::from_rgba8(24, 92, 200, 255));
    let s = size as f32 / tree.size().width().max(tree.size().height());
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(s, s),
        &mut pixmap.as_mut(),
    );

    // 圆角裁剪：角落按到圆心的距离做 1px 抗锯齿淡出
    let n = size as f32;
    let r = n * 0.22;
    let px = pixmap.data_mut();
    for y in 0..size {
        for x in 0..size {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;
            let dx = fx - fx.clamp(r, n - r);
            let dy = fy - fy.clamp(r, n - r);
            let d = (dx * dx + dy * dy).sqrt();
            let a = (r - d + 0.5).clamp(0.0, 1.0);
            if a < 1.0 {
                let i = ((y * size + x) * 4) as usize;
                for c in 0..4 {
                    px[i + c] = (px[i + c] as f32 * a) as u8;
                }
            }
        }
    }
    Some(px.to_vec())
}

/// 托盘图标（32×32），失败返回 None 由调用方回退。
pub fn tray_icon() -> Option<tray_icon::Icon> {
    let rgba = render_rgba(32)?;
    tray_icon::Icon::from_rgba(rgba, 32, 32).ok()
}
