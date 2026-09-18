//! 常用目录菜单：配置里的一张线性表，展开成带分组与分隔线的菜单树。
//!
//! 结构照搬 Total Commander 的 `DirMenu`（`User.ini`）：一条条往下写，`separator`
//! 是分隔线，`submenu` 开一层、`end` 收一层。为什么不直接用 TOML 的嵌套数组——
//! 嵌套数组在 TOML 里写起来是 `[[dirs.items.items]]`，改一项要数括号；线性表加开闭
//! 标记则是"从上往下读一遍就是菜单的样子"，手改配置的人不会写错。
//!
//! 与 TC 的一处**有意不同**：系统目录（桌面 / 文档 / Program Files…）由 [`system_menu`]
//! 内置提供，不写进用户的 `hotdirs.toml`。TC 把它们全写进配置，代价是换台机器、
//! 或系统语言变了就指向一堆不存在的路径，而且用户自己加的目录和系统目录混在一张
//! 表里分不开。内置的那份跟着当前系统走，用户那份只管自己加的。

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// 配置文件里的一行。
///
/// `kind` 留空即普通目录项——老配置没有这个字段，反序列化后就是空串，照常工作。
#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(default)]
pub struct HotDir {
    /// `""` / `"dir"`：目录项；`"separator"`：分隔线；`"submenu"`：开一层；`"end"`：收一层。
    #[serde(skip_serializing_if = "String::is_empty")]
    pub kind: String,
    pub title: String,
    /// 支持 `%VAR%`（环境变量）与 `%$Name%`（系统已知文件夹，名字与 TC 一致）。
    #[serde(skip_serializing_if = "String::is_empty")]
    pub path: String,
}

impl HotDir {
    pub fn dir(title: &str, path: &str) -> Self {
        Self {
            kind: String::new(),
            title: title.into(),
            path: path.into(),
        }
    }
    pub fn separator() -> Self {
        Self {
            kind: "separator".into(),
            ..Default::default()
        }
    }
    pub fn submenu(title: &str) -> Self {
        Self {
            kind: "submenu".into(),
            title: title.into(),
            path: String::new(),
        }
    }
    pub fn end() -> Self {
        Self {
            kind: "end".into(),
            ..Default::default()
        }
    }
}

/// 展开后的菜单节点。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HotNode {
    Dir {
        title: String,
        path: PathBuf,
        mnemonic: Option<char>,
    },
    Separator,
    Submenu {
        title: String,
        mnemonic: Option<char>,
        items: Vec<HotNode>,
    },
}

/// 把线性表展开成树。
///
/// 容错是刻意的：多余的 `end` 忽略，缺失的 `end` 在末尾自动补上。手写的配置里漏一个
/// `end` 是常事，为此让整张菜单消失（或报错弹窗）远比"少收一层"更糟。
///
/// 路径展开不出来的项直接丢掉——`%$SkyDrive%` 这种在没装 OneDrive 的机器上展不开，
/// 留一个点不动的灰项不如不显示。
pub fn build_tree(dirs: &[HotDir]) -> Vec<HotNode> {
    // 栈底是根层，每遇 submenu 压一层。
    let mut stack: Vec<(String, Option<char>, Vec<HotNode>)> =
        vec![(String::new(), None, Vec::new())];
    for d in dirs {
        match d.kind.as_str() {
            "separator" => stack.last_mut().unwrap().2.push(HotNode::Separator),
            "submenu" => {
                let (title, mnemonic) = parse_mnemonic(&d.title);
                stack.push((title, mnemonic, Vec::new()));
            }
            "end" => close_level(&mut stack),
            _ => {
                let Some(path) = expand_path(&d.path) else {
                    continue;
                };
                let (title, mnemonic) = parse_mnemonic(&d.title);
                // 标题空着就拿路径顶上，否则菜单里会出现一条看不见的项
                let title = if title.is_empty() {
                    path.to_string_lossy().into_owned()
                } else {
                    title
                };
                stack.last_mut().unwrap().2.push(HotNode::Dir {
                    title,
                    path,
                    mnemonic,
                });
            }
        }
    }
    // 没闭合的层自动收掉
    while stack.len() > 1 {
        close_level(&mut stack);
    }
    stack.pop().unwrap().2
}

