//! 后台任务管理：
//! run_background 启动 → wait_task 自动等待 / get_task_output 读输出 / kill_task 终止。
//! 任务保存在内存中（主进程存活期内有效）。

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::ExecuteResponse;

use super::exec::{self, ASYNC_DEFAULT_TIMEOUT, ASYNC_HARD_LIMIT, CREATE_NO_WINDOW};
use super::guard;
use super::shell::ShellInfo;

const OUT_TEXT_CAP: usize = 1_000_000;
const OUT_TAIL_KEEP: usize = 512_000;

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

pub fn fmt_dur(ms: i64) -> String {
    if ms < 1000 {
        return format!("{ms}ms");
    }
    if ms < 60_000 {
        return format!("{:.1}s", ms as f64 / 1000.0);
    }
    format!("{}m {}s", ms / 60_000, (ms % 60_000) / 1000)
}

/// 有界输出缓冲：超限保留尾部，记录总量供提示。
#[derive(Default)]
pub struct OutBuf {
    pub text: String,
    pub total_bytes: u64,
    pub trimmed: bool,
}

impl OutBuf {
    pub fn append(&mut self, s: &str) {
        self.total_bytes += s.len() as u64;
        self.text.push_str(s);
        if self.text.len() > OUT_TEXT_CAP {
            let mut cut = self.text.len() - OUT_TAIL_KEEP;
            while cut < self.text.len() && !self.text.is_char_boundary(cut) {
                cut += 1;
            }
            self.text.drain(..cut);
            self.trimmed = true;
        }
    }

    /// 按 head/tail 取最多 max 行，返回 (文本, 是否截断)
    pub fn lines_view(&self, mode: &str, max: usize) -> (String, bool) {
        let lines: Vec<&str> = self.text.lines().collect();
        let total = lines.len();
        let truncated = total > max || self.trimmed;
        let slice: Vec<&str> = if mode == "head" {
            lines.into_iter().take(max).collect()
        } else if total > max {
            lines[total - max..].to_vec()
        } else {
            lines
        };
        (slice.join("\n"), truncated)
    }
}

pub struct TaskInner {
    pub status: String, // running / completed / failed / killed / timed_out
    pub exit_code: Option<i32>,
    pub pid: Option<u32>,
    pub started_at: Option<i64>,
    pub ended_at: Option<i64>,
    pub stdout: OutBuf,
    pub stderr: OutBuf,
}

impl TaskInner {
    pub fn is_active(&self) -> bool {
        self.status == "running"
    }
    pub fn duration(&self) -> Option<i64> {
        match (self.started_at, self.ended_at) {
            (Some(s), Some(e)) => Some(e - s),
            (Some(s), None) => Some(now_ms() - s),
            _ => None,
        }
    }
}

pub struct Task {
    pub id: String,
    pub command: String,
    pub timeout: u64,
    pub created_at: i64,
    pub inner: Mutex<TaskInner>,
}

#[derive(Clone)]
pub struct TaskManager {
    tasks: Arc<Mutex<HashMap<String, Arc<Task>>>>,
    seq: Arc<AtomicU64>,
}

impl TaskManager {
    pub fn new() -> Self {
        Self { tasks: Arc::default(), seq: Arc::default() }
    }

    pub fn get(&self, id: &str) -> Option<Arc<Task>> {
        self.tasks.lock().unwrap().get(id).cloned()
    }

    /// 当前内存中全部任务的 ID + 状态清单（供错误提示核对；按 ID 即时间序，最多列 20 条）
    pub fn summary(&self) -> String {
        let tasks = self.tasks.lock().unwrap();
        if tasks.is_empty() {
            return "（无）".into();
        }
        let mut items: Vec<String> = tasks
            .values()
            .map(|t| format!("{}（{}）", t.id, t.inner.lock().unwrap().status))
            .collect();
        items.sort();
        if items.len() > 20 {
            items = items.split_off(items.len() - 20);
            items.insert(0, "…（仅列最近 20 条）".into());
        }
        items.join(", ")
    }

