//! 内嵌的单色线性图标（24×24 视框、2px 描边，Lucide 风格）。
//!
//! 图标是模板：SVG 里的颜色无意义，绘制前按主题文字色 / 强调色着色（`Image::tinted`）。
//! 位图按（名字, 颜色, 像素边长）缓存在线程局部表里——工具栏、驱动器栏、标签条每帧
//! 都要画它们，光栅化一次即可；换主题时颜色变了自然落到新键上，旧键留着无害（几十 KB）。

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use windui::geometry::Color;
use windui::render::image::Image;
use windui::ui::image::ImageContent;

macro_rules! icon {
    ($body:literal) => {
        concat!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\" fill=\"none\" ",
            "stroke=\"#000\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\">",
            $body,
            "</svg>"
        )
    };
}

/// 按名字取 SVG 文本。名字沿用 Lucide 的叫法，`toolbar.toml` 的 `icon` 字段直接写它。
pub fn svg(name: &str) -> Option<&'static str> {
    Some(match name {
        "arrow-left" => icon!("<path d=\"m12 19-7-7 7-7\"/><path d=\"M19 12H5\"/>"),
        "arrow-right" => icon!("<path d=\"M5 12h14\"/><path d=\"m12 5 7 7-7 7\"/>"),
        "arrow-up" => icon!("<path d=\"m5 12 7-7 7 7\"/><path d=\"M12 19V5\"/>"),
        "refresh-cw" => icon!(
            "<path d=\"M3 12a9 9 0 0 1 9-9 9.75 9.75 0 0 1 6.74 2.74L21 8\"/><path d=\"M21 3v5h-5\"/>\
             <path d=\"M21 12a9 9 0 0 1-9 9 9.75 9.75 0 0 1-6.74-2.74L3 16\"/><path d=\"M8 16H3v5\"/>"
        ),
        "home" => icon!(
            "<path d=\"M15 21v-8a1 1 0 0 0-1-1h-4a1 1 0 0 0-1 1v8\"/>\
             <path d=\"M3 10a2 2 0 0 1 .709-1.528l7-5.999a2 2 0 0 1 2.582 0l7 5.999A2 2 0 0 1 21 10v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z\"/>"
        ),
        "star" => icon!(
            "<path d=\"M11.525 2.295a.53.53 0 0 1 .95 0l2.31 4.679a2.123 2.123 0 0 0 1.595 1.16l5.166.756a.53.53 0 0 1 .294.904l-3.736 3.638a2.123 2.123 0 0 0-.611 1.878l.882 5.14a.53.53 0 0 1-.771.56l-4.618-2.428a2.122 2.122 0 0 0-1.973 0L6.396 21.01a.53.53 0 0 1-.77-.56l.881-5.139a2.122 2.122 0 0 0-.611-1.879L2.16 9.795a.53.53 0 0 1 .294-.906l5.165-.755a2.122 2.122 0 0 0 1.597-1.16z\"/>"
        ),
        "compass" => icon!(
            "<circle cx=\"12\" cy=\"12\" r=\"10\"/>\
             <path d=\"m16.24 7.76-2.12 6.36-6.36 2.12 2.12-6.36z\"/>"
        ),
        "eye" => icon!(
            "<path d=\"M2.062 12.348a1 1 0 0 1 0-.696 10.75 10.75 0 0 1 19.876 0 1 1 0 0 1 0 .696 10.75 10.75 0 0 1-19.876 0\"/>\
             <circle cx=\"12\" cy=\"12\" r=\"3\"/>"
        ),
        "eye-off" => icon!(
            "<path d=\"M10.733 5.076a10.744 10.744 0 0 1 11.205 6.575 1 1 0 0 1 0 .696 10.747 10.747 0 0 1-1.444 2.49\"/>\
             <path d=\"M14.084 14.158a3 3 0 0 1-4.242-4.242\"/>\
             <path d=\"M17.479 17.499a10.75 10.75 0 0 1-15.417-5.151 1 1 0 0 1 0-.696 10.75 10.75 0 0 1 4.446-5.143\"/>\
             <path d=\"m2 2 20 20\"/>"
        ),
        "file-search" => icon!(
            "<path d=\"M14 2v4a2 2 0 0 0 2 2h4\"/>\
             <path d=\"M4.268 21a2 2 0 0 0 1.727 1H18a2 2 0 0 0 2-2V7l-5-5H6a2 2 0 0 0-2 2v3\"/>\
             <path d=\"m9 18-1.5-1.5\"/><circle cx=\"5\" cy=\"14\" r=\"3\"/>"
        ),
        "columns-2" => icon!(
            "<rect width=\"18\" height=\"18\" x=\"3\" y=\"3\" rx=\"2\"/><path d=\"M12 3v18\"/>"
        ),
        "square" => icon!("<rect width=\"18\" height=\"18\" x=\"3\" y=\"3\" rx=\"2\"/>"),
        "panel-left" => icon!(
            "<rect width=\"18\" height=\"18\" x=\"3\" y=\"3\" rx=\"2\"/><path d=\"M9 3v18\"/>"
        ),
        "list-tree" => icon!(
            "<path d=\"M21 12h-8\"/><path d=\"M21 6H8\"/><path d=\"M21 18h-8\"/>\
             <path d=\"M3 6v4c0 1.1.9 2 2 2h3\"/><path d=\"M3 10v6c0 1.1.9 2 2 2h3\"/>"
        ),
        "terminal" => icon!("<path d=\"m4 17 6-6-6-6\"/><path d=\"M12 19h8\"/>"),
        "search" => icon!("<path d=\"m21 21-4.34-4.34\"/><circle cx=\"11\" cy=\"11\" r=\"8\"/>"),
        "settings" => icon!(
            "<path d=\"M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2z\"/>\
             <circle cx=\"12\" cy=\"12\" r=\"3\"/>"
        ),
        "pause" => icon!(
            "<rect x=\"6\" y=\"4\" width=\"4\" height=\"16\" rx=\"1\"/>\r
             <rect x=\"14\" y=\"4\" width=\"4\" height=\"16\" rx=\"1\"/>"
        ),
        "play" => icon!("<path d=\"M6 3v18l15-9Z\"/>"),
        "plus" => icon!("<path d=\"M5 12h14\"/><path d=\"M12 5v14\"/>"),
        "x" => icon!("<path d=\"M18 6 6 18\"/><path d=\"m6 6 12 12\"/>"),
        "chevron-down" => icon!("<path d=\"m6 9 6 6 6-6\"/>"),
        "chevron-left" => icon!("<path d=\"m15 18-6-6 6-6\"/>"),
        "chevron-right" => icon!("<path d=\"m9 18 6-6-6-6\"/>"),
        "hard-drive" => icon!(
            "<line x1=\"22\" x2=\"2\" y1=\"12\" y2=\"12\"/>\
             <path d=\"M5.45 5.11 2 12v6a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2v-6l-3.45-6.89A2 2 0 0 0 16.76 4H7.24a2 2 0 0 0-1.79 1.11z\"/>\
             <line x1=\"6\" x2=\"6.01\" y1=\"16\" y2=\"16\"/><line x1=\"10\" x2=\"10.01\" y1=\"16\" y2=\"16\"/>"
        ),
        "usb" => icon!(
            "<circle cx=\"10\" cy=\"7\" r=\"1\"/><circle cx=\"4\" cy=\"20\" r=\"1\"/>\
             <path d=\"M4.7 19.3 19 5\"/><path d=\"m21 3-3 1 2 2Z\"/><path d=\"M9.26 7.68 5 12l2 5\"/>\
             <path d=\"m10 14 5 2 3.5-3.5\"/><path d=\"m18 12 1-1 1 1-1 1Z\"/>"
        ),
        "network" => icon!(
            "<rect x=\"16\" y=\"16\" width=\"6\" height=\"6\" rx=\"1\"/><rect x=\"2\" y=\"16\" width=\"6\" height=\"6\" rx=\"1\"/>\
             <rect x=\"9\" y=\"2\" width=\"6\" height=\"6\" rx=\"1\"/><path d=\"M5 16v-3a1 1 0 0 1 1-1h12a1 1 0 0 1 1 1v3\"/><path d=\"M12 12V8\"/>"
        ),
        "disc" => icon!("<circle cx=\"12\" cy=\"12\" r=\"10\"/><circle cx=\"12\" cy=\"12\" r=\"2\"/>"),
        "memory-stick" => icon!(
            "<path d=\"M6 19v-3\"/><path d=\"M10 19v-3\"/><path d=\"M14 19v-3\"/><path d=\"M18 19v-3\"/>\
             <path d=\"M8 11V9\"/><path d=\"M16 11V9\"/><path d=\"M12 11V9\"/>\
             <path d=\"M2 15h20\"/><path d=\"M2 7a2 2 0 0 1 2-2h16a2 2 0 0 1 2 2v1.1a2 2 0 0 0 0 3.837V17a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2v-5.1a2 2 0 0 0 0-3.837Z\"/>"
        ),
        "folder" => icon!(
            "<path d=\"M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z\"/>"
        ),
        "folder-plus" => icon!(
            "<path d=\"M12 10v6\"/><path d=\"M9 13h6\"/>\
             <path d=\"M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z\"/>"
        ),
        "file" => icon!(
            "<path d=\"M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z\"/><path d=\"M14 2v4a2 2 0 0 0 2 2h4\"/>"
        ),
        "file-plus" => icon!(
            "<path d=\"M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z\"/><path d=\"M14 2v4a2 2 0 0 0 2 2h4\"/>\
             <path d=\"M9 15h6\"/><path d=\"M12 18v-6\"/>"
        ),
        "copy" => icon!(
            "<rect width=\"14\" height=\"14\" x=\"8\" y=\"8\" rx=\"2\" ry=\"2\"/>\
             <path d=\"M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2\"/>"
        ),
        "move" => icon!(
            "<path d=\"M12 2v20\"/><path d=\"m15 19-3 3-3-3\"/><path d=\"m19 9 3 3-3 3\"/>\
             <path d=\"M2 12h20\"/><path d=\"m5 9-3 3 3 3\"/><path d=\"m9 5 3-3 3 3\"/>"
        ),
        "trash" => icon!(
            "<path d=\"M3 6h18\"/><path d=\"M19 6v14c0 1-1 2-2 2H7c-1 0-2-1-2-2V6\"/>\
             <path d=\"M8 6V4c0-1 1-2 2-2h4c1 0 2 1 2 2v2\"/>"
        ),
        "pencil" => icon!(
            "<path d=\"M21.174 6.812a1 1 0 0 0-3.986-3.987L3.842 16.174a2 2 0 0 0-.5.83l-1.321 4.352a.5.5 0 0 0 .623.622l4.353-1.32a2 2 0 0 0 .83-.497z\"/>\
             <path d=\"m15 5 4 4\"/>"
        ),
        "archive" => icon!(
            "<rect width=\"20\" height=\"5\" x=\"2\" y=\"3\" rx=\"1\"/>\
             <path d=\"M4 8v11a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8\"/><path d=\"M10 12h4\"/>"
        ),
        "package-open" => icon!(
            "<path d=\"M12 22v-9\"/><path d=\"M15.17 2.21a1.67 1.67 0 0 1 1.63 0L21 4.57a1.93 1.93 0 0 1 0 3.36L8.82 14.79a1.655 1.655 0 0 1-1.64 0L3 12.43a1.93 1.93 0 0 1 0-3.36z\"/>\
             <path d=\"M20 13v3.87a2.06 2.06 0 0 1-1.11 1.83l-6 3.08a1.93 1.93 0 0 1-1.78 0l-6-3.08A2.06 2.06 0 0 1 4 16.87V13\"/>\
             <path d=\"M21 12.43a1.93 1.93 0 0 0 0-3.36L8.83 2.2a1.64 1.64 0 0 0-1.63 0L3 4.57a1.93 1.93 0 0 0 0 3.36l12.18 6.86a1.636 1.636 0 0 0 1.63 0z\"/>"
        ),
        "circle-help" => icon!(
            "<circle cx=\"12\" cy=\"12\" r=\"10\"/><path d=\"M9.09 9a3 3 0 0 1 5.83 1c0 2-3 3-3 3\"/><path d=\"M12 17h.01\"/>"
        ),
        "info" => icon!(
            "<circle cx=\"12\" cy=\"12\" r=\"10\"/><path d=\"M12 16v-4\"/><path d=\"M12 8h.01\"/>"
        ),
        "arrow-left-right" => icon!(
            "<path d=\"M8 3 4 7l4 4\"/><path d=\"M4 7h16\"/><path d=\"m16 21 4-4-4-4\"/><path d=\"M20 17H4\"/>"
        ),
        "scissors" => icon!(
            "<circle cx=\"6\" cy=\"6\" r=\"3\"/><path d=\"M8.12 8.12 12 12\"/><path d=\"M20 4 8.12 15.88\"/>\
             <circle cx=\"6\" cy=\"18\" r=\"3\"/><path d=\"M14.8 14.8 20 20\"/>"
        ),
        "clipboard" => icon!(
            "<rect width=\"8\" height=\"4\" x=\"8\" y=\"2\" rx=\"1\" ry=\"1\"/>\
             <path d=\"M16 4h2a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h2\"/>"
        ),
        "sigma" => icon!("<path d=\"M18 7V5a1 1 0 0 0-1-1H6.5a.5.5 0 0 0-.4.8l4.5 6a2 2 0 0 1 0 2.4l-4.5 6a.5.5 0 0 0 .4.8H17a1 1 0 0 0 1-1v-2\"/>"),
        "filter" => icon!("<path d=\"M22 3H2l8 9.46V19l4 2v-8.54L22 3z\"/>"),
        "arrow-right-to-line" => icon!(
            "<path d=\"M17 12H3\"/><path d=\"m11 18 6-6-6-6\"/><path d=\"M21 5v14\"/>"
        ),
        "lock" => icon!(
            "<rect width=\"18\" height=\"11\" x=\"3\" y=\"11\" rx=\"2\" ry=\"2\"/>\
             <path d=\"M7 11V7a5 5 0 0 1 10 0v4\"/>"
        ),
        // 可切换目录的锁定标签：钉在一个"家"上，但人可以走开
        "pin" => icon!(
            "<path d=\"M12 17v5\"/>\
             <path d=\"M9 10.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4H8a2 2 0 0 0 0 4 1 1 0 0 1 1 1z\"/>"
        ),
        "sun" => icon!(
            "<circle cx=\"12\" cy=\"12\" r=\"4\"/><path d=\"M12 2v2\"/><path d=\"M12 20v2\"/><path d=\"m4.93 4.93 1.41 1.41\"/>\
             <path d=\"m17.66 17.66 1.41 1.41\"/><path d=\"M2 12h2\"/><path d=\"M20 12h2\"/><path d=\"m6.34 17.66-1.41 1.41\"/><path d=\"m19.07 4.93-1.41 1.41\"/>"
        ),
        // 视图模式三件套（工具栏的分段切换）
        "table" => icon!(
            "<rect width=\"18\" height=\"18\" x=\"3\" y=\"3\" rx=\"2\"/><path d=\"M3 9h18\"/>\r
             <path d=\"M3 15h18\"/><path d=\"M10 3v18\"/>"
        ),
        "list" => icon!(
            "<path d=\"M3 6h.01\"/><path d=\"M3 12h.01\"/><path d=\"M3 18h.01\"/>\r
             <path d=\"M8 6h13\"/><path d=\"M8 12h13\"/><path d=\"M8 18h13\"/>"
        ),
        "layout-grid" => icon!(
            "<rect width=\"7\" height=\"7\" x=\"3\" y=\"3\" rx=\"1\"/>\r
             <rect width=\"7\" height=\"7\" x=\"14\" y=\"3\" rx=\"1\"/>\r
             <rect width=\"7\" height=\"7\" x=\"3\" y=\"14\" rx=\"1\"/>\r
             <rect width=\"7\" height=\"7\" x=\"14\" y=\"14\" rx=\"1\"/>"
        ),
        "moon" => icon!("<path d=\"M12 3a6 6 0 0 0 9 9 9 9 0 1 1-9-9Z\"/>"),
        "ellipsis" => icon!(
            "<circle cx=\"12\" cy=\"12\" r=\"1\"/><circle cx=\"19\" cy=\"12\" r=\"1\"/><circle cx=\"5\" cy=\"12\" r=\"1\"/>"
        ),
        "history" => icon!(
            "<path d=\"M3 12a9 9 0 1 0 9-9 9.75 9.75 0 0 0-6.74 2.74L3 8\"/><path d=\"M3 3v5h5\"/><path d=\"M12 7v5l4 2\"/>"
        ),
        "menu" => icon!(
            "<path d=\"M4 12h16\"/><path d=\"M4 18h16\"/><path d=\"M4 6h16\"/>"
        ),
        // 设置窗左栏目录
        "wrench" => icon!(
            "<path d=\"M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.77-3.77a6 6 0 0 1-7.94 7.94l-6.91 6.91a2.12 2.12 0 0 1-3-3l6.91-6.91a6 6 0 0 1 7.94-7.94l-3.76 3.76z\"/>"
        ),
        "minus" => icon!("<path d=\"M5 12h14\"/>"),
        "move-horizontal" => icon!(
            "<path d=\"m18 8 4 4-4 4\"/><path d=\"M2 12h20\"/><path d=\"m6 8-4 4 4 4\"/>"
        ),
        "mouse-pointer" => icon!(
            "<path d=\"M4.037 4.688a.495.495 0 0 1 .651-.651l16 6.5a.5.5 0 0 1-.063.947l-6.124 1.58a2 2 0 0 0-1.438 1.435l-1.579 6.126a.5.5 0 0 1-.947.063z\"/>"
        ),
        "square-check" => icon!(
            "<rect width=\"18\" height=\"18\" x=\"3\" y=\"3\" rx=\"2\"/><path d=\"m9 12 2 2 4-4\"/>"
        ),
        "app-window" => icon!(
            "<rect x=\"2\" y=\"4\" width=\"20\" height=\"16\" rx=\"2\"/>\
             <path d=\"M10 4v4\"/><path d=\"M2 8h20\"/><path d=\"M6 4v4\"/>"
        ),
        "file-text" => icon!(
            "<path d=\"M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z\"/>\
             <path d=\"M14 2v4a2 2 0 0 0 2 2h4\"/><path d=\"M10 9H8\"/><path d=\"M16 13H8\"/><path d=\"M16 17H8\"/>"
        ),
        "panel-top" => icon!(
            "<rect width=\"18\" height=\"18\" x=\"3\" y=\"3\" rx=\"2\"/><path d=\"M3 9h18\"/>"
        ),
        "palette" => icon!(
            "<circle cx=\"13.5\" cy=\"6.5\" r=\".5\" fill=\"#000\"/><circle cx=\"17.5\" cy=\"10.5\" r=\".5\" fill=\"#000\"/>\
             <circle cx=\"8.5\" cy=\"7.5\" r=\".5\" fill=\"#000\"/><circle cx=\"6.5\" cy=\"12.5\" r=\".5\" fill=\"#000\"/>\
             <path d=\"M12 2C6.5 2 2 6.5 2 12s4.5 10 10 10c.926 0 1.648-.746 1.648-1.688 0-.437-.18-.835-.437-1.125\
             -.29-.289-.438-.652-.438-1.125a1.64 1.64 0 0 1 1.668-1.668h1.996c3.051 0 5.555-2.503 5.555-5.554\
             C21.965 6.012 17.461 2 12 2z\"/>"
        ),
        "pie-chart" => icon!(
            "<path d=\"M21.21 15.89A10 10 0 1 1 8 2.83\"/><path d=\"M22 12A10 10 0 0 0 12 2v10z\"/>"
        ),
        "keyboard" => icon!(
            "<rect width=\"20\" height=\"16\" x=\"2\" y=\"4\" rx=\"2\"/>\
             <path d=\"M6 8h.01\"/><path d=\"M10 8h.01\"/><path d=\"M14 8h.01\"/><path d=\"M18 8h.01\"/>\
             <path d=\"M8 12h.01\"/><path d=\"M12 12h.01\"/><path d=\"M16 12h.01\"/><path d=\"M7 16h10\"/>"
        ),
        "sliders-horizontal" => icon!(
            "<path d=\"M21 4h-7\"/><path d=\"M10 4H3\"/><path d=\"M21 12h-9\"/><path d=\"M8 12H3\"/>\
             <path d=\"M21 20h-5\"/><path d=\"M12 20H3\"/><path d=\"M14 2v4\"/><path d=\"M8 10v4\"/><path d=\"M16 18v4\"/>"
        ),
        _ => return None,
    })
}

