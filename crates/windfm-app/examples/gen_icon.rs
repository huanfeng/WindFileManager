//! 从 `assets/brand.svg` 重新生成 `assets/windfm.ico`。
//!
//! ```text
//! cargo run -p windfm-app --example gen_icon
//! ```
//!
//! 为什么要有这一步：PE 里嵌的图标资源（快捷方式、固定到任务栏、资源管理器里看
//! exe 本身）只认 `.ico`，而窗口运行期的图标走的是同一份 SVG 现场光栅。两条路
//! 若各自维护素材，迟早对不上——图标改了却只改一半，还极难发现。所以 SVG 是唯一
//! 真源、`.ico` 是它的产物，改完 SVG 跑一次这个例子即可。
//!
//! 走的是与运行期**同一条**光栅化通路（`Image::from_svg_bytes` → `to_rgba`），
//! 两边像素因此逐点一致。

use std::path::Path;

use windui::render::image::Image;

/// 与 `svg_icons::BRAND_SVG` 同一份素材。例子不能 `use` 纯二进制 crate 的模块，
/// 故两边各自 `include_str!` 同一个文件——素材只有一份，不存在抄岔的可能。
const BRAND_SVG: &str = include_str!("../assets/brand.svg");

/// 要烘进 `.ico` 的边长。
///
/// 小档给任务栏与列表视图，大档给资源管理器的大图标与固定磁贴；256 那档是 Vista
/// 起的「超大图标」，缺了它在大图标视图下系统会拿 48 拉伸，糊得很明显。
const SIZES: [u32; 9] = [16, 20, 24, 32, 40, 48, 64, 128, 256];

fn main() {
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/windfm.ico");
    let mut dir = ico::IconDir::new(ico::ResourceType::Icon);
    for px in SIZES {
        let img = Image::from_svg_bytes(BRAND_SVG.as_bytes(), Some(px))
            .unwrap_or_else(|e| panic!("光栅化 {px}px 失败: {e:?}"));
        assert_eq!(
            (img.width(), img.height()),
            (px, px),
            "{px}px 档光栅出来不是正方形，ICO 会被系统判为损坏"
        );
        let icon = ico::IconImage::from_rgba_data(px, px, img.to_rgba());
        dir.add_entry(
            ico::IconDirEntry::encode(&icon).unwrap_or_else(|e| panic!("{px}px 编码失败: {e}")),
        );
    }
    let f = std::fs::File::create(&out).expect("创建 .ico 失败");
    dir.write(std::io::BufWriter::new(f)).expect("写 .ico 失败");
    println!("已生成 {}（{} 档尺寸）", out.display(), SIZES.len());
}
