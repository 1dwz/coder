//! hook 子进程执行：**一条命令一次进程**，stdin 进 JSON、stdout/stderr/退出码出来。
//!
//! 与 `tools/exec` 的关系：复用同一个子进程构造入口
//! （[`crate::tools::exec::build_process`]）——无窗口、UTF-8 前缀、`kill_on_drop`、
//! Unix 进程组这四项必须逐字一致，否则 hook 会在每次工具调用时弹黑窗或留下孤儿。
//! 差别只在采集口径：hook 的输出会进模型的上下文，因此**上限更小**
//! （[`MAX_OUTPUT_BYTES`]），且不做头尾截断拼接（claude 的语义是「单条 JSON 或纯文本」）。
//!
//! # shell 的选择（与 `run_command` 不同，且这是有意的）
//!
//! claude / codex 的 hook 脚本 99% 是 POSIX shell 写法（`jq`、`grep`、`$CLAUDE_PROJECT_DIR`）。
//! 若拿本仓 `run_command` 的 shell（Windows 上是 pwsh）去跑，它们会**整片失败**，
//! 而失败的表现是「hook 不生效」，用户看不出是 shell 不对。因此 hook 一律优先用
//! 非 WSL 的 `bash`（存在时），没有才回落到 `run_command` 那套探测
//! （[`crate::tools::shell::detect_posix`] / [`crate::tools::shell::detect`]）。

use std::path::Path;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

use super::config::Handler;
use crate::tools::shell::ShellInfo;

/// 单条 hook 输出的采集上限（字节）。hook 的输出会进模型上下文，比命令工具收紧得多。
pub const MAX_OUTPUT_BYTES: usize = 64 * 1024;

/// 一次 hook 执行的结果。
#[derive(Debug, Clone)]
pub struct RunOutput {
    /// 退出码。超时/启动失败时为 `None`（与「真的以 0 退出」必须可区分）。
    pub exit: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
    /// 进程没能起来（命令不存在、cwd 不存在…）。**不是**「hook 说不行」。
    pub start_error: Option<String>,
    /// stdout **被采集上限截断**了（输出超过 `MAX_OUTPUT_BYTES`）。
    ///
    /// 为什么要这个字段（2026-12 对抗审查 P2）：读侧是 `take(MAX)`，读满即当 EOF，
    /// 于是「先打一大段日志、最后才写 deny JSON」的 hook 会得到一个**没有结论**的输出，
    /// 而调用方把「没有结论」当放行——一个守卫因此可以被打日志这个动作本身解除。
    /// 截断就意味着**结论不可判定**，而『不可判定』在安全侧的唯一正确处置是拒绝。
    pub stdout_truncated: bool,
    /// stdout 读取失败（IO 错误）。
    ///
    /// 与 `stdout_truncated` **同一处置**：读错时缓冲区里只有半截输出，`parse_stdout`
    /// 拿不到结论就当放行——与「截断」是同一个可被绕开的失败面。所以不能 `let _ = read_to_end`。
    pub stdout_error: Option<String>,
    pub duration_ms: u64,
}

impl RunOutput {
    /// 是否算「hook 自己给出了阻塞结论」：cli 语义里只有退出码 2 是阻塞。
    pub fn blocked_by_exit(&self) -> bool {
        self.exit == Some(2)
    }

    /// 子进程没能正常跑起来（启动失败 / 管道没接上）：只有 `start_error`，退出码恒 `None`
    /// （与「真的以 0 退出」必须可区分）。
    fn start_failed(msg: String, started: std::time::Instant) -> Self {
        Self {
            exit: None,
            stdout: String::new(),
            stderr: String::new(),
            timed_out: false,
            start_error: Some(msg),
            stdout_truncated: false,
            stdout_error: None,
            duration_ms: started.elapsed().as_millis() as u64,
        }
    }
}

