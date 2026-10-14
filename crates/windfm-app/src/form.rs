//! 设置类窗口的公共版式：页标题、小节、设置项、数值框、目录项、底栏。
//!
//! 层级靠字号、颜色与留白拉开，不用卡片和阴影：
//!
//! | 层级 | 字号 | 颜色 | 与上一层的间隔 |
//! |---|---|---|---|
//! | 页标题 | [`PAGE_TITLE`] 半粗 | 正文色 | — |
//! | 小节标题 | [`SECTION_TITLE`] 半粗 | 强调色 | [`SECTION_GAP`] 留白 |
//! | 设置项名 | 默认 14 | 正文色 | 项间一道极淡细线 |
//! | 说明 / 页副标题 | [`HELPER`] | `TextMuted` | 紧贴名字 |
//!
//! 关键是**相邻两层不能长得像**：页标题与小节标题差一倍字号、小节标题换成强调色小字，
//! 一眼就知道哪是"页"、哪是"组"。组与组之间只用大留白分开，不再加分隔线——线留给
//! 组内的项与项，线的意思就只有一种。
//!
//! 设置项一律「名字 + 说明在左、控件在右」：控件按内容定宽、靠右对齐，视线顺着
//! 左边读名字、右边扫当前值。说明紧跟在它解释的那一项下面，而不是堆到页尾。

use windui::core::EventCtx;
use windui::prelude::*;

/// 页标题字号。
pub const PAGE_TITLE: f32 = 22.0;
/// 小节标题字号。
pub const SECTION_TITLE: f32 = 13.0;
/// 说明文字字号。
pub const HELPER: f32 = 12.0;
/// 分段控件、数值框这些控件的字号：比正文小半号，控件矮一截，一页能多放几项。
pub const CONTROL_FONT: f32 = 13.0;
/// 小节之间的留白。
pub const SECTION_GAP: i32 = 26;
/// 设置项上下的内边距（项与项之间那道细线的两侧各这么多）。
pub const ITEM_PAD_Y: i32 = 9;
/// 目录项行高。
pub const NAV_ROW_H: i32 = 32;
/// 数值框宽度：够放五位数，再宽就又成了「整行输入框」。
pub const NUMBER_W: i32 = 112;

/// 页头：大标题 + 一句副标题（可空），右侧可挂一个操作（如「恢复本页默认」）。
pub fn page_header(title: &str, subtitle: &str, action: Option<Element>) -> Element {
    let mut col = Element::col().weight(1.0).spacing(4).child(
        Element::label(title.to_string())
            .font_size(PAGE_TITLE)
            .font_weight(600),
    );
    if !subtitle.is_empty() {
        col = col.child(helper(subtitle));
    }
    let mut row = Element::row()
        .width_match()
        .spacing(16)
        .cross(Align::End)
        .child(col);
    if let Some(a) = action {
        row = row.child(a);
    }
    row
}

/// 说明文字的不透明度。
///
/// `TextMuted` 本身和正文色只差一档，小字号下名字和说明会读成一段；再降一档用
/// `TextSubtle` 又太淡（白底上对比度约 3:1，低于小字该有的 4.5:1）。按不透明度
/// 往背景色里压一点，正好落在两者之间，深浅两套主题都跟着走，不必另加颜色角色。
pub const HELPER_OPACITY: f32 = 0.82;

/// 说明文字：小一号、淡一档，按宽度折行。
pub fn helper(text: &str) -> Element {
    Element::label(text.to_string())
        .width_match()
        .font_size(HELPER)
        .fg_role(Role::TextMuted)
        .opacity(HELPER_OPACITY)
}

/// 一个小节：强调色小标题 + 若干设置项，项与项之间一道极淡的细线。
///
/// 细线挂在**后一项自己的上边框**上，而不是在两项之间插一个独立的线节点：某项被
/// `visible_when` 收起时（如「自定义颜色」），它的线跟着一起消失，不会剩一道孤线。
/// 所以 `items` 里只放设置项——自带边框的东西（如键位表）别放进来，上边框会盖掉它
/// 自己的四边框；把它当成 [`page_with_action`] 的一块单独传。
pub fn section(title: &str, items: Vec<Element>) -> Element {
    let mut col = Element::col().width_match();
    if !title.is_empty() {
        col = col.child(
            Element::label(title.to_string())
                .font_size(SECTION_TITLE)
                .font_weight(600)
                .fg_role(Role::Accent)
                .padding_xy(0, 2),
        );
    }
    for (i, it) in items.into_iter().enumerate() {
        let it = it.padding_xy(0, ITEM_PAD_Y);
        col = col.child(if i == 0 {
            it
        } else {
            it.border_role(Role::Divider, 1).border_edges(Edges::TOP)
        });
    }
    col
}

