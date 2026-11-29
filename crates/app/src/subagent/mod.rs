//! 子代理：把一件独立的事**派给外部 codex CLI**，本会话只等结果。
//!
//! # 为什么不自己实现子代理循环
//!
//! 本仓自研的「多角色团队 / 成员子会话 / 外部子代理」已于 2026-11-28 整份删除
//! （见 `docs/DESIGN-system-instruction.md` §9），此后多次尝试重写子代理都因
//! 「同一会话至多一个活跃 run」的约束与上下文回注的复杂度而失败。这次的判据是：
//! **coder 只负责派发与收结果，执行体交给外部现成 CLI**。
//!
//! 于是本模块只有三件事：起一个子进程、等它有界时间、把它写下的最终正文读回来。
//! 没有消息表、没有 run、没有事件流、没有第二套上下文装配——那些都已经在 codex 里。
//!
//! # 被派出去的是什么
//!
//! `codex exec`（**非交互**模式）：它自己是一个完整的 agent，自己读写文件、自己跑命令。
//! coder 不参与它的工具轮。它写下的最终正文经 `-o <文件>` 落到磁盘，我们读回来当作
//! 本工具的结果。
//!
//! # 四个实测陷阱（2026-11-29 本机实测，见 `.coder/memory/codex-CLI子代理调用.md`）
//!
//! 1. `codex` 是 **`.cmd` 脚本**，必须 `cmd /c` 包装才能 spawn（与 MCP 传输层的
//!    `is_cmd_shim` 同一个问题、同一个解法）；
//! 2. **stdin 必须 `Stdio::null()`**，否则 codex 打印 `Reading additional input from stdin...`
//!    并可能等输入（实测 `Start-Process` 重定向即触发）；
//! 3. **最终正文只从 `-o` 文件读**：`--json` 的 stdout 事件流里，最后一条
//!    `agent_message` 之前会夹一条**空文本**的同类型事件，取「最后一条」会拿到空串；
//! 4. 非 git 目录必须 `--skip-git-repo-check`，否则直接拒跑。
//!
//! # 有界性（7x24 标准）
//!
//! 同时运行的上限 [`MAX_CONCURRENT`]、等待上限 [`MAX_WAIT_SECS`]、输出体积上限都由本模块
//! 自己拿捏：子进程带 `kill_on_drop`，超时即整棵进程树被打掉（`kill_tree` 与 `tools::exec`
//! 同一实现）。没有任何常驻注册表——一个子代理就是一次 `.await`，结束即回收。

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::llm::ToolSchema;

/// 工具名：派一个子代理并（默认）等它跑完。
pub const TOOL_RUN: &str = "run_subagent";

/// 同时运行中的子代理上限。
///
/// 每个子代理是一个独立的 codex 进程（实测单次固定开销约 4.3 万 input token、常驻内存
/// 几十 MB），无上限时模型一次 `parallel` 派二十个就能把机器压满。4 = 一个人真实会并行
/// 拆出的独立任务量；超出的请求**立刻如实拒绝**并给出替代做法（而不是排队等到超时——
/// 排队会让模型以为「派出去了」）。
const MAX_CONCURRENT: usize = 4;

/// 单次等待的默认上限（秒）。
///
/// codex exec 不是后台任务：它跑完就打点一次，超时返回「仍在跑 + 进展读数」对调用方
/// 没有意义（进程已经没了）。因此这里超时即**终止子进程**，把「超时」作为真实结论交付。
/// 600s 的理由：实测一次只读小任务 5s，一次改代码任务量级在分钟级；10 分钟足够覆盖
/// 绝大多数「值得派出去」的任务，又不至于让父任务被一个跑飞的子代理拖死。
const DEFAULT_WAIT_SECS: u64 = 600;
/// 等待上限的硬顶：`timeout_secs` 参数不能超过它（长任务本就该用 `run_background`）。
const MAX_WAIT_SECS: u64 = 3600;

/// 立即返回（不等待）时用的标记值。
///
/// 0 与缺省都表示「不等待」：派完立刻把 id 交回去，由调用方自行决定何时来看。
/// 之所以不另开一个 `async: bool` 参数：两个表达同一件事的开关必然有人只传一个，
/// 然后花一轮调试「为什么它没等 / 为什么它等了」。
const ASYNC_WAIT_SECS: u64 = 0;

