//! 老式「本地编码」文本的识别：系统 ANSI 代码页，以及被当成 Latin-1 解坏的串。
//!
//! 中文 Windows 上大量旧文件不是 UTF-8 而是 GBK：歌词 `.lrc`、老 MP3 的 ID3 标签、
//! 旧压缩包里的文件名。它们的共同点是**没有任何地方标明编码**，只能按系统代码页猜。

use encoding_rs::Encoding;

/// 系统 ANSI 代码页对应的编码。认不出的代码页按 windows-1252；非 Windows 按 UTF-8。
pub fn ansi() -> &'static Encoding {
    #[cfg(windows)]
    {
        // SAFETY: 无参数、只读进程级设置
        let cp = unsafe { windows::Win32::Globalization::GetACP() };
        codepage_encoding(cp).unwrap_or(encoding_rs::WINDOWS_1252)
    }
    #[cfg(not(windows))]
    {
        encoding_rs::UTF_8
    }
}

/// Windows 代码页号 → 编码。只列 ANSI 代码页里常见的那些。
pub fn codepage_encoding(cp: u32) -> Option<&'static Encoding> {
    let label = match cp {
        936 | 54936 => "gb18030",
        950 => "big5",
        932 => "shift_jis",
        949 => "euc-kr",
        874 => "windows-874",
        65001 => "utf-8",
        1250..=1258 => return Encoding::for_label(format!("windows-{cp}").as_bytes()),
        _ => return None,
    };
    Encoding::for_label(label.as_bytes())
}

/// 系统代码页是不是多字节的（中日韩）。单字节代码页下 Latin-1 与 ANSI 几乎是同一回事，
/// 没有"解坏"可言。
pub fn ansi_is_multibyte() -> bool {
    let e = ansi();
    e != encoding_rs::UTF_8 && !e.is_single_byte()
}

/// 按 `enc` 严格解码：碰到不合法的字节序列就放弃（返回 `None`），不塞替换符。
/// 末尾被截断在一个多字节字符中间的那几个字节丢掉，不算错。
pub fn decode_strict(data: &[u8], enc: &'static Encoding) -> Option<String> {
    // 只容许砍掉末尾的高位字节：截断只会切掉半个多字节字符，切不到 ASCII
    let tail = data
        .iter()
        .rev()
        .take(3)
        .take_while(|&&b| b >= 0x80)
        .count();
    (0..=tail.min(data.len().saturating_sub(1))).find_map(|cut| {
        enc.decode_without_bom_handling_and_without_replacement(&data[..data.len() - cut])
            .map(|s| s.into_owned())
    })
}

/// 标签里写着 Latin-1、实际装的是本地编码（或 UTF-8）字节的串，还原成本来的文字。
///
/// 老的 ID3 编辑器不管三七二十一把 GBK 字节塞进标成 ISO-8859-1 的帧里，读出来就是
/// `ÍõóÝ` 这样的乱码。判据：每个字符都落在 U+0000..=U+00FF（即本是一个个字节），
/// 且至少有一个高位字节；把它们还原成字节后，先试 UTF-8（也有软件这么干），再试系统
/// 多字节代码页。都不成就原样返回 `None`——真正的西文 Latin-1 文字（`café`）不会被误伤：
/// 它们在 GBK 下多半不是合法序列，在单字节代码页下这里根本不动手。
pub fn fix_latin1_mojibake(s: &str) -> Option<String> {
    if !s.chars().any(|c| c as u32 >= 0x80) || s.chars().any(|c| c as u32 > 0xFF) {
        return None;
    }
    let bytes: Vec<u8> = s.chars().map(|c| c as u32 as u8).collect();
    if let Ok(u) = std::str::from_utf8(&bytes) {
        return Some(u.to_string());
    }
    if !ansi_is_multibyte() {
        return None;
    }
    ansi()
        .decode_without_bom_handling_and_without_replacement(&bytes)
        .map(|c| c.into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 代码页表() {
        assert_eq!(codepage_encoding(936), Some(encoding_rs::GB18030));
        assert_eq!(codepage_encoding(1252), Some(encoding_rs::WINDOWS_1252));
        assert_eq!(codepage_encoding(1), None);
    }

    #[test]
    fn 严格解码_截断在半个字符处不算错_非法序列放弃() {
        let (gbk, _, _) = encoding_rs::GBK.encode("王筝");
        let s = decode_strict(&gbk, encoding_rs::GB18030).unwrap();
        assert_eq!(s, "王筝");
        let cut = decode_strict(&gbk[..3], encoding_rs::GB18030).unwrap();
        assert_eq!(cut, "王");
        assert_eq!(decode_strict(b"\xFF\xFF\x41", encoding_rs::UTF_8), None);
    }

    #[test]
    fn latin1_乱码还原() {
        // UTF-8 字节被当成 Latin-1：任何代码页下都能还原
        let utf8_as_latin1: String = "借我".bytes().map(|b| b as char).collect();
        assert_eq!(
            fix_latin1_mojibake(&utf8_as_latin1).as_deref(),
            Some("借我")
        );
        // 纯 ASCII、已经是中文的串都不动
        assert_eq!(fix_latin1_mojibake("hello"), None);
        assert_eq!(fix_latin1_mojibake("王筝"), None);
        // GBK 字节当 Latin-1：只有系统是中文代码页时才还原
        let (gbk, _, _) = encoding_rs::GBK.encode("王筝");
        let mojibake: String = gbk.iter().map(|&b| b as char).collect();
        if ansi() == encoding_rs::GB18030 {
            assert_eq!(fix_latin1_mojibake(&mojibake).as_deref(), Some("王筝"));
        }
    }
}
