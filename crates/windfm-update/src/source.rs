//! 最新发布信息从哪来。
//!
//! 源码仓库是私有的，包与发布说明挂在公开的 `huanfeng/scoop-bucket` 上（见
//! `.github/workflows/release.yml` 头部）。所以这里读的也是那边：
//!
//! 1. **版本号**读 bucket 里的 scoop manifest（`raw.githubusercontent.com`，普通静态文件）。
//!    不走 GitHub API 列 releases：API 匿名只有每小时 60 次、按出口 IP 算，公司 / 校园
//!    NAT 后面几个人一起用就会被限；静态文件没有这个问题。manifest 又恰好是发布流程
//!    最后一步写的——它更新了才算「用户真的装得到」，比 tag 更贴近用户视角。
//! 2. **更新说明**读该版本的 Release 正文（API，一次一条），失败不影响「有新版」这件事。

use std::time::Duration;

use serde::Deserialize;

use crate::channel::APP_NAME;
use crate::version::Version;

const BUCKET_REPO: &str = "huanfeng/scoop-bucket";

fn manifest_url() -> String {
    format!("https://raw.githubusercontent.com/{BUCKET_REPO}/main/bucket/{APP_NAME}.json")
}

/// 该版本在 bucket 上的 Release 页（给人看的）。
pub fn release_page(v: &Version) -> String {
    format!("https://github.com/{BUCKET_REPO}/releases/tag/{APP_NAME}-v{v}")
}

fn release_api(v: &Version) -> String {
    format!("https://api.github.com/repos/{BUCKET_REPO}/releases/tags/{APP_NAME}-v{v}")
}

/// 一次检查的结果：bucket 上当前最新的版本。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Latest {
    pub version: Version,
    /// zip 直链。
    pub url: String,
    /// 更新说明（Markdown 原文，已截断）；取不到就是空串。
    pub notes: String,
    /// Release 页地址。
    pub page: String,
}

impl Latest {
    pub fn is_newer_than(&self, current: &Version) -> bool {
        self.version > *current
    }
}

#[derive(Deserialize)]
struct Manifest {
    version: String,
    architecture: Option<Arch>,
}

#[derive(Deserialize)]
struct Arch {
    #[serde(rename = "64bit")]
    x64: Option<Dl>,
}

#[derive(Deserialize)]
struct Dl {
    url: String,
}

/// 解析 scoop manifest，取出版本与 zip 直链。
pub fn parse_manifest(text: &str) -> Result<(Version, String), String> {
    let m: Manifest =
        serde_json::from_str(text).map_err(|e| format!("manifest 不是合法 JSON: {e}"))?;
    let version = Version::parse(&m.version)
        .ok_or_else(|| format!("manifest 里的版本号无法解析: {}", m.version))?;
    let url = m
        .architecture
        .and_then(|a| a.x64)
        .map(|d| d.url)
        .unwrap_or_default();
    Ok((version, url))
}

/// 取 Release 正文并整理：去首尾空白，过长截断（对话框里放不下整篇变更记录）。
pub fn parse_release_body(json: &str) -> Option<String> {
    #[derive(Deserialize)]
    struct Rel {
        body: Option<String>,
    }
    let rel: Rel = serde_json::from_str(json).ok()?;
    let body = rel.body?;
    let body = body.trim();
    if body.is_empty() {
        return None;
    }
    const MAX: usize = 3000;
    if body.chars().count() <= MAX {
        return Some(body.to_owned());
    }
    let cut: String = body.chars().take(MAX).collect();
    Some(format!("{cut}\n…（完整内容见发布页）"))
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(10))
        .user_agent(&format!("windfm/{}", env!("CARGO_PKG_VERSION")))
        .build()
}

/// GET 文本。404 返回 `Ok(None)`：对 manifest 而言就是「还没发布过」，不是错误。
fn get_text(agent: &ureq::Agent, url: &str, accept: &str) -> Result<Option<String>, String> {
    match agent.get(url).set("Accept", accept).call() {
        Ok(r) => r
            .into_string()
            .map(Some)
            .map_err(|e| format!("读取响应失败: {e}")),
        Err(ureq::Error::Status(404, _)) => Ok(None),
        Err(ureq::Error::Status(code, _)) => Err(format!("服务器返回 {code}")),
        Err(e) => Err(format!("网络错误: {e}")),
    }
}

/// 向 bucket 问最新版。阻塞调用，只能在后台线程里用。
///
/// `Ok(None)`：bucket 上还没有这个应用（尚未发布过）。
/// 是否「比当前新」由调用方用 [`Latest::is_newer_than`] 判——本函数不知道当前版本，
/// 也就不需要为「已是最新」单独造一种返回值。
pub fn fetch_latest() -> Result<Option<Latest>, String> {
    let agent = agent();
    let Some(text) = get_text(&agent, &manifest_url(), "application/json")? else {
        return Ok(None);
    };
    let (version, url) = parse_manifest(&text)?;
    // 说明是锦上添花：取不到（限流、断网、没写）都退成空串，不拖垮「有新版」本身
    let notes = get_text(
        &agent,
        &release_api(&version),
        "application/vnd.github+json",
    )
    .ok()
    .flatten()
    .and_then(|j| parse_release_body(&j))
    .unwrap_or_default();
    let page = release_page(&version);
    Ok(Some(Latest {
        version,
        url,
        notes,
        page,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 解析_scoop_manifest() {
        let j = r#"{
          "version": "0.2.0",
          "architecture": { "64bit": {
            "url": "https://example.com/wind-filemanager-0.2.0-x64.zip",
            "bin": ["windfm.exe"], "hash": "abc" } },
          "license": "MIT"
        }"#;
        let (v, url) = parse_manifest(j).unwrap();
        assert_eq!(v.to_string(), "0.2.0");
        assert!(url.ends_with("-0.2.0-x64.zip"));
    }

    #[test]
    fn manifest_缺架构段时直链为空_版本号坏了则报错() {
        let (v, url) = parse_manifest(r#"{"version":"1.0.0"}"#).unwrap();
        assert_eq!(v.to_string(), "1.0.0");
        assert!(url.is_empty());
        assert!(parse_manifest(r#"{"version":"abc"}"#).is_err());
        assert!(parse_manifest("not json").is_err());
    }

    #[test]
    fn release_正文整理() {
        assert_eq!(
            parse_release_body(r#"{"body":"  ## 更新\r\n- a  "}"#).as_deref(),
            Some("## 更新\r\n- a")
        );
        assert_eq!(parse_release_body(r#"{"body":"   "}"#), None);
        assert_eq!(parse_release_body(r#"{"body":null}"#), None);
        let long = format!(r#"{{"body":"{}"}}"#, "字".repeat(5000));
        let out = parse_release_body(&long).unwrap();
        assert!(out.ends_with("见发布页）"));
        assert!(out.chars().count() < 3100);
    }

    #[test]
    fn 比较当前版本() {
        let l = Latest {
            version: Version::parse("0.2.0").unwrap(),
            url: String::new(),
            notes: String::new(),
            page: String::new(),
        };
        assert!(l.is_newer_than(&Version::parse("0.1.0").unwrap()));
        assert!(!l.is_newer_than(&Version::parse("0.2.0").unwrap()));
        assert!(!l.is_newer_than(&Version::parse("0.3.0").unwrap()));
    }
}