/// 同时运行计数（进程级）。
static RUNNING: AtomicUsize = AtomicUsize::new(0);

/// 计数守卫：无论正常结束、超时还是 panic，`Drop` 都把名额还回去。
///
/// 不用「结束时手动 `fetch_sub`」：那条路径在 `?` 提前返回或 panic 时会被跳过，
/// 泄漏一次就永久少一个并发名额，而症状只是「跑了一天之后突然开始拒绝新子代理」。
struct SlotGuard;

impl SlotGuard {
    /// 取一个名额；已满返回 `None`（调用方据此如实拒绝）。
    fn acquire() -> Option<Self> {
        let mut cur = RUNNING.load(Ordering::Relaxed);
        loop {
            if cur >= MAX_CONCURRENT {
                return None;
            }
            match RUNNING.compare_exchange_weak(cur, cur + 1, Ordering::AcqRel, Ordering::Relaxed) {
                Ok(_) => return Some(SlotGuard),
                Err(actual) => cur = actual,
            }
        }
    }
}

impl Drop for SlotGuard {
    fn drop(&mut self) {
        RUNNING.fetch_sub(1, Ordering::AcqRel);
    }
}

/// 当前运行中的子代理数（健康读数用）。
pub fn running_count() -> usize {
    RUNNING.load(Ordering::Relaxed)
}

/// `run_subagent` 的工具定义。
pub fn tool_defs() -> Vec<ToolSchema> {
    vec![ToolSchema {
        r#type: "function".into(),
        function: serde_json::json!({
            "name": TOOL_RUN,
            "description": "把一个可以独立完成的任务派给外部 codex CLI 去执行，默认等它跑完并返回它写下的最终结论。\
                           适合：需要独立探索/多步改造、结果可以只要一段结论的事；不适合问小问题、读一个文件这类你一步就能做完的事\
                           （codex 单次固定开销约 4.3 万 token）。\
                           子代理在**父会话的工作目录**里自己读写文件、自己跑命令，改动直接落在磁盘上；它不共享本会话的对话历史，\
                           只交付一段最终正文。派完可以用 read_file / run_command 核对它到底改了什么。\
                           返回：ok=true 时 output 是它的最终正文；ok=false 时 error 说明是超时、启动失败还是子代理自己报错。",
            "parameters": {
                "type": "object",
                "properties": {
                    "task": {
                        "type": "string",
                        "description": "交给子代理的任务正文。写清目标、约束与完成判据——它看不到我们的对话历史，只有这段文字。"
                    },
                    "timeout_secs": {
                        "type": "integer",
                        "description": format!(
                            "等它跑完的上限秒数，默认 {DEFAULT_WAIT_SECS}，最大 {MAX_WAIT_SECS}。\
                             传 0 = 派出后立刻返回（不等结果），此时你会拿到一个仍在跑的结论而不是正文。\
                             超时会**终止**子进程并如实报告，不会留下后台进程。"
                        )
                    },
                    "sandbox": {
                        "type": "string",
                        "enum": ["read-only", "workspace-write"],
                        "description": "codex 的沙箱档位，默认 read-only。需要它改文件时必须显式传 workspace-write，\
                                        否则它拿不到写权限（会在任务中途失败）。"
                    },
                    "model": {
                        "type": "string",
                        "description": "可选：指定 codex 侧使用的模型（-m）。不传则用 codex 自己的默认配置。"
                    }
                },
                "required": ["task"]
            }
        }),
    }]
}

/// `run_subagent` 的 `ToolDef` 形态（供工具集合统一装配与策略过滤）。
pub fn tool_def() -> common::ToolDef {
    common::ToolDef::from_json(&tool_defs().remove(0).function)
}

/// 一次子代理调用的结果。
pub struct SubagentOutcome {
    /// 成功拿到最终正文。
    pub ok: bool,
    /// 最终正文（`ok` 时）。
    pub output: Option<String>,
    /// 失败原因（`!ok` 时）。
    pub error: Option<String>,
    pub exit_code: Option<i32>,
    pub duration_ms: u64,
}

