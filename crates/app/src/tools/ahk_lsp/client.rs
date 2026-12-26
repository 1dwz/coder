//! 最小 LSP 客户端：起一个 `node server.js --stdio`，问出**真实诊断**再退出。
//!
//! # 为什么不是「跑一遍 AHK 解释器看它报什么」
//!
//! 解释器只报运行时第一处崩溃，且要求脚本真的执行（有副作用的脚本不能跑）。语言服务做的是
//! **静态**分析：语法错误、未赋值变量、缺失的 `#Include`、参数个数不符，一次给全。
//!
//! # 三条实测出来的协议细节（不看这份文档就会写出「永远诊断为空」的假绿）
//!
//! 1. **诊断只在条数变化时推送**（上游 `lexer.ts::sendDiagnostics` 用 `last_diags` 去抖）。
//!    所以「干净文件」**根本不会收到 `publishDiagnostics`**——`没收到` 与 `还没解析完`
//!    在协议层不可区分。用超时来判「干净」会在慢机器上把真错误判成干净。
//! 2. **`documentSymbol` 是可靠的同步点**：它强制服务器把该文件解析到位并**顺带**触发出
//!    诊断。实测（28 KB 文件）：`didOpen` →（不发任何请求）25 秒内一条诊断都没有；
//!    同一份文件在 `didOpen` 后补一个 `documentSymbol`，6 ms 拿到响应、约 570 ms 后
//!    拿到 8 条诊断。本模块因此把「收到 `documentSymbol` 响应」当作**解析已完成**的时刻，
//!    之后才开始计等待窗口。
//! 3. **`workspace/configuration` 必须回 `{}` 数组**（长度按 `items`）：回 `null` 时
//!    服务器不推诊断，看起来像「一切正常」。
//!
//! # 进程模型：一个文件一个 server，用完就杀
//!
//! 常驻一个 server 能省下每次约 150 ms 的启动，但代价有两条：一条永不回收的长期进程，
//! 以及**跨文件的解析状态污染**——后者是实测出来的：同一份干净文件单独开会话时零诊断，
//! 而在一个「刚诊断过一份语法错误文件」的会话里会吐出一条假警告
//! （`Variable 'MsgBox' appears to never be assigned a value`）。
//! 这与 `ahk-lsp-diagnostics-probe` 那条记忆同根：**看到可疑诊断先怀疑会话状态**。
//!
//! 所以：每个文件一个进程（+150 ms），换来的是「每个文件的诊断都来自一个全新会话」——
//! 也就是 VS Code 重开窗口时的状态。诊断是一次性快问快答，一次性子进程是这里唯一
//! **有界**的选择（7x24 标准：句柄与内存都要有界）。实测单文件端到端 1.2~1.4 s，
//! 其中启动只占 0.15 s。

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::time::Instant;

/// stderr 最多留多少字节（够放一条 Node 崩溃栈的开头）。
const STDERR_KEEP: usize = 1200;
/// 握手（`initialize` → 响应）上限：Node 冷启动 + 载入 470 KB bundle 实测 ~150 ms，
/// 给到 20 s 是给「杀毒软件扫描新解包文件」这类一次性停顿留余量。
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(20);

/// 单个 `.ahk` 源文件的大小上限。
///
/// `didOpen` 是把**整个文件正文**塞进一条 JSON 报文发给语言服务，再经 IPC 送过去。
/// 它同时还被解码成 `String`（`decode_file_bytes`）——两份副本同时存活。
/// 一个误命名为 `.ahk` 的日志或生成物就能把内存吃掉一大块，而那种文件本来也不可能
/// 被人工维护。4 MiB 是给「一个真实 AHK 脚本」的十几倍余量。
const MAX_SOURCE_BYTES: u64 = 4 * 1024 * 1024;

/// 单条 LSP 报文的上限。
///
/// `Content-Length` 是**子进程给的数字**，而 `recv` 用它直接 `vec![0u8; len]`。
/// 一个手滑的（或被源脚本影响出的）天文数字会当场把进程打死——`vec!` 分配失败是
/// abort，不是可以恢复的 `Err`。这里必须在分配**之前**拦住。
/// 64 MiB 远大于任何真实诊断响应（`documentSymbol` 也就几十 KB）。
pub(super) const MAX_LSP_FRAME_BYTES: usize = 64 * 1024 * 1024;

