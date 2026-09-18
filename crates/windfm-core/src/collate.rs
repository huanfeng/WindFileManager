//! 文字归并：把名字翻成可比较、可搜索的拉丁键。
//!
//! 为什么需要：UTF-8 下汉字是按码点排的，排出来是编码序不是拼音序——`张` 落在
//! `李` 前面纯属偶然。中文用户期望的是拼音序。搜索同理：打 `wj` 想找到「文件」，
//! 打 `jian` 想找到「文件」中间那个字。
//!
//! 为什么是注册表而不是把拼音表直接焊进 [`natural_cmp`](crate::natural_cmp)：
//! 日文假名、韩文谚文、德文变音是同一类问题（本地字符 → 拉丁键），但各自的映射表
//! 毫不相干，混在一个函数里会越长越难看。[`Collator`] 一个字符进、一段 ASCII 出，
//! 不持有状态、不看上下文，以后要换成配置驱动的映射表、甚至挪到进程外，调用方
//! 一行都不用改。
//!
//! 有意识的取舍：**不处理多音字**。「重庆」按 `zhong` 而不是 `chong` 排。要判多音
//! 得看词而不是字，得带词库、得分词，代价远超收益——文件名里的人名地名本来就没有
//! 公认顺序，排得稳定一致比排得"对"更要紧。

use std::borrow::Cow;
use std::sync::OnceLock;

/// 一种语言的字符 → 拉丁键映射。
pub trait Collator: Send + Sync {
    /// 诊断用的名字，也是以后配置里点名启用某一种的标识。
    fn id(&self) -> &'static str;

    /// 把 `c` 展开成拉丁键追加到 `out`（`中` → `zhong`），归自己管就返回 `true`。
    ///
    /// 不归自己管时**必须原样返回 `false` 且不碰 `out`**——注册表要靠这个往下一个
    /// collator 试。展开结果应当全小写 ASCII，比较和搜索都指望这一点。
    fn expand(&self, c: char, out: &mut String) -> bool;
}

/// 汉字 → 无声调拼音。
pub struct PinyinCollator;

impl Collator for PinyinCollator {
    fn id(&self) -> &'static str {
        "pinyin"
    }

    fn expand(&self, c: char, out: &mut String) -> bool {
        use pinyin::ToPinyin;
        match c.to_pinyin() {
            Some(p) => {
                out.push_str(p.plain());
                true
            }
            None => false,
        }
    }
}

/// 按顺序试的 collator 表。顺序即优先级，先认领的说了算。
pub struct Collation {
    list: Vec<Box<dyn Collator>>,
}

impl Collation {
    /// 内置一套：目前只有拼音。
    pub fn builtin() -> Self {
        Self {
            list: vec![Box::new(PinyinCollator)],
        }
    }

    /// 空表：任何字符都不展开，`key` 恒等于原名。测试用，也是"关掉拼音"的形态。
    pub fn empty() -> Self {
        Self { list: Vec::new() }
    }

    pub fn push(&mut self, c: Box<dyn Collator>) {
        self.list.push(c);
    }

    pub fn ids(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.list.iter().map(|c| c.id())
    }

    /// 排序 / 搜索用的键：非拉丁字符换成拉丁串，其余原样。
    ///
    /// 纯 ASCII 的名字（绝大多数）直接借出去，一个字节都不分配——这条捷径是有意义的，
    /// 排一个十万条目的目录要取十万次键。
    pub fn key<'a>(&self, name: &'a str) -> Cow<'a, str> {
        if name.is_ascii() || self.list.is_empty() {
            return Cow::Borrowed(name);
        }
        let mut out = String::with_capacity(name.len());
        let mut touched = false;
        for c in name.chars() {
            if c.is_ascii() {
                out.push(c.to_ascii_lowercase());
                continue;
            }
            if self.expand(c, &mut out) {
                touched = true;
            } else {
                // 没人认领：原样留着，至少保证全序仍然成立
                out.push(c);
            }
        }
        if touched {
            Cow::Owned(out)
        } else {
            // 有非 ASCII 但没人认得（俄文、emoji…），别白占一个 String
            Cow::Borrowed(name)
        }
    }

    /// 首字母串：`文件管理v2` → `wjglv2`。名字里没有任何可展开的字符时返回 `None`。
    pub fn initials(&self, name: &str) -> Option<String> {
        if name.is_ascii() || self.list.is_empty() {
            return None;
        }
        let mut out = String::new();
        let mut buf = String::new();
        let mut touched = false;
        for c in name.chars() {
            if c.is_ascii() {
                out.push(c.to_ascii_lowercase());
                continue;
            }
            buf.clear();
            if self.expand(c, &mut buf) {
                if let Some(f) = buf.chars().next() {
                    out.push(f);
                    touched = true;
                }
            } else {
                out.push(c);
            }
        }
        touched.then_some(out)
    }

    fn expand(&self, c: char, out: &mut String) -> bool {
        self.list.iter().any(|col| col.expand(c, out))
    }
}

