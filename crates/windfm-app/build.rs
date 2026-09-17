//! 把图标与版本信息嵌进 PE 资源。
//!
//! 运行期那份图标（`App::icon` → `WM_SETICON`）只管**活着的窗口**：标题栏、
//! Alt+Tab、任务栏上那个正在运行的按钮。而「固定到任务栏」生成的是一个指向 exe 的
//! 快捷方式，它取的是 exe 里嵌的 `RT_GROUP_ICON`；资源管理器里看 exe 本身、开始
//! 菜单、文件关联也都取这里。没有这段，那些地方全是系统默认的应用图标。
//!
//! `.ico` 由 `examples/gen_icon.rs` 从 `assets/brand.svg` 生成，见那里的说明。

fn main() {
    // 非 Windows 目标没有 PE 资源这回事，直接跳过（交叉编译时别把构建搞挂）。
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    println!("cargo:rerun-if-changed=assets/windfm.ico");
    println!("cargo:rerun-if-changed=build.rs");
    // 一旦发过 rerun-if-changed，cargo 就只按声明的路径与环境变量判定是否重跑。
    // 版本号是 winresource 在**构建脚本运行期**读的，不声明这一条的话，改了
    // Cargo.toml 的 version 也不会重跑，PE 里的 FileVersion 就一直是旧的。
    println!("cargo:rerun-if-env-changed=CARGO_PKG_VERSION");
    println!("cargo:rerun-if-env-changed=WINDFM_ALLOW_NO_ICON");

    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/windfm.ico");
    // 资源管理器「属性 → 详细信息」里显示的那几项。
    res.set("FileDescription", "WindFM 文件管理器");
    res.set("ProductName", "WindFM");

    if let Err(e) = res.compile() {
        // 这里**必须硬失败**。只打 warning 的话，找不到 rc.exe（典型场景：从 Linux
        // 交叉编译到 Windows）就会静默产出一个没有图标资源的 exe，而所有测试照样绿
        // ——那两条 ico 测试验的是磁盘上的 .ico 与 SVG 对不对得上，跟 PE 里有没有
        // 这段资源毫无关系。缺图标不是编译错误，正因如此更需要在这里拦住。
        if std::env::var_os("WINDFM_ALLOW_NO_ICON").is_some() {
            println!("cargo:warning=已跳过图标资源嵌入（WINDFM_ALLOW_NO_ICON）: {e}");
            return;
        }
        panic!(
            "嵌入图标资源失败: {e}\n\
             需要 Windows SDK 的 rc.exe 或 llvm-rc。\n\
             确实想编一个没有图标的版本，设 WINDFM_ALLOW_NO_ICON=1。"
        );
    }
}
