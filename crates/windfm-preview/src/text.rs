//! 文本预览：编码识别 + 头部截断。

use crate::{PreviewData, Provider, Source};

/// 读多少字节就够看清是什么了。预览随光标重建，读整个文件是不行的。
pub const TEXT_LIMIT: usize = 24 * 1024;

pub struct TextProvider;

impl Provider for TextProvider {
    fn id(&self) -> &'static str {
        "text"
    }

    /// 不按扩展名挑：没有后缀的 README、Makefile、.gitignore 都该当文本看，
    /// 而 .dat 里装的可能是文本也可能是二进制。真正的判据是**字节本身**，
    /// 交给 [`decode_text`] 在 `preview` 里定。
    fn can_handle(&self, src: &Source) -> bool {
        !src.is_dir
    }

    fn preview(&self, src: &Source) -> Option<PreviewData> {
        let title = src.name.to_string();
        let size_text = format!("{}（{} 字节）", human(src.size), src.size);
        let (data, truncated) = match (src.read_head)(TEXT_LIMIT) {
            Ok(v) => v,
            Err(e) => {
                return Some(PreviewData::Info {
                    title,
                    lines: vec![size_text, format!("无法读取：{e}")],
                })
            }
        };
        // 认不出是文本就把机会让给下一个 provider（十六进制）
        let (body, enc) = decode_text(&data)?;
        let lines = body.lines().count();
        let count = if truncated {
            format!("≥{lines} 行")
        } else {
            format!("{lines} 行")
        };
        Some(PreviewData::Text {
            title,
            info: format!("{enc} · {count} · {size_text}"),
            body,
            truncated,
        })
    }
}

fn human(n: u64) -> String {
    windfm_core::format::human_size(n)
}

/// 把字节当文本解；含 NUL 字节视为二进制。UTF-8 优先，UTF-16 LE/BE 按 BOM 识别；
/// 不是合法 UTF-8 的按系统 ANSI 代码页解（中文系统上的 GBK 歌词、老配置文件），
/// 那也解不通才退回带替换符的 UTF-8。返回 (文本, 编码名)。
pub fn decode_text(data: &[u8]) -> Option<(String, &'static str)> {
    if data.is_empty() {
        return Some((String::new(), "UTF-8"));
    }
    if let Some(rest) = data.strip_prefix(&[0xFF, 0xFE]) {
        let u: Vec<u16> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        return Some((String::from_utf16_lossy(&u), "UTF-16LE"));
    }
    if let Some(rest) = data.strip_prefix(&[0xFE, 0xFF]) {
        let u: Vec<u16> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_be_bytes(*c))
            .collect();
        return Some((String::from_utf16_lossy(&u), "UTF-16BE"));
    }
    if data.contains(&0) {
        return None;
    }
    let utf8_ok = match std::str::from_utf8(data) {
        Ok(_) => true,
        // 截断处切在多字节字符中间不算错（lossy 会在末尾补一个替换符，可接受）
        Err(e) => e.error_len().is_none(),
    };
    if !utf8_ok {
        let enc = windfm_core::text_enc::ansi();
        if enc != encoding_rs::UTF_8 {
            if let Some(text) = windfm_core::text_enc::decode_strict(data, enc) {
                return Some((text, ansi_label(enc)));
            }
        }
    }
    let text = String::from_utf8_lossy(data).into_owned();
    let enc = if data.starts_with(&[0xEF, 0xBB, 0xBF]) {
        "UTF-8 BOM"
    } else {
        "UTF-8"
    };
    Some((text, enc))
}

/// 编码名给人看的叫法：GB18030 在中文系统上大家都叫它 GBK。
fn ansi_label(enc: &'static encoding_rs::Encoding) -> &'static str {
    if enc == encoding_rs::GB18030 {
        "GBK"
    } else {
        enc.name()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Fake;

    #[test]
    fn 编码识别区分utf8与utf16() {
        assert_eq!(decode_text(b"abc"), Some(("abc".into(), "UTF-8")));
        assert_eq!(
            decode_text("\u{feff}abc".as_bytes()),
            Some(("\u{feff}abc".into(), "UTF-8 BOM"))
        );
        assert_eq!(
            decode_text(&[0xFF, 0xFE, b'a', 0, b'b', 0]),
            Some(("ab".into(), "UTF-16LE"))
        );
        assert_eq!(
            decode_text(&[0xFE, 0xFF, 0, b'a', 0, b'b']),
            Some(("ab".into(), "UTF-16BE"))
        );
        // 裸 NUL 字节只在没有 BOM 时才判二进制
        assert_eq!(decode_text(&[b'a', 0, b'b']), None);
        assert_eq!(decode_text(b""), Some((String::new(), "UTF-8")));
    }

    #[test]
    fn 行数与编码进信息行() {
        let f = Fake::file("a.txt", b"one\ntwo\nthree");
        let data = f.with(|s| TextProvider.preview(s)).unwrap();
        let PreviewData::Text {
            info,
            body,
            truncated,
            ..
        } = data
        else {
            panic!("应当是文本");
        };
        assert!(info.contains("UTF-8") && info.contains("3 行"), "{info}");
        assert_eq!(body, "one\ntwo\nthree");
        assert!(!truncated);
    }

    #[test]
    fn 超出上限时标记截断且行数带约等号() {
        let big = vec![b'x'; TEXT_LIMIT + 100];
        let f = Fake::file("big.txt", &big);
        let data = f.with(|s| TextProvider.preview(s)).unwrap();
        let PreviewData::Text {
            info,
            body,
            truncated,
            ..
        } = data
        else {
            panic!("应当是文本");
        };
        assert!(truncated, "超过上限要标记截断");
        assert_eq!(body.len(), TEXT_LIMIT);
        assert!(info.contains('≥'), "截断时行数只能是下限：{info}");
    }

    #[test]
    fn 非utf8的按系统代码页解() {
        let lrc = "[ar:王筝]\r\n[ti:糖纸]";
        let (gbk, _, _) = encoding_rs::GBK.encode(lrc);
        let (text, enc) = decode_text(&gbk).unwrap();
        if windfm_core::text_enc::ansi() == encoding_rs::GB18030 {
            assert_eq!(text, lrc);
            assert_eq!(enc, "GBK");
        } else {
            assert!(!text.is_empty());
        }
        // 合法 UTF-8 不受影响
        assert_eq!(decode_text("王筝".as_bytes()).unwrap().1, "UTF-8");
    }

    #[test]
    fn 二进制不认领() {
        let f = Fake::file("a.bin", &[b'a', 0, b'b']);
        assert!(f.with(|s| TextProvider.preview(s)).is_none());
    }

    #[test]
    fn 没有扩展名的文件照样当文本() {
        // README / Makefile / .gitignore 都没有后缀，按扩展名挑就全漏了
        for name in ["README", "Makefile", ".gitignore"] {
            let f = Fake::file(name, b"text here");
            assert!(
                f.with(|s| TextProvider.preview(s)).is_some(),
                "{name} 该当文本看"
            );
        }
    }
}
