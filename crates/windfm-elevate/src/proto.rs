//! 主程序与辅助进程之间的消息格式：一问一答，小端定长头 + 变长体。
//!
//! 两端是同一个 exe 的同一个版本，所以不做版本协商；但辅助进程以管理员身份运行，
//! 读进来的长度一律设上限，畸形输入只会让连接断掉，不会撑爆内存。

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// 一次写入的数据块上限。客户端按这个切块。
pub const MAX_CHUNK: usize = 1 << 20;
const MAX_PATH_UNITS: usize = 32 * 1024;
const MAX_PATHS: usize = 1 << 16;
const MAX_MESSAGE: usize = 4096;

#[derive(Debug, PartialEq, Eq)]
pub enum Req {
    Mkdir(PathBuf),
    MkdirAll(PathBuf),
    Rename(PathBuf, PathBuf),
    RemoveFile(PathBuf),
    RemoveDir(PathBuf),
    CreateNew(PathBuf),
    /// 创建（覆盖）文件，回一个句柄号给后续 `Write` / `Close` 用。
    Open(PathBuf),
    Write(u32, Vec<u8>),
    Close(u32),
    SetModified(PathBuf, SystemTime),
    Trash(Vec<PathBuf>),
}

/// 应答：成功带一个数（`Open` 的句柄号，其余为 0），失败带错误。
pub type Resp = Result<u32, io::Error>;

fn w_u8(w: &mut impl Write, v: u8) -> io::Result<()> {
    w.write_all(&[v])
}

fn w_u32(w: &mut impl Write, v: u32) -> io::Result<()> {
    w.write_all(&v.to_le_bytes())
}

fn w_i64(w: &mut impl Write, v: i64) -> io::Result<()> {
    w.write_all(&v.to_le_bytes())
}

fn w_bytes(w: &mut impl Write, b: &[u8]) -> io::Result<()> {
    w_u32(w, b.len() as u32)?;
    w.write_all(b)
}

/// 路径按原样传：Windows 上是 UTF-16 码元，不经过有损的 UTF-8 转换。
fn w_path(w: &mut impl Write, p: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let units: Vec<u16> = p.as_os_str().encode_wide().collect();
        w_u32(w, units.len() as u32)?;
        for u in units {
            w.write_all(&u.to_le_bytes())?;
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::ffi::OsStrExt;
        w_bytes(w, p.as_os_str().as_bytes())
    }
}

fn r_u8(r: &mut impl Read) -> io::Result<u8> {
    let mut b = [0u8; 1];
    r.read_exact(&mut b)?;
    Ok(b[0])
}

fn r_u32(r: &mut impl Read) -> io::Result<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}

fn r_i64(r: &mut impl Read) -> io::Result<i64> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b)?;
    Ok(i64::from_le_bytes(b))
}

fn bad(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("消息格式错误：{what}"))
}

fn r_len(r: &mut impl Read, max: usize, what: &str) -> io::Result<usize> {
    let n = r_u32(r)? as usize;
    if n > max {
        return Err(bad(what));
    }
    Ok(n)
}

fn r_bytes(r: &mut impl Read, max: usize, what: &str) -> io::Result<Vec<u8>> {
    let n = r_len(r, max, what)?;
    let mut v = vec![0u8; n];
    r.read_exact(&mut v)?;
    Ok(v)
}

fn r_path(r: &mut impl Read) -> io::Result<PathBuf> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        let n = r_len(r, MAX_PATH_UNITS, "路径过长")?;
        let mut raw = vec![0u8; n * 2];
        r.read_exact(&mut raw)?;
        let units: Vec<u16> = raw
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        Ok(PathBuf::from(std::ffi::OsString::from_wide(&units)))
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::ffi::OsStringExt;
        let b = r_bytes(r, MAX_PATH_UNITS * 4, "路径过长")?;
        Ok(PathBuf::from(std::ffi::OsString::from_vec(b)))
    }
}

/// 时间拆成相对 UNIX 纪元的有符号秒 + 纳秒，纪元之前的时间也能来回。
fn w_time(w: &mut impl Write, t: SystemTime) -> io::Result<()> {
    let (secs, nanos) = match t.duration_since(UNIX_EPOCH) {
        Ok(d) => (d.as_secs() as i64, d.subsec_nanos()),
        Err(e) => {
            let d = e.duration();
            // 纪元前 1.5 秒 = -2 秒 + 0.5 秒，纳秒部分恒为正
            if d.subsec_nanos() == 0 {
                (-(d.as_secs() as i64), 0)
            } else {
                (-(d.as_secs() as i64) - 1, 1_000_000_000 - d.subsec_nanos())
            }
        }
    };
    w_i64(w, secs)?;
    w_u32(w, nanos)
}

fn r_time(r: &mut impl Read) -> io::Result<SystemTime> {
    let secs = r_i64(r)?;
    let nanos = r_u32(r)?;
    if nanos >= 1_000_000_000 {
        return Err(bad("纳秒越界"));
    }
    let t = if secs >= 0 {
        UNIX_EPOCH.checked_add(Duration::new(secs as u64, nanos))
    } else {
        UNIX_EPOCH
            .checked_sub(Duration::from_secs(secs.unsigned_abs()))
            .and_then(|t| t.checked_add(Duration::from_nanos(nanos as u64)))
    };
    t.ok_or_else(|| bad("时间越界"))
}

