//! 按内容比较两个文件：大小不同直接判不同；相同则分块逐字节比，报第一个差异的偏移。
//! 不做逐行 diff——那是外部比较工具的活（配置 `compare_tool`），这里回答的是
//! "这俩到底一不一样、从哪儿开始不一样"。

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Same {
        bytes: u64,
    },
    /// 第一个不同字节的偏移；两文件大小不同时偏移取较短者的长度（前缀相同）或更早的差异处。
    Differ {
        offset: u64,
        len_a: u64,
        len_b: u64,
    },
}

const CHUNK: usize = 256 * 1024;

pub fn compare_files(a: &Path, b: &Path) -> io::Result<Outcome> {
    let mut fa = File::open(a)?;
    let mut fb = File::open(b)?;
    let len_a = fa.metadata()?.len();
    let len_b = fb.metadata()?.len();
    let mut ba = vec![0u8; CHUNK];
    let mut bb = vec![0u8; CHUNK];
    let mut offset = 0u64;
    loop {
        let na = fill(&mut fa, &mut ba)?;
        let nb = fill(&mut fb, &mut bb)?;
        let n = na.min(nb);
        if let Some(i) = ba[..n].iter().zip(&bb[..n]).position(|(x, y)| x != y) {
            return Ok(Outcome::Differ {
                offset: offset + i as u64,
                len_a,
                len_b,
            });
        }
        offset += n as u64;
        if na != nb {
            return Ok(Outcome::Differ {
                offset,
                len_a,
                len_b,
            });
        }
        if n == 0 {
            return Ok(Outcome::Same { bytes: offset });
        }
    }
}

/// 读满缓冲区或到文件尾（`read` 一次可能只给一部分）。
fn fill(f: &mut File, buf: &mut [u8]) -> io::Result<usize> {
    let mut got = 0;
    while got < buf.len() {
        let n = f.read(&mut buf[got..])?;
        if n == 0 {
            break;
        }
        got += n;
    }
    Ok(got)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("windfm-cmp-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn 相同_不同_长短() {
        let d = temp("basic");
        let big: Vec<u8> = (0..(CHUNK * 2 + 17)).map(|i| (i % 251) as u8).collect();
        let mut big2 = big.clone();
        big2[CHUNK + 5] ^= 1;
        std::fs::write(d.join("a"), &big).unwrap();
        std::fs::write(d.join("a2"), &big).unwrap();
        std::fs::write(d.join("b"), &big2).unwrap();
        std::fs::write(d.join("short"), &big[..CHUNK + 100]).unwrap();
        assert_eq!(
            compare_files(&d.join("a"), &d.join("a2")).unwrap(),
            Outcome::Same {
                bytes: big.len() as u64
            }
        );
        assert_eq!(
            compare_files(&d.join("a"), &d.join("b")).unwrap(),
            Outcome::Differ {
                offset: (CHUNK + 5) as u64,
                len_a: big.len() as u64,
                len_b: big.len() as u64
            }
        );
        // 前缀相同、一个更短：差异偏移 = 短者长度
        assert_eq!(
            compare_files(&d.join("a"), &d.join("short")).unwrap(),
            Outcome::Differ {
                offset: (CHUNK + 100) as u64,
                len_a: big.len() as u64,
                len_b: (CHUNK + 100) as u64
            }
        );
        std::fs::write(d.join("e1"), b"").unwrap();
        std::fs::write(d.join("e2"), b"").unwrap();
        assert_eq!(
            compare_files(&d.join("e1"), &d.join("e2")).unwrap(),
            Outcome::Same { bytes: 0 }
        );
        let _ = std::fs::remove_dir_all(&d);
    }
}