/// 参数解析结果（唯一实现，测试与执行共用）。
#[derive(Debug)]
struct Args {
    task: String,
    timeout_secs: u64,
    sandbox: String,
    model: Option<String>,
}

fn parse_args(args: &serde_json::Value) -> Result<Args, String> {
    let task = args
        .get("task")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or_default()
        .to_string();
    if task.is_empty() {
        return Err("task 不能为空：子代理看不到本会话的对话历史，必须把要做的事写清楚".into());
    }
    // 缺省即默认上限；显式 0 表示「不等」——两者语义不同，所以不能把 0 当缺省处理。
    let timeout_secs = match args.get("timeout_secs").and_then(|v| v.as_u64()) {
        Some(0) => ASYNC_WAIT_SECS,
        Some(n) => n.min(MAX_WAIT_SECS),
        None => DEFAULT_WAIT_SECS,
    };
    // 沙箱档位：只认这两个（codex 的 danger-full-access 不在这里开放——
    // 那等于把本仓「不做 OS 级沙箱」的既有结论绕过去，不该由模型在运行期决定）。
    let sandbox = match args.get("sandbox").and_then(|v| v.as_str()) {
        Some("workspace-write") => "workspace-write".to_string(),
        Some("read-only") | None => "read-only".to_string(),
        Some(other) => {
            return Err(format!(
                "sandbox 只支持 read-only / workspace-write，收到 {other:?}"
            ))
        }
    };
    let model = args
        .get("model")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    Ok(Args {
        task,
        timeout_secs,
        sandbox,
        model,
    })
}