    fn create(&self, command: &str, timeout: u64) -> Arc<Task> {
        let id = format!(
            "t{}-{:04}",
            now_ms(),
            self.seq.fetch_add(1, Ordering::Relaxed) % 10000
        );
        let task = Arc::new(Task {
            id,
            command: command.to_string(),
            timeout,
            created_at: now_ms(),
            inner: Mutex::new(TaskInner {
                status: "running".into(),
                exit_code: None,
                pid: None,
                started_at: None,
                ended_at: None,
                stdout: OutBuf::default(),
                stderr: OutBuf::default(),
            }),
        });
        self.tasks.lock().unwrap().insert(task.id.clone(), task.clone());
        task
    }

    async fn launch(
        &self,
        task: Arc<Task>,
        sh: &ShellInfo,
        cwd: PathBuf,
        env: Option<serde_json::Map<String, serde_json::Value>>,
        input: Option<String>,
    ) -> Result<(), String> {
        let mut cmd = tokio::process::Command::new(&sh.program);
        cmd.arg(sh.flag)
            .arg(exec::resolved_command(sh, &task.command))
            .current_dir(&cwd)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() });
        if let Some(env) = &env {
            for (k, v) in env {
                if let Some(v) = v.as_str() {
                    cmd.env(k.as_str(), v);
                }
            }
        }
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);
        cmd.kill_on_drop(true);

        let mut child = cmd.spawn().map_err(|e| format!("启动后台任务失败: {e}"))?;
        {
            let mut inner = task.inner.lock().unwrap();
            inner.pid = child.id();
            inner.started_at = Some(now_ms());
        }

        if let Some(input) = input {
            if let Some(mut si) = child.stdin.take() {
                // 后台任务启动不能等待 stdin 完整写入；否则不读 stdin 的进程
                // 会阻塞 run_background，且 watchdog 尚未建立。
                tokio::spawn(async move {
                    use tokio::io::AsyncWriteExt;
                    let _ = tokio::time::timeout(Duration::from_secs(30), async {
                        let _ = si.write_all(input.as_bytes()).await;
                        let _ = si.shutdown().await;
                    }).await;
                });
            }
        }

        // 输出采集：stdout / stderr 各自独立 reader，用流式解码器逐块解码（跨块保持多字节字符完整，
        // 避免 8192 字节块边界切断 UTF-8 产生 U+FFFD）写入有界缓冲
        let is_ps = sh.is_powershell;
        if let Some(mut pipe) = child.stdout.take() {
            let task_r = task.clone();
            tokio::spawn(async move {
                use tokio::io::AsyncReadExt;
                let mut buf = [0u8; 8192];
                let mut dec = exec::PipeDecoder::new(is_ps);
                loop {
                    match pipe.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            let text = dec.push(&buf[..n]);
                            if !text.is_empty() {
                                task_r.inner.lock().unwrap().stdout.append(&text);
                            }
                        }
                    }
                }
                let text = dec.finish();
                if !text.is_empty() {
                    task_r.inner.lock().unwrap().stdout.append(&text);
                }
            });
        }
        if let Some(mut pipe) = child.stderr.take() {
            let task_r = task.clone();
            tokio::spawn(async move {
                use tokio::io::AsyncReadExt;
                let mut buf = [0u8; 8192];
                let mut dec = exec::PipeDecoder::new(is_ps);
                loop {
                    match pipe.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            let text = dec.push(&buf[..n]);
                            if !text.is_empty() {
                                task_r.inner.lock().unwrap().stderr.append(&text);
                            }
                        }
                    }
                }
                let text = dec.finish();
                if !text.is_empty() {
                    task_r.inner.lock().unwrap().stderr.append(&text);
                }
            });
        }

        // 结束回收
        let task_w = task.clone();
        tokio::spawn(async move {
            let status = child.wait().await;
            let code = status.ok().and_then(|s| s.code());
            let mut inner = task_w.inner.lock().unwrap();
            if inner.status != "running" {
                return; // watchdog 已标记 timed_out / kill_task 已标记 killed
            }
            inner.exit_code = code;
            inner.ended_at = Some(now_ms());
            inner.status = if code == Some(0) { "completed" } else { "failed" }.into();
        });

        // 看门狗：超时终止整个进程树
        let task_t = task.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(task_t.timeout)).await;
            let mut inner = task_t.inner.lock().unwrap();
            if inner.status == "running" {
                if let Some(pid) = inner.pid {
                    exec::kill_tree(pid);
                }
                inner.status = "timed_out".into();
                inner.ended_at = Some(now_ms());
            }
        });

        Ok(())
    }
}

