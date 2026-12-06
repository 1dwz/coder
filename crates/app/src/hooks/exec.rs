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
    pub duration_ms: u64,
}

impl RunOutput {
    /// 是否算「hook 自己给出了阻塞结论」：cli 语义里只有退出码 2 是阻塞。
    pub fn blocked_by_exit(&self) -> bool {
        self.exit == Some(2)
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
    let mut env = serde_json::Map::new();
    // claude 契约里的三个占位符环境变量中，本仓能提供的是项目根；另外两个（插件根 /
    // 插件数据目录）没有对应物，仍按空串注入以免脚本 `set -u` 直接失败。
    env.insert(
        "CLAUDE_PROJECT_DIR".into(),
        serde_json::Value::String(cwd.to_string_lossy().into_owned()),
    );
    env.insert(
        "CLAUDE_PLUGIN_ROOT".into(),
        serde_json::Value::String(String::new()),
    );
    env.insert(
        "CLAUDE_PLUGIN_DATA".into(),
        serde_json::Value::String(String::new()),
    );
    let mut cmd = crate::tools::exec::build_process(sh, &handler.command, cwd, Some(&env), true);
    let started = std::time::Instant::now();
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return RunOutput {
                exit: None,
                stdout: String::new(),
                stderr: String::new(),
                timed_out: false,
                start_error: Some(format!("启动失败（shell={}）: {e}", sh.program.display())),
                duration_ms: started.elapsed().as_millis() as u64,
            };
        }
    };
    let pid = child.id();
    let mut stdin = child.stdin.take();
    let (Some(mut so), Some(mut se)) = (child.stdout.take(), child.stderr.take()) else {
        // 管道没接上属于构造不变量被破坏：kill_on_drop 会收拾子进程，这里如实报。
        return RunOutput {
            exit: None,
            stdout: String::new(),
            stderr: String::new(),
            timed_out: false,
            start_error: Some("子进程管道未建立（内部不变量被破坏）".into()),
            duration_ms: started.elapsed().as_millis() as u64,
        };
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
    let read_out = tokio::spawn(async move {
        let mut buf = Vec::new();
        let mut limited = (&mut so).take(MAX_OUTPUT_BYTES as u64);
        let _ = limited.read_to_end(&mut buf).await;
        buf
    });
    let read_err = tokio::spawn(async move {
        let mut buf = Vec::new();
        let mut limited = (&mut se).take(MAX_OUTPUT_BYTES as u64);
        let _ = limited.read_to_end(&mut buf).await;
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
    let so_bytes = drain(read_out).await;
    let se_bytes = drain(read_err).await;
    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), write).await;

    RunOutput {
        exit: if timed_out {
            None
        } else {
            status.and_then(|s| s.code())
        },
        stdout: crate::tools::exec::decode(&so_bytes, sh.is_powershell).into_owned(),
        stderr: crate::tools::exec::decode(&se_bytes, sh.is_powershell).into_owned(),
        timed_out,
        start_error: None,
        duration_ms: started.elapsed().as_millis() as u64,
    }
}

/// 排空一个读取任务（2 秒兜底：孙进程仍占着管道时不能把工具轮挂住）。
async fn drain(task: tokio::task::JoinHandle<Vec<u8>>) -> Vec<u8> {
    match tokio::time::timeout(std::time::Duration::from_secs(2), task).await {
        Ok(Ok(buf)) => buf,
        _ => Vec::new(),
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
            timeout_ms: 10_000,
            detached: false,
            on_failure_block: false,
        }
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
}
