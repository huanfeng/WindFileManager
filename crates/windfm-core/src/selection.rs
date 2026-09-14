//! 选择模型：TC 语义——**标记集合与光标独立**。
//!
//! 标记按文件名而非行下标存：目录刷新、排序切换、监视器触发的增量更新都会改变下标，
//! 而 TC 用户习惯"刷新后选中还在"。名字在一次目录内唯一。

use std::collections::HashSet;

use crate::entry::Entry;

#[derive(Clone, Debug, Default)]
pub struct Selection {
    marked: HashSet<String>,
    /// 光标行（`entries` 下标）。空列表时为 0。
    pub cursor: usize,
    /// Shift 范围选择的锚点。
    pub anchor: Option<usize>,
}

impl Selection {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_marked(&self, name: &str) -> bool {
        self.marked.contains(name)
    }

    pub fn count(&self) -> usize {
        self.marked.len()
    }

    pub fn clear(&mut self) {
        self.marked.clear();
    }

    /// 标记/取消某个条目。`..` 不可标记，静默忽略。
    pub fn set(&mut self, entry: &Entry, on: bool) {
        if entry.is_parent() {
            return;
        }
        if on {
            self.marked.insert(entry.name.clone());
        } else {
            self.marked.remove(&entry.name);
        }
    }

    pub fn toggle(&mut self, entry: &Entry) {
        let on = !self.is_marked(&entry.name);
        self.set(entry, on);
    }

    pub fn mark_all(&mut self, entries: &[Entry]) {
        for e in entries {
            self.set(e, true);
        }
    }

    pub fn invert(&mut self, entries: &[Entry]) {
        for e in entries {
            self.toggle(e);
        }
    }

    /// 把 `[a, b]`（含两端，顺序不限）范围内的条目全部设为 `on`。
    pub fn set_range(&mut self, entries: &[Entry], a: usize, b: usize, on: bool) {
        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
        for e in entries.iter().take(hi + 1).skip(lo) {
            self.set(e, on);
        }
    }

    /// 目录刷新后丢掉已不存在的名字。
    pub fn retain_existing(&mut self, entries: &[Entry]) {
        let names: HashSet<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        self.marked.retain(|n| names.contains(n.as_str()));
        if self.cursor >= entries.len() {
            self.cursor = entries.len().saturating_sub(1);
        }
    }

    /// 按列表顺序返回已标记的名字。
    pub fn marked_in_order(&self, entries: &[Entry]) -> Vec<String> {
        entries
            .iter()
            .filter(|e| self.is_marked(&e.name))
            .map(|e| e.name.clone())
            .collect()
    }

    /// 操作对象：有标记用标记，否则用光标所在条目（`..` 除外）。TC 的 F5/F8 语义。
    pub fn targets(&self, entries: &[Entry]) -> Vec<String> {
        let marked = self.marked_in_order(entries);
        if !marked.is_empty() {
            return marked;
        }
        match entries.get(self.cursor) {
            Some(e) if !e.is_parent() => vec![e.name.clone()],
            _ => Vec::new(),
        }
    }

    /// 已标记条目的字节数与个数（目录未计算大小时不计）。
    pub fn marked_stats(&self, entries: &[Entry]) -> (u64, usize) {
        let mut bytes = 0;
        let mut n = 0;
        for e in entries {
            if self.is_marked(&e.name) {
                n += 1;
                bytes += e.size.unwrap_or(0);
            }
        }
        (bytes, n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::EntryKind;

    fn e(name: &str) -> Entry {
        Entry {
            name: name.into(),
            kind: EntryKind::File,
            size: Some(10),
            modified: None,
            created: None,
            attrs: Default::default(),
        }
    }

    #[test]
    fn 标记按名字保存刷新后仍在() {
        let mut v = vec![Entry::parent(), e("a"), e("b"), e("c")];
        let mut s = Selection::new();
        s.toggle(&v[2]);
        s.toggle(&v[0]); // `..` 不可标记
        assert_eq!(s.count(), 1);
        // 重排后名字仍能命中
        v.swap(1, 2);
        assert!(s.is_marked("b"));
        assert_eq!(s.marked_in_order(&v), vec!["b"]);
        // 文件消失后被清掉
        v.retain(|x| x.name != "b");
        s.retain_existing(&v);
        assert_eq!(s.count(), 0);
    }

    #[test]
    fn 操作对象优先标记否则光标() {
        let v = vec![Entry::parent(), e("a"), e("b")];
        let mut s = Selection::new();
        s.cursor = 0;
        assert!(s.targets(&v).is_empty(), "光标在 .. 上没有操作对象");
        s.cursor = 2;
        assert_eq!(s.targets(&v), vec!["b"]);
        s.set_range(&v, 2, 1, true);
        assert_eq!(s.targets(&v), vec!["a", "b"]);
        s.invert(&v);
        assert_eq!(s.count(), 0);
    }
}