fn fmt_task(t: &Task, preview_lines: usize) -> String {
    let inner = t.inner.lock().unwrap();
    let dur = inner
        .duration()
        .map(fmt_dur)
        .unwrap_or_else(|| "N/A".into());
    let mut s = format!(
        "任务:     {}\n命令:     {}\n状态:     {}\n退出码:   {}\n耗时:     {}",
        t.id,
        t.command,
        inner.status,
        inner.exit_code.map(|c| c.to_string()).unwrap_or_else(|| "N/A".into()),
        dur
    );
    let (out, _) = inner.stdout.lines_view("tail", preview_lines);
    if !out.trim().is_empty() {
        s += &format!("\n最近输出（尾 {preview_lines} 行）:\n{out}");
    }
    let (err, _) = inner.stderr.lines_view("tail", preview_lines);
    if !err.trim().is_empty() {
        s += &format!("\n最近错误:\n{err}");
    }
    s
}

fn get_task(tm: &TaskManager, args: &serde_json::Value) -> Result<Arc<Task>, ExecuteResponse> {
    let Some(id) = args.get("task_id").and_then(|v| v.as_str()) else {
        return Err(ExecuteResponse::err("缺少 task_id 参数"));
    };
    tm.get(id).ok_or_else(|| {
        // 区分两种情形：任务仅存于内存，主进程重启后历史任务全部丢失；
        // 否则即 ID 无效。附上当前内存中的任务清单便于核对。
        let known = tm.summary();
        ExecuteResponse::err(format!(
            "任务 {id} 不存在。可能原因：① ID 无效（核对 run_background 返回的 task_id）；\
             ② 服务已重启，历史任务丢失（任务仅保存在内存中，需重新 run_background）。\n\
             当前内存中的任务: {known}"
        ))
    })
}

/// run_background：启动后台任务，立即返回 task_id。
pub async fn run_background(
    tm: &TaskManager,
    sh: &ShellInfo,
    cwd: PathBuf,
    args: &serde_json::Value,
) -> ExecuteResponse {
    let Some(command) = args.get("command").and_then(|v| v.as_str()) else {
        return ExecuteResponse::err("缺少 command 参数");
    };
    if command.trim().is_empty() {
        return ExecuteResponse::err("命令为空");
    }
    let timeout = exec::clamp_timeout(
        args.get("timeout_secs").and_then(|v| v.as_u64()),
        ASYNC_DEFAULT_TIMEOUT,
        ASYNC_HARD_LIMIT,
    );
    let input = args
        .get("input")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(String::from);
    let env = args.get("env").and_then(|v| v.as_object()).cloned();

    if let Some(msg) = guard::check_interactive(command) {
        return ExecuteResponse::err(msg);
    }
    if let Some(msg) = guard::check_blocked_kill(command) {
        return ExecuteResponse::err(msg);
    }
    if !cwd.is_dir() {
        return ExecuteResponse::err(format!("工作目录不存在: {}", cwd.display()));
    }

    let task = tm.create(command, timeout);
    if let Err(e) = tm.launch(task.clone(), sh, cwd, env, input).await {
        let mut inner = task.inner.lock().unwrap();
        inner.status = "failed".into();
        inner.ended_at = Some(now_ms());
        return ExecuteResponse::err(e);
    }
    ExecuteResponse::ok(format!(
        "后台任务已启动。\n任务 ID: {}\n命令: {}\n超时: {}s\n\n\
         用 wait_task(task_id=\"{}\") 自动等待完成，或 get_task_output / kill_task 管理。",
        task.id, task.command, timeout, task.id
    ))
}