/// 命令 id → 默认图标名。`toolbar.toml` 没写 `icon` 时按这张表取；没有的命令退回文字按钮。
pub fn default_icon_for(cmd_id: &str) -> Option<&'static str> {
    Some(match cmd_id {
        "back" => "arrow-left",
        "forward" => "arrow-right",
        "up" => "arrow-up",
        "root" => "home",
        "refresh" => "refresh-cw",
        "history.menu" => "history",
        "goto" => "compass",
        "hotdirs.menu" => "star",
        "toggle_hidden" => "eye-off",
        "view.quick" => "file-search",
        "layout.toggle" => "columns-2",
        "tree.toggle" => "list-tree",
        "terminal" => "terminal",
        "help" => "circle-help",
        "settings" => "settings",
        "about" => "info",
        "properties" => "info",
        "layout.split_even" => "columns-2",
        "drive.prev" => "arrow-left",
        "drive.next" => "arrow-right",
        "copy_dir_path" => "folder",
        "tab.reopen" => "refresh-cw",
        "view.details" => "table",
        "view.list" => "list",
        "view.icons" => "layout-grid",
        "swap_panes" => "arrow-left-right",
        "target_eq_source" => "arrow-right-to-line",
        "open_in_other" => "arrow-right-to-line",
        "copy" => "copy",
        "move" => "move",
        "delete" => "trash",
        "rename" => "pencil",
        "mkdir" => "folder-plus",
        "newfile" => "file-plus",
        "pack" => "archive",
        "unpack" | "unpack.smart_here" | "unpack.smart_other" => "package-open",
        "clipboard.copy" => "copy",
        "clipboard.cut" => "scissors",
        "clipboard.paste" => "clipboard",
        "calc_all_sizes" => "sigma",
        "mark_all" | "unmark_all" => "filter",
        _ => return None,
    })
}

