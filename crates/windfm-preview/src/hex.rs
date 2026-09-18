//! 十六进制转储：什么都认不出来时的兜底。

use crate::{PreviewData, Provider, Source};

/// 转储的字节上限：4 KB = 256 行，足够看清文件头与魔数。
pub const HEX_LIMIT: usize = 4 * 1024;

pub struct HexProvider;

impl Provider for HexProvider {
    fn id(&self) -> &'static str {
        "hex"
    }

    /// 什么文件都接得住——它是注册表里的最后一道。
    fn can_handle(&self, src: &Source) -> bool {
        !src.is_dir
    }

    fn preview(&self, src: &Source) -> Option<PreviewData> {
        let title = src.name.to_string();
        let size_text = format!(
            "{}（{} 字节）",
            windfm_core::format::human_size(src.size),
            src.size
        );
        let (data, _) = match (src.read_head)(HEX_LIMIT) {
            Ok(v) => v,
            Err(e) => {
                return Some(PreviewData::Info {
                    title,
                    lines: vec![size_text, format!("无法读取：{e}")],
                })
            }
        };
        let shown = data.len().min(HEX_LIMIT);
        let info = if src.size > shown as u64 {
            format!(
                "二进制 · {size_text} · 只显示前 {}",
                windfm_core::format::human_size(shown as u64)
            )
        } else {
            format!("二进制 · {size_text}")
        };
        Some(PreviewData::Hex {
            title,
            info,
            rows: hex_dump(&data[..shown]),
        })
    }
}

/// 一行转储：`偏移  16 字节 hex  |ASCII|`。第 8 字节后多一个空格，这是 `hexdump -C`
/// 的排布，肉眼数位置时不会数错。
pub fn hex_line(offset: usize, chunk: &[u8]) -> String {
    let mut s = format!("{offset:08x}  ");
    for i in 0..16 {
        match chunk.get(i) {
            Some(b) => s.push_str(&format!("{b:02x} ")),
            None => s.push_str("   "),
        }
        if i == 7 {
            s.push(' ');
        }
    }
    s.push('|');
    for b in chunk {
        // 非可打印字节统一用 `.`，否则控制字符会把整行的对齐搅乱
        s.push(if (0x20..0x7f).contains(b) {
            *b as char
        } else {
            '.'
        });
    }
    s.push('|');
    s
}

pub fn hex_dump(data: &[u8]) -> Vec<String> {
    data.chunks(16)
        .enumerate()
        .map(|(i, c)| hex_line(i * 16, c))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 十六进制行按hexdump排布() {
        let line = hex_line(0, b"Hello, world!");
        assert_eq!(
            line,
            "00000000  48 65 6c 6c 6f 2c 20 77  6f 72 6c 64 21          |Hello, world!|"
        );
        // 补空位后 hex 区宽度恒定，满行与残行的 `|` 必须对齐
        let full = hex_line(16, &[0u8; 16]);
        assert_eq!(full.find('|'), line.find('|'));
        assert!(full.starts_with("00000010  00 00"));
    }

    #[test]
    fn 十六进制把不可打印字节写成点() {
        let line = hex_line(0, &[0x00, 0x1f, 0x41, 0x7f, 0xff]);
        assert!(line.ends_with("|..A..|"), "{line}");
    }

    #[test]
    fn 十六进制转储按十六字节分行() {
        let rows = hex_dump(&[0u8; 33]);
        assert_eq!(rows.len(), 3);
        assert!(rows[2].starts_with("00000020  00 "));
        assert!(hex_dump(&[]).is_empty());
    }
}