/// wait_task：指数退避轮询直到任务结束或等待超时。
pub async fn wait_task(tm: &TaskManager, args: &serde_json::Value) -> ExecuteResponse {
    let task = match get_task(tm, args) {
        Ok(t) => t,
        Err(e) => return e,
    };
    if !task.inner.lock().unwrap().is_active() {
        return ExecuteResponse::ok(fmt_task(&task, 20));
    }

    let elapsed = ((now_ms() - task.created_at) / 1000).max(0) as u64;
    let remaining = task.timeout.saturating_sub(elapsed).max(1);
    let max_wait = exec::clamp_timeout(args.get("timeout_secs").and_then(|v| v.as_u64()), remaining, ASYNC_HARD_LIMIT);
    let mut interval = Duration::from_secs(
        args.get("poll_interval_secs")
            .and_then(|v| v.as_u64())
            .unwrap_or(5)
            .clamp(1, 60),
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(max_wait);

    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            let mut text = fmt_task(&task, 20);
            text += &format!("\n\n等待超时（{max_wait}s），任务仍在运行；可再次调用 wait_task 继续等待，或用 get_task_output 查看进度。");
            return ExecuteResponse::ok(text);
        }
        tokio::time::sleep(interval.min(remaining)).await;
        interval = interval.mul_f64(2.0).min(Duration::from_secs(60));
        if !task.inner.lock().unwrap().is_active() {
            return ExecuteResponse::ok(fmt_task(&task, 20));
        }
        if tokio::time::Instant::now() >= deadline {
            let mut text = fmt_task(&task, 20);
            text += &format!(
                "\n\n等待超时（{max_wait}s），任务仍在运行；可再次调用 wait_task 继续等待，或用 get_task_output 查看进度。"
            );
            return ExecuteResponse::ok(text);
        }
    }
}

/// get_task_output：读取后台任务 stdout/stderr（head/tail + max_lines）。
pub async fn get_task_output(tm: &TaskManager, args: &serde_json::Value) -> ExecuteResponse {
    let task = match get_task(tm, args) {
        Ok(t) => t,
        Err(e) => return e,
    };
    let mode = args.get("read_mode").and_then(|v| v.as_str()).unwrap_or("tail");
    let max = args
        .get("max_lines")
        .and_then(|v| v.as_u64())
        .unwrap_or(200)
        .clamp(1, 2000) as usize;

    let inner = task.inner.lock().unwrap();
    let mut text = format!("任务 {}（状态: {}）\n", task.id, inner.status);
    let (out, out_trunc) = inner.stdout.lines_view(mode, max);
    if !out.trim().is_empty() {
        text += &format!("\n--- stdout（{mode}，最多 {max} 行）---\n{out}");
    }
    let (err, err_trunc) = inner.stderr.lines_view(mode, max);
    if !err.trim().is_empty() {
        text += &format!("\n\n--- stderr（{mode}，最多 {max} 行）---\n{err}");
    }
    if out.trim().is_empty() && err.trim().is_empty() {
        text += "\n（暂无输出）";
    }
    if out_trunc || err_trunc {
        text += &format!(
            "\n\n[输出已截断（累计 {} 字节），可调整 read_mode/max_lines 查看更多]",
            inner.stdout.total_bytes.max(inner.stderr.total_bytes)
        );
    }
    ExecuteResponse::ok(text)
}

/// kill_task：终止运行中的后台任务（整个进程树）。
pub async fn kill_task(tm: &TaskManager, args: &serde_json::Value) -> ExecuteResponse {
    let task = match get_task(tm, args) {
        Ok(t) => t,
        Err(e) => return e,
    };
    let mut inner = task.inner.lock().unwrap();
    if !inner.is_active() {
        return ExecuteResponse::ok(format!("任务 {} 已是 {} 状态，无需终止。", task.id, inner.status));
    }
    if let Some(pid) = inner.pid {
        exec::kill_tree(pid);
    }
    inner.status = "killed".into();
    inner.ended_at = Some(now_ms());
    ExecuteResponse::ok(format!("任务 {} 已终止（整个进程树已杀）。", task.id))
}