/// 报文体长度闸门（抽出来才能单测：真跑一次子进程吐天文字节不现实）。
pub(super) fn check_frame_len(len: usize) -> Result<(), String> {
    if len > MAX_LSP_FRAME_BYTES {
        return Err(format!(
            "语言服务声明的报文长度 {len} 字节超过上限 {MAX_LSP_FRAME_BYTES} 字节"
        ));
    }
    Ok(())
}
/// 单条诊断消息的最大字符数（超出截断并标注）。诊断消息普遍 < 120 字符，
/// 但 `#Include` 缺失会把整条绝对路径塞进来。
const MAX_MESSAGE_CHARS: usize = 300;

/// 严重级：数字越小越严重（与 LSP `DiagnosticSeverity` 一致）。
pub const SEV_ERROR: u8 = 1;
pub const SEV_WARNING: u8 = 2;
pub const SEV_INFO: u8 = 3;
pub const SEV_HINT: u8 = 4;
/// 没写 `severity` 字段时的取值。
///
/// LSP 允许省略 `severity`（= 未指定），而本服务正是这样：**语法错误没有 severity**，
/// hint / warning 才有。把「未指定」当 hint 会让真正的错误被默认过滤掉，
/// 因此这里按「错误」处理（也是 VS Code 的呈现口径）。
pub const SEV_UNSPECIFIED: u8 = SEV_ERROR;

/// 一次诊断调用的参数。默认值按「够用且不烧上下文」取，见各字段文档。
#[derive(Debug, Clone)]
pub struct Options {
    /// 最多诊断几个文件（防目录模式失控）。
    pub max_files: usize,
    /// 只报告**不高于**这个数字的严重级（`2` = 错误 + 警告）。hint 默认被隐藏。
    pub min_severity: u8,
    /// 单个文件的硬上限：从 `didOpen` 到放弃。
    pub per_file_timeout: Duration,
    /// 整批的总时限：过了它，剩余文件直接标「未判定」而不起新进程。
    ///
    /// 必须有：`per_file_timeout × max_files` 可以远大于工具层的看门狗上限
    /// （300 s），那时整批会被外层杀掉且**一条结果都拿不到**。这个上限把「有些文件
    /// 没查」变成一个**写在结果里的事实**。
    pub total_timeout: Duration,
    /// 收到 `documentSymbol` 响应（= 解析完成）后，等诊断的窗口。
    /// 实测诊断在 570 ms 左右到达（服务端 500 ms 去抖），取 2 s 留足慢机器余量。
    pub diag_wait: Duration,
    /// 收到第一批诊断后再等一点，避免漏掉紧随其后的第二批。
    pub diag_grace: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            max_files: 20,
            min_severity: SEV_WARNING,
            per_file_timeout: Duration::from_secs(12),
            total_timeout: Duration::from_secs(120),
            diag_wait: Duration::from_millis(2000),
            diag_grace: Duration::from_millis(400),
        }
    }
}

/// 一条诊断（只留呈现所需字段）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diag {
    /// 1 起（LSP 是 0 起，这里换算过——模型与用户看的都是编辑器行号）。
    pub line: u32,
    pub col: u32,
    pub severity: u8,
    pub code: Option<String>,
    pub message: String,
}

impl Diag {
    pub fn severity_label(&self) -> &'static str {
        match self.severity {
            SEV_ERROR => "error",
            SEV_WARNING => "warning",
            SEV_INFO => "info",
            _ => "hint",
        }
    }
}

/// 一个文件的诊断结果。
#[derive(Debug, Clone)]
pub struct FileReport {
    pub path: PathBuf,
    /// 已按 [`Options::min_severity`] 过滤过的诊断（按行、列排序）。
    pub diags: Vec<Diag>,
    /// 被过滤掉的条数（hint 等）——报出来，模型才知道「隐藏了多少噪音」。
    pub hidden: usize,
    /// 超时未判定（**不是**「无诊断」）。
    pub timed_out: bool,
    /// 分析前就被跳过（及其原因）——**不是**「无诊断」。
    ///
    /// 当前只有一种来源：源文件超过 [`MAX_SOURCE_BYTES`]。为什么必须是单独一档而不是塞进
    /// `timed_out`：两者对用户的含义完全不同（一个是「服务太慢，重试可能就有」
    /// 一个是「这个文件我们根本不分析」），而两者都**不等于**「没有错误」。
    pub skipped: Option<String>,
    /// `#Include` 进来的其它文件上的诊断条数（不展开，只报数）。
    pub dep_diags: usize,
}

