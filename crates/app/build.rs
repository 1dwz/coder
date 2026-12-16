//! 编译期构建标识：`CODER_BUILD`（git short sha[+dirty]，无 git 时退化为编译时间戳）。
//!
//! 为什么需要（ADR-19）：看门狗重启后浏览器仍持旧 bundle，症状是「新功能没出现」而界面上
//! 没有任何提示——本仓已发生过多次「部署了但看不出」。后端把同一个值放进 `/api/health`
//! 的 `frontend_build`，前端构建时用**同一条 git 命令**算出自己的 `__BUILD__`，两者不等
//! 就提示「新版本已部署 · 刷新」。
//!
//! 降级策略：本机没有 git（例如从压缩包解出的构建环境）时用编译时间戳。宁可值不稳定，
//! 也不要因为取不到 git 就 panic ——构建脚本失败会让整个工程编不出来。

use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // 必须同时盯住「分支 ref」与「提交日志」，只盯 `.git/HEAD` 是不够的：
    // 普通 commit 只改 `.git/refs/heads/<branch>` 与 `.git/logs/HEAD`，`HEAD` 文件本身
    // 还是那行 `ref: refs/heads/xxx` —— 实测（2026-10-27）漏掉它之后，提交后重新构建
    // 仍嵌入旧的 CODER_BUILD，前端于是与 `/api/health.frontend_build` 永久不等，
    // 「新版本已部署 · 刷新」提示消不掉（ADR-19 的反向故障）。
    //
    // 但「盯 git 元数据」只覆盖**提交/切分支**，不覆盖「改了工作树但没提交」：
    // 那件事不改 `.git/` 下任何一个文件，于是本脚本**根本不重跑**，`CODER_BUILD`
    // 仍是上一次编译时的 `sha`（不带 `+dirty`），而前端 vite 每次构建都**现算**
    // `sha+dirty`。两者从此永久不等 —— 实测（2026-10-31）后端 `/api/health` 报
    // `61933d6` 而前端 bundle 里是 `61933d6+dirty`，界面于是永远提示「新版本已部署」。
    // 因此还要盯**已跟踪源码文件的 mtime**：`git ls-files` 列出它们，逐个
    // `rerun-if-changed`。范围由 git 决定，不会把 target/ 或未跟踪文件拖进来。
    // 注意 `git ls-files` 在子目录下**只列本包的文件**：改 `frontend/**` 时靠下面的
    // HEAD / 分支 ref 变化触发重跑——所以 HEAD 的监听必须真的有效（见下一段）。
    // 路径必须由 git 自己解析，不能硬编码 `../../.git/...`：`git worktree` 下 `.git`
    // 是一个**文件**（指向 `.git/worktrees/<name>`），硬编码路径全部不存在 →
    // checkout/提交都不会让本脚本重跑。实测（2026-11-01）：worktree 里 dist 已是新 commit，
    // `CODER_BUILD` 却仍嵌上一个 commit，页头恒亮「新版本已部署」。
    // `--git-path` 在主仓返回 `../../.git/...`，在 worktree 返回 `.git/worktrees/<name>/...`。
    for spec in ["HEAD", "logs/HEAD", "index"] {
        if let Some(path) = git(&["rev-parse", "--git-path", spec]) {
            if std::path::Path::new(&path).exists() {
                println!("cargo:rerun-if-changed={path}");
            }
        }
    }
    if let Some(reference) = git(&["symbolic-ref", "-q", "HEAD"]) {
        if let Some(path) = git(&["rev-parse", "--git-path", &reference]) {
            if std::path::Path::new(&path).exists() {
                println!("cargo:rerun-if-changed={path}");
            }
        }
    }
    // 工作树里的已跟踪文件。**路径口径**：`git ls-files` 在子目录里跑时输出的是
    // **相对当前目录**的路径（实测：cwd=crates/app 时得到 `Cargo.toml`、`src/engine/agent/…`，
    // 不是 `crates/app/src/…`）。而 build.rs 的 cwd 就是 `crates/app`，
    // 所以这里直接 `rerun-if-changed={f}`，**不要**再加 `../../` 前缀——
    // 加了会让 225 条路径全部指向不存在的文件，cargo 静默忽略，缺陷原样保留。
    // 只看存在性：不读内容，几百个 path 的 stat 远快于一次编译启动的任何一步。
    if let Some(files) = git(&["ls-files"]) {
        for f in files.lines().filter(|l| !l.trim().is_empty()) {
            println!("cargo:rerun-if-changed={f}");
        }
    }
    println!("cargo:rustc-env=CODER_BUILD={}", build_id());
}

fn build_id() -> String {
    let sha = git(&["rev-parse", "--short", "HEAD"]);
    match sha {
        Some(sha) if !sha.is_empty() => {
            // 只算已跟踪文件的改动：未跟踪文件（.tmp/、构建产物）不该把版本标脏，
            // 否则每次构建都是 `+dirty`，前端提示永远消不掉。
            let dirty = Command::new("git")
                .args(["status", "--porcelain", "--untracked-files=no"])
                .output()
                .map(|o| o.status.success() && !o.stdout.is_empty())
                .unwrap_or(false);
            if dirty {
                format!("{sha}+dirty")
            } else {
                sha
            }
        }
        _ => timestamp(),
    }
}

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn timestamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("t{secs}")
}