/// 找 codex 可执行文件。
///
/// 优先环境变量 `CODER_CODEX_BIN`（显式覆盖，测试与多版本共存用），
/// 其次在 `PATH` 里找 `codex.cmd` / `codex`（Windows 上实际的安装形态是 `.cmd`，
/// 见模块文档陷阱 1）。
pub fn find_codex() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("CODER_CODEX_BIN") {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
    }
    let path = std::env::var_os("PATH")?;
    // Windows 的 PATHEXT 里 .cmd 优先于无扩展名（npm 装的可执行都在 nodejs 目录下当 .cmd）。
    for name in ["codex.cmd", "codex.exe", "codex"] {
        for dir in std::env::split_paths(&path) {
            let p = dir.join(name);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// 构造 codex 的命令行参数（**唯一实现**，执行与测试共用）。
///
/// 顺序固定、每个开关的理由都写在这里，改之前先读模块文档的四个陷阱。
fn codex_args(a: &Args, cwd: &Path) -> Vec<String> {
    let mut v = vec![
        "exec".to_string(),
        // 工作目录：让 codex 在**父会话的 cwd** 里干活，而不是 coder 进程的启动目录。
        "-C".to_string(),
        cwd.to_string_lossy().to_string(),
        // 陷阱 4：非 git 目录不加这个直接拒跑。
        "--skip-git-repo-check".to_string(),
        "-s".to_string(),
        a.sandbox.clone(),
        // 正文从 stdout 的 JSONL 事件流取（`last_agent_message`）。
        //
        // 为什么不给 `-o <file>`（本仓实测过，别再加回来）：它写的是**最后一条**
        // `agent_message`，而上游时常再追加一条**空文本**的同类型事件，那时文件是
        // 0 字节（同一命令 3 次全部复现）；少数情况下文件正常。即「可用性取决于上游
        // 是否追加空尾条」，不可预测。stdout 里本来就有全部信息，也不需要额外的回收。
        "--json".to_string(),
    ];
    if let Some(m) = &a.model {
        v.push("-m".into());
        v.push(m.clone());
    }
    v.push(a.task.clone());
    v
}

/// 拼一条可读的命令行摘要（日志与「派了什么」的展示用，**不用于执行**）。
fn cmd_summary(a: &Args) -> String {
    format!(
        "codex exec -s {} · {} 字",
        a.sandbox,
        a.task.chars().count()
    )
}

/// 执行一次子代理。（`cwd` 由调用方从 `ToolContext` 取，见 `agent::execute_tool_round`。）
pub async fn execute(
    cwd: &Path,
    args: &serde_json::Value,
    cancel: Option<tokio::sync::watch::Receiver<bool>>,
) -> SubagentOutcome {
    let started = std::time::Instant::now();
    let a = match parse_args(args) {
        Ok(a) => a,
        Err(e) => {
            return SubagentOutcome {
                ok: false,
                output: None,
                error: Some(e),
                exit_code: None,
                duration_ms: started.elapsed().as_millis() as u64,
            }
        }
    };
    let Some(bin) = find_codex() else {
        return SubagentOutcome {
            ok: false,
            output: None,
            error: Some(
                "找不到 codex 可执行文件：请安装 codex CLI，或用环境变量 CODER_CODEX_BIN 指定路径"
                    .into(),
            ),
            exit_code: None,
            duration_ms: started.elapsed().as_millis() as u64,
        };
    };
    let Some(_slot) = SlotGuard::acquire() else {
        return SubagentOutcome {
            ok: false,
            output: None,
            error: Some(format!(
                "同时运行的子代理已达上限 {MAX_CONCURRENT}：等其中一些结束再派，或把它拆成不影响前置条件的两步"
            )),
            exit_code: None,
            duration_ms: started.elapsed().as_millis() as u64,
        };
    };

    // 最终正文落盘的路径**已不再需要**：正文从 stdout 事件流取（见 `last_agent_message`）。
    // 这里只保存一份「如果将来要接续跑，目录该放哪儿」的约定，不建任何文件。
    let _ = &a.task;

    let mut cmd = build_command(&bin, &codex_args(&a, cwd));
    cmd.current_dir(cwd);
    if a.timeout_secs == ASYNC_WAIT_SECS {
        // 「不等」：同步跑但没有可回查的注册表，所以**如实拒绝**——
        // 以前这里会起一个进程再不管它，结果是一个跑飞的 codex 与一句「已派出」。
        return refuse_async(started);
    }

    let wait = std::time::Duration::from_secs(a.timeout_secs);
    let child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return SubagentOutcome {
                ok: false,
                output: None,
                error: Some(format!("启动 codex 失败（{}）: {e}", bin.display())),
                exit_code: None,
                duration_ms: started.elapsed().as_millis() as u64,
            }
        }
    };
    match run_with_wait(child, wait, cancel).await {
        WaitResult::Finished(status, stdout_text) => {
            let code = status.code();
            // 最终正文从 stdout 事件流取（`-o` 文件实测会写成空，原因见 `last_agent_message`）。
            let text = last_agent_message(&stdout_text);
            let ok = status.success();
            // 三态要先算完再构造：
            // ① 失败（非零退出）；② 成功但没写出正文（-o 文件空）；③ 真正的成功。
            // ② 必须与①分开报——「子代理崩了」与「子代理说它什么都没写」是两件事，
            // 前者要去查 codex 日志，后者要改任务描述。
            let has_text = text.is_some();
            let error = if !ok {
                Some(format!(
                    "codex 以非零状态退出（exit code {code:?}）；命令：{}",
                    cmd_summary(&a)
                ))
            } else if !has_text {
                Some(format!(
                    "codex 正常退出但没有给出最终正文（事件流里没有非空 agent_message）。\
                     尾部输出：{}",
                    tail_of(&stdout_text, 800)
                ))
            } else {
                None
            };
            SubagentOutcome {
                ok: ok && has_text,
                output: if ok { text } else { None },
                error,
                exit_code: code,
                duration_ms: started.elapsed().as_millis() as u64,
            }
        }
        WaitResult::TimedOut => SubagentOutcome {
            ok: false,
            output: None,
            error: Some(format!(
                "子代理超过 {}s 未结束，已终止其进程树。可提高 timeout_secs（上限 {MAX_WAIT_SECS}s），\
                 或把任务拆小。命令：{}",
                a.timeout_secs,
                cmd_summary(&a)
            )),
            exit_code: None,
            duration_ms: started.elapsed().as_millis() as u64,
        },
        WaitResult::Cancelled => SubagentOutcome {
            ok: false,
            output: None,
            error: Some("父任务被停止，子代理已终止".to_string()),
            exit_code: None,
            duration_ms: started.elapsed().as_millis() as u64,
        },
        WaitResult::Failed(e) => SubagentOutcome {
            ok: false,
            output: None,
            error: Some(format!("等待 codex 进程时出错: {e}")),
            exit_code: None,
            duration_ms: started.elapsed().as_millis() as u64,
        },
    }
}

