//! 目录条目：面板列表里的一行。

use std::time::SystemTime;

/// 条目类型。`Parent` 是列表首行的 `..`，永远排在最前、不可标记。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    Parent,
    Dir,
    File,
    /// 符号链接 / Windows 重解析点。`to_dir` 决定 Enter 是进入还是打开。
    Symlink {
        to_dir: bool,
    },
}

/// 平台属性位的跨平台子集。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Attrs {
    pub hidden: bool,
    pub readonly: bool,
    pub system: bool,
}

#[derive(Clone, Debug)]
pub struct Entry {
    /// 文件名（不含路径）。同一目录内唯一，选中集合按它索引。
    pub name: String,
    pub kind: EntryKind,
    /// 文件大小；目录未计算时 `None`，计算后填入并参与按大小排序。
    pub size: Option<u64>,
    pub modified: Option<SystemTime>,
    pub created: Option<SystemTime>,
    pub attrs: Attrs,
}

impl Entry {
    pub fn parent() -> Self {
        Self {
            name: "..".to_string(),
            kind: EntryKind::Parent,
            size: None,
            modified: None,
            created: None,
            attrs: Attrs::default(),
        }
    }

    /// 是否按目录对待（Enter 进入、排序时靠前）。
    pub fn is_dir_like(&self) -> bool {
        matches!(
            self.kind,
            EntryKind::Parent | EntryKind::Dir | EntryKind::Symlink { to_dir: true }
        )
    }

    pub fn is_parent(&self) -> bool {
        self.kind == EntryKind::Parent
    }

    /// 给人看、给人匹配的名字：[`last_segment`] of `name`。普通目录里就是 `name`；
    /// 搜索结果送到面板时 `name` 是完整路径，这里只取文件名。
    pub fn display_name(&self) -> &str {
        last_segment(&self.name)
    }

    /// 扩展名（不含点，原大小写）。目录与以点开头的隐藏文件（`.gitignore`）返回空——
    /// 后者按 Unix 惯例整个名字就是文件名，不是"空主名 + gitignore 扩展名"。
    pub fn ext(&self) -> &str {
        if self.is_dir_like() {
            return "";
        }
        split_ext(&self.name).1
    }

    /// 主名（去掉扩展名）。目录返回全名。
    pub fn stem(&self) -> &str {
        if self.is_dir_like() {
            return &self.name;
        }
        split_ext(&self.name).0
    }
}

/// 路径的最后一段。名字里没有分隔符（普通条目）就原样返回；搜索结果送到面板时条目名是
/// 完整路径，显示、排序、匹配、改名都只看这一段。
pub fn last_segment(name: &str) -> &str {
    name.rfind(['\\', '/']).map_or(name, |i| &name[i + 1..])
}

/// 把文件名拆成 (主名, 扩展名)。规则：最后一个点之后是扩展名；点在开头（`.bashrc`）或
/// 结尾（`name.`）都不算。名字带路径时（搜索结果送到面板，名字是完整路径）只看最后
/// 一段：`D:\a.b\Makefile` 没有扩展名。
pub fn split_ext(name: &str) -> (&str, &str) {
    let base = name.rfind(['\\', '/']).map_or(0, |i| i + 1);
    match name.rfind('.') {
        Some(i) if i > base && i + 1 < name.len() => (&name[..i], &name[i + 1..]),
        _ => (name, ""),
    }
}

/// 把用户写的扩展名清单（`apk, .ipa; *.jar`，逗号 / 分号 / 空白分隔）拆成小写、
/// 去掉 `*.` 与 `.` 前缀的列表。
pub fn parse_ext_list(text: &str) -> Vec<String> {
    text.split(|c: char| c == ',' || c == ';' || c.is_whitespace())
        .map(|t| t.trim().trim_start_matches("*.").trim_start_matches('.'))
        .filter(|t| !t.is_empty())
        .map(str::to_ascii_lowercase)
        .collect()
}

/// 文件名是否以清单里的某个扩展名结尾（不分大小写）。按「`.扩展名`」后缀比，
/// 所以多段扩展名（`tar.gz`）也能写。
pub fn name_has_ext_in(exts: &[String], name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    exts.iter().any(|e| {
        let e = e
            .trim_start_matches("*.")
            .trim_start_matches('.')
            .to_ascii_lowercase();
        !e.is_empty() && lower.len() > e.len() + 1 && lower.ends_with(&format!(".{e}"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 扩展名清单解析与匹配() {
        let l = parse_ext_list("APK, .ipa;*.jar  tar.gz");
        assert_eq!(l, ["apk", "ipa", "jar", "tar.gz"]);
        assert!(name_has_ext_in(&l, "App.APK"));
        assert!(name_has_ext_in(&l, "a.b.tar.gz"));
        assert!(!name_has_ext_in(&l, "apk"));
        assert!(!name_has_ext_in(&l, "a.zip"));
        assert!(!name_has_ext_in(&[], "a.apk"));
    }

    #[test]
    fn 扩展名拆分遵循点位置规则() {
        assert_eq!(split_ext("a.txt"), ("a", "txt"));
        assert_eq!(split_ext("archive.tar.gz"), ("archive.tar", "gz"));
        assert_eq!(split_ext(".bashrc"), (".bashrc", ""));
        assert_eq!(split_ext("name."), ("name.", ""));
        assert_eq!(split_ext("noext"), ("noext", ""));
        // 名字是完整路径（搜索结果送到面板）：只看最后一段
        assert_eq!(split_ext(r"D:\a.b\Makefile"), (r"D:\a.b\Makefile", ""));
        assert_eq!(split_ext(r"D:\a.b\x.rs"), (r"D:\a.b\x", "rs"));
        assert_eq!(split_ext(r"D:\a\.bashrc"), (r"D:\a\.bashrc", ""));
    }

    #[test]
    fn 目录没有扩展名() {
        let mut e = Entry::parent();
        e.name = "dir.v2".into();
        e.kind = EntryKind::Dir;
        assert_eq!(e.ext(), "");
        assert_eq!(e.stem(), "dir.v2");
    }
}