/// 收一层：把栈顶并进父层。空子菜单丢掉——展开后一项不剩（路径全没展开出来）的分组
/// 只会是一个点开什么都没有的空壳。
fn close_level(stack: &mut Vec<(String, Option<char>, Vec<HotNode>)>) {
    if stack.len() <= 1 {
        return; // 多余的 end，忽略
    }
    let (title, mnemonic, items) = stack.pop().unwrap();
    if items.iter().any(|n| !matches!(n, HotNode::Separator)) {
        stack.last_mut().unwrap().2.push(HotNode::Submenu {
            title,
            mnemonic,
            items,
        });
    }
}

/// 从标题里摘出助记字母：`"桌面(&D)"` → `("桌面(D)", Some('D'))`。
///
/// 沿用 TC / Windows 菜单的 `&` 写法，从 TC 的 `User.ini` 直接抄过来就能用。
/// `&&` 是转义的字面 `&`。
pub fn parse_mnemonic(title: &str) -> (String, Option<char>) {
    let mut out = String::with_capacity(title.len());
    let mut mnemonic = None;
    let mut chars = title.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '&' {
            out.push(c);
            continue;
        }
        match chars.peek() {
            Some('&') => {
                chars.next();
                out.push('&');
            }
            Some(&next) => {
                if mnemonic.is_none() {
                    mnemonic = Some(next);
                }
                // `&` 本身不进显示文本，后面那个字母照常显示
            }
            None => out.push('&'), // 末尾的孤立 &，按字面处理
        }
    }
    (out, mnemonic)
}

/// 展开 `%VAR%` / `%$Known%`，返回绝对路径。展不开、或结果为空就返回 `None`。
///
/// 不检查目录是否存在：存在与否随时会变（U 盘、网络盘），那是显示时的事。
pub fn expand_path(raw: &str) -> Option<PathBuf> {
    if raw.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('%') else {
            // 落单的 % 按字面算——路径里带 % 的目录是合法的
            out.push('%');
            rest = after;
            continue;
        };
        let name = &after[..end];
        let value = if let Some(known) = name.strip_prefix('$') {
            known_folder(known)
        } else {
            std::env::var(name).ok().map(PathBuf::from)
        };
        // 有一段展不开，整条就不成立：半截路径指向的地方多半不是用户想去的
        out.push_str(&value?.to_string_lossy());
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    if out.is_empty() {
        return None;
    }
    Some(PathBuf::from(out))
}

/// 系统已知文件夹。名字与 TC 的 `%$Name%` 对齐，方便从 `User.ini` 直接搬配置过来。
pub fn known_folder(name: &str) -> Option<PathBuf> {
    let env = |k: &str| std::env::var(k).ok().map(PathBuf::from);
    let sys = || env("SystemRoot").or_else(|| env("windir"));
    let public = || env("PUBLIC");
    // 不分大小写：TC 的配置里 `%$APPDATA%` 与 `%$AppData%` 混着写
    match name.to_ascii_lowercase().as_str() {
        "desktop" => dirs::desktop_dir(),
        "documents" | "personal" => dirs::document_dir(),
        "downloads" => dirs::download_dir(),
        "pictures" => dirs::picture_dir(),
        "music" => dirs::audio_dir(),
        "videos" => dirs::video_dir(),
        "profile" | "userprofile" => dirs::home_dir(),
        "userprofiles" => env("USERPROFILE").and_then(|p| p.parent().map(PathBuf::from)),
        "appdata" => dirs::config_dir(),
        "local_appdata" | "localappdata" => dirs::data_local_dir(),
        "temp" => Some(std::env::temp_dir()),
        "windows" => sys(),
        "system" => sys().map(|p| p.join("System32")),
        "programfiles" => env("ProgramFiles"),
        "programfilesx86" => env("ProgramFiles(x86)"),
        "programfilescommon" => env("CommonProgramFiles"),
        "programfilescommonx86" => env("CommonProgramFiles(x86)"),
        "programdata" => env("ProgramData"),
        "skydrive" | "onedrive" => env("OneDrive"),
        "sendto" => dirs::config_dir().map(|p| p.join("Microsoft/Windows/SendTo")),
        "favorites" => dirs::home_dir().map(|p| p.join("Favorites")),
        "recent" => dirs::config_dir().map(|p| p.join("Microsoft/Windows/Recent")),
        "startmenu" => dirs::config_dir().map(|p| p.join("Microsoft/Windows/Start Menu")),
        "programs" => {
            dirs::config_dir().map(|p| p.join("Microsoft/Windows/Start Menu/Programs"))
        }
        "startup" => dirs::config_dir()
            .map(|p| p.join("Microsoft/Windows/Start Menu/Programs/Startup")),
        "publicdocuments" => public().map(|p| p.join("Documents")),
        "publicpictures" => public().map(|p| p.join("Pictures")),
        "publicmusic" => public().map(|p| p.join("Music")),
        "publicvideos" => public().map(|p| p.join("Videos")),
        "publicdesktop" => public().map(|p| p.join("Desktop")),
        "publicdownloads" => public().map(|p| p.join("Downloads")),
        _ => None,
    }
}