/// 跑一条 hook 命令。
///
/// `payload` 是已经序列化好的 stdin JSON（序列化只做一次，多条 handler 共用同一份字节）。
pub async fn run(
    sh: &ShellInfo,
    handler: &Handler,
    payload: &str,
    cwd: &Path,
    budget_ms: u64,
) -> RunOutput {
    // 实际超时 = min(handler 自己的 timeout, 本事件的剩余预算)：
    // 单条 hook 守时还不够，32 条各跑 600 秒同样能把一次工具调用拖成几小时。
    let timeout_ms = handler.timeout_ms.min(budget_ms.max(1));
    // claude 契约里的三个占位符变量。插件来源的两条由 [`Handler::plugin`] 给出；
    // 非插件来源填空串（而不是编一个路径）。
    // 路径统一交给 [`shell_path`]：POSIX shell 必须用正斜杠（Windows 的 `C:\x` 在 bash 里
    // 会被当成转义序列，变成 `C:x`），PowerShell 保留反斜杠。
    // 直接执行形态（args 非空）不经 shell：环境变量与占位符值都用原生路径。
    let direct = !handler.args.is_empty();
    let native_path = |p: &Path| p.to_string_lossy().into_owned();
    let project_dir = if direct {
        native_path(cwd)
    } else {
        shell_path(cwd, sh.is_powershell)
    };
    let plugin_root = handler.plugin.as_ref().map(|p| {
        if direct {
            native_path(&p.root)
        } else {
            shell_path(&p.root, sh.is_powershell)
        }
    });
    let plugin_data = handler.plugin.as_ref().map(|p| {
        if direct {
            native_path(&p.data)
        } else {
            shell_path(&p.data, sh.is_powershell)
        }
    });
    let mut env = serde_json::Map::new();
    env.insert(
        "CLAUDE_PROJECT_DIR".into(),
        serde_json::Value::String(project_dir.clone()),
    );
    env.insert(
        "CLAUDE_PLUGIN_ROOT".into(),
        serde_json::Value::String(plugin_root.clone().unwrap_or_default()),
    );
    env.insert(
        "CLAUDE_PLUGIN_DATA".into(),
        serde_json::Value::String(plugin_data.clone().unwrap_or_default()),
    );
    // 命令行里的 `${CLAUDE_PLUGIN_ROOT}`：**正常路径继续内联展开**（兼容所有旧插件脚本，
    // 含单引号包裹占位符的写法）；值里含 `$` / 反引号 / 引号 / 换行等 shell 元字符时
    // 改为安全变量引用，防止目录名里的 `$()` 被 shell 当代码执行（注入）。
    let vars = [
        ("CLAUDE_PROJECT_DIR", project_dir.as_str()),
        (
            "CLAUDE_PLUGIN_ROOT",
            plugin_root.as_deref().unwrap_or_default(),
        ),
        (
            "CLAUDE_PLUGIN_DATA",
            plugin_data.as_deref().unwrap_or_default(),
        ),
    ];
    let mut cmd = if direct {
        // 直接执行形态（`command` + `args`，orca 等外部工具生成的配置）：
        // **不经过任何 shell**——args 逐个作为独立 argv 传入，没有转义/注入面，
        // Windows 反斜杠路径也不会被 bash 吃掉。丢弃 args 只跑裸程序路径正是
        // 2026-12 的真实事故：每次工具调用退出码 127，失败缺省不阻塞 = 守卫静默失效。
        // 管道 / 无窗口 / kill_on_drop / 进程组与 build_process 同一套不变量。
        // 占位符在程序路径与每个 arg 里都展开为字面值（没有 shell，不存在注入面）。
        let program = expand_placeholders(&handler.command, &vars, sh);
        let args: Vec<String> = handler
            .args
            .iter()
            .map(|a| expand_placeholders(a, &vars, sh))
            .collect();
        direct_process(&program, &args, cwd, Some(&env))
    } else {
        let command = expand_placeholders(&handler.command, &vars, sh);
        crate::tools::exec::build_process(sh, &command, cwd, Some(&env), true)
    };
    let started = std::time::Instant::now();
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return RunOutput::start_failed(
                if direct {
                    format!("启动失败（直接执行 {}）: {e}", handler.command)
                } else {
                    format!("启动失败（shell={}）: {e}", sh.program.display())
                },
                started,
            );
        }
    };
    let pid = child.id();
    let mut stdin = child.stdin.take();
    let (Some(mut so), Some(mut se)) = (child.stdout.take(), child.stderr.take()) else {
        // 管道没接上属于构造不变量被破坏：kill_on_drop 会收拾子进程，这里如实报。
        return RunOutput::start_failed("子进程管道未建立（内部不变量被破坏）".into(), started);
    };
    // stdin 与读取并发：hook 可能边读边写 stdout，先写完再读会在管道满时互锁。
    let body = payload.as_bytes().to_vec();
    let write = tokio::spawn(async move {
        if let Some(si) = stdin.as_mut() {
            let _ = si.write_all(&body).await;
            let _ = si.shutdown().await;
        }
    });
    // 读取按字节上限截断（`take` 到上限即 EOF）：防止一条失控的 hook 把内存吃光。
    //
    // **多读 1 字节用来判截断**：恰好读满上限与「还有更多但被截了」是两件事，
    // 而后者会让 hook 的结论丢失（它可能写在最后）。只靠 `len == MAX` 判断会把
    // 「恰好 64 KiB」误判成截断，所以读 `MAX + 1`，超出即说明真的被截了。
    let read_out = tokio::spawn(async move {
        let mut buf = Vec::new();
        let mut limited = (&mut so).take(MAX_OUTPUT_BYTES as u64 + 1);
        let err = limited
            .read_to_end(&mut buf)
            .await
            .err()
            .map(|e| e.to_string());
        let truncated = buf.len() > MAX_OUTPUT_BYTES;
        buf.truncate(MAX_OUTPUT_BYTES);
        (buf, truncated, err)
    });
    let read_err = tokio::spawn(async move {
        let mut buf = Vec::new();
        let mut limited = (&mut se).take(MAX_OUTPUT_BYTES as u64 + 1);
        let _ = limited.read_to_end(&mut buf).await;
        buf.truncate(MAX_OUTPUT_BYTES);
        buf
    });

    let mut timed_out = false;
    let status = match tokio::time::timeout(
        std::time::Duration::from_millis(timeout_ms),
        child.wait(),
    )
    .await
    {
        Ok(res) => res.ok(),
        Err(_) => {
            // 超时：先杀**整棵进程树**再回收（只杀 shell 会留下孙进程占着管道）。
            if let Some(p) = pid {
                crate::tools::exec::kill_tree(p);
            }
            let _ = tokio::time::timeout(std::time::Duration::from_secs(2), child.wait()).await;
            timed_out = true;
            None
        }
    };
    // 读线程 2 秒兜底：孙进程仍占着管道时不能把工具轮挂住。
    // 超时（读线程没在 2 秒内收完）时 stdout 按**未截断**算（`false`）：那时输出本来就
    // 不完整，再把它算成「截断→拒绝」会让一个挂住的 hook 永远拦下所有调用，而原因指向
    // 错误。stderr 的兜底是空串。
    let (stdout_bytes, stdout_truncated, stdout_error) =
        drain(read_out, (Vec::new(), false, None)).await;
    let se_bytes = drain(read_err, Vec::new()).await;
    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), write).await;

    RunOutput {
        exit: if timed_out {
            None
        } else {
            status.and_then(|s| s.code())
        },
        stdout: crate::tools::exec::decode(&stdout_bytes, sh.is_powershell).into_owned(),
        stderr: crate::tools::exec::decode(&se_bytes, sh.is_powershell).into_owned(),
        timed_out,
        start_error: None,
        stdout_truncated,
        stdout_error,
        duration_ms: started.elapsed().as_millis() as u64,
    }
}

