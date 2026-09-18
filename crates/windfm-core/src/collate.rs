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
//! # 多音字只用在简拼上
//!
//! 「重庆」的简拼要同时认 `zq` 和 `cq`，但全拼只认主音 `zhongqing`。这不是偷懒，
//! 是两种匹配的形状不同：每个汉字**恰好**贡献一个首字母，所以简拼是一串定长的
//! "每位多候选"，逐位取交集就能匹配，不必回溯；全拼一个字贡献的字母数随读音变
//! （`zhong` 五个、`chong` 五个、`tong` 四个），带多音就成了组合搜索。TC 也是
//! 只做简拼、不做全拼，同一个道理。
//!
//! 排序仍只取主音——排序要的是稳定一致，一个字有两个位置反而没法排。
//!
//! 多音字表收得很全，冷僻读音也在里头（「件」除了 jiàn 还有个 miàn），所以简拼会比
//! 常识稍宽，`mgl` 也能命中「文件管理」。宁可宽一点多命中，也好过按"常用读音"裁剪
//! 之后漏掉真正要找的那个——搜索里漏比多更难受，多打一个字母就能收敛。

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
    ///
    /// 一个字符有多个读音时给主音：这条路上的结果要用来排序，得稳定。
    fn expand(&self, c: char, out: &mut String) -> bool;

    /// `c` 的简拼候选（多音字不止一个），去重后追加到 `out`。
    ///
    /// 默认取 [`expand`](Self::expand) 的首字符——没有多音问题的语言不必重写。
    fn initials(&self, c: char, out: &mut Vec<char>) -> bool {
        let mut buf = String::new();
        if !self.expand(c, &mut buf) {
            return false;
        }
        match buf.chars().next() {
            Some(f) => {
                push_unique(out, f);
                true
            }
            None => false,
        }
    }
}