/// 内置的系统目录菜单。不写进配置文件——理由见模块说明。
///
/// 只留真实存在的项：一个点开全是"目录不存在"的菜单比没有这个菜单更浪费时间。
/// 分组照 TC 的 `DirMenu` 习惯排（常用三项在外，其余收进子菜单），老用户扫一眼就知道
/// 东西在哪。
pub fn system_menu() -> Vec<HotNode> {
    let spec: Vec<HotDir> = vec![
        HotDir::dir("桌面(&D)", "%$Desktop%"),
        HotDir::dir("文档(&M)", "%$Documents%"),
        HotDir::dir("下载(&N)", "%$Downloads%"),
        HotDir::dir("图片(&P)", "%$Pictures%"),
        HotDir::separator(),
        HotDir::submenu("系统(&W)"),
        HotDir::dir("Windows", "%$Windows%"),
        HotDir::dir("System32", "%$System%"),
        HotDir::dir("Program Files", "%$ProgramFiles%"),
        HotDir::dir("Program Files (x86)", "%$ProgramFilesX86%"),
        HotDir::dir("Common Files", "%$ProgramFilesCommon%"),
        HotDir::dir("ProgramData", "%$ProgramData%"),
        HotDir::separator(),
        HotDir::dir("临时目录", "%$Temp%"),
        HotDir::end(),
        HotDir::submenu("用户(&U)"),
        HotDir::dir("主目录", "%$Profile%"),
        HotDir::dir("AppData（漫游）", "%$AppData%"),
        HotDir::dir("AppData（本地）", "%$Local_AppData%"),
        HotDir::separator(),
        HotDir::dir("音乐", "%$Music%"),
        HotDir::dir("视频", "%$Videos%"),
        HotDir::dir("OneDrive", "%$SkyDrive%"),
        HotDir::separator(),
        HotDir::dir("最近使用", "%$Recent%"),
        HotDir::dir("发送到", "%$SendTo%"),
        HotDir::dir("收藏夹", "%$Favorites%"),
        HotDir::dir("开始菜单", "%$StartMenu%"),
        HotDir::dir("启动项", "%$Startup%"),
        HotDir::end(),
        HotDir::submenu("公共(&O)"),
        HotDir::dir("公共桌面", "%$PublicDesktop%"),
        HotDir::dir("公共文档", "%$PublicDocuments%"),
        HotDir::dir("公共下载", "%$PublicDownloads%"),
        HotDir::dir("公共图片", "%$PublicPictures%"),
        HotDir::dir("公共音乐", "%$PublicMusic%"),
        HotDir::dir("公共视频", "%$PublicVideos%"),
        HotDir::end(),
    ];
    prune_missing(build_tree(&spec))
}

/// 去掉指向不存在目录的项，以及因此空掉的分组和落单的分隔线。
fn prune_missing(nodes: Vec<HotNode>) -> Vec<HotNode> {
    let mut out: Vec<HotNode> = Vec::new();
    for n in nodes {
        match n {
            HotNode::Dir { path, .. } if !path.is_dir() => continue,
            HotNode::Submenu {
                title,
                mnemonic,
                items,
            } => {
                let items = prune_missing(items);
                if items.is_empty() {
                    continue;
                }
                out.push(HotNode::Submenu {
                    title,
                    mnemonic,
                    items,
                });
            }
            HotNode::Separator => {
                // 开头的、以及连续的分隔线都没有意义
                if matches!(out.last(), None | Some(HotNode::Separator)) {
                    continue;
                }
                out.push(HotNode::Separator);
            }
            other => out.push(other),
        }
    }
    // 末尾落单的分隔线
    while matches!(out.last(), Some(HotNode::Separator)) {
        out.pop();
    }
    out
}