impl Default for Collation {
    fn default() -> Self {
        Self::builtin()
    }
}

/// 全局那一份。拼音表是只读的静态数据，没有按面板分开的理由。
pub fn collation() -> &'static Collation {
    static C: OnceLock<Collation> = OnceLock::new();
    C.get_or_init(Collation::builtin)
}

/// 快速搜索的匹配规则：三条路任意一条命中就算匹配。
///
/// 1. 名字本身包含 `query`（不分大小写，**任意位置**而非只看开头）
/// 2. 全拼包含：`wenjian` 命中「文件」
/// 3. 首字母包含：`wj` 命中「文件」
///
/// 查询里带了非 ASCII 字符时只走第 1 条——用户已经打出汉字了，再去比拼音只会
/// 多出些莫名其妙的命中。
pub fn name_matches(name: &str, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    let q = query.to_lowercase();
    if name.to_lowercase().contains(&q) {
        return true;
    }
    if !q.is_ascii() || name.is_ascii() {
        return false;
    }
    let col = collation();
    if col.key(name).contains(&q) {
        return true;
    }
    col.initials(name)
        .is_some_and(|ini| ini.contains(&q))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 汉字换成拼音_英文原样借出() {
        let c = Collation::builtin();
        assert_eq!(c.key("文件"), "wenjian");
        assert_eq!(c.key("report.txt"), "report.txt");
        // 纯 ASCII 必须是借的，不是新分配的
        assert!(matches!(c.key("report.txt"), Cow::Borrowed(_)));
        // 混排：ASCII 段顺带压成小写，好跟拼音比
        assert_eq!(c.key("文件A.txt"), "wenjiana.txt");
    }

    #[test]
    fn 没人认领的字符原样留着() {
        let c = Collation::builtin();
        // 西里尔字母没有 collator 管，但仍要能排、能比
        assert_eq!(c.key("Привет"), "Привет");
        assert!(matches!(c.key("Привет"), Cow::Borrowed(_)));
    }

    #[test]
    fn 空表等于关掉拼音() {
        let c = Collation::empty();
        assert_eq!(c.key("文件"), "文件");
        assert_eq!(c.initials("文件"), None);
    }

    #[test]
    fn 首字母串() {
        let c = Collation::builtin();
        assert_eq!(c.initials("文件管理").as_deref(), Some("wjgl"));
        assert_eq!(c.initials("文件管理v2").as_deref(), Some("wjglv2"));
        // 全 ASCII 没有首字母可言
        assert_eq!(c.initials("readme"), None);
    }

    #[test]
    fn 拼音序_而不是码点序() {
        // 张 U+5F20 比 李 U+674E 小，按码点排「张」会跑到「李」前面。
        // 拼音序里 l < z，必须反过来——这正是码点序不能拿来当中文排序的实证。
        assert!('张' < '李', "前提：码点上张比李小");
        let c = Collation::builtin();
        assert!(c.key("李四") < c.key("张三"), "拼音序 l < z");
        assert!(c.key("北京") < c.key("上海"), "b < s");
    }

    #[test]
    fn 任意位置匹配_而不是只看开头() {
        assert!(name_matches("my-report.txt", "report"), "中间也要命中");
        assert!(name_matches("My-Report.txt", "report"), "不分大小写");
        assert!(!name_matches("my-report.txt", "zzz"));
        // 空查询谁都匹配
        assert!(name_matches("anything", ""));
    }

    #[test]
    fn 拼音搜索() {
        assert!(name_matches("文件管理器", "wj"), "首字母");
        assert!(name_matches("文件管理器", "wjgl"), "首字母连打");
        assert!(name_matches("文件管理器", "wenjian"), "全拼");
        assert!(name_matches("文件管理器", "jianguan"), "全拼中间段");
        assert!(name_matches("文件管理器", "文件"), "汉字本身");
        assert!(!name_matches("文件管理器", "abc"));
        // 首字母不该乱命中：`gl` 在「文件管理」里是连着的，`lw` 不是
        assert!(name_matches("文件管理", "gl"));
        assert!(!name_matches("文件管理", "lw"));
    }

    #[test]
    fn 中英混排的名字() {
        assert!(name_matches("2026年度报告v2.docx", "ndbg"), "中间段首字母");
        assert!(name_matches("2026年度报告v2.docx", "2026"), "数字段");
        assert!(name_matches("2026年度报告v2.docx", "baogao"), "全拼");
        assert!(name_matches("2026年度报告v2.docx", "docx"), "扩展名");
    }
}
