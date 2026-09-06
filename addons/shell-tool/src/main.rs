//! shell-tool：命令执行插件，以请求中的 cwd 作为子进程工作目录实现执行隔离。

use std::sync::Arc;
use std::time::Duration;

use common::{ExecuteResponse, ToolDef, ToolManifest};
use plugin_kit::ExecuteFn;
use serde_json::json;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn manifest() -> ToolManifest {
    ToolManifest {
        name: "shell-tool".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        tools: vec![ToolDef {
            name: "run_command".into(),
            description: "在工作目录中执行 Windows 命令（cmd /C），返回 stdout/stderr/退出码".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "command": {"type": "string", "description": "要执行的命令行"},
                    "timeout_secs": {"type": "integer", "description": "超时秒数，默认 30，最大 300"}
                },
                "required": ["command"]
            }),
        }],
    }
}

async fn handle_execute(tool: String, args: serde_json::Value) -> ExecuteResponse {
    if tool != "run_command" {
        return ExecuteResponse::err(format!("未知工具: {tool}"));
    }
    let Some(cwd) = args.get("cwd").and_then(|v| v.as_str()) else {
        return ExecuteResponse::err("缺少 cwd 参数");
    };
    let Some(command) = args.get("command").and_then(|v| v.as_str()) else {
        return ExecuteResponse::err("缺少 command 参数");
    };
    if command.trim().is_empty() {
        return ExecuteResponse::err("命令为空");
    }
    let cwd = std::path::PathBuf::from(cwd);
    if !cwd.is_dir() {
        return ExecuteResponse::err(format!("工作目录不存在: {}", cwd.display()));
    }
    let timeout_secs = args
        .get("timeout_secs")
        .and_then(|v| v.as_u64())
        .unwrap_or(30)
        .clamp(1, 300);

    let mut cmd = tokio::process::Command::new("cmd");
    cmd.arg("/C").arg(command).current_dir(&cwd);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let mut child = match cmd
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => return ExecuteResponse::err(format!("启动命令失败: {e}")),
    };

    // 先接管管道再 wait，避免 wait_with_output 消耗 child 导致超时后无法 kill
    let mut stdout = child.stdout.take().expect("stdout piped");
    let mut stderr = child.stderr.take().expect("stderr piped");
    use tokio::io::AsyncReadExt;
    let waited = tokio::time::timeout(Duration::from_secs(timeout_secs), async {
        let mut so = Vec::new();
        let mut se = Vec::new();
        let (r1, r2) = tokio::join!(stdout.read_to_end(&mut so), stderr.read_to_end(&mut se));
        let status = child.wait().await?;
        r1.and(r2)?;
        Ok::<_, std::io::Error>((so, se, status))
    })
    .await;

    match waited {
        Ok(Ok((so, se, status))) => {
            let stdout_s = String::from_utf8_lossy(&so);
            let stderr_s = String::from_utf8_lossy(&se);
            let mut text = format!("exit code: {}\n", status.code().unwrap_or(-1));
            if !stdout_s.trim().is_empty() {
                text.push_str(&format!("--- stdout ---\n{stdout_s}"));
            }
            if !stderr_s.trim().is_empty() {
                text.push_str(&format!("--- stderr ---\n{stderr_s}"));
            }
            ExecuteResponse::ok(text)
        }
        Ok(Err(e)) => ExecuteResponse::err(format!("执行出错: {e}")),
        Err(_) => {
            let _ = child.kill().await;
            ExecuteResponse::err(format!("命令超时（{timeout_secs}s），已终止"))
        }
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().init();
    let exec: ExecuteFn = Arc::new(|tool, args| Box::pin(handle_execute(tool, args)));
    plugin_kit::run(manifest(), exec).await
}