/// 摊平成一列 `(显示名, 路径)`，供没有子菜单可用的地方（复制 / 移动的目标选择框）。
///
/// 分组不能直接丢掉，否则"图片"会同时来自用户表和公共目录，两行一模一样却指向不同
/// 地方。子菜单标题拼成前缀（`系统 / Windows`），来源就还看得出来。
pub fn flatten_paths(nodes: &[HotNode]) -> Vec<(String, PathBuf)> {
    fn walk(nodes: &[HotNode], prefix: &str, out: &mut Vec<(String, PathBuf)>) {
        for n in nodes {
            match n {
                HotNode::Separator => {}
                HotNode::Dir { title, path, .. } => {
                    let label = if prefix.is_empty() {
                        title.clone()
                    } else {
                        format!("{prefix} / {title}")
                    };
                    out.push((label, path.clone()));
                }
                HotNode::Submenu { title, items, .. } => {
                    let deeper = if prefix.is_empty() {
                        title.clone()
                    } else {
                        format!("{prefix} / {title}")
                    };
                    walk(items, &deeper, out);
                }
            }
        }
    }
    let mut out = Vec::new();
    walk(nodes, "", &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn titles(nodes: &[HotNode]) -> Vec<String> {
        nodes
            .iter()
            .map(|n| match n {
                HotNode::Dir { title, .. } => title.clone(),
                HotNode::Separator => "-".into(),
                HotNode::Submenu { title, .. } => format!("[{title}]"),
            })
            .collect()
    }

    #[test]
    fn 线性表按开闭标记展成树() {
        let dirs = vec![
            HotDir::dir("桌面", "%TEMP%"),
            HotDir::separator(),
            HotDir::submenu("系统"),
            HotDir::dir("里面一", "%TEMP%"),
            HotDir::dir("里面二", "%TEMP%"),
            HotDir::end(),
            HotDir::dir("外面", "%TEMP%"),
        ];
        let tree = build_tree(&dirs);
        assert_eq!(titles(&tree), ["桌面", "-", "[系统]", "外面"]);
        let HotNode::Submenu { items, .. } = &tree[2] else {
            panic!("第三项该是子菜单：{tree:?}");
        };
        assert_eq!(titles(items), ["里面一", "里面二"]);
    }

    #[test]
    fn 子菜单可以套子菜单() {
        let dirs = vec![
            HotDir::submenu("一层"),
            HotDir::submenu("二层"),
            HotDir::dir("深处", "%TEMP%"),
            HotDir::end(),
            HotDir::end(),
        ];
        let tree = build_tree(&dirs);
        let HotNode::Submenu { items, .. } = &tree[0] else {
            panic!("{tree:?}");
        };
        let HotNode::Submenu { items, .. } = &items[0] else {
            panic!("{tree:?}");
        };
        assert_eq!(titles(items), ["深处"]);
    }

    #[test]
    fn 漏写end时在末尾自动收层() {
        // 手写配置漏一个 end 是常事，不该让整张菜单消失。
        let dirs = vec![
            HotDir::submenu("忘了收"),
            HotDir::dir("里面", "%TEMP%"),
        ];
        let tree = build_tree(&dirs);
        assert_eq!(titles(&tree), ["[忘了收]"]);
    }

    #[test]
    fn 多余的end被忽略() {
        let dirs = vec![
            HotDir::end(),
            HotDir::end(),
            HotDir::dir("还在根层", "%TEMP%"),
        ];
        assert_eq!(titles(&build_tree(&dirs)), ["还在根层"]);
    }

    #[test]
    fn 空子菜单不出现在菜单里() {
        // 里面的路径全展不开时，留一个点开啥也没有的空壳没意义
        let dirs = vec![
            HotDir::submenu("全是坏路径"),
            HotDir::dir("没有这个变量", "%WINDFM_NO_SUCH_VAR%"),
            HotDir::separator(),
            HotDir::end(),
            HotDir::dir("好的", "%TEMP%"),
        ];
        assert_eq!(titles(&build_tree(&dirs)), ["好的"]);
    }

    #[test]
    fn 展不开的路径整条丢掉() {
        assert!(expand_path("%WINDFM_NO_SUCH_VAR%\\sub").is_none());
        // 半截也不行：拼出来的路径指向的地方不是用户想去的
        assert!(expand_path("C:\\a\\%WINDFM_NO_SUCH_VAR%").is_none());
        assert!(expand_path("").is_none());
    }

    #[test]
    fn 环境变量与已知文件夹都能展开() {
        let tmp = std::env::temp_dir();
        assert_eq!(expand_path("%TEMP%"), Some(tmp.clone()));
        assert_eq!(expand_path("%$Temp%"), Some(tmp.clone()));
        // 已知文件夹名不分大小写——TC 的配置里两种写法混着来
        assert_eq!(expand_path("%$TEMP%"), Some(tmp.clone()));
        // 变量在中间，前后都拼上
        let joined = expand_path("%TEMP%\\windfm-x").unwrap();
        assert!(joined.starts_with(&tmp) && joined.ends_with("windfm-x"));
        // 不含变量的绝对路径原样通过
        assert_eq!(
            expand_path("C:\\Windows"),
            Some(PathBuf::from("C:\\Windows"))
        );
    }

    #[test]
    fn 落单的百分号按字面处理() {
        // 路径里带 % 的目录是合法的，不该因此整条作废
        assert_eq!(
            expand_path("C:\\100%done"),
            Some(PathBuf::from("C:\\100%done"))
        );
    }

    #[test]
    fn 助记字母从标题里摘出来() {
        assert_eq!(parse_mnemonic("桌面(&D)"), ("桌面(D)".into(), Some('D')));
        assert_eq!(parse_mnemonic("没有助记"), ("没有助记".into(), None));
        // && 是字面量的 &
        assert_eq!(parse_mnemonic("A && B"), ("A & B".into(), None));
        // 只认第一个
        assert_eq!(parse_mnemonic("&A &B"), ("A B".into(), Some('A')));
    }

    #[test]
    fn 标题为空时用路径顶上() {
        let tree = build_tree(&[HotDir::dir("", "%TEMP%")]);
        let HotNode::Dir { title, .. } = &tree[0] else {
            panic!("{tree:?}");
        };
        assert!(!title.is_empty(), "空标题会变成一条看不见的菜单项");
    }

    #[test]
    fn 内置系统菜单里的路径都真实存在() {
        // 这份表是内置的，出现点不动的项就是 bug 而不是用户配歪了
        fn check(nodes: &[HotNode]) {
            for n in nodes {
                match n {
                    HotNode::Dir { path, title, .. } => {
                        assert!(path.is_dir(), "{title} -> {} 不存在", path.display())
                    }
                    HotNode::Submenu { items, .. } => check(items),
                    HotNode::Separator => {}
                }
            }
        }
        let menu = system_menu();
        check(&menu);
        // 任何一台 Windows 上都至少该有桌面
        #[cfg(windows)]
        assert!(
            !menu.is_empty(),
            "内置系统菜单不该是空的（桌面总该存在）"
        );
    }

    #[test]
    fn 摊平时子菜单标题拼成前缀() {
        let dirs = vec![
            HotDir::dir("顶层", "%TEMP%"),
            HotDir::separator(),
            HotDir::submenu("系统"),
            HotDir::dir("里面", "%TEMP%"),
            HotDir::submenu("更里面"),
            HotDir::dir("深处", "%TEMP%"),
            HotDir::end(),
            HotDir::end(),
        ];
        let flat = flatten_paths(&build_tree(&dirs));
        let labels: Vec<&str> = flat.iter().map(|(l, _)| l.as_str()).collect();
        // 分隔线摊平后消失，分组变成前缀
        assert_eq!(labels, ["顶层", "系统 / 里面", "系统 / 更里面 / 深处"]);
    }

    #[test]
    fn 修剪掉开头结尾与连续的分隔线() {
        let nodes = vec![
            HotNode::Separator,
            HotNode::Separator,
            HotNode::Dir {
                title: "a".into(),
                path: std::env::temp_dir(),
                mnemonic: None,
            },
            HotNode::Separator,
            HotNode::Separator,
        ];
        assert_eq!(titles(&prune_missing(nodes)), ["a"]);
    }

    #[test]
    fn 老配置没有kind字段时按目录项处理() {
        // 向后兼容：升级前写下的 hotdirs.toml 里只有 title 与 path
        let cfg: Vec<HotDir> = toml::from_str(
            "[[dirs]]\ntitle = \"旧项\"\npath = \"%TEMP%\"\n",
        )
        .map(|v: std::collections::BTreeMap<String, Vec<HotDir>>| v["dirs"].clone())
        .expect("老格式应当还能解析");
        assert_eq!(cfg[0].kind, "");
        assert_eq!(titles(&build_tree(&cfg)), ["旧项"]);
    }
}
