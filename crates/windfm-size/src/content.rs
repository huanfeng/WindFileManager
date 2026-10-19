//! 按内容查找（TC 搜索对话框里的「查找文本」）。
//!
//! 文本模式**先认编码、再解码成文字**，然后用一条正则去找：区分大小写、全字匹配、正则
//! 三个选项于是都落在正则上，各种编码（UTF-8 / UTF-16 / 系统 ANSI 代码页，如 GBK）口径
//! 一致。编码按 BOM、是否合法 UTF-8 认；含 NUL 的（二进制、无 BOM 的 UTF-16）把几种
//! 解法都试一遍——可执行文件里的 ASCII 串与 UTF-16 串都找得到。
//!
//! 十六进制模式按字节找，不解码。Office 文档（docx / xlsx / pptx / odt …）是 zip 包着的
//! XML，原样按字节找不到正文，打开选项后解开包、去掉标签再找。
//!
//! 大文件分块流式读，每块之间留一段重叠，跨块的命中也找得到；每块都看一眼取消标志。

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use encoding_rs::{Encoding, UTF_16BE, UTF_16LE, UTF_8};

/// 文本按什么编码解。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextEncoding {
    /// 按 BOM / 内容认（见模块说明）。
    #[default]
    Auto,
    Utf8,
    /// 有 BOM 按 BOM 定字节序，否则按小端（Windows 的惯例）。
    Utf16,
    /// 系统 ANSI 代码页（简体中文 Windows 上是 GBK）。
    Ansi,
}

/// 查找文本的全部条件。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ContentQuery {
    pub text: String,
    pub case_sensitive: bool,
    /// 只认整个词（前后不是字母、数字、下划线）。
    pub whole_word: bool,
    /// `text` 是正则。
    pub regex: bool,
    /// `text` 是十六进制字节串（`4D 5A 90`、`4d5a90` 都行），按字节找。
    pub hex: bool,
    /// 找**不包含**这段文本的文件。
    pub invert: bool,
    pub encoding: TextEncoding,
    /// 也到 Office 文档的正文里找。
    pub office: bool,
}

/// 命中处。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    /// 行号（1 起）。十六进制、Office 文档以外按字节找、「不包含」时为 0。
    pub line: u32,
    /// 命中的那一行（太长时只留命中附近）；十六进制时是偏移。「不包含」时为空。
    pub text: String,
}

/// 一次读多少字节。
const CHUNK: usize = 1 << 20;
/// 文本模式每块之间保留的已解码文字（字节）：比这短的命中跨块也找得到。
const OVERLAP: usize = 4096;
/// 片段最多多少个字符。
const SNIPPET: usize = 160;
/// Office 包里单个 XML 最多读多大：再大多半不是正文。
const OFFICE_PART_MAX: u64 = 64 << 20;

pub struct ContentMatcher {
    kind: Kind,
    invert: bool,
    encoding: TextEncoding,
    office: bool,
}

enum Kind {
    Text(regex::Regex),
    Hex(Vec<u8>),
}

impl ContentMatcher {
    /// 编出匹配器；正则写错、十六进制串看不懂、文本为空在这一步报。
    pub fn new(q: &ContentQuery) -> Result<Self, String> {
        if q.text.is_empty() {
            return Err("要查找的文本是空的".into());
        }
        let kind = if q.hex {
            Kind::Hex(parse_hex(&q.text)?)
        } else {
            let pat = if q.regex {
                q.text.clone()
            } else {
                regex::escape(&q.text)
            };
            let pat = if q.whole_word {
                format!(r"\b(?:{pat})\b")
            } else {
                pat
            };
            let re = regex::RegexBuilder::new(&pat)
                .case_insensitive(!q.case_sensitive)
                .multi_line(true)
                .build()
                .map_err(|e| format!("查找文本的正则写得不对：{e}"))?;
            Kind::Text(re)
        };
        Ok(Self {
            kind,
            invert: q.invert,
            encoding: q.encoding,
            office: q.office,
        })
    }

