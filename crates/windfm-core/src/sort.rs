//! 排序：自然序（数字按数值比较）、目录优先、`..` 恒在首行。
//!
//! 名字先经 [`collate`](crate::collate) 翻成拉丁键再比，中文名字才排得出拼音序。

use std::borrow::Cow;
use std::cmp::Ordering;

use serde::{Deserialize, Serialize};

use crate::collate::collation;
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
///
/// 整个比较不分配：数字段用字节下标切出 `&str` 子串。排一个十万条目的目录要做上百万次
/// 比较，每次比较分配两个 String 的版本在这种目录上能差出几十毫秒。
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (ab, bb) = (a.as_bytes(), b.as_bytes());
    let (mut i, mut j) = (0usize, 0usize);
    loop {
        match (a[i..].chars().next(), b[j..].chars().next()) {
            (None, None) => break,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(ca), Some(cb)) if ca.is_ascii_digit() && cb.is_ascii_digit() => {
                let ea = digits_end(ab, i);
                let eb = digits_end(bb, j);
                let (na, nb) = (&a[i..ea], &b[j..eb]);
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
                i = ea;
                j = eb;
            }
            (Some(ca), Some(cb)) => {
                let la = fold(ca);
                let lb = fold(cb);
                if la != lb {
                    return la.cmp(&lb);
                }
                i += ca.len_utf8();
                j += cb.len_utf8();
            }
        }
    }
    a.cmp(b)
}

/// 从 `from` 起连续 ASCII 数字的结束下标。
fn digits_end(s: &[u8], from: usize) -> usize {
    let mut k = from;
    while k < s.len() && s[k].is_ascii_digit() {
        k += 1;
    }
    k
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
    // 排序键先一次性算好（decorate-sort-undecorate）。放进比较闭包里算是不行的：
    // 闭包要被调 n log n 次，一个十万条目的中文目录就是上百万次查拼音表加分配。
    // 纯 ASCII 的名字 `key` 直接借出原串，这条路上一个字节都不分配。
    let col = collation();
    let keys: Vec<Cow<str>> = entries
        .iter()
        .map(|e| col.key(last_segment(&e.name)))
        .collect();

    let ents = &*entries;
    let mut order: Vec<u32> = (0..ents.len() as u32).collect();
    order.sort_by(|&i, &j| {
        let (i, j) = (i as usize, j as usize);
        cmp_entries(&ents[i], &ents[j], &keys[i], &keys[j], spec)
    });
    apply_permutation(entries, &mut order);
}

/// 名字落在哪一档：符号 < 数字 < 拉丁字母 < 其它（汉字、假名、西里尔…）。
///
/// 中英文要先分组再各自排序，不然拼音键会把两者搅在一起：「文件」的键是 wenjian，
/// 正好插在 web 和 word 中间，一眼看去像是乱的。分档之后中文整体排在英文之后，
/// 与资源管理器一致。
///
/// 只看首字符：真正让人觉得"混了"的就是开头那一下，逐字符分档反而会让
/// `a文件` 和 `ab` 的先后变得难以捉摸。
fn script_class(name: &str) -> u8 {
    match name.chars().next() {
        None => 0,
        Some(c) if c.is_ascii_digit() => 1,
        Some(c) if c.is_ascii_alphabetic() => 2,
        // 其余 ASCII 是符号：`_tmp`、`.gitignore` 这类排在最前
        Some(c) if c.is_ascii() => 0,
        Some(_) => 3,
    }
}

/// 两条目的先后。`ka` / `kb` 是各自名字的排序键（见 [`Collation::key`]）。
///
/// [`Collation::key`]: crate::collate::Collation::key
/// 按名字排时比的那一段：名字带路径（搜索结果送到面板时名字是完整路径）就只比最后
/// 一段，与面板上先显示的文件名一致。普通名字里没有分隔符，原样返回。
fn last_segment(name: &str) -> &str {
    name.rfind(['\\', '/']).map_or(name, |i| &name[i + 1..])
}

fn cmp_entries(a: &Entry, b: &Entry, ka: &str, kb: &str, spec: &SortSpec) -> Ordering {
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
    // 先分档再比键：档位用**原名**判，键里的汉字早就变成拉丁字母了
    let by_name = || {
        script_class(last_segment(&a.name))
            .cmp(&script_class(last_segment(&b.name)))
            .then_with(|| natural_cmp(ka, kb))
    };
    let primary = match spec.key {
        SortKey::Name => by_name(),
        SortKey::Ext => {
            if both_dirs {
                by_name()
            } else {
                // 扩展名不走拼音：它几乎总是 ASCII，就算不是，用户也是按字面认它的
                natural_cmp(a.ext(), b.ext()).then_with(by_name)
            }
        }
        SortKey::Size => {
            if both_dirs && a.size.is_none() && b.size.is_none() {
                by_name()
            } else {
                a.size
                    .unwrap_or(0)
                    .cmp(&b.size.unwrap_or(0))
                    .then_with(by_name)
            }
        }
        SortKey::Modified => a.modified.cmp(&b.modified).then_with(by_name),
    };
    match spec.order {
        SortOrder::Asc => primary,
        SortOrder::Desc => primary.reverse(),
    }
}

