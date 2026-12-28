use super::*;

/// 进程级 PATH 是全局资源：`find_in_path_排除分支生效` 会临时替换它，而
/// `detect_posix_…` 会读它。两个测试并行跑时，后者可能读到前者留下的临时 PATH
/// （2026-12-16 实测：期望标准 Git bash，实际拿到 `coder-shell-probe-<pid>`）。
/// 用同一把模块内锁把它们串行化；这是测试隔离，不是产品约束。
static PATH_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// 无论断言是否 panic，都要把 PATH 还原（否则会污染后续并行测试）。
struct PathRestore(Option<std::ffi::OsString>);
impl Drop for PathRestore {
    fn drop(&mut self) {
        match self.0.as_ref() {
            Some(v) => std::env::set_var("PATH", v),
            None => std::env::remove_var("PATH"),
        }
    }
}

/// `exclude_contains` 排除分支：命中排除子串的候选必须被跳过、继续向后查找。
///
/// 这是 `detect()` 用来排除 System32 下 WSL bash 的唯一机制（WSL 的路径语义与
/// Git Bash 不同，误选会让所有命令在错误的文件系统视图下执行）。
/// 用一个自有目录构造可控的 PATH，避免依赖本机实际安装。
#[test]
fn find_in_path_排除分支生效() {
    let _lock = PATH_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let root = std::env::temp_dir().join(format!("coder-shell-probe-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    // 第一个目录：在 system32 风格路径下放一个「该被排除」的候选
    let excluded_dir = root.join("System32");
    // 第二个目录：放一个正常候选
    let normal_dir = root.join("bin");
    std::fs::create_dir_all(&excluded_dir).unwrap();
    std::fs::create_dir_all(&normal_dir).unwrap();
    std::fs::write(excluded_dir.join("bash.exe"), b"x").unwrap();
    std::fs::write(normal_dir.join("bash.exe"), b"y").unwrap();

    let path = std::env::join_paths([excluded_dir.clone(), normal_dir.clone()]).unwrap();
    // 保存并替换 PATH（进程级环境变量；靠上面的锁与其它读 PATH 的测试串行）
    let _restore = PathRestore(std::env::var_os("PATH"));

    std::env::set_var("PATH", &path);
    // 不排除时应命中最前面的（System32 里的那个）
    assert_eq!(
        find_in_path("bash.exe", None),
        Some(excluded_dir.join("bash.exe"))
    );
    // 排除 system32 后必须跳过它、命中第二个
    assert_eq!(
        find_in_path("bash.exe", Some("system32")),
        Some(normal_dir.join("bash.exe")),
        "命中排除子串的候选应被跳过（否则会误选 WSL bash）"
    );
    // 找不到任何候选时返回 None
    assert_eq!(find_in_path("no-such-tool-xyz.exe", None), None);

    drop(_restore);
    let _ = std::fs::remove_dir_all(&root);
}

/// `detect()` 必须返回可用的 shell 描述：程序名非空、flag 与 shell 类型自洽。
/// 不做「必须是某个特定 shell」的断言（不同机器环境不同），只验证不变量。
#[test]
fn detect_返回自洽描述() {
    let sh = detect();
    assert!(!sh.name.is_empty(), "shell 名称不应为空");
    assert!(!sh.program.as_os_str().is_empty(), "shell 程序路径不应为空");
    // flag 与 shell 类型必须自洽：PowerShell 用 -Command，其余用 -c//C
    if sh.is_powershell {
        assert_eq!(sh.flag, "-Command", "PowerShell 应使用 -Command");
    } else {
        assert!(
            sh.flag == "-c" || sh.flag == "/C",
            "非 PowerShell 应使用 -c 或 /C，实际 {}",
            sh.flag
        );
    }
}

/// Git 装在 `ProgramFiles\Git` 但 `bash.exe` 不在 PATH 上时，`detect_posix()` 仍必须找到它。
///
/// 为什么要有这条（2026-12-07 本机实测的事故）：本机 Git 在 `C:\Program Files\Git`，
/// PATH 上**没有** `bin` 目录，于是 `detect_posix()` 返回 None、hook 层静默落到 pwsh；
/// 用户写好的 claude 脚本（`bash`、`grep`、`$CLAUDE_PROJECT_DIR`）一条都不生效，
/// 而配置与 `/api/hooks` 看起来全是好的。
///
/// 反向对照：把 `posix_candidates()` 从 `detect_posix` 里去掉 → 本机（PATH 上没有 bash）
/// 该用例红。
#[test]
fn detect_posix_能猜到没在PATH上的git_bash() {
    let _lock = PATH_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    // 候选清单本身必须指向 Git for Windows 的 bin\bash.exe（错拼一处就等于形同虚设）
    let candidates = posix_candidates();
    assert!(!candidates.is_empty(), "标准安装位置候选不应为空");
    for c in &candidates {
        let low = c.to_string_lossy().to_lowercase().replace('\\', "/");
        assert!(
            low.ends_with("git/bin/bash.exe") || low.ends_with("programs/git/bin/bash.exe"),
            "候选路径形态必须指向 Git 的 bin\\bash.exe，实际 {low}"
        );
    }
    // 本机若在标准位置装了 Git，就必须探测到（否则 hook 会静默用错 shell）。
    // PATH 上显式放进来的 bash 优先于标准位置（用户的选择应当被尊重）；
    // PATH 上没有时，标准位置必须兜住。
    let installed = candidates.iter().find(|p| p.is_file());
    if let Some(expected) = installed {
        let got = detect_posix().expect("标准位置有 bash.exe 时 detect_posix 必须命中");
        match find_in_path("bash.exe", Some("system32")) {
            Some(path_bash) => assert_eq!(
                &got.program, &path_bash,
                "PATH 上有 Git bash 时应优先用它，而不是标准位置"
            ),
            None => assert_eq!(
                &got.program, expected,
                "PATH 上没有时必须用标准位置里找到的那个"
            ),
        }
        assert!(!got.is_powershell, "POSIX shell 不能标成 PowerShell");
        assert_eq!(got.flag, "-c");
    }
    // 无论从哪条路径找到，都不能是 WSL 的 bash
    if let Some(sh) = detect_posix() {
        let low = sh.program.to_string_lossy().to_lowercase();
        assert!(!low.contains("system32"), "WSL 的 bash 不能当选: {low}");
    }
}

/// `shell_key` 五支映射：`pwsh` / `powershell` / `bash` / `cmd` / 其它 → `"shell"`。
///
/// 守的失败模式：映射大小写敏感、不剥路径或写死 pwsh，使非 pwsh 主机上的环境段与
/// 工具描述指向错的 shell，而编译与其它用例全绿。
///
/// 反向对照：把 `shell_key("pwsh.exe")` 的匹配改错（如删掉折小写或改返回值）→ 本用例红。
#[test]
fn shell_key_按程序名映射五种取值() {
    for prog in [
        "pwsh",
        "pwsh.exe",
        "PWSH.EXE",
        "C:/Program Files/PowerShell/7/pwsh.exe",
    ] {
        assert_eq!(shell_key(prog), "pwsh", "{prog}");
    }
    for prog in [
        "powershell",
        "powershell.exe",
        "PowerShell.EXE",
        "C:/Windows/System32/WindowsPowerShell/v1.0/powershell.exe",
    ] {
        assert_eq!(shell_key(prog), "powershell", "{prog}");
    }
    for prog in [
        "bash",
        "bash.exe",
        "/usr/bin/BASH",
        "C:/Program Files/Git/bin/bash.exe",
    ] {
        assert_eq!(shell_key(prog), "bash", "{prog}");
    }
    for prog in ["cmd", "cmd.exe", "CMD.EXE", "C:/Windows/System32/cmd.exe"] {
        assert_eq!(shell_key(prog), "cmd", "{prog}");
    }
    for prog in ["", "zsh", "/usr/bin/fish", "sh.exe", "shell"] {
        assert_eq!(shell_key(prog), "shell", "{prog}");
    }
    // ShellInfo::key 必须是同一映射的委托，不得另写一份分支。
    let info = ShellInfo {
        program: std::path::PathBuf::from("C:/Program Files/PowerShell/7/PWSH.EXE"),
        flag: "-Command",
        name: "probe".into(),
        is_powershell: true,
    };
    assert_eq!(info.key(), "pwsh");
}