    /// 这个文件算不算命中；命中时带上命中处（「不包含」时是空的 [`Found`]）。
    /// 读不了（没权限、被占用）、读到一半被取消都算不中。
    pub fn check(&self, path: &Path, cancel: &AtomicBool) -> Option<Found> {
        match (self.find(path, cancel), self.invert) {
            (Ok(Some(f)), false) => Some(f),
            (Ok(None), true) => Some(Found {
                line: 0,
                text: String::new(),
            }),
            _ => None,
        }
    }

    /// `Err` = 读不了或被取消；`Ok(None)` = 读完了，没有。
    fn find(&self, path: &Path, cancel: &AtomicBool) -> Result<Option<Found>, ()> {
        if self.office && is_office(path) {
            if let Some(r) = self.find_office(path, cancel) {
                return r;
            }
        }
        let f = File::open(path).map_err(|_| ())?;
        match &self.kind {
            Kind::Hex(pat) => find_hex(f, pat, cancel),
            Kind::Text(re) => self.find_text(f, re, cancel),
        }
    }

    fn find_text(
        &self,
        mut f: File,
        re: &regex::Regex,
        cancel: &AtomicBool,
    ) -> Result<Option<Found>, ()> {
        let mut chunk = read_chunk(&mut f)?;
        let mut streams: Vec<Stream> = pick_encodings(&chunk, self.encoding)
            .into_iter()
            .map(|(enc, skip)| Stream::new(enc, skip))
            .collect();
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(());
            }
            let last = chunk.len() < CHUNK;
            for s in &mut streams {
                if let Some(found) = s.feed(&chunk, last, re) {
                    return Ok(Some(found));
                }
            }
            if last {
                return Ok(None);
            }
            chunk = read_chunk(&mut f)?;
        }
    }

    /// Office 文档：解开 zip 在正文 XML 里找。不是合法的 zip（改了扩展名的普通文件）返回
    /// `None`，交回调用方按普通文件找。十六进制模式不进来：按字节找的就是文件本身。
    fn find_office(&self, path: &Path, cancel: &AtomicBool) -> Option<Result<Option<Found>, ()>> {
        let Kind::Text(re) = &self.kind else {
            return None;
        };
        let file = File::open(path).ok()?;
        let mut zip = zip::ZipArchive::new(BufReader::new(file)).ok()?;
        for i in 0..zip.len() {
            if cancel.load(Ordering::Relaxed) {
                return Some(Err(()));
            }
            let Ok(mut part) = zip.by_index(i) else {
                continue;
            };
            if !office_text_part(part.name()) || part.size() > OFFICE_PART_MAX {
                continue;
            }
            let mut xml = String::new();
            if part.read_to_string(&mut xml).is_err() {
                continue;
            }
            let text = xml_text(&xml);
            if let Some(m) = re.find(&text) {
                return Some(Ok(Some(found_at(&text, m.start(), m.end(), 0))));
            }
        }
        Some(Ok(None))
    }
}

/// 读满一块（或读到文件尾）。
fn read_chunk(f: &mut File) -> Result<Vec<u8>, ()> {
    let mut buf = Vec::with_capacity(CHUNK);
    f.take(CHUNK as u64).read_to_end(&mut buf).map_err(|_| ())?;
    Ok(buf)
}

/// 按字节找，块之间留 `pat.len() - 1` 字节的重叠。
fn find_hex(mut f: File, pat: &[u8], cancel: &AtomicBool) -> Result<Option<Found>, ()> {
    let finder = memchr::memmem::Finder::new(pat);
    let mut buf: Vec<u8> = Vec::new();
    // `buf[0]` 在文件里的偏移
    let mut base: u64 = 0;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(());
        }
        let chunk = read_chunk(&mut f)?;
        let last = chunk.len() < CHUNK;
        buf.extend_from_slice(&chunk);
        if let Some(i) = finder.find(&buf) {
            return Ok(Some(Found {
                line: 0,
                text: format!("偏移 0x{:X}", base + i as u64),
            }));
        }
        if last {
            return Ok(None);
        }
        let keep = pat.len().saturating_sub(1).min(buf.len());
        let drop = buf.len() - keep;
        buf.drain(..drop);
        base += drop as u64;
    }
}

