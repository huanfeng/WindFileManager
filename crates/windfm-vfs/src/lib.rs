//! 虚拟文件系统。操作引擎只依赖 [`Vfs`] trait，本地目录、压缩包（后续）、内存测试替身
//! 走同一接口，跨 provider 的复制自然成立。

pub mod archive;
pub mod local;
pub mod results;
pub mod walk;

use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::SystemTime;

use windfm_core::{Attrs, Entry};

/// 单个路径的元数据（`list` 之外按需查询用）。
#[derive(Clone, Debug)]
pub struct Meta {
    pub is_dir: bool,
    pub is_symlink: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub attrs: Attrs,
}

pub trait Vfs: Send + Sync {
    /// 列出目录。`show_hidden=false` 时过滤隐藏/系统项。**不含** `..`——那是面板层的事。
    fn list(&self, dir: &Path, show_hidden: bool) -> io::Result<Vec<Entry>>;
    /// 不跟随符号链接的元数据。
    fn metadata(&self, path: &Path) -> io::Result<Meta>;
    fn mkdir(&self, path: &Path) -> io::Result<()>;
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()>;
    fn remove_file(&self, path: &Path) -> io::Result<()>;
    /// 删除**空**目录。递归删除由引擎自底向上逐个来，这样才有进度与逐项错误。
    fn remove_dir(&self, path: &Path) -> io::Result<()>;
    fn open_read(&self, path: &Path) -> io::Result<Box<dyn Read + Send>>;
    /// 创建（覆盖）文件写入。
    fn create(&self, path: &Path) -> io::Result<Box<dyn Write + Send>>;
    /// 带提示的创建：目标 provider 若一开始就得知道修改时间 / 大小（往 zip 里写条目要在
    /// 条目头里定下这些），走这个入口；本地文件系统无所谓，默认退回 [`Vfs::create`]。
    /// 写完必须 `flush()` 才算落盘——没 flush 就 drop 视为放弃。
    fn create_with(
        &self,
        path: &Path,
        _modified: Option<SystemTime>,
        _size_hint: Option<u64>,
    ) -> io::Result<Box<dyn Write + Send>> {
        self.create(path)
    }
    /// 复制后保留修改时间。不支持的 provider 返回 Ok 即可。
    fn set_modified(&self, path: &Path, time: SystemTime) -> io::Result<()>;
    fn exists(&self, path: &Path) -> bool {
        self.metadata(path).is_ok()
    }
}

pub type VfsRef = Arc<dyn Vfs>;

/// 本地文件系统 provider。
pub fn local() -> VfsRef {
    Arc::new(local::LocalFs)
}

/// 本地 + 压缩包的组合 provider：应用默认用这个。
/// zip 可读写；tar 家族（gz / bz2 / xz / zst）、7z、rar 只读，写入会返回
/// [`io::ErrorKind::Unsupported`] 并说明是哪种格式。
pub fn composite() -> VfsRef {
    Arc::new(archive::CompositeFs::new())
}

pub use archive::{
    archive_format, create_empty_zip, inside_archive, is_archive_name, known_archive_format,
    probe_archive, set_archive_extensions, set_zip_level, split_archive_path, Format, ZipLevel,
};