/// 直接执行一个程序（不经 shell）：`program` 是程序路径，`args` 逐个作为独立 argv 传入。
///
/// 与 [`crate::tools::exec::build_process`] 共用同一套子进程不变量（三条管道、无窗口、
/// `kill_on_drop`、Unix 进程组）；差别只在「没有 shell 那一层」。占位符已由调用方
/// 经 [`expand_placeholders`] 展开成字面值（没有 shell，不存在注入面）。
fn direct_process(
    program: &str,
    args: &[String],
    cwd: &Path,
    env: Option<&serde_json::Map<String, serde_json::Value>>,
) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(program);
    cmd.args(args)
        .current_dir(cwd)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .stdin(std::process::Stdio::piped());
    if let Some(env) = env {
        for (k, v) in env {
            if let Some(v) = v.as_str() {
                cmd.env(k.as_str(), v);
            }
        }
    }
    #[cfg(windows)]
    cmd.creation_flags(crate::tools::exec::CREATE_NO_WINDOW);
    #[cfg(unix)]
    cmd.process_group(0);
    cmd.kill_on_drop(true);
    cmd
}

/// 路径 → shell 里的写法。POSIX shell 用正斜杠，PowerShell 保留反斜杠。
///
/// 不是「美化」：Windows 路径交给 bash 后 `\` 会被吃掉（`C:\Users` → `C:Users`），
/// 而这类错位的表现是「文件不存在」——脚本自己的报错，与本仓无关。
fn shell_path(p: &Path, is_powershell: bool) -> String {
    let s = p.to_string_lossy().into_owned();
    if is_powershell {
        s
    } else {
        s.replace('\\', "/")
    }
}