/// `4D 5A 90`、`4d5a90`、`0x4D,0x5A` 都认；必须是成对的十六进制数字。
fn parse_hex(s: &str) -> Result<Vec<u8>, String> {
    let digits: String = s
        .replace("0x", "")
        .replace("0X", "")
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, ',' | '-' | ':'))
        .collect();
    let bad = || format!("十六进制写成 4D 5A 90 这样：「{}」看不懂", s.trim());
    if digits.is_empty() || !digits.len().is_multiple_of(2) {
        return Err(bad());
    }
    (0..digits.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&digits[i..i + 2], 16).map_err(|_| bad()))
        .collect()
}

/// 这个文件该用哪几种编码去解，各自先跳过几个字节。只有含 NUL 的（二进制、无 BOM 的
/// UTF-16）才试多种；其中 UTF-16 奇偶两种对齐都试——二进制里的 UTF-16 串不一定落在偶数偏移上。
fn pick_encodings(head: &[u8], want: TextEncoding) -> Vec<(&'static Encoding, usize)> {
    let bom = if head.starts_with(&[0xEF, 0xBB, 0xBF]) {
        Some(UTF_8)
    } else if head.starts_with(&[0xFF, 0xFE]) {
        Some(UTF_16LE)
    } else if head.starts_with(&[0xFE, 0xFF]) {
        Some(UTF_16BE)
    } else {
        None
    };
    let one = |e| vec![(e, 0)];
    match want {
        TextEncoding::Utf8 => one(UTF_8),
        TextEncoding::Utf16 => one(if bom == Some(UTF_16BE) {
            UTF_16BE
        } else {
            UTF_16LE
        }),
        TextEncoding::Ansi => one(ansi()),
        TextEncoding::Auto => {
            if let Some(e) = bom {
                one(e)
            } else if head.contains(&0) {
                let mut v = vec![(UTF_8, 0), (UTF_16LE, 0), (UTF_16LE, 1)];
                if ansi() != UTF_8 {
                    v.push((ansi(), 0));
                }
                v
            } else if utf8_prefix_ok(head) {
                one(UTF_8)
            } else {
                one(ansi())
            }
        }
    }
}

/// 是合法的 UTF-8（末尾被截断在一个多字节字符中间也算）。
fn utf8_prefix_ok(b: &[u8]) -> bool {
    match std::str::from_utf8(b) {
        Ok(_) => true,
        Err(e) => e.error_len().is_none(),
    }
}

/// 系统 ANSI 代码页对应的编码。认不出的代码页按 windows-1252。
fn ansi() -> &'static Encoding {
    #[cfg(windows)]
    {
        // SAFETY: 无参数、只读进程级设置
        let cp = unsafe { windows::Win32::Globalization::GetACP() };
        codepage_encoding(cp).unwrap_or(encoding_rs::WINDOWS_1252)
    }
    #[cfg(not(windows))]
    {
        UTF_8
    }
}

/// Windows 代码页号 → 编码。只列 ANSI 代码页里常见的那些。
#[cfg_attr(not(windows), allow(dead_code))]
fn codepage_encoding(cp: u32) -> Option<&'static Encoding> {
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

/// 一种编码的流式解码与查找。
struct Stream {
    decoder: encoding_rs::Decoder,
    /// 已解出、还没丢掉的文字。
    buf: String,
    /// `buf` 之前已丢掉的文字里有几个换行：算行号用。
    lines_before: u32,
    /// 还要跳过的开头字节（错开对齐的那一路 UTF-16）。
    skip: usize,
}

impl Stream {
    fn new(enc: &'static Encoding, skip: usize) -> Self {
        Self {
            decoder: enc.new_decoder_with_bom_removal(),
            buf: String::new(),
            lines_before: 0,
            skip,
        }
    }

