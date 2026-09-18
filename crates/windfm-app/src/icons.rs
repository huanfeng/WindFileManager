//! 文件图标缓存：`IconKey` → windui `Image`，**异步**取图。
//!
//! 此前是在 paint 里同步向系统要图标。按扩展名查的那些不碰磁盘、微秒级；但 exe / lnk /
//! ico / url 是按完整路径查，`SHGetFileInfo` 要打开文件读资源，lnk 还要解析快捷方式的
//! 目标——桌面、开始菜单这种满是快捷方式的目录，首屏几十个图标能把 UI 线程卡上一两秒，
//! 目标在网络盘上更是直接挂住，"打开一个目录很慢、有缓存后才快"就是它。
//!
//! 现在 paint 只查缓存：没有就画通用图标并把键排给工作线程，取回来经 `UiMsg::Icons`
//! 回到 UI 线程写进缓存并请求重绘——用户看到的是"列表先出来，图标随后逐个补上"。
//! 工作线程一次攒一小批再送回：一屏几十行在同一帧里连着排进来，一趟送回只重绘一次。

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::mpsc;

use windui::prelude::Image;

use windfm_shell::{file_icon_rgba, IconKey, RgbaIcon};

/// 一次取图请求：图标键 + 期望边长。
///
/// 尺寸进键是必须的：同一个 `.jpg` 在详细模式要 16 像素的类型图标、在大图标模式
/// 要 48 像素的缩略图，不带尺寸的话两种模式会互相覆盖对方的缓存。
pub type IconReq = (IconKey, u32);

/// 工作线程取回的一批图标（`None` = 系统没给，此后一直画通用图标）。
pub type IconBatch = Vec<(IconReq, Option<RgbaIcon>)>;

/// 取一张图：系统缩略图 → 自己解码 → 系统图标。
///
/// 三级的顺序是有讲究的：
///
/// 1. **系统缩略图**认得的格式远不止图片——视频首帧、PSD、Office 封面、RAW，都由
///    对应的缩略图提供程序给图，与资源管理器完全一致，而且走系统自己的缩略图缓存。
/// 2. 系统给不出时**自己解码**：便携版跑在没装解码器的机器上、或格式冷门到系统不认
///    （webp 在旧系统上就是），image crate 还能救回来一批。
/// 3. 都不行才退回**类型图标**——至少能看出这是个什么文件。
fn fetch(key: &IconKey, size: u32) -> Option<RgbaIcon> {
    match key {
        IconKey::Thumb(path) => windfm_shell::thumbnail_rgba(path, size)
            .or_else(|| decode_scaled(path, size))
            .or_else(|| windfm_shell::big_icon_rgba(key, size)),
        // 48 档不在 SHGetFileInfo 的能力范围内（它最大给 32），走系统图像列表
        _ if size > 32 => windfm_shell::big_icon_rgba(key, size),
        _ => file_icon_rgba(key, size),
    }
}

/// 送进解码器的字节上限。
const DECODE_BYTES_MAX: u64 = 64 * 1024 * 1024;
/// 像素上限。**压缩后的字节数说明不了解码后要占多少内存**：一张 20 MB 的 JPEG 可以是
/// 一亿像素，解成 RGBA 就是 400 MB。四千万像素约合 8000×5000，比相机直出宽裕。
const DECODE_PIXELS_MAX: u64 = 40_000_000;

/// 自己解码并缩到 `size`。只在系统给不出缩略图时才走到这儿。
fn decode_scaled(path: &std::path::Path, size: u32) -> Option<RgbaIcon> {
    let len = std::fs::metadata(path).ok()?.len();
    if len > DECODE_BYTES_MAX {
        return None;
    }
    let reader = image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?;
    // 尺寸从文件头读出来，**解码之前**就能拦住——这正是不只按字节数设限的意义
    let (w, h) = reader.into_dimensions().ok()?;
    if u64::from(w) * u64::from(h) > DECODE_PIXELS_MAX {
        return None;
    }
    let img = image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?;
    // thumbnail 是为缩小优化过的（先按整数倍降采样），比通用 resize 快得多
    let small = img.thumbnail(size, size).to_rgba8();
    Some(RgbaIcon {
        width: small.width(),
        height: small.height(),
        rgba: small.into_raw(),
    })
}

/// 一批最多攒多少个再送回。
const BATCH_MAX: usize = 64;
/// 取图超过这么久就先把手里的送回去，不等整批取完。
///
/// 按扩展名查的图标是微秒级的，攒满一批再送很划算——一屏几十行在同一帧里连着排
/// 进来，一趟送回只重绘一次。但内容缩略图要真去读文件，一张几十毫秒，整批 64 张
/// 就是好几秒，期间一张也不显示。按耗时分批同时照顾两种：快的照样整批走，慢的
/// 每隔这么久就露一批出来，像资源管理器那样逐个浮现。
const FLUSH_AFTER: std::time::Duration = std::time::Duration::from_millis(80);
/// 缓存上限：按路径取的图标（exe / lnk）每个文件一张，目录切走后没人再引用，无限长会
/// 慢慢吃内存；超过就把已就绪的整体清掉（排队中的留着，否则取回来没处放）。
const CACHE_MAX: usize = 4096;