impl FileReport {
    /// 有没有达到「必须修」级别（错误或更严重）的诊断。
    pub fn has_error(&self) -> bool {
        self.diags.iter().any(|d| d.severity <= SEV_ERROR)
    }
}

/// 对一批文件跑诊断。
///
/// `server_js` 是解包后的 `server.js` 路径（[`super::assets::ensure_bundle`]）。
/// 返回的 `Vec` 与 `paths` **等长同序**：每个入参都有一条结果，不会因为某个文件读不出来
/// 就整体失败（那是「一项失败拖垮整批」的形态）。
///
/// 协议层故障（进程起不来、握手超时）会让该文件标 `timed_out`，**不中断整批**——
/// 唯独「第一次就起不来」要直接返回 `Err`：那说明 Node 或解包有问题，逐文件重试
/// 只会把同一个错误重复 20 遍并耗掉两分钟。
pub async fn diagnose(
    server_js: &Path,
    paths: &[PathBuf],
    opts: &Options,
) -> Result<Vec<FileReport>, String> {
    let started = Instant::now();
    let mut out = Vec::with_capacity(paths.len());
    let mut first_failure: Option<String> = None;
    for (i, p) in paths.iter().take(opts.max_files).enumerate() {
        if started.elapsed() >= opts.total_timeout {
            out.push(not_judged(
                p,
                format!("整批超过 {}s 总时限", opts.total_timeout.as_secs()),
            ));
            continue;
        }
        // 一个文件一个会话：见模块文档「进程模型」那条实测出来的理由。
        let root = p
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        let session = Session::spawn(server_js, &root);
        let mut session = match session {
            Ok(s) => s,
            Err(e) => {
                // 起不来 = 环境问题（Node 缺失 / 解包坏了）：第一条就失败时整批失败，
                // 否则只把这一个文件记成未判定。
                if i == 0 {
                    return Err(e);
                }
                first_failure.get_or_insert(e.clone());
                out.push(not_judged(p, e));
                continue;
            }
        };
        match session.handshake().await {
            Ok(()) => out.push(session.check_file(p, opts).await),
            Err(e) => {
                if i == 0 {
                    session.shutdown().await;
                    return Err(e);
                }
                first_failure.get_or_insert(e.clone());
                out.push(not_judged(p, e));
            }
        }
        session.shutdown().await;
    }
    if let Some(e) = first_failure {
        tracing::debug!(error = %e, "部分文件的 AHK 诊断未能执行");
    }
    Ok(out)
}

/// 没能判定的一条结果（与「无诊断」严格区分）。
fn not_judged(path: &Path, _reason: String) -> FileReport {
    FileReport {
        path: path.to_path_buf(),
        diags: Vec::new(),
        hidden: 0,
        timed_out: true,
        skipped: None,
        dep_diags: 0,
    }
}