    fn feed(&mut self, chunk: &[u8], last: bool, re: &regex::Regex) -> Option<Found> {
        let skip = std::mem::take(&mut self.skip).min(chunk.len());
        let chunk = &chunk[skip..];
        let need = self
            .decoder
            .max_utf8_buffer_length(chunk.len())
            .unwrap_or(chunk.len() * 3 + 16);
        self.buf.reserve(need);
        let _ = self.decoder.decode_to_string(chunk, &mut self.buf, last);
        if let Some(m) = re.find(&self.buf) {
            return Some(found_at(&self.buf, m.start(), m.end(), self.lines_before));
        }
        // 没找到：只留末尾一小段，跨块的命中下一轮还找得到
        if self.buf.len() > OVERLAP {
            let mut cut = self.buf.len() - OVERLAP;
            while !self.buf.is_char_boundary(cut) {
                cut += 1;
            }
            self.lines_before += self.buf[..cut].matches('\n').count() as u32;
            self.buf.drain(..cut);
        }
        None
    }
}

/// 由命中处做出 [`Found`]：行号与那一行的片段。`lines_before` 是 `text` 之前已有的换行数。
fn found_at(text: &str, start: usize, end: usize, lines_before: u32) -> Found {
    let line_start = text[..start].rfind('\n').map_or(0, |i| i + 1);
    let line_end = text[end..].find('\n').map_or(text.len(), |i| end + i);
    let line = lines_before + text[..start].matches('\n').count() as u32 + 1;
    Found {
        line,
        text: snippet(
            &text[line_start..line_end],
            start - line_start,
            end - line_start,
        ),
    }
}

/// 一行里命中附近的一段：太长就以命中处为中心截，两头加省略号。控制字符换成空格。
fn snippet(line: &str, start: usize, end: usize) -> String {
    let clean = |s: &str| -> String {
        s.chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect()
    };
    let total = line.chars().count();
    if total <= SNIPPET {
        return clean(line).trim().to_string();
    }
    let before = line[..start].chars().count();
    let hit = line[start..end].chars().count();
    let from = before.saturating_sub(SNIPPET.saturating_sub(hit) / 3);
    let to = (from + SNIPPET).min(total);
    let from = to.saturating_sub(SNIPPET);
    let part: String = line.chars().skip(from).take(to - from).collect();
    let mut s = clean(&part).trim().to_string();
    if from > 0 {
        s.insert(0, '…');
    }
    if to < total {
        s.push('…');
    }
    s
}

/// 按扩展名看是不是 Office Open XML / OpenDocument 文档。
fn is_office(path: &Path) -> bool {
    const EXTS: [&str; 12] = [
        "docx", "docm", "dotx", "xlsx", "xlsm", "xltx", "pptx", "pptm", "potx", "odt", "ods", "odp",
    ];
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| EXTS.iter().any(|x| x.eq_ignore_ascii_case(e)))
}

/// 包里哪些 XML 是正文（样式、主题、关系表之类不找）。
fn office_text_part(name: &str) -> bool {
    if !name.ends_with(".xml") {
        return false;
    }
    if name == "content.xml" {
        return true; // OpenDocument 正文
    }
    let in_body = ["word/", "xl/", "ppt/"].iter().any(|p| name.starts_with(p));
    let skip = [
        "_rels/",
        "theme",
        "styles",
        "settings",
        "fontTable",
        "webSettings",
        "numbering",
    ]
    .iter()
    .any(|k| name.contains(k));
    in_body && !skip
}