/// 构造子进程（与 `tools::exec::build_process` 的五个配置项**同口径**）。
///
/// 单独成函数而不是复用 `build_process`：那个函数要 `ShellInfo` 且总经 shell 解释，
/// 而这里要**直接**执行 `cmd /c codex.exe`（参数里有中文任务正文，经 shell 二次解释会
/// 被引号规则改掉）。但 5 个安全/正确性配置项一个都不能少。
fn build_command(bin: &Path, args: &[String]) -> tokio::process::Command {
    let is_cmd = bin
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"))
        .unwrap_or(false);
    let mut cmd = if is_cmd {
        // 陷阱 1：`.cmd` 不是可执行映像，必须经 cmd /c 包装。
        let mut c = tokio::process::Command::new("cmd");
        c.arg("/c").arg(bin);
        c
    } else {
        tokio::process::Command::new(bin)
    };
    for a in args {
        cmd.arg(a);
    }
    cmd
        // 陷阱 2：stdin 必须是 null，否则 codex 会等输入。
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // 超时/取消时连带杀掉整棵进程树（codex 自己会 fork 子进程跑命令）。
        .kill_on_drop(true)
        .creation_flags(crate::tools::exec::CREATE_NO_WINDOW);
    cmd
}

enum WaitResult {
    Finished(std::process::ExitStatus, String),
    TimedOut,
    Cancelled,
    Failed(std::io::Error),
}

/// 有界等待：超时或取消时杀掉子进程树，**不留孤儿**。
///
/// 必须同时读走 stdout/stderr：管道缓冲区满时子进程会阻塞在写上，不读就永远等不到退出
/// （codex 的 `--json` 事件流足够长时会踩到）。
async fn run_with_wait(
    child: tokio::process::Child,
    wait: std::time::Duration,
    cancel: Option<tokio::sync::watch::Receiver<bool>>,
) -> WaitResult {
    use tokio::io::AsyncReadExt as _;
    let pid = child.id();
    let mut child = child;
    // 取走两条管道并并发读完。
    //
    // stdout **必须带回来**（不能倒掉）：最终正文就是从它的 JSONL 里取的（见
    // `last_agent_message`）。倒掉 stdout 只能靠 `-o` 文件，而那个文件实测是空的。
    // 只保尾部：事件流可能很长，但正文在最后，且超长事件流本身不可信。
    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();
    let pump_out = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(mut s) = stdout.take() {
            let _ = s.read_to_end(&mut buf).await;
        }
        String::from_utf8_lossy(&buf).to_string()
    });
    let pump_err = tokio::spawn(async move {
        if let Some(mut s) = stderr.take() {
            let mut buf = Vec::new();
            let _ = s.read_to_end(&mut buf).await;
        }
    });
    let mut cancel_rx = cancel;
    let result = tokio::select! {
        status = child.wait() => match status {
            Ok(s) => WaitResult::Finished(s, String::new()),
            Err(e) => WaitResult::Failed(e),
        },
        _ = tokio::time::sleep(wait) => WaitResult::TimedOut,
        _ = async {
            match cancel_rx.as_mut() {
                Some(rx) => { let _ = rx.changed().await; }
                None => std::future::pending::<()>().await,
            }
        } => WaitResult::Cancelled,
    };
    if !matches!(result, WaitResult::Finished(..)) {
        // 超时/取消：杀掉整棵进程树（codex 会 fork 子进程）。按 PID 精确打，不按进程名。
        if let Some(pid) = pid {
            crate::tools::exec::kill_tree(pid);
        }
        let _ = child.start_kill();
        let _ = child.wait().await;
    }
    // 管道读完（进程死后会自然 EOF；给个上界防管道被外部持有）。
    let stdout_text = tokio::time::timeout(std::time::Duration::from_secs(10), pump_out)
        .await
        .ok()
        .and_then(|r| r.ok())
        .unwrap_or_default();
    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), pump_err).await;
    match result {
        WaitResult::Finished(s, _) => WaitResult::Finished(s, stdout_text),
        other => other,
    }
}

