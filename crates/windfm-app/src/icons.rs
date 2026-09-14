//! 文件图标缓存：`IconKey` → windui `Image`。按扩展名共享，首次取用时同步向系统要。

use std::collections::HashMap;
use std::rc::Rc;

use windui::prelude::Image;

use windfm_shell::{file_icon_rgba, IconKey};

#[derive(Default)]
pub struct IconCache {
    map: HashMap<IconKey, Option<Rc<Image>>>,
}

impl IconCache {
    pub fn get(&mut self, key: IconKey) -> Option<Rc<Image>> {
        if let Some(v) = self.map.get(&key) {
            return v.clone();
        }
        let img = file_icon_rgba(&key, 16)
            .and_then(|i| Image::from_rgba(i.width, i.height, &i.rgba).ok())
            .map(Rc::new);
        // 按路径取的图标（exe / lnk）每个文件一张；目录切换后没人再引用，
        // 缓存无限长会慢慢吃内存，这里粗暴地在过多时整体清掉。
        if self.map.len() > 2048 {
            self.map.clear();
        }
        self.map.insert(key, img.clone());
        img
    }
}