pub fn write_req(w: &mut impl Write, req: &Req) -> io::Result<()> {
    match req {
        Req::Mkdir(p) => {
            w_u8(w, 1)?;
            w_path(w, p)
        }
        Req::MkdirAll(p) => {
            w_u8(w, 2)?;
            w_path(w, p)
        }
        Req::Rename(a, b) => {
            w_u8(w, 3)?;
            w_path(w, a)?;
            w_path(w, b)
        }
        Req::RemoveFile(p) => {
            w_u8(w, 4)?;
            w_path(w, p)
        }
        Req::RemoveDir(p) => {
            w_u8(w, 5)?;
            w_path(w, p)
        }
        Req::CreateNew(p) => {
            w_u8(w, 6)?;
            w_path(w, p)
        }
        Req::Open(p) => {
            w_u8(w, 7)?;
            w_path(w, p)
        }
        Req::Write(h, data) => {
            w_u8(w, 8)?;
            w_u32(w, *h)?;
            w_bytes(w, data)
        }
        Req::Close(h) => {
            w_u8(w, 9)?;
            w_u32(w, *h)
        }
        Req::SetModified(p, t) => {
            w_u8(w, 10)?;
            w_path(w, p)?;
            w_time(w, *t)
        }
        Req::Trash(paths) => {
            w_u8(w, 11)?;
            w_u32(w, paths.len() as u32)?;
            for p in paths {
                w_path(w, p)?;
            }
            Ok(())
        }
    }?;
    w.flush()
}

/// 读一条请求。对端正常关闭（读到 EOF）时返回 `Ok(None)`。
pub fn read_req(r: &mut impl Read) -> io::Result<Option<Req>> {
    let op = match r_u8(r) {
        Ok(op) => op,
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    };
    let req = match op {
        1 => Req::Mkdir(r_path(r)?),
        2 => Req::MkdirAll(r_path(r)?),
        3 => Req::Rename(r_path(r)?, r_path(r)?),
        4 => Req::RemoveFile(r_path(r)?),
        5 => Req::RemoveDir(r_path(r)?),
        6 => Req::CreateNew(r_path(r)?),
        7 => Req::Open(r_path(r)?),
        8 => Req::Write(r_u32(r)?, r_bytes(r, MAX_CHUNK, "数据块过大")?),
        9 => Req::Close(r_u32(r)?),
        10 => Req::SetModified(r_path(r)?, r_time(r)?),
        11 => {
            let n = r_len(r, MAX_PATHS, "路径过多")?;
            let mut v = Vec::with_capacity(n);
            for _ in 0..n {
                v.push(r_path(r)?);
            }
            Req::Trash(v)
        }
        _ => return Err(bad("未知操作")),
    };
    Ok(Some(req))
}

/// 错误按系统错误码传（对端还原出来的 `kind` 与文案和本地失败时一致）；
/// 没有错误码的退化成文字。
pub fn write_resp(w: &mut impl Write, resp: &Resp) -> io::Result<()> {
    match resp {
        Ok(v) => {
            w_u8(w, 0)?;
            w_u32(w, *v)?;
        }
        Err(e) => {
            w_u8(w, 1)?;
            w_u32(w, e.raw_os_error().unwrap_or(0) as u32)?;
            let msg = e.to_string();
            let mut end = msg.len().min(MAX_MESSAGE);
            while !msg.is_char_boundary(end) {
                end -= 1;
            }
            w_bytes(w, &msg.as_bytes()[..end])?;
        }
    }
    w.flush()
}

pub fn read_resp(r: &mut impl Read) -> io::Result<Resp> {
    match r_u8(r)? {
        0 => Ok(Ok(r_u32(r)?)),
        1 => {
            let code = r_u32(r)? as i32;
            let msg =
                String::from_utf8_lossy(&r_bytes(r, MAX_MESSAGE, "错误信息过长")?).into_owned();
            Ok(Err(if code != 0 {
                io::Error::from_raw_os_error(code)
            } else {
                io::Error::other(msg)
            }))
        }
        _ => Err(bad("未知应答")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round(req: Req) {
        let mut buf = Vec::new();
        write_req(&mut buf, &req).unwrap();
        let back = read_req(&mut buf.as_slice()).unwrap().unwrap();
        assert_eq!(back, req);
    }

    #[test]
    fn 各种请求来回一致() {
        round(Req::Mkdir(PathBuf::from(r"C:\Program Files\新建文件夹")));
        round(Req::Rename(PathBuf::from("a"), PathBuf::from("b 😀")));
        round(Req::Write(7, vec![1, 2, 3]));
        round(Req::Close(7));
        round(Req::Trash(vec![PathBuf::from("x"), PathBuf::from("y")]));
        let t = UNIX_EPOCH + Duration::new(1_700_000_000, 123_456_789);
        round(Req::SetModified(PathBuf::from("t"), t));
        let before = UNIX_EPOCH - Duration::new(5, 250_000_000);
        round(Req::SetModified(PathBuf::from("t"), before));
    }

    #[test]
    fn 空流是正常结束() {
        assert!(read_req(&mut [].as_slice()).unwrap().is_none());
    }

    #[test]
    fn 超长长度直接拒绝而不分配() {
        let mut buf = vec![8u8];
        buf.extend_from_slice(&1u32.to_le_bytes());
        buf.extend_from_slice(&u32::MAX.to_le_bytes());
        assert!(read_req(&mut buf.as_slice()).is_err());
    }

    #[test]
    fn 系统错误码原样还原() {
        let mut buf = Vec::new();
        write_resp(&mut buf, &Err(io::Error::from_raw_os_error(5))).unwrap();
        let e = read_resp(&mut buf.as_slice()).unwrap().unwrap_err();
        assert_eq!(e.raw_os_error(), Some(5));
        let mut buf = Vec::new();
        write_resp(&mut buf, &Ok(42)).unwrap();
        assert_eq!(read_resp(&mut buf.as_slice()).unwrap().unwrap(), 42);
    }
}