/// 按 `perm` 就地重排：排完后 `v[i]` 是原来的 `v[perm[i]]`（`perm` 存的是**源**下标）。
///
/// 走环置换而不是 `map(clone).collect()`：后者要把每个 `Entry`（含两个 `String`）
/// 整个复制一遍，这里只做交换，零分配。
///
/// 别把它换成那个更眼熟的两行写法
/// （`while perm[i] != i { swap(v, i, perm[i]); swap(perm, i, perm[i]) }`）——
/// 那一版实现的是"`perm[i]` 是**目标**位置"，语义正好相反，接上这里的 `order`
/// 排出来的列表是乱的。
fn apply_permutation<T>(v: &mut [T], perm: &mut [u32]) {
    for i in 0..v.len() {
        // 沿着 i 所在的环走一圈，把每个元素一次性送到位
        let mut cur = i;
        while perm[cur] as usize != i {
            let next = perm[cur] as usize;
            v.swap(cur, next);
            perm[cur] = cur as u32;
            cur = next;
        }
        perm[cur] = cur as u32;
    }
}

#[cfg(test)]
mod perm_tests {
    use super::apply_permutation;

    fn apply(v: &[&str], perm: &[u32]) -> Vec<String> {
        let mut v: Vec<String> = v.iter().map(|s| s.to_string()).collect();
        let mut p = perm.to_vec();
        apply_permutation(&mut v, &mut p);
        v
    }

    #[test]
    fn 置换按源下标重排() {
        // perm[i] 是源下标：新的第 0 位要放原来的第 2 位
        assert_eq!(apply(&["A", "B", "C"], &[2, 0, 1]), ["C", "A", "B"]);
        assert_eq!(apply(&["A", "B"], &[1, 0]), ["B", "A"]);
        assert_eq!(apply(&["A", "B", "C"], &[0, 1, 2]), ["A", "B", "C"]);
        // 多个环
        assert_eq!(
            apply(&["A", "B", "C", "D"], &[1, 0, 3, 2]),
            ["B", "A", "D", "C"]
        );
        // 整条倒过来
        assert_eq!(
            apply(&["A", "B", "C", "D", "E"], &[4, 3, 2, 1, 0]),
            ["E", "D", "C", "B", "A"]
        );
        assert!(apply(&[], &[]).is_empty());
    }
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
    fn 中英文分组排_而不是按拼音混在一起() {
        let mut v = vec![
            file("word.doc", 1),
            file("文件.txt", 1),
            file("web.html", 1),
            file("2026.log", 1),
            file("_tmp", 1),
            file("北京.md", 1),
        ];
        sort_entries(&mut v, &SortSpec::default());
        assert_eq!(
            names(&v),
            [
                "_tmp",
                "2026.log",
                "web.html",
                "word.doc",
                "北京.md",
                "文件.txt"
            ],
            "符号 → 数字 → 英文 → 中文，各档内部再各自排"
        );
        // 钉住真正的坑：「文件」的拼音键是 wenjian，不分档的话会落到 web 和 word 中间
        let 文件 = v.iter().position(|e| e.name == "文件.txt").unwrap();
        let word = v.iter().position(|e| e.name == "word.doc").unwrap();
        assert!(文件 > word, "中文整体排在英文之后，不按拼音插进去");
    }

    #[test]
    fn 同档内中文仍按拼音序() {
        let mut v = vec![
            file("张三.txt", 1),
            file("李四.txt", 1),
            file("北京.txt", 1),
        ];
        sort_entries(&mut v, &SortSpec::default());
        assert_eq!(names(&v), ["北京.txt", "李四.txt", "张三.txt"], "b < l < z");
    }

    #[test]
    fn 首字符是英文的中文名跟英文一起排() {
        // 分档只看首字符：`a文件` 的开头是 a，就该待在英文那一档里
        let mut v = vec![file("b.txt", 1), file("a文件.txt", 1), file("中文.txt", 1)];
        sort_entries(&mut v, &SortSpec::default());
        assert_eq!(names(&v), ["a文件.txt", "b.txt", "中文.txt"]);
    }

    #[test]
    fn 自然序数字按数值比较() {
        assert_eq!(natural_cmp("file2", "file10"), Ordering::Less);
        assert_eq!(natural_cmp("File10", "file2"), Ordering::Greater);
        assert_eq!(natural_cmp("a", "B"), Ordering::Less);
        assert_eq!(natural_cmp("1", "01"), Ordering::Less);
        assert_eq!(natural_cmp("abc", "abc"), Ordering::Equal);
        assert_eq!(natural_cmp("v1.10", "v1.9"), Ordering::Greater);
        // 多字节字符与数字混排：字节下标切数字段不能切到字符中间
        assert_eq!(natural_cmp("文件9", "文件10"), Ordering::Less);
        assert_eq!(natural_cmp("Ärger2", "ärger10"), Ordering::Less);
        assert_eq!(natural_cmp("a007b", "a7b"), Ordering::Greater);
        assert_eq!(natural_cmp("a7b", "a07c"), Ordering::Less);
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
    fn 名字是完整路径时按文件名排() {
        let mut v = vec![
            file(r"D:\a\zeta.txt", 1),
            file(r"C:\z\alpha.txt", 1),
            file(r"D:\m\Beta.txt", 1),
        ];
        sort_entries(&mut v, &SortSpec::default());
        assert_eq!(
            names(&v),
            vec![r"C:\z\alpha.txt", r"D:\m\Beta.txt", r"D:\a\zeta.txt"]
        );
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