/// 应用图标：圆角方块上两栏并排、右栏带光标条——"双栏"这个心智模型本身。
/// 彩色图，不走模板着色；任务栏 / 标题栏 / 关于框都用它。
pub const BRAND_SVG: &str = include_str!("../assets/brand.svg");

/// 窗口 / 任务栏图标：按平台要的尺寸现光栅，每档 1:1。
/// 托盘图标的像素：跟窗口图标同一份品牌图，光栅到 `px` 见方。
///
/// 托盘要的是**非预乘 RGBA8**，而 `Image` 不外露像素，所以借道 `WindowIcon`——
/// 它本来就是为"交给平台当图标"造的，转换与反预乘都在里头做过了。
pub fn tray_icon_rgba(px: u32) -> Option<(u32, u32, Vec<u8>)> {
    let img = Image::from_svg_bytes(BRAND_SVG.as_bytes(), Some(px.max(16))).ok()?;
    let icon = windui::icon::WindowIcon::from_image(&img)?;
    Some((icon.width(), icon.height(), icon.rgba().to_vec()))
}

pub fn window_icon() -> windui::icon::IconSource {
    windui::icon::IconSource::sized(|px| {
        let px = px.max(16);
        Image::from_svg_bytes(BRAND_SVG.as_bytes(), Some(px))
            .ok()
            .and_then(|img| windui::icon::WindowIcon::from_image(&img))
            .unwrap_or_else(|| {
                windui::icon::WindowIcon::from_rgba(1, 1, vec![0, 0, 0, 0]).expect("1×1 透明图标")
            })
    })
}