/// 某段 shell 能否安全内联该路径值：只放行不含引号/命令替换/管道/重定向/换行的字符。
///
/// 路径里的普通字符（盘符、`/`、`\`、`~`、括号、中文）保持旧行为直接内联；一旦出现
/// 可能被 shell 当作代码的元字符就改用变量引用（值经 `env` 传入，不再参与解析）。
fn inline_is_safe(value: &str, sh: &ShellInfo) -> bool {
    let dangerous: &[char] = if sh.is_powershell {
        &[
            '$', '`', '"', '\'', ';', '|', '&', '<', '>', '\n', '\r', '@', '#',
        ]
    } else if sh.flag == "/C" || sh.name.eq_ignore_ascii_case("cmd.exe") {
        &['%', '&', '|', '<', '>', '^', '!', '"', '\n', '\r']
    } else {
        &[
            '$', '`', '"', '\'', '\\', ';', '|', '&', '<', '>', '\n', '\r',
        ]
    };
    !value.chars().any(|c| dangerous.contains(&c))
}

/// 把 `${NAME}` / `$NAME` 替换为内联值（安全时）或**安全 shell 变量引用**（含元字符时）。
/// 只认 `vars` 列出的名字，其余原样保留给 shell（`${HOME}` / `$!` 不能被误改）。
///
/// 各 shell 的引用形态：POSIX `${NAME}`、PowerShell `${env:NAME}`（紧跟路径分隔符/后缀时
/// 变量名边界无歧义）、cmd `%NAME%`。单途扫描：替换产物不会再次被扫描。
fn expand_placeholders(input: &str, vars: &[(&str, &str)], sh: &ShellInfo) -> String {
    let reference = |name: &str| -> String {
        if sh.is_powershell {
            format!("${{env:{name}}}")
        } else if sh.flag == "/C" || sh.name.eq_ignore_ascii_case("cmd.exe") {
            format!("%{name}%")
        } else {
            format!("${{{name}}}")
        }
    };
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '$' {
            let braced = chars.get(i + 1) == Some(&'{');
            let start = if braced { i + 2 } else { i + 1 };
            let mut end = start;
            while end < chars.len() && (chars[end].is_ascii_alphanumeric() || chars[end] == '_') {
                end += 1;
            }
            let name: String = chars[start..end].iter().collect();
            let stop = if braced && chars.get(end) == Some(&'}') {
                end + 1
            } else {
                end
            };
            if let Some((_, value)) = vars.iter().find(|(k, _)| *k == name) {
                if inline_is_safe(value, sh) {
                    out.push_str(value);
                } else {
                    out.push_str(&reference(&name));
                }
                i = stop.max(i + 1);
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// 排空一个读取任务（2 秒兜底：孙进程仍占着管道时不能把工具轮挂住）。
///
/// 超时 / 任务失败时回落到 `fallback`——两个调用点各自的兜底含义见 [`run`] 里的注释。
async fn drain<T: Send + 'static>(task: tokio::task::JoinHandle<T>, fallback: T) -> T {
    match tokio::time::timeout(std::time::Duration::from_secs(2), task).await {
        Ok(Ok(v)) => v,
        _ => fallback,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell() -> ShellInfo {
        crate::tools::shell::detect_posix().unwrap_or_else(crate::tools::shell::detect)
    }

    fn handler(cmd: &str) -> Handler {
        Handler {
            command: cmd.to_string(),
            args: Vec::new(),
            timeout_ms: 10_000,
            detached: false,
            on_failure_block: false,
            plugin: None,
        }
    }

    /// 只展开本仓认的三个变量，其余**原样**留给 shell：
    /// `${HOME}` / `$!` 被动一下就变成另一条命令。
    #[test]
    fn 占位符只展开本仓认的三条() {
        let sh = ShellInfo {
            program: std::path::PathBuf::from("bash"),
            flag: "-c",
            name: "Git Bash".into(),
            is_powershell: false,
        };
        let got = expand_placeholders(
            r#"bash "${CLAUDE_PLUGIN_ROOT}/h.sh" "$CLAUDE_PLUGIN_DATA" "${HOME}" $!"#,
            &[
                ("CLAUDE_PLUGIN_ROOT", "C:/p/root"),
                ("CLAUDE_PLUGIN_DATA", "C:/p/data"),
            ],
            &sh,
        );
        assert_eq!(got, r#"bash "C:/p/root/h.sh" "C:/p/data" "${HOME}" $!"#);
    }

    /// 路径里含 `$()` / 反引号时**不得内联进命令**（否则 shell 会执行它）：
    /// 含元字符的值改用变量引用，正常路径仍保持内联兼容旧脚本。
    ///
    /// 反向对照：把 `inline_is_safe` 改成恒 `true` → 输出里出现 `repo$(calc)`，
    /// 本用例红。
    #[test]
    fn 含元字符的目录值改引用防命令注入() {
        let sh = ShellInfo {
            program: std::path::PathBuf::from("bash"),
            flag: "-c",
            name: "Git Bash".into(),
            is_powershell: false,
        };
        let got = expand_placeholders(
            r#"bash "$CLAUDE_PROJECT_DIR/run.sh""#,
            &[("CLAUDE_PROJECT_DIR", "C:/repo$(calc)")],
            &sh,
        );
        assert!(
            !got.contains("$(") && !got.contains("calc"),
            "路径值不得内联进命令: {got}"
        );
        assert_eq!(got, r#"bash "${CLAUDE_PROJECT_DIR}/run.sh""#);

        // 正常路径仍内联（旧插件脚本周到）
        let normal = expand_placeholders(
            r#"bash "${CLAUDE_PROJECT_DIR}/run.sh""#,
            &[("CLAUDE_PROJECT_DIR", "C:/Users/me/proj")],
            &sh,
        );
        assert_eq!(normal, r#"bash "C:/Users/me/proj/run.sh""#);

        let ps = ShellInfo {
            program: std::path::PathBuf::from("pwsh"),
            flag: "-Command",
            name: "PowerShell 7 (pwsh)".into(),
            is_powershell: true,
        };
        let got_ps = expand_placeholders(
            r#"& "${CLAUDE_PLUGIN_ROOT}/h.ps1""#,
            &[("CLAUDE_PLUGIN_ROOT", r"C:\repo$(calc)")],
            &ps,
        );
        assert_eq!(got_ps, r#"& "${env:CLAUDE_PLUGIN_ROOT}/h.ps1""#);
        assert!(!got_ps.contains("calc"));

        let cmd = ShellInfo {
            program: std::path::PathBuf::from("cmd.exe"),
            flag: "/C",
            name: "cmd.exe".into(),
            is_powershell: false,
        };
        assert_eq!(
            expand_placeholders(
                "%CLAUDE_PLUGIN_ROOT%\\h.cmd",
                &[("CLAUDE_PLUGIN_ROOT", r"C:\a&b")],
                &cmd
            ),
            "%CLAUDE_PLUGIN_ROOT%\\h.cmd"
        );
    }

    /// Windows 路径交给 bash 后 `\` 会被吃掉（`C:\Users` → `C:Users`）：
    /// POSIX shell 必须拿正斜杠，PowerShell 保留反斜杠。
    #[test]
    fn posix_shell拿正斜杠而powershell保留反斜杠() {
        let p = Path::new("C:\\Users\\x\\.claude\\plugins\\cache");
        assert_eq!(shell_path(p, false), "C:/Users/x/.claude/plugins/cache");
        assert_eq!(shell_path(p, true), "C:\\Users\\x\\.claude\\plugins\\cache");
    }

    /// hook 必须能读到 stdin 里的 JSON（这是全部契约的基础）。
    #[tokio::test]
    async fn stdin收到json并能按退出码回话() {
        let sh = shell();
        let cwd = std::env::temp_dir();
        let cmd = if sh.is_powershell {
            "$j = [Console]::In.ReadToEnd(); Write-Output $j; exit 2"
        } else {
            "cat; exit 2"
        };
        let out = run(
            &sh,
            &handler(cmd),
            r#"{"hook_event_name":"PreToolUse"}"#,
            &cwd,
            10_000,
        )
        .await;
        assert!(out.start_error.is_none(), "{:?}", out.start_error);
        assert!(
            out.stdout.contains("hook_event_name"),
            "stdin 必须原样回显: {:?}",
            out.stdout
        );
        assert_eq!(out.exit, Some(2));
        assert!(out.blocked_by_exit());
    }

    /// 超时必须被识别，且不能把调用方挂住。
    /// 反向对照（手工）：把 `tokio::time::timeout` 去掉 → 本用例会挂到测试超时。
    #[tokio::test]
    async fn 超时被识别且进程被杀() {
        let sh = shell();
        let cwd = std::env::temp_dir();
        let cmd = if sh.is_powershell {
            "Start-Sleep -Seconds 30"
        } else {
            "sleep 30"
        };
        let mut h = handler(cmd);
        h.timeout_ms = 300;
        let out = run(&sh, &h, "{}", &cwd, 10_000).await;
        assert!(out.timed_out, "必须标记超时");
        assert_eq!(out.exit, None, "超时的退出码必须是 None 而不是 0");
        assert!(out.duration_ms < 5_000, "真实耗时 {}", out.duration_ms);
    }

    /// 命令不存在时不能被当成「hook 放行」——`start_error` 必须点名。
    #[tokio::test]
    async fn 启动失败要点名而不是静默放行() {
        let sh = shell();
        let cwd = std::env::temp_dir();
        let dir = cwd.join(format!(
            "coder-hook-missing-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let mut h = handler("no-such-coder-hook-cmd --flag");
        h.timeout_ms = 5_000;
        let out = run(&sh, &h, "{}", &dir, 10_000).await;
        let _ = std::fs::remove_dir_all(&dir);
        // 有的 shell 会把「命令不存在」当成一条普通报错并以非 0 退出（也是可接受的：
        // 关键是**不能**以 0 退出被当成放行）。两种形态都必须可区分。
        let rejected = out.exit != Some(0) || out.start_error.is_some();
        assert!(rejected, "命令不存在却以 0 退出等于静默放行: {out:?}");
    }

    /// `command` + `args` 直接执行形态：**不经 shell**，args 逐个作为独立 argv 传入。
    ///
    /// 守的失败模式（2026-12 本机真实事故）：orca 生成的配置是
    /// `{"command":"C:\\windows\\System32\\cmd.exe","args":["/d","/v:off","/c","…"]}`，
    /// 旧实现丢掉 args 只把裸路径交给 bash——反斜杠被吃掉、退出码 127，
    /// 失败缺省不阻塞 = 守卫静默失效 + 日志刷满 WARN。
    ///
    /// 用真实 cmd.exe 跑 `/c echo`：只有 args 真的到位才会输出标记并以 0 退出；
    /// 裸 cmd.exe 会进交互模式等 stdin（这里 stdin 是 JSON，它会报错或空转）。
    ///
    /// 反向对照：把 `run` 里的 `direct` 分支改回一律 `build_process`（丢 args）→
    /// stdout 没有标记 / 退出码非 0，本用例红。
    #[cfg(windows)]
    #[tokio::test]
    async fn args直接执行不经shell且参数完整到达() {
        let sh = shell();
        let cwd = std::env::temp_dir();
        let comspec =
            std::env::var("COMSPEC").unwrap_or_else(|_| "C:\\windows\\System32\\cmd.exe".into());
        let mut h = handler(&comspec);
        h.args = vec![
            "/d".into(),
            "/v:off".into(),
            "/c".into(),
            "echo CODER_ARGS_OK".into(),
        ];
        let out = run(&sh, &h, "{}", &cwd, 10_000).await;
        assert!(out.start_error.is_none(), "{:?}", out.start_error);
        assert_eq!(
            out.exit,
            Some(0),
            "args 到位时 cmd /c echo 必须以 0 退出: {out:?}"
        );
        assert!(
            out.stdout.contains("CODER_ARGS_OK"),
            "args 必须真的传给程序: {:?} / stderr={:?}",
            out.stdout,
            out.stderr
        );
    }

    /// 直接执行形态下 stdin JSON 仍须到达程序（hook 契约的基础不因执行形态而变）。
    ///
    /// 反向对照：把 `direct_process` 的 `.stdin(piped())` 改成 null → findstr 读不到
    /// 输入、退出码 1，本用例红。
    #[cfg(windows)]
    #[tokio::test]
    async fn args直接执行仍能读到stdin() {
        let sh = shell();
        let cwd = std::env::temp_dir();
        let comspec =
            std::env::var("COMSPEC").unwrap_or_else(|_| "C:\\windows\\System32\\cmd.exe".into());
        let mut h = handler(&comspec);
        // findstr 在 stdin 里找标记：找到退出 0，找不到退出 1。
        h.args = vec!["/d".into(), "/c".into(), "findstr hook_event_name".into()];
        let out = run(&sh, &h, r#"{"hook_event_name":"PreToolUse"}"#, &cwd, 10_000).await;
        assert!(out.start_error.is_none(), "{:?}", out.start_error);
        assert_eq!(out.exit, Some(0), "stdin 必须原样到达程序: {out:?}");
        assert!(out.stdout.contains("hook_event_name"));
    }
}
