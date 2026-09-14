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

/// 工作线程取回的一批图标（`None` = 系统没给，此后一直画通用图标）。
pub type IconBatch = Vec<(IconKey, Option<RgbaIcon>)>;

/// 一批最多攒多少个再送回。
const BATCH_MAX: usize = 64;
/// 缓存上限：按路径取的图标（exe / lnk）每个文件一张，目录切走后没人再引用，无限长会
/// 慢慢吃内存；超过就把已就绪的整体清掉（排队中的留着，否则取回来没处放）。
const CACHE_MAX: usize = 4096;

enum Slot {
    /// 已排给工作线程，等它送回。
    Pending,
    Ready(Option<Rc<Image>>),
}

pub struct IconCache {
    map: HashMap<IconKey, Slot>,
    req: mpsc::Sender<IconKey>,
}

impl IconCache {
    /// `deliver` 在工作线程上被调用，把取回的一批送回 UI 线程；返回 false 表示接收方
    /// 已消失、线程退出。
    pub fn new(deliver: impl Fn(IconBatch) -> bool + Send + 'static) -> Self {
        let (req, rx) = mpsc::channel::<IconKey>();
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
                    let batch: IconBatch = keys
                        .into_iter()
                        .map(|k| {
                            let icon = file_icon_rgba(&k, 16);
                            (k, icon)
                        })
                        .collect();
                    if !deliver(batch) {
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
    pub fn get(&mut self, key: IconKey) -> Option<Rc<Image>> {
        match self.map.get(&key) {
            Some(Slot::Ready(img)) => return img.clone(),
            Some(Slot::Pending) => return None,
            None => {}
        }
        if self.map.len() >= CACHE_MAX {
            self.map.retain(|_, s| matches!(s, Slot::Pending));
        }
        let _ = self.req.send(key.clone());
        self.map.insert(key, Slot::Pending);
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
        assert!(cache.get(IconKey::Dir).is_none(), "首次查询没有现成图标");
        assert!(cache.get(IconKey::Dir).is_none(), "排队中再查不重复排队");
        assert_eq!(cache.pending(), 1);
        let batch = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("工作线程应送回一批");
        assert_eq!(batch.len(), 1);
        assert_eq!(batch[0].0, IconKey::Dir);
        let got_icon = batch[0].1.is_some();
        let changed = cache.deliver(batch);
        assert_eq!(changed, got_icon, "有图标到了才需要重绘");
        assert_eq!(cache.pending(), 0);
        assert_eq!(
            cache.get(IconKey::Dir).is_some(),
            got_icon,
            "送回后查询命中（有系统图标的平台上应有图）"
        );
    }
}
