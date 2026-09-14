//! 排序：自然序（数字按数值比较）、目录优先、`..` 恒在首行。

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};

use crate::entry::Entry;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SortKey {
    #[default]
    Name,
    Ext,
    Size,
    Modified,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SortOrder {
    #[default]
    Asc,
    Desc,
}

impl SortOrder {
    pub fn flip(self) -> Self {
        match self {
            SortOrder::Asc => SortOrder::Desc,
            SortOrder::Desc => SortOrder::Asc,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SortSpec {
    pub key: SortKey,
    pub order: SortOrder,
    /// 目录始终排在文件之前（TC 默认）。
    pub dirs_first: bool,
}

impl Default for SortSpec {
    fn default() -> Self {
        Self {
            key: SortKey::Name,
            order: SortOrder::Asc,
            dirs_first: true,
        }
    }
}

impl SortSpec {
    /// 点击表头：同一列翻转方向，换列则升序。
    pub fn toggle(&mut self, key: SortKey) {
        if self.key == key {
            self.order = self.order.flip();
        } else {
            self.key = key;
            self.order = SortOrder::Asc;
        }
    }
}

/// 自然序比较：大小写不敏感，连续数字按数值比较（`file2` < `file10`）。
/// 数值相等时短的在前（`01` < `1`？不——按位数少的在前，`1` < `01`），
/// 全部相等时回退到区分大小写的字节序以保证全序。
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let mut ai = a.chars().peekable();
    let mut bi = b.chars().peekable();
    loop {
        match (ai.peek().copied(), bi.peek().copied()) {
            (None, None) => break,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(ca), Some(cb)) if ca.is_ascii_digit() && cb.is_ascii_digit() => {
                let na = take_digits(&mut ai);
                let nb = take_digits(&mut bi);
                // 去掉前导零后按长度再按字典序比较，等价于比数值且不受位数上限约束。
                let ta = na.trim_start_matches('0');
                let tb = nb.trim_start_matches('0');
                let ord = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
                if ord != Ordering::Equal {
                    return ord;
                }
                // 数值相等：位数少的在前（`1` < `01`）。
                let ord = na.len().cmp(&nb.len());
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (Some(ca), Some(cb)) => {
                let la = fold(ca);
                let lb = fold(cb);
                if la != lb {
                    return la.cmp(&lb);
                }
                ai.next();
                bi.next();
            }
        }
    }
    a.cmp(b)
}

fn take_digits(it: &mut std::iter::Peekable<std::str::Chars<'_>>) -> String {
    let mut s = String::new();
    while let Some(c) = it.peek() {
        if c.is_ascii_digit() {
            s.push(*c);
            it.next();
        } else {
            break;
        }
    }
    s
}

/// 大小写折叠：ASCII 走小写；其他字符按 `to_lowercase` 首个字符（够用且不分配）。
fn fold(c: char) -> char {
    if c.is_ascii() {
        c.to_ascii_lowercase()
    } else {
        c.to_lowercase().next().unwrap_or(c)
    }
}

/// 就地排序。`..` 恒在首行；`dirs_first` 时目录整体在文件前；目录之间按名字排
/// （按大小排序时目录多半没有大小，按名字更稳定；按日期时目录也按日期）。
pub fn sort_entries(entries: &mut [Entry], spec: &SortSpec) {
    entries.sort_by(|a, b| {
        // `..` 永远最前
        match (a.is_parent(), b.is_parent()) {
            (true, true) => return Ordering::Equal,
            (true, false) => return Ordering::Less,
            (false, true) => return Ordering::Greater,
            _ => {}
        }
        if spec.dirs_first {
            match (a.is_dir_like(), b.is_dir_like()) {
                (true, false) => return Ordering::Less,
                (false, true) => return Ordering::Greater,
                _ => {}
            }
        }
        let both_dirs = a.is_dir_like() && b.is_dir_like();
        let primary = match spec.key {
            SortKey::Name => natural_cmp(&a.name, &b.name),
            SortKey::Ext => {
                if both_dirs {
                    natural_cmp(&a.name, &b.name)
                } else {
                    natural_cmp(a.ext(), b.ext()).then_with(|| natural_cmp(&a.name, &b.name))
                }
            }
            SortKey::Size => {
                if both_dirs && a.size.is_none() && b.size.is_none() {
                    natural_cmp(&a.name, &b.name)
                } else {
                    a.size
                        .unwrap_or(0)
                        .cmp(&b.size.unwrap_or(0))
                        .then_with(|| natural_cmp(&a.name, &b.name))
                }
            }
            SortKey::Modified => a
                .modified
                .cmp(&b.modified)
                .then_with(|| natural_cmp(&a.name, &b.name)),
        };
        match spec.order {
            SortOrder::Asc => primary,
            SortOrder::Desc => primary.reverse(),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::EntryKind;

    fn file(name: &str, size: u64) -> Entry {
        Entry {
            name: name.into(),
            kind: EntryKind::File,
            size: Some(size),
            modified: None,
            created: None,
            attrs: Default::default(),
        }
    }
    fn dir(name: &str) -> Entry {
        Entry {
            name: name.into(),
            kind: EntryKind::Dir,
            size: None,
            modified: None,
            created: None,
            attrs: Default::default(),
        }
    }
    fn names(v: &[Entry]) -> Vec<&str> {
        v.iter().map(|e| e.name.as_str()).collect()
    }

    #[test]
    fn 自然序数字按数值比较() {
        assert_eq!(natural_cmp("file2", "file10"), Ordering::Less);
        assert_eq!(natural_cmp("File10", "file2"), Ordering::Greater);
        assert_eq!(natural_cmp("a", "B"), Ordering::Less);
        assert_eq!(natural_cmp("1", "01"), Ordering::Less);
        assert_eq!(natural_cmp("abc", "abc"), Ordering::Equal);
        assert_eq!(natural_cmp("v1.10", "v1.9"), Ordering::Greater);
    }

    #[test]
    fn 父目录恒在首行且目录优先() {
        let mut v = vec![
            file("b.txt", 1),
            dir("z"),
            Entry::parent(),
            file("a.txt", 2),
            dir("A"),
        ];
        sort_entries(&mut v, &SortSpec::default());
        assert_eq!(names(&v), vec!["..", "A", "z", "a.txt", "b.txt"]);
    }

    #[test]
    fn 按大小降序时目录仍按名字() {
        let mut v = vec![file("s.txt", 1), file("l.txt", 100), dir("b"), dir("a")];
        let spec = SortSpec {
            key: SortKey::Size,
            order: SortOrder::Desc,
            dirs_first: true,
        };
        sort_entries(&mut v, &spec);
        // 降序把目录间的名字序也反过来了——这与 TC 一致（整列反转）。
        assert_eq!(names(&v), vec!["b", "a", "l.txt", "s.txt"]);
    }

    #[test]
    fn 表头切换同列翻转换列升序() {
        let mut s = SortSpec::default();
        s.toggle(SortKey::Name);
        assert_eq!(s.order, SortOrder::Desc);
        s.toggle(SortKey::Size);
        assert_eq!((s.key, s.order), (SortKey::Size, SortOrder::Asc));
    }
}
