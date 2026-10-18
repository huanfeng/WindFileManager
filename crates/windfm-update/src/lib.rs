//! 检查更新：只负责「问有没有新版、怎么升」，不碰界面，也不替换 exe。
//!
//! 程序本身不自更新：绿色版没有安装器可借力，贸然替换正在运行的 exe 风险大于收益。
//! 所以结论是「提示 + 给出该渠道下的升级动作」（见 [`Channel::upgrade`]），将来出了
//! 安装版再加一种渠道即可。

mod channel;
mod source;
mod store;
mod version;

pub use channel::{Channel, Upgrade, APP_NAME};
pub use source::{fetch_latest, parse_manifest, parse_release_body, release_page, Latest};
pub use store::{now_secs, UpdateState, AUTO_INTERVAL_SECS};
pub use version::Version;