/// 整页：页头（右侧可挂一个操作）+ 分隔线 + 各块（小节或其他内容），块与块之间
/// 只留白、不加线。
pub fn page_with_action(
    title: &str,
    subtitle: &str,
    action: Option<Element>,
    blocks: Vec<Element>,
) -> Element {
    let mut col = Element::col()
        .width_match()
        .child(page_header(title, subtitle, action))
        .child(Element::divider().margin_xy(0, 16));
    for (i, b) in blocks.into_iter().enumerate() {
        if i > 0 {
            col = col.child(Element::leaf().height(SECTION_GAP));
        }
        col = col.child(b);
    }
    col
}

/// 左侧「名字 + 说明」那一块。
///
/// 不在这里加 `weight`：weight 沿父容器的主轴生效，放进横排是"吃剩余宽度"，放进
/// 竖排就成了"吃剩余高度"——[`wide_item`] 的竖排里剩余高度是 0，名字会被压没。
fn label_block(title: &str, help: &str) -> Element {
    let mut col = Element::col()
        .spacing(2)
        .child(Element::label(title.to_string()).width_match());
    if !help.is_empty() {
        col = col.child(helper(help));
    }
    col
}

/// 设置项：名字与说明在左，控件在右（按控件自身宽度，不拉伸）。
pub fn item(title: &str, help: &str, control: Element) -> Element {
    Element::row()
        .width_match()
        .spacing(24)
        .cross(Align::Center)
        .child(label_block(title, help).weight(1.0))
        .child(control)
}

/// 开关项：右边一个小号开关。
pub fn switch_item(title: &str, help: &str, state: Signal<bool>) -> Element {
    item(title, help, Element::switch(state).small())
}

/// 宽控件项（路径、格式串这类长文本）：控件放在名字下面，占满整行。
pub fn wide_item(title: &str, help: &str, control: Element) -> Element {
    Element::col()
        .width_match()
        .spacing(6)
        .child(label_block(title, help).width_match())
        .child(control.width_match())
}

/// 分段单选：字号收半号，比默认矮一截。
pub fn choice(options: Vec<&str>, selected: Signal<usize>) -> Element {
    Element::segmented(options, selected).font_size(CONTROL_FONT)
}

/// 数值框 + 单位：`[−] 300 [+]  ms`。单位为空就不带。
pub fn number(value: Signal<f64>, min: f64, max: f64, step: f64, unit: &str) -> Element {
    let mut row = Element::row().spacing(8).cross(Align::Center).child(
        Element::stepper(value, min, max, step)
            .width(NUMBER_W)
            .font_size(CONTROL_FONT),
    );
    if !unit.is_empty() {
        row = row.child(
            Element::label(unit.to_string())
                .font_size(CONTROL_FONT)
                .fg_role(Role::TextMuted),
        );
    }
    row
}

/// 对话框的自绘标题栏：品牌图标 + 标题 + 最大化 / 关闭，与主窗标题栏同高同底色。
///
/// 只给可缩放的子窗用（不可缩放的没有「最大化」可点）。没有「最小化」：模态窗
/// 最小化后主窗仍被它禁用着，用户只看到一个点不动的主窗。
pub fn dialog_title_bar(title: &str) -> Element {
    use windui::ui::window_buttons::WindowButtonKind;
    let h = crate::menubar::TITLEBAR_H;
    Element::row()
        .width_match()
        .height(h)
        .cross(Align::Stretch)
        .bg_role(Role::Bg)
        .on_context_menu(windui::event::system_menu_items)
        .child(
            Element::row()
                .weight(1.0)
                .height(h)
                .padding_xy(12, 0)
                .spacing(10)
                .cross(Align::Center)
                .window_drag()
                // target_width 传 None 才走 DPI 感知路径，布局尺寸由 size() 定
                .child(
                    Element::image_svg(crate::svg_icons::BRAND_SVG.as_bytes(), None).size(16, 16),
                )
                .child(Element::label(title.to_string()).font_size(CONTROL_FONT)),
        )
        // 不进 Tab 焦点环：焦点停在「关闭」上再敲空格，窗口就没了
        .child(
            Element::window_button(WindowButtonKind::Maximize)
                .fg_role(Role::Text)
                .focusable(false),
        )
        .child(
            Element::window_button(WindowButtonKind::Close)
                .fg_role(Role::Text)
                .focusable(false),
        )
}