/// XML 去掉标签留下文字：段落、表格行、换行标签处换行，制表标签处留制表符；
/// 解开 `&amp;` 这类实体。Word 一句话常被拆进好几个 `<w:t>`，去标签后又连回一起。
fn xml_text(xml: &str) -> String {
    let mut out = String::with_capacity(xml.len() / 2);
    let mut chars = xml.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        match c {
            '<' => {
                let end = xml[i..].find('>').map_or(xml.len(), |k| i + k);
                let tag = &xml[i + 1..end];
                let name = tag
                    .split(|c: char| c.is_whitespace())
                    .next()
                    .unwrap_or("")
                    .trim_end_matches('/');
                match name {
                    "/w:p" | "/a:p" | "/text:p" | "/text:h" | "/si" | "/row" | "w:br" | "w:cr"
                    | "a:br" | "text:line-break" => out.push('\n'),
                    "w:tab" | "text:tab" | "/c" | "/table:table-cell" => out.push('\t'),
                    _ => {}
                }
                while chars.peek().is_some_and(|(k, _)| *k <= end) {
                    chars.next();
                }
            }
            '&' => {
                let rest = &xml[i + 1..];
                let semi = rest.find(';').filter(|k| *k <= 10);
                let decoded = semi.and_then(|k| match &rest[..k] {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    e if e.starts_with("#x") => u32::from_str_radix(&e[2..], 16)
                        .ok()
                        .and_then(char::from_u32),
                    e if e.starts_with('#') => e[1..].parse().ok().and_then(char::from_u32),
                    _ => None,
                });
                match (decoded, semi) {
                    (Some(d), Some(k)) => {
                        out.push(d);
                        let stop = i + 1 + k;
                        while chars.peek().is_some_and(|(j, _)| *j <= stop) {
                            chars.next();
                        }
                    }
                    _ => out.push('&'),
                }
            }
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn tmp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("windfm-content-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn q(text: &str) -> ContentQuery {
        ContentQuery {
            text: text.into(),
            ..Default::default()
        }
    }

    fn check(path: &Path, q: &ContentQuery) -> Option<Found> {
        ContentMatcher::new(q)
            .unwrap()
            .check(path, &AtomicBool::new(false))
    }

    #[test]
    fn 各种编码_行号与片段() {
        let d = tmp("enc");
        let utf8 = d.join("u8.txt");
        std::fs::write(&utf8, "第一行\n第二行有 Hello 世界\n").unwrap();
        let f = check(&utf8, &q("hello")).expect("不区分大小写");
        assert_eq!(f.line, 2);
        assert_eq!(f.text, "第二行有 Hello 世界");
        assert!(check(
            &utf8,
            &ContentQuery {
                case_sensitive: true,
                ..q("hello")
            }
        )
        .is_none());

        // UTF-16LE 带 BOM
        let u16 = d.join("u16.txt");
        let mut b = vec![0xFF, 0xFE];
        for u in "abc\r\n中文内容".encode_utf16() {
            b.extend_from_slice(&u.to_le_bytes());
        }
        std::fs::write(&u16, &b).unwrap();
        assert_eq!(check(&u16, &q("中文")).unwrap().line, 2);

        // GBK（简体中文 ANSI）：指定 ANSI 时按系统代码页；这里直接验 GB18030 解码路径
        let gbk = d.join("gbk.txt");
        let (bytes, _, _) = encoding_rs::GBK.encode("配置文件 说明");
        std::fs::write(&gbk, &bytes).unwrap();
        if ansi() == encoding_rs::GB18030 {
            assert!(check(&gbk, &q("说明")).is_some(), "自动认出 GBK");
        }

        // 二进制里的 UTF-16 串（exe 资源）
        let bin = d.join("a.bin");
        let mut b = vec![0u8, 1, 2, 0, 0];
        for u in "Version".encode_utf16() {
            b.extend_from_slice(&u.to_le_bytes());
        }
        b.extend_from_slice(b"\0\0plain ascii\0");
        std::fs::write(&bin, &b).unwrap();
        assert!(check(&bin, &q("version")).is_some(), "二进制里的 UTF-16");
        assert!(check(&bin, &q("plain ascii")).is_some(), "二进制里的 ASCII");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn 全字_正则_不包含_十六进制() {
        let d = tmp("opts");
        let p = d.join("a.rs");
        std::fs::write(&p, "fn main() {\n    let total = 1;\n}\n").unwrap();
        assert!(check(
            &p,
            &ContentQuery {
                whole_word: true,
                ..q("tot")
            }
        )
        .is_none());
        assert!(check(
            &p,
            &ContentQuery {
                whole_word: true,
                ..q("total")
            }
        )
        .is_some());
        let f = check(
            &p,
            &ContentQuery {
                regex: true,
                ..q(r"let\s+\w+ = \d")
            },
        )
        .unwrap();
        assert_eq!(f.line, 2);
        assert!(ContentMatcher::new(&ContentQuery {
            regex: true,
            ..q("(")
        })
        .is_err());
        assert!(check(
            &p,
            &ContentQuery {
                invert: true,
                ..q("total")
            }
        )
        .is_none());
        assert!(check(
            &p,
            &ContentQuery {
                invert: true,
                ..q("nothing")
            }
        )
        .is_some());
        let f = check(
            &p,
            &ContentQuery {
                hex: true,
                ..q("6C 65 74")
            },
        )
        .unwrap();
        assert_eq!(f.text, "偏移 0x10");
        assert!(ContentMatcher::new(&ContentQuery {
            hex: true,
            ..q("4G")
        })
        .is_err());
        assert!(ContentMatcher::new(&q("")).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn 跨块命中_大文件() {
        let d = tmp("chunk");
        let p = d.join("big.txt");
        let mut f = File::create(&p).unwrap();
        // 命中正好跨在第一块与第二块之间
        let pad = CHUNK - 3;
        f.write_all(&vec![b'x'; pad]).unwrap();
        f.write_all(b"NEEDLE\nline2\n").unwrap();
        drop(f);
        let found = check(&p, &q("needle")).expect("跨块也要找到");
        assert_eq!(found.line, 1);
        assert!(found.text.ends_with("NEEDLE") && found.text.starts_with('…'));
        let h = check(
            &p,
            &ContentQuery {
                hex: true,
                ..q("4E 45 45 44")
            },
        )
        .unwrap();
        assert_eq!(h.text, format!("偏移 0x{:X}", pad));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn office_文档正文() {
        let d = tmp("office");
        let p = d.join("a.docx");
        let f = File::create(&p).unwrap();
        let mut z = zip::ZipWriter::new(f);
        let opt = zip::write::SimpleFileOptions::default();
        z.start_file("word/document.xml", opt).unwrap();
        z.write_all(
            br#"<w:document><w:body><w:p><w:r><w:t>Hel</w:t></w:r><w:r><w:t>lo &amp; you</w:t></w:r></w:p><w:p><w:r><w:t>second</w:t></w:r></w:p></w:body></w:document>"#,
        )
        .unwrap();
        z.start_file("word/styles.xml", opt).unwrap();
        z.write_all(b"<w:styles>stylename</w:styles>").unwrap();
        z.finish().unwrap();
        let office = |t: &str| ContentQuery {
            office: true,
            ..q(t)
        };
        let f = check(&p, &office("hello & you")).expect("被拆开的 run 连回一起");
        assert_eq!(f.line, 1);
        assert_eq!(check(&p, &office("second")).unwrap().line, 2);
        assert!(check(&p, &office("stylename")).is_none(), "样式表不算正文");
        assert!(
            check(&p, &q("hello")).is_none(),
            "不开选项时按字节找，压缩过的找不到"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn 片段截取与清理() {
        assert_eq!(snippet("a\tb", 0, 1), "a b");
        let long = format!("{}HIT{}", "a".repeat(300), "b".repeat(300));
        let s = snippet(&long, 300, 303);
        assert!(s.contains("HIT") && s.starts_with('…') && s.ends_with('…'));
        assert!(s.chars().count() <= SNIPPET + 2);
    }

    #[test]
    fn xml_去标签() {
        assert_eq!(
            xml_text("<a:p><a:t>x&lt;y</a:t></a:p><a:p><a:t>&#x4E2D;</a:t></a:p>"),
            "x<y\n中\n"
        );
        assert_eq!(xml_text("a & b"), "a & b", "孤立的 & 原样留着");
    }
}