/// 缓存键：(图标名, RGBA 打包色, 逻辑边长)。
type IconKey = (&'static str, u32, u32);

thread_local! {
    static CACHE: RefCell<HashMap<IconKey, Rc<Image>>> = RefCell::new(HashMap::new());
}

/// 同 [`image`]，但名字不必是 `'static`、也不进缓存：给那些**建一次就不变**的控件
/// （工具栏按钮，图标名来自配置文件）在构造时光栅好，此后每帧直接画。
pub fn image_once(name: &str, color: Color, px: u32) -> Option<Rc<Image>> {
    let src = svg(name)?;
    let img = Image::from_svg_bytes(src.as_bytes(), Some(px * 2)).ok()?;
    Some(Rc::new(img.tinted(color)))
}

/// 自绘控件用：按名字取着好色、光栅到 `px` 逻辑像素边长的位图（缓存）。
///
/// `px` 是逻辑边长，位图按 2× 光栅化再由 `draw_image` 缩放，高 DPI 下也够清晰；
/// 再高的缩放比在这类 16–20 px 的图标上看不出差别。
pub fn image(name: &'static str, color: Color, px: u32) -> Option<Rc<Image>> {
    let packed = u32::from_be_bytes([color.r, color.g, color.b, color.a]);
    // 名字是 'static 字面量：命中路径不分配（驱动器栏 + 标签条每帧几十次查表）
    let key = (name, packed, px);
    if let Some(img) = CACHE.with(|c| c.borrow().get(&key).cloned()) {
        return Some(img);
    }
    let src = svg(name)?;
    let img = Image::from_svg_bytes(src.as_bytes(), Some(px * 2)).ok()?;
    let img = Rc::new(img.tinted(color));
    CACHE.with(|c| c.borrow_mut().insert(key, img.clone()));
    Some(img)
}

/// 声明式控件（`icon_button_content` 等）用：DPI 感知的 SVG 内容，按 `color` 着色。
pub fn content(name: &str, color: Color) -> Option<ImageContent> {
    let src = svg(name)?;
    Some(ImageContent::from_svg_bytes(src.as_bytes(), None).tint(color))
}

#[cfg(test)]
mod icon_resource_tests {
    use super::BRAND_SVG;
    use windui::render::image::Image;

    /// 编译期嵌入，不在运行时读文件：`env!("CARGO_MANIFEST_DIR")` 是烘死的绝对
    /// 路径，测试二进制一旦离开源码树（`--no-run` 后拷走、远程 runner）就找不着。
    const ICO: &[u8] = include_bytes!("../assets/windfm.ico");

    fn ico_dir() -> ico::IconDir {
        ico::IconDir::read(std::io::Cursor::new(ICO)).expect("ico 解析失败")
    }

    /// 嵌进 PE 的 `.ico` 必须与 `brand.svg` 保持同步。
    ///
    /// 这两者是"同一个图标的两条出口"：窗口运行期现光栅 SVG，快捷方式 / 固定到
    /// 任务栏 / 资源管理器读 PE 里的 `.ico`。改了 SVG 却忘了跑 `gen_icon`，界面里
    /// 是新图标、任务栏上还是旧的，而且没有任何报错——只能靠这条钉住。
    ///
    /// 失败时的修法：`cargo run -p windfm-app --example gen_icon`。
    #[test]
    fn 嵌入的ico与brand_svg同步() {
        let dir = ico_dir();
        assert!(!dir.entries().is_empty(), "ico 里一档都没有");

        for e in dir.entries() {
            let px = e.width();
            assert_eq!(px, e.height(), "{px} 档不是正方形");
            let want = Image::from_svg_bytes(BRAND_SVG.as_bytes(), Some(px))
                .unwrap_or_else(|err| panic!("光栅化 {px}px 失败: {err:?}"))
                .to_rgba();
            let got = e
                .decode()
                .unwrap_or_else(|err| panic!("{px} 档解码失败: {err}"));
            let got = got.rgba_data();
            assert_eq!(got.len(), want.len(), "{px} 档像素数对不上");
            // 逐通道比，留一点余量：ICO 往返经过一次 PNG/BMP 编解码，
            // 不同版本的编码器在 alpha 边缘可能差一个量化单位。
            let bad = got
                .iter()
                .zip(&want)
                .filter(|(a, b)| a.abs_diff(**b) > 2)
                .count();
            assert!(
                bad == 0,
                "{px} 档与 brand.svg 不一致（{bad} 个通道超差）——改过 SVG 的话跑 `cargo run -p windfm-app --example gen_icon` 重新生成"
            );
        }
    }

    /// Windows 真正会去取的那几档，一个都不能少。
    ///
    /// 16 给列表视图与标题栏，32 给任务栏与中等图标，48 给大图标，
    /// 256 给超大图标——缺了 256，大图标视图下系统会拿 48 拉伸，糊得很明显。
    #[test]
    fn 关键档位齐全() {
        let dir = ico_dir();
        let have: std::collections::BTreeSet<u32> =
            dir.entries().iter().map(|e| e.width()).collect();
        for px in [16, 32, 48, 256] {
            assert!(have.contains(&px), "缺 {px}px 档，现有 {have:?}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 默认图标表里的名字都能取到svg() {
        for id in [
            "back",
            "forward",
            "up",
            "refresh",
            "goto",
            "hotdirs.menu",
            "toggle_hidden",
            "view.quick",
            "layout.toggle",
            "tree.toggle",
            "terminal",
            "help",
            "settings",
        ] {
            let name = default_icon_for(id).unwrap_or_else(|| panic!("{id} 没有默认图标"));
            assert!(svg(name).is_some(), "{id} → {name} 没有 SVG");
        }
    }

    #[test]
    fn 所有svg都能光栅化() {
        let names = [
            "arrow-left",
            "arrow-right",
            "arrow-up",
            "refresh-cw",
            "home",
            "star",
            "compass",
            "eye",
            "eye-off",
            "file-search",
            "columns-2",
            "square",
            "panel-left",
            "list-tree",
            "terminal",
            "search",
            "settings",
            "plus",
            "x",
            "chevron-down",
            "chevron-right",
            "hard-drive",
            "usb",
            "network",
            "disc",
            "memory-stick",
            "folder",
            "folder-plus",
            "file",
            "file-plus",
            "copy",
            "move",
            "trash",
            "pencil",
            "archive",
            "package-open",
            "circle-help",
            "info",
            "arrow-left-right",
            "scissors",
            "clipboard",
            "sigma",
            "filter",
            "sun",
            "moon",
            "arrow-right-to-line",
            "lock",
            "pin",
        ];
        for n in names {
            let img = Image::from_svg_bytes(svg(n).unwrap().as_bytes(), Some(32));
            assert!(img.is_ok(), "{n} 光栅化失败");
        }
    }
}