fn push_unique(v: &mut Vec<char>, c: char) {
    if !v.contains(&c) {
        v.push(c);
    }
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

    fn initials(&self, c: char, out: &mut Vec<char>) -> bool {
        use pinyin::ToPinyinMulti;
        let Some(multi) = c.to_pinyin_multi() else {
            return false;
        };
        for i in 0..multi.count() {
            if let Some(f) = multi.get(i).plain().chars().next() {
                push_unique(out, f);
            }
        }
        true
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

    /// 排序 / 全拼搜索用的键：非拉丁字符换成拉丁串（多音取主音），其余原样。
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

    /// 简拼候选：名字每个字符一格，格里是它所有读音的首字母。
    ///
    /// `文件管理` → `[[w], [j], [g], [l]]`，`重庆` → `[[z, c, t], [q]]`，
    /// ASCII 字符那格就是它自己（小写）。名字里没有任何可展开的字符时返回 `None`。
    pub fn initial_candidates(&self, name: &str) -> Option<Vec<Vec<char>>> {
        if name.is_ascii() || self.list.is_empty() {
            return None;
        }
        let mut out: Vec<Vec<char>> = Vec::with_capacity(name.chars().count());
        let mut touched = false;
        for c in name.chars() {
            if c.is_ascii() {
                out.push(vec![c.to_ascii_lowercase()]);
                continue;
            }
            let mut cand = Vec::new();
            if self.initials_of(c, &mut cand) {
                touched = true;
                out.push(cand);
            } else {
                out.push(vec![c]);
            }
        }
        touched.then_some(out)
    }

    fn expand(&self, c: char, out: &mut String) -> bool {
        self.list.iter().any(|col| col.expand(c, out))
    }

    fn initials_of(&self, c: char, out: &mut Vec<char>) -> bool {
        self.list.iter().any(|col| col.initials(c, out))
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

/// 快速搜索认哪几种写法。默认是 TC 的行为：只从开头匹配，简拼与全拼都认。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MatchOpts {
    /// 名字的任意位置都算命中，而不是只看开头。
    ///
    /// 默认关：开着会"多"命中，目录里有 `sub` 和 `b.txt` 时打 `b` 会先停在 `sub` 上。
    pub anywhere: bool,
    /// 简拼：`wjgl` 命中「文件管理」。多音字的每个读音都认。
    pub initials: bool,
    /// 全拼：`wenjian` 命中「文件」。只认主音。
    pub full: bool,
}

impl Default for MatchOpts {
    fn default() -> Self {
        Self {
            anywhere: false,
            initials: true,
            full: true,
        }
    }
}

impl MatchOpts {
    /// 只按字面从开头匹配，拼音一概不认。
    pub fn literal() -> Self {
        Self {
            anywhere: false,
            initials: false,
            full: false,
        }
    }
}

/// 快速搜索的匹配规则：几条路任意一条命中就算匹配。
///
/// 1. 名字本身（不分大小写）
/// 2. 全拼：`wenjian` 命中「文件」
/// 3. 简拼：`wj` 命中「文件」，多音字每个读音都认
///
/// 每条路各自受 `anywhere` 控制：关着就是从开头匹配，开着是任意位置。
///
/// 查询里带了非 ASCII 字符时只走第 1 条——用户已经打出汉字了，再去比拼音只会
/// 多出些莫名其妙的命中。
pub fn name_matches(name: &str, query: &str, o: &MatchOpts) -> bool {
    if query.is_empty() {
        return true;
    }
    let q = query.to_lowercase();
    if hit(&name.to_lowercase(), &q, o.anywhere) {
        return true;
    }
    // 名字全是 ASCII 就没有拼音可言，查询带汉字则第 1 条已经判过了
    if !q.is_ascii() || name.is_ascii() {
        return false;
    }
    let col = collation();
    if o.full && hit(&col.key(name), &q, o.anywhere) {
        return true;
    }
    if o.initials {
        if let Some(cands) = col.initial_candidates(name) {
            return initials_hit(&cands, &q, o.anywhere);
        }
    }
    false
}

fn hit(hay: &str, needle: &str, anywhere: bool) -> bool {
    if anywhere {
        hay.contains(needle)
    } else {
        hay.starts_with(needle)
    }
}

/// 在"每位多候选"的简拼序列上找 `q`。
///
/// 每个汉字恰好占一格，所以长度是定的：拿 `q` 逐位跟候选集求交，全中就算命中，
/// 不需要回溯。多音字体现为某一格里有好几个字母。
fn initials_hit(cands: &[Vec<char>], q: &str, anywhere: bool) -> bool {
    let qs: Vec<char> = q.chars().collect();
    if qs.is_empty() || qs.len() > cands.len() {
        return false;
    }
    let last = cands.len() - qs.len();
    let starts = if anywhere { 0..=last } else { 0..=0 };
    starts.into_iter().any(|s| {
        qs.iter()
            .enumerate()
            .all(|(k, ch)| cands[s + k].contains(ch))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 任意位置 + 简拼 + 全拼全开，用来单独考察某一条路。
    fn all() -> MatchOpts {
        MatchOpts {
            anywhere: true,
            initials: true,
            full: true,
        }
    }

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
        assert_eq!(c.initial_candidates("文件"), None);
    }

    #[test]
    fn 简拼候选每字一格_多音字一格多个() {
        let c = Collation::builtin();
        let wjgl = c.initial_candidates("文件管理").unwrap();
        assert_eq!(wjgl.len(), 4, "每个汉字恰好占一格");
        for (格, 该有) in wjgl.iter().zip(['w', 'j', 'g', 'l']) {
            assert!(格.contains(&该有), "{格:?} 里该有 {该有}");
        }
        // 断言用包含而不是相等：多音字表里带着冷僻读音（「件」除了 jiàn 还有个
        // miàn），候选会比常识多出几个。宁可宽一点多命中，也好过漏掉正确的读音
        assert!(wjgl[1].contains(&'m'), "冷僻读音也在：{:?}", wjgl[1]);
        // 多音字：「重」的读音里既有 zhong 也有 chong
        let cq = c.initial_candidates("重庆").unwrap();
        assert!(cq[0].contains(&'z'), "主音 zhong：{:?}", cq[0]);
        assert!(cq[0].contains(&'c'), "多音 chong：{:?}", cq[0]);
        assert_eq!(cq[1], vec!['q']);
        // ASCII 那格就是它自己
        assert_eq!(
            c.initial_candidates("文v2"),
            Some(vec![vec!['w'], vec!['v'], vec!['2']])
        );
        // 全 ASCII 没有简拼可言
        assert_eq!(c.initial_candidates("readme"), None);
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
    fn 默认只从开头匹配() {
        let o = MatchOpts::default();
        assert!(name_matches("report.txt", "rep", &o));
        assert!(
            !name_matches("my-report.txt", "report", &o),
            "默认不认中间命中"
        );
        assert!(name_matches("My-Report.txt", "my-r", &o), "不分大小写");
        // 空查询谁都匹配
        assert!(name_matches("anything", "", &o));
    }

    #[test]
    fn 任意位置开关() {
        let mut o = MatchOpts::default();
        assert!(!name_matches("my-report.txt", "report", &o));
        o.anywhere = true;
        assert!(name_matches("my-report.txt", "report", &o));
        // 拼音也跟着这个开关走
        assert!(name_matches("2026年度报告.docx", "ndbg", &o), "中间段简拼");
        o.anywhere = false;
        assert!(
            !name_matches("2026年度报告.docx", "ndbg", &o),
            "只从开头时，简拼也得从头算"
        );
        assert!(
            name_matches("2026年度报告.docx", "2026nd", &o),
            "从头算：数字段也在序列里"
        );
    }

    #[test]
    fn 简拼与全拼各自可关() {
        let mut o = all();
        assert!(name_matches("文件管理器", "wj", &o));
        assert!(name_matches("文件管理器", "wenjian", &o));

        o.initials = false;
        assert!(!name_matches("文件管理器", "wjgl", &o), "关了简拼");
        assert!(name_matches("文件管理器", "wenjian", &o), "全拼还在");

        o.initials = true;
        o.full = false;
        assert!(name_matches("文件管理器", "wjgl", &o), "简拼还在");
        assert!(!name_matches("文件管理器", "wenjian", &o), "关了全拼");

        // 两个都关就只剩字面匹配
        let lit = MatchOpts::literal();
        assert!(!name_matches("文件管理器", "wj", &lit));
        assert!(name_matches("文件管理器", "文件", &lit), "汉字本身照样认");
    }

    #[test]
    fn 多音字只在简拼上认() {
        let o = all();
        // 「重庆」主音 zhong：简拼 zq 和 cq 都该命中
        assert!(name_matches("重庆.txt", "zq", &o), "主音简拼");
        assert!(name_matches("重庆.txt", "cq", &o), "多音简拼");
        // 全拼只认主音——这是有意的取舍，见模块头
        assert!(name_matches("重庆.txt", "zhongqing", &o), "全拼主音");
        assert!(
            !name_matches("重庆.txt", "chongqing", &o),
            "全拼不认多音，带上就成了组合搜索"
        );
    }

    #[test]
    fn 简拼要连着_不能跳字() {
        let o = all();
        // `gl` 在「文件管理」里是连着的两位，`lw` 不是
        assert!(name_matches("文件管理", "gl", &o));
        assert!(!name_matches("文件管理", "lw", &o));
        // 查询比名字长，直接不可能
        assert!(!name_matches("文件", "wjgl", &o));
    }

    #[test]
    fn 打出汉字时不再比拼音() {
        let o = all();
        assert!(name_matches("文件管理器", "文件", &o));
        assert!(!name_matches("文件管理器", "管文", &o), "汉字要按字面连着");
    }
}