enum Slot {
    /// 已排给工作线程，等它送回。
    Pending,
    Ready(Option<Rc<Image>>),
}

pub struct IconCache {
    map: HashMap<IconReq, Slot>,
    req: mpsc::Sender<IconReq>,
}

impl IconCache {
    /// `deliver` 在工作线程上被调用，把取回的一批送回 UI 线程；返回 false 表示接收方
    /// 已消失、线程退出。
    pub fn new(deliver: impl Fn(IconBatch) -> bool + Send + 'static) -> Self {
        let (req, rx) = mpsc::channel::<IconReq>();
        std::thread::Builder::new()
            .name("windfm-icons".into())
            .spawn(move || {
                // SHGetFileInfo 要求调用线程已初始化 COM（解析 lnk 走 IShellLink）。
                windfm_shell::init_thread_com();
                while let Ok(first) = rx.recv() {
                    let mut keys = vec![first];
                    while keys.len() < BATCH_MAX {
                        match rx.try_recv() {
                            Ok(k) => keys.push(k),
                            Err(_) => break,
                        }
                    }
                    let mut batch: IconBatch = Vec::new();
                    let mut since = std::time::Instant::now();
                    let mut alive = true;
                    for (k, size) in keys {
                        let icon = fetch(&k, size);
                        batch.push(((k, size), icon));
                        if since.elapsed() >= FLUSH_AFTER {
                            alive = deliver(std::mem::take(&mut batch));
                            if !alive {
                                break;
                            }
                            since = std::time::Instant::now();
                        }
                    }
                    if !alive || (!batch.is_empty() && !deliver(batch)) {
                        break;
                    }
                }
            })
            .expect("spawn icon thread");
        Self {
            map: HashMap::new(),
            req,
        }
    }

    /// 查缓存；没有则排队并返回 `None`（调用方画通用图标，图标到了会重绘）。
    pub fn get(&mut self, key: IconKey, size: u32) -> Option<Rc<Image>> {
        let req = (key, size);
        match self.map.get(&req) {
            Some(Slot::Ready(img)) => return img.clone(),
            Some(Slot::Pending) => return None,
            None => {}
        }
        if self.map.len() >= CACHE_MAX {
            self.map.retain(|_, s| matches!(s, Slot::Pending));
        }
        let _ = self.req.send(req.clone());
        self.map.insert(req, Slot::Pending);
        None
    }

    /// 工作线程送回的一批：写进缓存。返回是否有图标真的到了（决定要不要重绘；
    /// 一批全是"系统没给"就不用重绘，通用图标本来就画着）。
    pub fn deliver(&mut self, batch: IconBatch) -> bool {
        let mut changed = false;
        for (key, icon) in batch {
            let img = icon
                .and_then(|i| Image::from_rgba(i.width, i.height, &i.rgba).ok())
                .map(Rc::new);
            changed |= img.is_some();
            self.map.insert(key, Slot::Ready(img));
        }
        changed
    }

    /// 当前排队中、尚未取回的图标数。
    #[cfg(test)]
    pub fn pending(&self) -> usize {
        self.map
            .values()
            .filter(|s| matches!(s, Slot::Pending))
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn 首次查询排队_取回后命中() {
        let (tx, rx) = mpsc::channel::<IconBatch>();
        let mut cache = IconCache::new(move |b| tx.send(b).is_ok());
        assert!(
            cache.get(IconKey::Dir, 16).is_none(),
            "首次查询没有现成图标"
        );
        assert!(
            cache.get(IconKey::Dir, 16).is_none(),
            "排队中再查不重复排队"
        );
        assert_eq!(cache.pending(), 1);
        let batch = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("工作线程应送回一批");
        assert_eq!(batch.len(), 1);
        assert_eq!(batch[0].0, (IconKey::Dir, 16));
        let got_icon = batch[0].1.is_some();
        let changed = cache.deliver(batch);
        assert_eq!(changed, got_icon, "有图标到了才需要重绘");
        assert_eq!(cache.pending(), 0);
        assert_eq!(
            cache.get(IconKey::Dir, 16).is_some(),
            got_icon,
            "送回后查询命中（有系统图标的平台上应有图）"
        );
    }

    #[test]
    fn 同一目标的不同尺寸各缓存各的() {
        // 同一个目录在详细模式要 16 像素、大图标模式要 48 像素，两者不能互相顶掉
        let (tx, rx) = mpsc::channel::<IconBatch>();
        let mut cache = IconCache::new(move |b| tx.send(b).is_ok());
        assert!(cache.get(IconKey::Dir, 16).is_none());
        assert!(cache.get(IconKey::Dir, 48).is_none());
        assert_eq!(cache.pending(), 2, "两个尺寸各排各的队");

        let mut seen = Vec::new();
        while seen.len() < 2 {
            let batch = rx
                .recv_timeout(Duration::from_secs(5))
                .expect("工作线程应送回");
            for (req, icon) in &batch {
                seen.push((req.1, icon.is_some()));
            }
            cache.deliver(batch);
        }
        seen.sort_by_key(|(s, _)| *s);
        assert_eq!(seen[0].0, 16);
        assert_eq!(seen[1].0, 48);
        assert_eq!(cache.pending(), 0);
    }
}