/// 本地路径 → `file:///` URI（按 RFC 3986 百分号编码）。
///
/// 必须真编码：路径里的空格、`#`、`?`、中文都会让服务端解析到别的文件（或解析失败），
/// 而症状是「诊断对不上/全空」。Windows 盘符前那个 `/` 不能省（`file:///D:/…`）。
pub fn file_uri(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    let raw = if raw.starts_with('/') {
        raw
    } else {
        format!("/{raw}")
    };
    let mut out = String::from("file://");
    for b in raw.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' | b':' => {
                out.push(*b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// 一个活着的语言服务进程。
struct Session {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: i64,
    stderr: Arc<Mutex<String>>,
    /// 工作区根（`initialize` 的 `rootUri`）。服务端按它扫描工作区。
    root: PathBuf,
}

impl Session {
    fn spawn(server_js: &Path, root: &Path) -> Result<Self, String> {
        let node = super::assets::node_program();
        let mut child = Command::new(&node)
            .arg(server_js)
            .arg("--stdio")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // 任何返回路径忘记 kill 时，Drop 兜住：不留孤儿 node 进程（句柄有界）。
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| {
                format!(
                    "无法启动 AHK 语言服务（`{node}` 启动失败：{e}）——\
                     需要 Node ≥ 18 在 PATH 里，或用 CODER_NODE 指定可执行文件"
                )
            })?;
        let stdin = child.stdin.take().ok_or("语言服务 stdin 不可用")?;
        let stdout = BufReader::new(child.stdout.take().ok_or("语言服务 stdout 不可用")?);
        let stderr = Arc::new(Mutex::new(String::new()));
        if let Some(mut err) = child.stderr.take() {
            let sink = stderr.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 512];
                loop {
                    match err.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if let Ok(mut s) = sink.lock() {
                                s.push_str(&String::from_utf8_lossy(&buf[..n]));
                                // 只留尾部：崩溃栈的关键信息在最后，前面的启动日志没有诊断价值。
                                if s.len() > STDERR_KEEP {
                                    let mut cut = s.len() - STDERR_KEEP;
                                    // 按字符边界回退：中文/多字节字符中间切开会 panic（读 stderr
                                    // 任务崩溃后 Mutex 中毒，崩溃信息恒为空）。
                                    while !s.is_char_boundary(cut) {
                                        cut -= 1;
                                    }
                                    *s = s[cut..].to_string();
                                }
                            }
                        }
                    }
                }
            });
        }
        Ok(Self {
            child,
            stdin,
            stdout,
            next_id: 2,
            stderr,
            root: root.to_path_buf(),
        })
    }

    fn stderr_tail(&self) -> String {
        self.stderr
            .lock()
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    }

    async fn send(&mut self, msg: &Value) -> Result<(), String> {
        let body = serde_json::to_vec(msg).map_err(|e| format!("序列化 LSP 报文失败: {e}"))?;
        let mut frame = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
        frame.extend_from_slice(&body);
        self.stdin
            .write_all(&frame)
            .await
            .map_err(|e| format!("写入 LSP 报文失败: {e}"))?;
        self.stdin
            .flush()
            .await
            .map_err(|e| format!("刷新 LSP 报文失败: {e}"))
    }

    /// 读一条报文；`None` = 服务器已退出（EOF）。无法解析的帧被跳过。
    async fn recv(&mut self) -> Result<Option<Value>, String> {
        loop {
            let mut len: Option<usize> = None;
            let mut got_header = false;
            loop {
                let mut line = String::new();
                let n = self
                    .stdout
                    .read_line(&mut line)
                    .await
                    .map_err(|e| format!("读取 LSP 报文头失败: {e}"))?;
                if n == 0 {
                    return Ok(None);
                }
                let t = line.trim_end_matches(['\r', '\n']);
                if t.is_empty() {
                    break;
                }
                if let Some(rest) = t.strip_prefix("Content-Length:") {
                    len = rest.trim().parse().ok();
                    got_header = true;
                }
            }
            let Some(len) = len else {
                if got_header {
                    return Err("语言服务发来无法解析的 Content-Length".into());
                }
                continue;
            };
            // **分配之前拦住**（见 [`MAX_LSP_FRAME_BYTES`]）：长度错了之后字节流已经失步，
            // 继续读只会得到一堆脏报文——只能让整批降级成 `timed_out`。
            check_frame_len(len)?;
            let mut buf = vec![0u8; len];
            self.stdout
                .read_exact(&mut buf)
                .await
                .map_err(|e| format!("读取 LSP 报文体失败: {e}"))?;
            match serde_json::from_slice::<Value>(&buf) {
                Ok(v) => return Ok(Some(v)),
                // 坏帧不当作致命错误：跳过继续读，别让一条脏报文废掉整批诊断。
                Err(e) => {
                    tracing::debug!("跳过无法解析的 LSP 报文（{e}）: {} 字节", buf.len());
                    continue;
                }
            }
        }
    }

    /// 服务器发起的请求必须回一个结果，否则它会一直等（表现为「诊断永不出现」）。
    async fn answer_server_request(&mut self, msg: &Value) -> Result<bool, String> {
        let (Some(method), Some(id)) = (msg.get("method").and_then(Value::as_str), msg.get("id"))
        else {
            return Ok(false);
        };
        let result = match method {
            // 回 `null` 会让服务端不推诊断——必须给与 items 等长的 `{}` 数组。
            "workspace/configuration" => {
                let n = msg
                    .get("params")
                    .and_then(|p| p.get("items"))
                    .and_then(Value::as_array)
                    .map(Vec::len)
                    .unwrap_or(0);
                Value::Array(vec![json!({}); n])
            }
            "workspace/workspaceFolders" => Value::Array(Vec::new()),
            _ => Value::Null,
        };
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "result": result }))
            .await?;
        Ok(true)
    }

    async fn handshake(&mut self) -> Result<(), String> {
        let root_uri = file_uri(&self.root);
        let root_name = self
            .root
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| self.root.to_string_lossy().to_string());
        let init = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "processId": std::process::id(),
                "clientInfo": { "name": "coder", "version": env!("CARGO_PKG_VERSION") },
                "rootUri": root_uri,
                "rootPath": self.root.to_string_lossy(),
                "workspaceFolders": [{ "uri": root_uri, "name": root_name }],
                "capabilities": {
                    "workspace": {
                        "workspaceFolders": true,
                        "configuration": true,
                        "didChangeConfiguration": { "dynamicRegistration": false }
                    },
                    "textDocument": {
                        // 声明接收推送诊断 + 需要 documentSymbol（同步点，见模块文档）。
                        "publishDiagnostics": {},
                        "documentSymbol": { "hierarchicalDocumentSymbolSupport": true },
                        "synchronization": {}
                    }
                },
                "initializationOptions": {}
            }
        });
        self.send(&init).await?;
        let deadline = Instant::now() + HANDSHAKE_TIMEOUT;
        loop {
            let msg = match tokio::time::timeout_at(deadline, self.recv()).await {
                Err(_) => {
                    let tail = self.stderr_tail();
                    return Err(if tail.is_empty() {
                        format!(
                            "AHK 语言服务握手超时（{}s 内没有响应）",
                            HANDSHAKE_TIMEOUT.as_secs()
                        )
                    } else {
                        format!(
                            "AHK 语言服务握手超时（{}s 内没有响应）；stderr: {tail}",
                            HANDSHAKE_TIMEOUT.as_secs()
                        )
                    });
                }
                Ok(Err(e)) => return Err(e),
                Ok(Ok(None)) => {
                    let tail = self.stderr_tail();
                    return Err(format!(
                        "AHK 语言服务启动即退出{}",
                        if tail.is_empty() {
                            String::new()
                        } else {
                            format!("；stderr: {tail}")
                        }
                    ));
                }
                Ok(Ok(Some(m))) => m,
            };
            if msg.get("id").and_then(Value::as_i64) == Some(1) {
                if let Some(err) = msg.get("error") {
                    return Err(format!("AHK 语言服务拒绝初始化: {err}"));
                }
                break;
            }
            if !self.answer_server_request(&msg).await? {
                // 握手期间收到的通知（日志等）直接忽略。
            }
        }
        self.send(&json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} }))
            .await
    }

    /// 诊断单个文件。任何协议层故障都**降级成一条 `timed_out` 报告**，不让整批失败。
    async fn check_file(&mut self, path: &Path, opts: &Options) -> FileReport {
        let mut report = FileReport {
            path: path.to_path_buf(),
            diags: Vec::new(),
            hidden: 0,
            timed_out: false,
            skipped: None,
            dep_diags: 0,
        };
        // **读之前先判大小**（见 [`MAX_SOURCE_BYTES`]）。`metadata` 失败不在这里报错：
        // 真正的读失败由下面的 `read` 给出更准的原因（权限 / 不存在 / 是目录）。
        if let Ok(md) = tokio::fs::metadata(path).await {
            if md.len() > MAX_SOURCE_BYTES {
                report.skipped = Some(format!(
                    "文件 {} 字节，超过单文件 {MAX_SOURCE_BYTES} 字节上限",
                    md.len()
                ));
                return report;
            }
        }
        let bytes = match tokio::fs::read(path).await {
            Ok(b) => b,
            Err(e) => {
                tracing::debug!(path = %path.display(), "读不出文件，跳过诊断: {e}");
                report.timed_out = true;
                return report;
            }
        };
        // 编码探测复用读取工具那一份：`.ahk` 里 GBK / UTF-16 都存在，按 UTF-8 硬读会
        // 把中文注释变成替换字符，行号仍对但消息里会出现 `�`。
        let text = crate::platform::encoding::decode_file_bytes(&bytes).text;
        let uri = file_uri(path);
        let id = self.next_id;
        self.next_id += 1;

        let open = json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didOpen",
            "params": { "textDocument": {
                "uri": uri, "languageId": "ahk2", "version": 1, "text": text
            }}
        });
        if let Err(e) = self.send(&open).await {
            tracing::debug!("didOpen 发送失败: {e}");
            report.timed_out = true;
            return report;
        }
        // 同步点请求：强制服务器解析到位（见模块文档第 2 条）。
        let symbol = json!({
            "jsonrpc": "2.0", "id": id, "method": "textDocument/documentSymbol",
            "params": { "textDocument": { "uri": uri } }
        });
        if let Err(e) = self.send(&symbol).await {
            tracing::debug!("documentSymbol 发送失败: {e}");
            report.timed_out = true;
            return report;
        }

        let file_deadline = Instant::now() + opts.per_file_timeout;
        let mut until = file_deadline;
        // `parsed` = 拿到 `documentSymbol` 响应（= 解析完成，见模块文档第 2 条）。
        // `got_diags` = 收到过本文件的诊断。两者任一成立就说明「服务端确实给出了判定」，
        // 此时窗口耗尽不是超时——干净文件本来就不会收到 `publishDiagnostics`（第 1 条）。
        let mut parsed = false;
        let mut got_diags = false;
        loop {
            let msg = match tokio::time::timeout_at(until, self.recv()).await {
                Err(_) => {
                    report.timed_out = !(parsed || got_diags);
                    break;
                }
                Ok(Err(e)) => {
                    tracing::debug!(path = %path.display(), "LSP 读取失败: {e}");
                    report.timed_out = true;
                    break;
                }
                Ok(Ok(None)) => {
                    // 服务器退出：解析完成过就按「已诊断」交付，否则算未判定。
                    report.timed_out = !(parsed || got_diags);
                    let tail = self.stderr_tail();
                    if !tail.is_empty() {
                        tracing::debug!("AHK 语言服务提前退出: {tail}");
                    }
                    break;
                }
                Ok(Ok(Some(m))) => m,
            };
            if msg.get("id").and_then(Value::as_i64) == Some(id) {
                parsed = true;
                // 解析完成 → 开始等诊断（服务端 500 ms 去抖，见模块文档第 1 条）。
                until = (Instant::now() + opts.diag_wait).min(file_deadline);
                continue;
            }
            if let Ok(true) = self.answer_server_request(&msg).await {
                continue;
            }
            if msg.get("method").and_then(Value::as_str) == Some("textDocument/publishDiagnostics")
            {
                let params = msg.get("params").cloned().unwrap_or(Value::Null);
                let same = params
                    .get("uri")
                    .and_then(Value::as_str)
                    .map(|u| u.eq_ignore_ascii_case(&uri))
                    .unwrap_or(false);
                let parsed_diags = parse_diagnostics(&params);
                if same {
                    for d in parsed_diags {
                        if d.severity <= opts.min_severity {
                            report.diags.push(d);
                        } else {
                            report.hidden += 1;
                        }
                    }
                    got_diags = true;
                    until = (Instant::now() + opts.diag_grace).min(file_deadline);
                } else {
                    report.dep_diags += parsed_diags.len();
                }
            }
        }
        report.diags.sort_by_key(|d| (d.line, d.col));
        // 关闭文档：会话可能还要诊断下一个文件，不留无用文档状态。
        let _ = self
            .send(&json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didClose",
                "params": { "textDocument": { "uri": uri } }
            }))
            .await;
        report
    }

    async fn shutdown(&mut self) {
        let _ = self
            .send(&json!({ "jsonrpc": "2.0", "id": self.next_id, "method": "shutdown" }))
            .await;
        let _ = self.child.start_kill();
        let _ = self.child.wait().await;
    }
}

