//! Markdown：交出源码，排版交给 UI 侧（`windfm-md`）。
//!
//! 这里只认文件、读字节、解编码——和 provider 的约定一致：输出是数据，不是界面。

use crate::text::decode_text;
use crate::{PreviewData, Provider, Source};

/// Markdown 读得比纯文本多：渲染后一屏装的字少得多，24 KB 的 README 常常只到一半；
/// 而它又不像日志那样动辄几十 MB，256 KB 足够绝大多数文档完整显示。
pub const MARKDOWN_LIMIT: usize = 256 * 1024;

const EXTS: &[&str] = &["md", "markdown", "mdown", "mkd", "mkdn"];

pub struct MarkdownProvider;

impl Provider for MarkdownProvider {
    fn id(&self) -> &'static str {
        "markdown"
    }

    fn can_handle(&self, src: &Source) -> bool {
        !src.is_dir && EXTS.contains(&src.ext().as_str())
    }

    fn preview(&self, src: &Source) -> Option<PreviewData> {
        let (data, truncated) = (src.read_head)(MARKDOWN_LIMIT).ok()?;
        // 解不出文本就让给后面的文本 / 十六进制，它们会给出读不了的说明
        let (source, enc) = decode_text(&data)?;
        let lines = source.lines().count();
        let count = if truncated {
            format!("≥{lines} 行")
        } else {
            format!("{lines} 行")
        };
        Some(PreviewData::Markdown {
            title: src.name.to_string(),
            info: format!(
                "Markdown · {enc} · {count} · {}",
                windfm_core::format::human_size(src.size)
            ),
            source,
            truncated,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Fake;

    #[test]
    fn 认领md扩展名并交出源码() {
        let f = Fake::file("README.md", b"# Hi\n\ntext\n");
        let data = f.with(|s| MarkdownProvider.preview(s)).unwrap();
        let PreviewData::Markdown { source, info, .. } = data else {
            panic!("应当是 Markdown");
        };
        assert!(source.starts_with("# Hi"));
        assert!(info.starts_with("Markdown"), "{info}");
    }

    #[test]
    fn 别的扩展名不认领() {
        for name in ["a.txt", "README", "x.mdx.bak"] {
            let f = Fake::file(name, b"# x");
            assert!(!f.with(|s| MarkdownProvider.can_handle(s)), "{name}");
        }
        assert!(Fake::file("A.MD", b"x").with(|s| MarkdownProvider.can_handle(s)));
    }
}
