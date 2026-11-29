//! 让 `build-in-rules/` 里的 md 变化触发本 crate 重编。
//!
//! # 为什么必须有这个文件（2026-11-29 实测缺陷）
//!
//! `lib.rs` 用 `rust_embed` 在**编译期**把 `build-in-rules/*.md` 内嵌成资源，运行时
//! 再由 `rules::host` 整份写到 `<数据目录>/rules/`。没有本文件时，cargo 只按 **`.rs`
//! 源文件**判定要不要重编 common——于是「只新增 / 只修改一份内置规则 md」不会触发重编，
//! rust-embed 的快照仍是旧的，新规则**既不内嵌也不释放**，而且全程没有任何报错。
//!
//! 实测证据：新增 `coder-subagent-delegation.md`（21:33 写入）后跑完整构建，
//! `target/release/libcommon.rlib` 的时间戳仍停在 16:01，部署后磁盘副本目录里
//! 10 份旧规则齐全、独缺新增的那一份。也就是说这条缺陷的症状是
//! **「规则文件明明写对了，却等于没写」**——最难排查的一类。
//!
//! # 两条 `rerun-if-changed` 分别管什么
//!
//! - **目录级**：新增 / 删除文件时目录 mtime 变化，cargo 会因此重跑本脚本；
//!   逐文件清单里没有新文件，所以只发逐文件通知是**漏掉新增**的那一半。
//! - **逐文件**：修改已有文件的内容**不改**目录 mtime，只有逐文件通知能看到。
//!
//! 两条都发才覆盖「改」与「增删」两种变化；只发其中一条会漏掉另一半，
//! 而漏掉的那一半同样静默。

use std::fs;

fn main() {
    let dir = "build-in-rules";
    println!("cargo:rerun-if-changed={dir}");
    // 目录不存在时不报错终止构建：那会让「删空规则目录」变成编译失败。
    // 目录级通知已经发过，目录被建回来时 cargo 会重跑本脚本。
    if let Ok(entries) = fs::read_dir(dir) {
        for e in entries.flatten() {
            let name = e.file_name();
            println!("cargo:rerun-if-changed={dir}/{}", name.to_string_lossy());
        }
    }
}