/// 线性图标，按主题角色着色。
pub fn icon(name: &str, px: i32, role: Role) -> Element {
    let src = crate::svg_icons::svg(name).unwrap_or_default();
    Element::image_svg(src.as_bytes(), Some(px as u32 * 2))
        .size(px, px)
        .tint_role(role)
}

/// 目录分组标题：小号半粗、淡色，不可点；上方留出一段空，把各组隔开。
///
/// 和目录项靠三处区分：更小、更淡、半粗，且与图标左缘对齐（目录项的文字比它再
/// 缩进一个图标位）。只差一处的话，扫一眼会把它当成一个点不动的项。
pub fn nav_group(label: &str) -> Element {
    Element::row()
        .width_match()
        .padding_edges(Insets {
            left: 14,
            top: 16,
            right: 12,
            bottom: 6,
        })
        .child(
            Element::label(label.to_string())
                .font_size(HELPER)
                .font_weight(600)
                .fg_role(Role::TextSubtle),
        )
}

/// 可点的目录项：图标 + 名字；选中时淡强调色底，图标与文字转强调色。
///
/// windui 的背景不能随信号变，选中底只能是叠在下面的一层、用 `visible_when` 显隐；图标的着色同理，备两份。叠层高度写死 [`NAV_ROW_H`] 而不是 `fill()`：叠层
/// 容器的高由最高的子节点定，`fill()` 的子节点又等父节点定高——互相等，测出来是 0。
pub fn nav_item(label: &str, icon_name: &str, id: usize, page: Signal<usize>) -> Element {
    let on = move || page.get() == id;
    let off = move || page.get() != id;
    let text_role = page.map(move |p| if *p == id { Role::Accent } else { Role::Text });
    Element::stack()
        .width_match()
        .child(
            Element::row()
                .width_match()
                .height(NAV_ROW_H)
                .bg_role_alpha(Role::Accent, 0.12)
                .corner(6.0)
                .visible_when(on),
        )
        .child(
            Element::row()
                .width_match()
                .height(NAV_ROW_H)
                .padding_xy(14, 0)
                .spacing(12)
                .cross(Align::Center)
                .child(icon(icon_name, 16, Role::Accent).visible_when(on))
                .child(icon(icon_name, 16, Role::TextMuted).visible_when(off))
                .child(
                    Element::label(label.to_string())
                        .font_size(13.5)
                        .fg_role_signal(text_role),
                ),
        )
        .clickable()
        .on_click(move |ctx| {
            page.set(id);
            ctx.mark_dirty();
        })
}

/// 底栏：左边「有未应用的更改」提示（`dirty` 为真时显示），右边 取消 / 应用 / 保存。
/// 「应用」在没有改动时置灰；「保存」始终可点（没改动时等于关窗）。
pub fn footer(
    dirty: impl Fn() -> bool + Clone + 'static,
    apply: impl FnMut(&mut EventCtx) + 'static,
    save: impl FnMut(&mut EventCtx) + 'static,
) -> Element {
    let d1 = dirty.clone();
    Element::row()
        .width_match()
        .padding_xy(20, 10)
        .spacing(8)
        .cross(Align::Center)
        .child(
            Element::row()
                .spacing(8)
                .cross(Align::Center)
                .child(
                    Element::leaf()
                        .size(8, 8)
                        .corner(4.0)
                        .bg_role(Role::Warning),
                )
                .child(
                    Element::label("已有未应用的更改")
                        .font_size(CONTROL_FONT)
                        .fg_role(Role::TextMuted),
                )
                .visible_when(d1),
        )
        .child(Element::flex_spacer())
        .child(
            Element::button("取消")
                .small()
                .outline()
                .neutral()
                .width(76)
                .on_click(|ctx| ctx.request_close()),
        )
        .child(
            Element::button("应用")
                .small()
                .outline()
                .neutral()
                .width(76)
                .enabled_when(dirty)
                .on_click(apply),
        )
        .child(Element::button("保存").small().width(76).on_click(save))
}
