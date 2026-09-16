//! 只为补一条链接库：`unrar_sys` 的构建脚本没有声明它依赖 advapi32
//! （上游 unrar 源码里读注册表、查权限、取随机数都在这个库里），
//! MSVC 下会在链接期报十几个 `__imp_Reg*` / `__imp_Crypt*` 未解析符号。
//! 补在这里而不是给上游打补丁，是为了不 fork 依赖。

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if cfg!(feature = "rar") && std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rustc-link-lib=dylib=advapi32");
    }
}
