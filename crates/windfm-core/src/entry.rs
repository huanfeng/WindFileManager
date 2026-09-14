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

/// 把文件名拆成 (主名, 扩展名)。规则：最后一个点之后是扩展名；点在开头（`.bashrc`）或
/// 结尾（`name.`）都不算。
pub fn split_ext(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if i > 0 && i + 1 < name.len() => (&name[..i], &name[i + 1..]),
        _ => (name, ""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 扩展名拆分遵循点位置规则() {
        assert_eq!(split_ext("a.txt"), ("a", "txt"));
        assert_eq!(split_ext("archive.tar.gz"), ("archive.tar", "gz"));
        assert_eq!(split_ext(".bashrc"), (".bashrc", ""));
        assert_eq!(split_ext("name."), ("name.", ""));
        assert_eq!(split_ext("noext"), ("noext", ""));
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