/// 把一条 `publishDiagnostics.params` 解析成 [`Diag`]。缺字段一律按「可忽略」处理。
fn parse_diagnostics(params: &Value) -> Vec<Diag> {
    let Some(arr) = params.get("diagnostics").and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|d| {
            let message = d.get("message").and_then(Value::as_str)?;
            let start = d.get("range").and_then(|r| r.get("start"));
            let line = start
                .and_then(|s| s.get("line"))
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32
                + 1;
            let col = start
                .and_then(|s| s.get("character"))
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32
                + 1;
            let severity = d
                .get("severity")
                .and_then(Value::as_u64)
                .map(|s| s as u8)
                .unwrap_or(SEV_UNSPECIFIED);
            let code = d.get("code").map(|c| match c {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            });
            Some(Diag {
                line,
                col,
                severity,
                code,
                message: truncate_chars(message, MAX_MESSAGE_CHARS),
            })
        })
        .collect()
}

/// 按**字符**（不是字节）截断，避免切坏多字节字符。
fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// URI 必须真的编码：空格、`#`、中文都是会让服务端解析到别处的字符。
    ///
    /// 反向对照：去掉编码分支（直接拼 `raw`）→ 本条在空格/`#`/中文三个用例上红。
    #[test]
    fn uri按rfc3986编码() {
        let cases = [
            (r"D:\proj\a.ahk", "file:///D:/proj/a.ahk"),
            (r"D:\my proj\a b.ahk", "file:///D:/my%20proj/a%20b.ahk"),
            (r"D:\w#1\a.ahk", "file:///D:/w%231/a.ahk"),
            (
                r"D:\中文\脚本.ahk",
                "file:///D:/%E4%B8%AD%E6%96%87/%E8%84%9A%E6%9C%AC.ahk",
            ),
            (r"\\server\share\a.ahk", "file:////server/share/a.ahk"),
        ];
        for (input, want) in cases {
            assert_eq!(file_uri(Path::new(input)), want, "输入 {input}");
        }
    }

    /// 解析诊断：行号 +1、缺 severity 按错误、按字符截断。
    ///
    /// 反向对照（两条都实测过）：① 把 `unwrap_or(SEV_UNSPECIFIED)` 改成 `SEV_HINT`
    /// → 「缺 severity 按错误」那条红；② 去掉 `+ 1` → 行号断言红。
    #[test]
    fn 解析诊断的行号严重级与截断() {
        let params = json!({
            "uri": "file:///x.ahk",
            "diagnostics": [
                {
                    "message": "Unexpected '{'",
                    "range": { "start": { "line": 4, "character": 8 }, "end": { "line": 4, "character": 9 } }
                },
                {
                    "message": "The symbol is used only here",
                    "severity": 4,
                    "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 1 } }
                },
                {
                    "message": "x".repeat(400),
                    "severity": 2,
                    "code": "include",
                    "range": { "start": { "line": 2, "character": 3 }, "end": { "line": 2, "character": 4 } }
                },
                // 缺 range / 缺 message 的条目必须被跳过而不是 panic
                { "severity": 1 },
                { "message": "no range" }
            ]
        });
        let d = parse_diagnostics(&params);
        assert_eq!(
            d.len(),
            4,
            "两条残缺条目里：缺 message 的跳过、缺 range 的按第 1 行"
        );
        assert_eq!((d[0].line, d[0].col, d[0].severity), (5, 9, SEV_ERROR));
        assert_eq!(d[1].severity, SEV_HINT);
        assert_eq!(d[1].line, 1);
        assert_eq!(d[2].code.as_deref(), Some("include"));
        assert_eq!(
            d[2].message.chars().count(),
            MAX_MESSAGE_CHARS + 1,
            "截断后带一个省略号"
        );
        assert_eq!(d[3].line, 1, "缺 range 的条目落到第 1 行而不是被丢掉");
    }

    /// 一条诊断都没有的 `params` 不 panic、返回空。
    #[test]
    fn 空诊断解析() {
        assert!(parse_diagnostics(&json!({ "uri": "file:///x.ahk" })).is_empty());
        assert!(parse_diagnostics(&Value::Null).is_empty());
    }
}
