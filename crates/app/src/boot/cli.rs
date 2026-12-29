//! CLI 参数（版本 / 帮助）
//!
//! 本模块是 `boot` 的子模块：参数只回答瞬时问题，不建日志、不碰数据目录；
//! 参数集变更必须留下可读的痕迹（已删开关报错退出，不静默忽略）。

// ---------------------------------------------------------------------------
// 命令行解析（手写，不引依赖）
// ---------------------------------------------------------------------------

/// 是否请求打印版本（`--version` / `-V`）。
///
/// 与 `--help` 一样在**初始化日志之前**处理：这两个参数只回答一个瞬时问题，
/// 不该在数据目录里建日志文件（用户可能只是想确认装的是哪一版）。
pub(crate) fn wants_version(args: &[String]) -> bool {
    args.iter().any(|a| a == "--version" || a == "-V")
}

/// 是否请求打印用法（`--help` / `-h`）。理由同 [`wants_version`]。
pub(crate) fn wants_help(args: &[String]) -> bool {
    args.iter().any(|a| a == "--help" || a == "-h")
}

/// 不存在的开关：**必须报错退出，不得静默忽略**。
///
/// 为什么这条要有：拿一个不认识的参数启动时，进程会一句话不说就退回 HTTP 服务模式，
/// 然后因为端口已被占用而报一句 `os error 10048`——用户看到的失败原因与真实原因
/// （「这个参数不存在」）毫无关系。`--unattended` 一族是当前被点名拦下的那几个。
///
/// 返回 `Some(名字)` 表示命中了其中之一，调用方据此打印原因并以 2 退出。
/// 只认**精确**形式（`--unattended` 与 `--unattended=...`）：`--task --unattended`
/// 里的那个值属于任务正文，不该被当成开关。
pub(crate) fn removed_switch(args: &[String]) -> Option<&'static str> {
    const REMOVED: &[&str] = &["--unattended", "--cwd", "--task", "--input"];
    for a in args {
        for name in REMOVED {
            if a == name || a.starts_with(&format!("{name}=")) {
                return Some(name);
            }
        }
    }
    None
}

pub(crate) fn print_help() {
    println!(
        "coder — Windows AI 编程服务器\n\
         \n\
         用法:\n\
           coder                                  启动 HTTP 服务（默认 127.0.0.1:7610）\n\
           coder --version                        打印版本号后退出\n\
           coder --help                           打印本用法后退出\n\
         \n\
         退出码: 0 成功；非 0 失败（参数错误为 2，启动失败为 1）\n\
         \n\
         环境变量:\n\
           CODER_PORT          HTTP 端口（默认 7610）\n\
           CODER_DATA_DIR      数据目录（默认 %APPDATA%\\coder）\n\
         \n\
         本进程只有一个入口：它自己就是服务端。要自动跑任务请用 HTTP API\n\
         （见 docs/CONFIGURATION.md）。\n\
         \n\
         配置详见 docs/CONFIGURATION.md"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    /// `--version` / `-V` 都要认。它必须与 `--help` 一样在任何副作用之前被处理——
    /// 否则「只想看版本」会在数据目录里建出一个日志文件与数据库。
    #[test]
    fn 识别版本参数的长短两种写法() {
        assert!(wants_version(&args(&["--version"])));
        assert!(wants_version(&args(&["-V"])));
        assert!(!wants_version(&args(&[])));
        assert!(!wants_version(&args(&["--task", "x"])));
        // 不能把 `--task --version` 这种**值**误当成开关：值由 take_value 处理，
        // 而 wants_version 只看整条参数列表里有没有精确匹配的开关本身。
        assert!(!wants_version(&args(&["--task=--version"])));
    }

    #[test]
    fn 识别帮助参数的长短两种写法() {
        assert!(wants_help(&args(&["--help"])));
        assert!(wants_help(&args(&["-h"])));
        assert!(!wants_help(&args(&[])));
    }

    /// 已删除的开关必须被**认出来并要求调用方报错**，不能静默忽略。
    ///
    /// 反向对照：把 `removed_switch` 改成恒返回 `None`，下面两条断言立刻红。
    #[test]
    fn 不支持的开关必须被识别出来() {
        assert_eq!(
            removed_switch(&args(&["--unattended"])),
            Some("--unattended")
        );
        assert_eq!(
            removed_switch(&args(&["--unattended", "--cwd", "."])),
            Some("--unattended")
        );
        assert_eq!(removed_switch(&args(&["--task=写个函数"])), Some("--task"));
        assert_eq!(removed_switch(&args(&["--input", "x"])), Some("--input"));
        // 正常启动与瞬时问题不受影响
        assert_eq!(removed_switch(&args(&[])), None);
        assert_eq!(removed_switch(&args(&["--help"])), None);
        assert_eq!(removed_switch(&args(&["--version"])), None);
    }

    /// `--help` **不得宣传已删除的参数**。
    ///
    /// 为什么这条必须存在：`--help` 必须只列当前支持的参数——列了一个不支持的，
    /// 与它的一族参数。实测传入那个参数时进程一句话不说就退回 HTTP 模式、最后以
    /// 「端口已被占用」失败——失败原因与真实原因完全无关。文本文案没有人读，
    /// 所以钉成断言。
    ///
    /// 语料只取 `print_help` 的函数体（切到 `#[cfg(test)]` 为止）：本测试模块里
    /// 满是 `"--unattended"` 字面量，把整份源文件当语料会永远红。
    #[test]
    fn 帮助文案不得宣传已删除的参数() {
        let src = include_str!("cli.rs");
        let start = src
            .find("pub(crate) fn print_help()")
            .expect("print_help 必须存在");
        let end = src.find("#[cfg(test)]").expect("测试模块标记必须存在");
        assert!(start < end, "print_help 必须写在测试模块之前");
        let body = &src[start..end];
        for gone in ["--unattended", "--cwd", "--task", "--input"] {
            assert!(
                !body.contains(&format!("{gone} ")),
                "print_help 仍在列不支持的 {gone}：\
                 用户会照它传参，然后得到一个与真实原因无关的失败。"
            );
        }
    }

    /// 版本字符串取自 `CARGO_PKG_VERSION`：它有唯一来源，不得在代码里另写一份字面量
    /// （写死的话发版时必然漏改，而 `--version` 说假话比不说更糟）。
    ///
    /// 断言只守**形态**（`X.Y.Z`），不守具体主版本号：此前这里写的是 `v.starts_with("1.")`，
    /// 于是 2.0.0 发布时这条门禁把「正常的发版动作」报成「忘了改 Cargo.toml」——
    /// 一条把过期假设写成不变量的用例，每次大版本升级都会红一次，然后被人顺手改掉，
    /// 判据于是形同虚设。真要守「谁在当真」，原来那是 `versionSync` 门禁的事
    /// （核对 package.json / package-lock.json 是否跟 Cargo.toml 一致）——该门禁已随 2026-12
    /// 前端重写删除，当前无机械门禁。
    #[test]
    fn 版本号来自Cargo元数据() {
        let v = env!("CARGO_PKG_VERSION");
        assert!(!v.is_empty(), "CARGO_PKG_VERSION 不得为空");
        assert!(
            v.split('.').count() >= 2
                && v.split('.')
                    .take(2)
                    .all(|p| p.chars().next().is_some_and(|c| c.is_ascii_digit())),
            "版本号应为 X.Y[.Z] 形态，当前是 {v}——检查 Cargo.toml 的 [workspace.package].version"
        );
    }
}