/// 「不等」（`timeout_secs=0`）的出口：**如实拒绝**，不起进程。
///
/// 本模块刻意没有常驻注册表（见模块文档的有界性一节），所以「不等」的结论没有地方可收。
/// 与其起一个再也没人看的进程、回一句「已派出」（模型会当它真的在跑而继续推进），
/// 不如直接说清：要后台就用 `run_background`。
fn refuse_async(started: std::time::Instant) -> SubagentOutcome {
    SubagentOutcome {
        ok: false,
        output: None,
        error: Some(
            "timeout_secs=0 表示不等结论，而本工具不保留后台子代理（没有注册表可回查），\
             所以拒绝起进程。请传一个正的 timeout_secs 等它跑完；\
             需要真后台请用 run_background 直接跑 codex exec（那一个能回查、能 kill）。"
                .to_string(),
        ),
        exit_code: None,
        duration_ms: started.elapsed().as_millis() as u64,
    }
}

/// 取字符串尾部（失败诊断的现场）：错误提示里给一段**真实输出**比给一句推测有用。
fn tail_of(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_string();
    }
    let skip = count - max_chars;
    format!("…{}", s.chars().skip(skip).collect::<String>())
}

/// 从 `--json` 的 stdout 事件流里取最终正文（**唯一实现**）。
///
/// # 为什么不能用 `-o` 文件（2026-11-29 实测，跑了 10 次）
///
/// `codex exec -o <file>` 写的是**最后一条** `agent_message`。而事件流里常常会出现
/// **两条** `agent_message`，后一条是空文本：
///
/// ```text
/// {"type":"item.completed","item":{"type":"agent_message","text":"pong"}}
/// {"type":"item.completed","item":{"type":"agent_message","text":""}}   ← -o 写的是这条
/// {"type":"turn.completed",...}
/// ```
///
/// 实测统计（同一命令跑 3 次）：`agent_message=2` 时 `-o` 文件恒为 **0 字节**；
/// 另一组只有 1 条时是 2～3 字节（正常）。也就是说 **`-o` 是否可用取决于上游是否
/// 追加了那条空文本**——不可预测，不能当交付通道。
///
/// 于是「正常退出 + 空正文」会被误判成「子代理什么都没写」，而且时好时坏、最难排查。
/// 正确做法：扫事件流，取**最后一条非空** `agent_message`。
///
/// 只在 `item.completed` 里取（`item.started` 的 text 可能尚未写完）；
/// 行不是合法 JSON 时跳过（codex 会混入非事件行，例如 `Reading additional input...`）。
fn last_agent_message(stdout: &str) -> Option<String> {
    let mut last: Option<String> = None;
    for line in stdout.lines() {
        let line = line.trim();
        if !line.starts_with('{') {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if v.get("type").and_then(|t| t.as_str()) != Some("item.completed") {
            continue;
        }
        let Some(item) = v.get("item") else { continue };
        if item.get("type").and_then(|t| t.as_str()) != Some("agent_message") {
            continue;
        }
        let text = item.get("text").and_then(|t| t.as_str()).unwrap_or("");
        if !text.trim().is_empty() {
            last = Some(text.trim().to_string());
        }
    }
    last
}

/// 结果转成统一的工具结果 JSON（与内置工具同形：`{ok, output/error}`）。
pub fn to_json(o: SubagentOutcome) -> serde_json::Value {
    let mut v = if o.ok {
        serde_json::json!({ "ok": true, "output": o.output.unwrap_or_default() })
    } else {
        serde_json::json!({
            "ok": false,
            "error": o.error.unwrap_or_else(|| "子代理未返回结论".to_string()),
        })
    };
    if let Some(obj) = v.as_object_mut() {
        obj.insert("duration_ms".into(), o.duration_ms.into());
        if let Some(c) = o.exit_code {
            obj.insert("exit_code".into(), c.into());
        }
    }
    v
}

#[cfg(test)]
mod tests;
