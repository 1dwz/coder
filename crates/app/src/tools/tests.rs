use super::*;

/// 工具名与定义一一对应，分发表覆盖全部定义（漏注册会直接报「未知工具」）。
#[test]
fn dispatch_covers_all_defs() {
    let defs = BuiltinTools::builtin_defs();
    let expected = [
        "read_file",
        "write_file",
        "list_dir",
        "edit_file",
        "search_code",
        // AHK 静态诊断：插在 search_code 之后、shell 系列之前（与 builtin_defs 的串联顺序一致）
        "ahk_diagnostics",
        "run_command",
        "background_run",
        "background_wait",
        "background_output",
        "background_kill",
        "ask_user_question",
        // Tavily 网络能力（接在 builtin_defs_for 的链条末尾）
        "tavily_search",
        "tavily_extract",
        "tavily_crawl",
        "tavily_map",
        "tavily_research",
        "tavily_usage",
        "tavily_feedback",
        "tavily_keys_status",
    ];
    let names: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
    assert_eq!(names, expected.to_vec());
}

/// 工具说明不得声称存在**已被删除的**守护（2026-10-25 实测缺陷）。
///
/// `run_command` 的描述曾写「交互式命令预拦截：vim/less/ssh/Read-Host 会被拦下并给出替代方案」
/// 与「危险 kill 拦截：`taskkill /IM python|node`、`Stop-Process -Name` 会被拦下」——
/// 这两套 `tools/guard.rs` 已于 2026-09-17（commit `461e8f3`）随命令预拦截子系统整体删除，
/// 而描述文案一直没跟着改。
///
/// 为什么这算缺陷、而不只是文案陈旧：description 随请求下发，是模型**唯一**读得到的工具契约。
/// 它会让模型据此推断「危险命令有兜底」从而省掉自己的防护（例如随手 `taskkill /IM` 而不按
/// 端口精确定位），而实际上没有任何东西拦它——这是**说了不存在的能力**，与
/// 「提示词叫模型调一个没下发的工具」同一类自相矛盾。
///
/// 反向对照：把「危险 kill 拦截」那一行加回 `shell_defs()`，本用例即红。
#[test]
fn 工具描述不得声称已删除的守护() {
    let defs = BuiltinTools::builtin_defs();
    let all: String = defs
        .iter()
        .map(|d| format!("{}\n{}\n", d.name, d.description))
        .collect();
    // 逐条：这些能力在 `crates/app/src` 里已无实现，描述里不得再出现
    for gone in [
        "预拦截",         // tools/guard.rs（461e8f3 删除）
        "危险 kill 拦截", // 同上
        "见命中规则字段", // 同上：guard 的命中规则字段
    ] {
        assert!(
            !all.contains(gone),
            "工具描述里出现了已删除能力的承诺「{gone}」——它没有实现，会诱导模型省略自己的防护"
        );
    }
    // 正面对照：真正存在的三条执行特性必须写明（否则上面那条可以靠「什么都不写」通过）
    let rc = defs.iter().find(|d| d.name == "run_command").unwrap();
    for kept in ["看门狗超时", "输出截断", "ANSI"] {
        assert!(
            rc.description.contains(kept),
            "run_command 描述缺了实际存在的特性「{kept}」"
        );
    }
}

/// `text::strip_ansi_bytes` 是**全仓唯一**的 ANSI 剥除实现。
///
/// 它有两个毫不相干的出口：日志落盘（`logging::strip_ansi` 只是转出）与工具结果净化
/// （`exec::compose` / `tasks::OutBuf::lines_view`）。两份实现会漂移，而漂移的后果是
/// 「日志干净了、工具结果还在脏」这种只修了一半的假象——本仓刚好踩过这个形态。
///
/// 反向对照：把函数体塞回 `logging.rs`（`pub fn strip_ansi(buf: &[u8]) -> Vec<u8> { ... }`），
/// 本用例即红。
#[test]
fn ANSI剥除只许有一处实现() {
    // 日志侧必须是转出，不得自带函数体
    let logging = include_str!("../platform/logging.rs");
    assert!(
        logging.contains("pub use crate::platform::text::strip_ansi_bytes as strip_ansi;"),
        "logging.rs 必须从 text 转出 strip_ansi（否则就是又长了一份实现）"
    );
    assert!(
        !logging.contains("pub fn strip_ansi("),
        "logging.rs 里又长出 strip_ansi 的函数体了——判据已收敛到 text::strip_ansi_bytes"
    );
    // 正面对照：共享实现确实还在（否则「到处都没有」也能让上面两条通过）
    let text = include_str!("../platform/text.rs");
    assert!(text.contains("pub fn strip_ansi_bytes("));
    assert!(text.contains("pub fn strip_ansi_str("));
}

/// 工具专属规则已下沉到 `run_command` 的 description（原「### 工具调用纪律」）。
#[test]
fn run_command_描述含写脚本跑脚本规则() {
    let defs = BuiltinTools::builtin_defs();
    let rc = defs
        .iter()
        .find(|d| d.name == "run_command")
        .expect("run_command 定义必须存在");
    for needle in ["反复试错", "临时脚本", "同一轮", "确定性给出"] {
        assert!(
            rc.description.contains(needle),
            "run_command 描述缺少: {needle}"
        );
    }
}

#[tokio::test]
async fn unknown_tool_errors() {
    let t = BuiltinTools::new();
    let ctx = ToolContext::new(".", false);
    let r = t.execute("nope", serde_json::json!({}), &ctx).await;
    assert_eq!(r["ok"], serde_json::json!(false));
    assert!(r["error"].as_str().unwrap().contains("未知工具"));
}

/// 注册表：动态注册的工具进入全量定义，且分发给它不报「未知工具」。
#[tokio::test]
async fn 动态注册工具可分发且注销后报未知() {
    let t = BuiltinTools::new();
    let def = crate::contracts::ToolDef {
        name: "probe_dyn".into(),
        description: "注册表验收探针".into(),
        parameters: crate::tools::schema::params_object(&[]),
    };
    t.register_dynamic_tool(def).unwrap();
    assert!(t.registered_defs().iter().any(|d| d.name == "probe_dyn"));
    assert_eq!(t.dynamic_tool_names(), vec!["probe_dyn".to_string()]);
    let ctx = ToolContext::new(".", false);
    let r = t
        .execute("probe_dyn", serde_json::json!({"a": 1}), &ctx)
        .await;
    assert_eq!(r["ok"], serde_json::json!(true));
    assert!(r["output"].as_str().unwrap().contains("动态工具"));
    assert!(t.unregister_dynamic_tool("probe_dyn"));
    let r2 = t.execute("probe_dyn", serde_json::json!({}), &ctx).await;
    assert_eq!(r2["ok"], serde_json::json!(false));
    assert!(r2["error"].as_str().unwrap().contains("未知工具"));
}

/// cwd 是带外上下文（`ToolContext`），**不再**从工具参数读取：
/// 即使 args 里塞了 `cwd` 也一律忽略，执行隔离目录只认 ctx。
#[tokio::test]
async fn cwd_来自上下文而非参数() {
    let t = BuiltinTools::new();
    let dir = std::env::temp_dir().join(format!("coder-tool-ctx-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("ctx.txt"), "from-context").unwrap();
    // ctx 指向真实目录；args 故意伪造一个不存在的 cwd → 必须读 ctx 的目录
    let ctx = ToolContext::new(&dir, false);
    let r = t
        .execute(
            "read_file",
            serde_json::json!({ "path": "ctx.txt", "cwd": "Z:/nope" }),
            &ctx,
        )
        .await;
    assert_eq!(r["ok"], serde_json::json!(true), "cwd 应来自 ctx: {r}");
    assert_eq!(r["output"], serde_json::json!("from-context"));
    // 且 args 里的 cwd 不会被读取：ctx 指向空目录时找不到文件
    let empty = std::env::temp_dir().join(format!("coder-tool-ctx-empty-{}", std::process::id()));
    std::fs::create_dir_all(&empty).unwrap();
    let ctx2 = ToolContext::new(&empty, false);
    let r2 = t
        .execute(
            "read_file",
            serde_json::json!({ "path": "ctx.txt", "cwd": dir.to_string_lossy() }),
            &ctx2,
        )
        .await;
    assert_eq!(
        r2["ok"],
        serde_json::json!(false),
        "不应回退读取 args 里的 cwd: {r2}"
    );
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&empty);
}

// ---------------------------------------------------------------------------
// 以下集成测试走真实工具链路（真实 spawn pwsh），复现 2026-09-10 评估报告场景
// ---------------------------------------------------------------------------

fn tmp_cwd() -> String {
    let dir = std::env::temp_dir().join("coder-tool-e2e");
    std::fs::create_dir_all(&dir).expect("创建临时工作目录");
    dir.to_string_lossy().into_owned()
}

/// 便捷构造：测试用 ToolContext（cwd = 临时目录，vision=false）。
fn tmp_ctx() -> ToolContext {
    ToolContext::new(tmp_cwd(), false)
}

/// 从 background_run 的返回文本里提取任务 ID。
///
/// 格式为「任务 ID: t<毫秒>-<序号>」，即「任务 ID:」后的第一个词。
/// 两处测试都靠它拿 id 去 wait/kill，格式一旦改动必须同步本函数——
/// 抽成一份避免两处各自解析而其中一处漏改。
fn task_id_of(out: &str) -> String {
    out.lines()
        .find(|l| l.trim_start().starts_with("任务 ID:"))
        .and_then(|l| {
            l.trim_start()
                .trim_start_matches("任务 ID:")
                .split_whitespace()
                .next()
        })
        .expect("返回应含任务 ID")
        .to_string()
}

/// P4：非零退出码返回结构必须携带独立 exit_code 字段，成功时 exit_code=0。
#[tokio::test]
async fn run_command_exit_code_field() {
    let t = BuiltinTools::new();
    let ctx = tmp_ctx();
    // 非零退出码：不再依赖 stderr 文本，直接读 exit_code 字段
    let r = t
        .execute(
            "run_command",
            serde_json::json!({ "command": "exit 7" }),
            &ctx,
        )
        .await;
    assert_eq!(r["ok"], serde_json::json!(false));
    assert_eq!(r["exit_code"], serde_json::json!(7));
    assert!(r["duration_ms"].is_number());
    // output 仍保留完整输出（含 Exit code 行，向后兼容文本解析）
    assert!(r["output"]
        .as_str()
        .unwrap_or_default()
        .contains("Exit code: 7"));
    // 成功路径
    let ok = t
        .execute(
            "run_command",
            serde_json::json!({ "command": "Write-Output 'hi'" }),
            &ctx,
        )
        .await;
    assert_eq!(ok["ok"], serde_json::json!(true));
    assert_eq!(ok["exit_code"], serde_json::json!(0));
}

/// P5 配套：命令链最后一条语句决定退出码（ok 语义文档化），
/// 验证「非零子命令 + 后续成功命令」整链退出码为 0（与文档一致的预期行为）。
#[tokio::test]
async fn run_command_chain_exit_semantics() {
    let t = BuiltinTools::new();
    let ctx = tmp_ctx();
    let r = t
        .execute(
            "run_command",
            serde_json::json!({ "command": "& cmd /c exit 7; Write-Output 'after'" }),
            &ctx,
        )
        .await;
    // 文档语义：ok 反映整条 shell 命令（pwsh 进程）最终退出码；末尾显式 exit 决定进程退出码
    assert_eq!(
        r["ok"],
        serde_json::json!(true),
        "命令链最终退出码取最后语句"
    );
    assert_eq!(r["exit_code"], serde_json::json!(0));
    assert!(r["output"].as_str().unwrap_or_default().contains("after"));
    // 若末尾是显式非零 exit → ok=false + exit_code=该值
    let r2 = t
        .execute(
            "run_command",
            serde_json::json!({ "command": "Write-Output 'x'; exit 3" }),
            &ctx,
        )
        .await;
    assert_eq!(r2["ok"], serde_json::json!(false));
    assert_eq!(r2["exit_code"], serde_json::json!(3));
}

/// P7：命令超时后，超时前已产生的 stdout 必须保留（不再吞输出）。
#[tokio::test]
async fn run_command_timeout_keeps_partial_output() {
    let t = BuiltinTools::new();
    let ctx = tmp_ctx();
    let r = t.execute(
        "run_command",
        serde_json::json!({
            "command": "for($i=1; $i -le 20; $i++){ [Console]::Out.WriteLine(\"$i\"); Start-Sleep -Milliseconds 200 }; [Console]::Out.WriteLine(\"end\")",
            "timeout_secs": 2,
        }),
        &ctx,
    ).await;
    let out = r["output"].as_str().unwrap_or_default();
    assert!(!r["ok"].as_bool().unwrap_or(true), "超时应 ok=false");
    assert!(out.contains("命令超时"), "应标记超时: {out}");
    // 超时（2s）前应已输出约 1..10 行；至少 1、2 两行必须保留
    assert!(
        out.starts_with("1\r") || out.starts_with("1\n"),
        "超时前部分输出必须保留: {out}"
    );
    assert!(out.contains('2'), "至少前两行应出现: {out}");
    assert!(!out.contains("end"), "不应执行到最后一行: {out}");
}

/// P9：截断提示携带总行数/总字节数/保留头尾行数/落盘路径。
///
/// 这条用例现在还守一条**回归**：`compose` 刻意保「头 1000 + 尾 1000」（报错与最终结论在
/// 尾部），而 `results_to_json` 的统一裁剪只保头——若在工具已落盘的情况下再裁一次，
/// 尾部那半段会被正好切掉。所以这里必须同时断言**头与尾都在**。
///
/// 反向对照（已实测）：把 `results_to_json` 里的 `self_bounded` 判据去掉（无条件二次裁），
/// 「尾部应保留」那条断言变红。
#[tokio::test]
async fn run_command_truncation_notice_detailed() {
    let t = BuiltinTools::new();
    let ctx = tmp_ctx();
    let r = t.execute(
        "run_command",
        serde_json::json!({ "command": "for($i=0; $i -lt 5000; $i++){ [Console]::Out.WriteLine(\"line$i\") }" }),
        &ctx,
    ).await;
    let out = r["output"].as_str().unwrap_or_default();
    // 5000 行触发的是 `compose` 的**行数**截断（头 1000 + 尾 1000），它自己就落了盘；
    // 统一层看到 `stored` 已存在就不再二次裁（否则尾部报错会被切掉）。
    assert!(out.contains("共 5000 行"), "截断提示必须给出总行数: {out}");
    assert!(
        out.contains("保留头") && out.contains("尾"),
        "必须说明头尾各保留多少行: {out}"
    );
    // 续读必须是**可执行的**：只给一个路径、不说怎么读，模型会重跑整条命令。
    assert!(
        out.contains("read_file") && out.contains("search_code"),
        "落盘路径之后要给出分段读取的办法: {out}"
    );
    // `stored` 是**机器可读**的落盘路径：它必须出现在结果 JSON 里，且能读回完整原文。
    let stored = r["stored"].as_str().unwrap_or_default();
    assert!(
        stored.contains("coder-"),
        "结果的 stored 字段必须给出落盘路径，实际: {stored:?}"
    );
    assert!(
        std::fs::read_to_string(stored)
            .map(|s| s.contains("line0") && s.contains("line4999"))
            .unwrap_or(false),
        "落盘文件必须含完整原文（这才是它存在的理由）"
    );
    assert!(out.contains("line0"), "头部应保留");
    assert!(
        out.contains("line4999"),
        "尾部（报错与结论所在）也必须保留——统一裁剪只保头，二次裁会把这里切掉: …{}",
        &out[out.len().saturating_sub(200)..]
    );
    let _ = std::fs::remove_file(stored);
}

/// 字节兜底触发时，提示**不得**再声称「保留头 1000 + 尾 1000 行」——
/// 那条路径实际只交出了尾部 50KB（2026-11-20 修正前就是从头部切，
/// 于是报错整段消失而提示还说尾巴在）。
#[tokio::test]
async fn run_command_字节兜底只保尾则提示不说保头() {
    let t = BuiltinTools::new();
    let ctx = tmp_ctx();
    // 1000 行 × ~600 字节 ≈ 600KB：行数不超 2000，但字节远超 50KB。
    let r = t
        .execute(
            "run_command",
            serde_json::json!({
                "command": "for($i=0; $i -lt 1000; $i++){ [Console]::Out.WriteLine(\"row$i \" + ('x' * 600)) }; Write-Output 'FINAL_ERROR_MARKER'"
            }),
            &ctx,
        )
        .await;
    let out = r["output"].as_str().unwrap_or_default();
    // 字节兜底已经被 agent 层统一裁剪接管：`compose` 交出的那份不超过 50KB（行数也远小于
    // 2000），到不了 `run_command` 自己的字节兜底，所以这条用例现在验的是
    // **尾部（报错与最终结论）没被切掉**——旧实现从头部切时这里会红。
    assert!(
        out.contains("FINAL_ERROR_MARKER"),
        "最后一行（报错与结论所在）必须保留下来: …{}",
        &out[out.len().saturating_sub(300)..]
    );
    assert!(
        !out.contains("row0 "),
        "头部内容应被裁掉（50KB 装不下 1000×600 字节），但它必须另存在落盘文件里"
    );
    let stored = r["stored"].as_str().unwrap_or_default();
    assert!(
        stored.contains("coder-"),
        "被裁掉的头部必须能在落盘文件里找回（stored 字段），实际: {stored:?}"
    );
}

/// 后台任务生命周期（P8 文档配套验证：background_wait 等待真实后台任务完成）。
#[tokio::test]
async fn background_task_lifecycle() {
    let t = BuiltinTools::new();
    let ctx = tmp_ctx();
    let r = t
        .execute(
            "background_run",
            serde_json::json!({ "command": "Write-Output 'bg-done'" }),
            &ctx,
        )
        .await;
    let out = r["output"].as_str().unwrap_or_default();
    let id = task_id_of(out);
    let w = t
        .execute(
            "background_wait",
            serde_json::json!({ "task_id": id, "timeout_secs": 15 }),
            &ctx,
        )
        .await;
    let wout = w["output"].as_str().unwrap_or_default();
    assert!(wout.contains("completed"), "后台任务应完成: {wout}");
    assert!(wout.contains("bg-done"), "应包含输出预览: {wout}");
    assert!(wout.contains("退出码:"), "应给出退出码字段: {wout}");
}

/// 回归护栏（停止按钮无效）：`background_wait` 必须能被取消信号**立即**打断。
///
/// 旧实现是纯 `sleep` 轮询、完全不感知取消，等待上限又是 24 小时：用户点停止后
/// 信号虽已发出却无人在等，agent 一直卡在工具 `.await` 上，表现为「停止无效、
/// 无法终止」。这里用一个长跑后台任务（60s）验证：取消后应在数百毫秒内返回，
/// 且结果明确说明「等待已中止、后台任务仍在运行」。
#[tokio::test]
async fn background_wait_可被取消立即打断() {
    let t = BuiltinTools::new();
    let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
    let ctx = tmp_ctx().with_cancel(cancel_rx);
    // 后台任务睡 60s：远长于本测试允许的取消响应时间
    let r = t
        .execute(
            "background_run",
            serde_json::json!({
                "command": "Start-Sleep -Seconds 60; Write-Output 'never'",
                "timeout_secs": 120
            }),
            &ctx,
        )
        .await;
    let out = r["output"].as_str().unwrap_or_default();
    let id = task_id_of(out);

    // 100ms 后发出取消，然后等待 background_wait（上限 30s，若不可取消会一直等到任务结束）
    let t2 = std::sync::Arc::new(t);
    let t3 = t2.clone();
    let waiter = tokio::spawn(async move {
        t3.execute(
            "background_wait",
            serde_json::json!({ "task_id": id, "timeout_secs": 30 }),
            &ctx,
        )
        .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let started = std::time::Instant::now();
    cancel_tx.send(true).unwrap();

    let res = tokio::time::timeout(std::time::Duration::from_secs(10), waiter)
        .await
        .expect("取消后 background_wait 必须及时返回（旧实现会一直等到任务结束）")
        .expect("任务不应 panic");
    let elapsed = started.elapsed();
    assert!(
        elapsed < std::time::Duration::from_secs(5),
        "取消后应在数秒内返回，实际 {elapsed:?}"
    );
    let wout = res["output"].as_str().unwrap_or_default();
    assert!(wout.contains("等待已中止"), "应明确说明等待被取消: {wout}");
    assert!(
        wout.contains("仍在运行"),
        "应说明后台任务未被终止（取消的是等待，不是用户的任务）: {wout}"
    );
}

/// **统一裁剪在 JSON 层同样生效**：`results_to_json` 裁过的 `output` 会被塞进一个 JSON
/// 文档，落盘路径与 `stored` 字段都要落到结果里。
///
/// # 它**不**验证「两种体积口径的差别」（实测过，做不到）
///
/// 正确的实现会让这里的结果**更大**：判「超预算」之后要附落盘提示（路径 + 读法，约 1 KB），
/// 而按原文长度判的实现在这条样本上恰好不裁、也就不加提示。所以「整份 JSON 更小」不是
/// 这个口径的正确判据，反向对照会红在错误的方向上。口径本身的区分度由
/// `tools::limit::tests::两种体积口径对同一正文判决不同` 按行为断言（已实测：换掉体积
/// 函数即红）。
///
/// 统一裁剪必须**同时覆盖 `error` 字段**。
///
/// 为何必须有（2026-12 审查 P1）：`ExecuteResponse::err` 把正文放进 `error`，旧实现只裁 `output`，
/// 于是 `edit_file` 一条「几百 KB 的 `old_string` 没命中」能整段铺进上下文——而它当时还在
/// `limit::self_truncating` 白名单里（理由是「diff 预览按行裁剪」，那句话只对 `output` 成立）。
///
/// 反向对照：把 `fit_field` 的 `error` 那一行删掉 → 本条红（`error` 原文长度不变且无 stored）。
#[test]
fn 超预算的错误文本也会被裁剪并落盘() {
    let body = (0..crate::tools::limit::MAX_RESULT_LINES)
        .map(|_| "e".repeat(120))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(body.len() > crate::tools::limit::MAX_RESULT_BYTES);
    let resp = crate::contracts::ExecuteResponse::err(body.clone());
    let r = results_to_json(resp, "edit_file");

    let err = r["error"].as_str().unwrap_or_default();
    assert!(
        err.len() < body.len(),
        "错误文本没被裁剪（{} ≥ {}）——它会整段铺进上下文",
        err.len(),
        body.len()
    );
    let stored = r["stored"].as_str().unwrap_or_default();
    assert!(!stored.is_empty(), "裁剪后必须给出回读全文的路径");
    assert_eq!(
        std::fs::read_to_string(stored).ok().as_deref(),
        Some(body.as_str()),
        "落盘的必须是完整原文"
    );
}

/// 这里只钉两件事：**统一裁剪真的接在这个入口上**（构造一条超预算结果，必须落盘），
/// 以及落盘的是完整原文。
#[test]
fn 结果JSON里的超预算结果会落盘() {
    // 长行 + 足量行数：按任一种口径都超预算，因此它的判决与体积口径无关。
    let body = (0..crate::tools::limit::MAX_RESULT_LINES)
        .map(|_| "q".repeat(120))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        body.len() > crate::tools::limit::MAX_RESULT_BYTES,
        "样本必须超预算（实际 {}）",
        body.len()
    );
    let resp = crate::contracts::ExecuteResponse::ok(body.clone());
    let r = results_to_json(resp, "mcp__probe__big");

    let stored = r["stored"].as_str().unwrap_or_default();
    assert!(
        !stored.is_empty(),
        "超预算结果必须带落盘路径，实际: {}",
        serde_json::to_string(&r)
            .unwrap_or_default()
            .chars()
            .take(200)
            .collect::<String>()
    );
    assert!(
        crate::tools::spill::is_reclaimable(stored),
        "落盘路径必须能被某条回收认领: {stored}"
    );
    assert_eq!(
        std::fs::read_to_string(stored).ok().as_deref(),
        Some(body.as_str()),
        "落盘的必须是完整原文"
    );
    let out = r["output"].as_str().unwrap_or_default();
    assert!(
        out.contains("完整内容未丢弃") && out.contains("read_file"),
        "摘要必须说明完整副本在哪、怎么读"
    );
    assert!(out.len() < body.len(), "摘要必须比原文小");
    let _ = std::fs::remove_file(stored);
}

/// `stored` 必须在**主链路的那一步**存活：`cap_tool_result_text` 对读取类工具放行，
/// 但放行不等于抹掉路径——路径是 `results_to_json` 裁好写进去的。
///
/// 旧实现里放行分支无条件返回 `None`，调用方随即不写回字段，于是摘要文案与工具
/// `description` 都在说「路径在 `stored` 里」，而模型拿到的 JSON 里没有这个键。
///
/// 反向对照：把 `persist_tool_results` 里的 `inherited_stored` 去掉 → 本用例红。
#[test]
fn 读取类工具的落盘路径不被放行分支抹掉() {
    let mut result = serde_json::json!({
        "ok": true,
        "output": "行1\n行2",
        "stored": "C:/tmp/tool-1-0001-read_file.txt"
    });
    // 模拟 `persist_tool_results` 的两步：先按工具名裁，再决定回写什么。
    let (text, capped) = crate::engine::agent::cap_tool_result_text(
        serde_json::to_string_pretty(&result).unwrap_or_default(),
        "read_file",
    );
    assert!(capped.is_none(), "读取类工具不在这一层裁（它们自己裁过）");
    let inherited = crate::engine::agent::inherited_stored(&result);
    assert_eq!(
        inherited.as_deref(),
        Some("C:/tmp/tool-1-0001-read_file.txt"),
        "放行分支必须透传 already-present 的 stored，不得抹掉"
    );
    assert_eq!(text, serde_json::to_string_pretty(&result).unwrap());
    if let Some(obj) = result.as_object_mut() {
        obj.insert("stored".into(), inherited.unwrap().into());
    }
    assert_eq!(result["stored"], "C:/tmp/tool-1-0001-read_file.txt");
}

/// 工具描述里写死的数字必须与本仓常量一致。
///
/// 为什么需要（2026-11-24，对照 cline / Roo Code 的做法之后发现的）：
/// 工具的 `description` 是模型**唯一**读得到的契约。描述里写「默认 60s，最大 300s」
/// 「超过 2000 行或 50KB」，而实现由 `SYNC_DEFAULT_TIMEOUT` / `SYNC_HARD_LIMIT` /
/// `TRUNC_LINES` / `MAX_BYTES` 决定——**这两组数字之间没有任何联系**。改常量而忘了
/// 改描述，模型就会按错的阈值推理（例如以为 60s 后还有余量，实际早就被终止）。
///
/// cline 的对照做法是把上限抽成共享常量再在描述里插值（`${MAX_READ_LINES}`）；
/// 本仓的 `description` 是 `&'static str` 字面量，插值要把它改成 `String`——
/// 为一个纯展示字段引入运行期拼接不划算。**替代方案是判据**：让测试把常量值
/// 拼成期望串，再去描述里找。改任一侧都立刻红，逼人同步两边。
///
/// 同时验证「参数 schema 里的默认值说明」——`background_run` / `background_wait` 的数字
/// 写在 `timeout_secs` / `poll_interval_secs` 的 `description` 字段里，同样是契约的一部分。
///
/// 反向对照（2026-11-24 实测，四个方向）：
/// · 描述里「最大 300s」改成「最大 400s」→ 红；
/// · `SYNC_HARD_LIMIT` 300 → 301 → 红；
/// · `background_wait` 的「默认 120 秒」改成 130 → 红；
/// · `MAX_POLL_INTERVAL_SECS` 60 → 61 → 红。
#[test]
fn 工具描述里的数字与常量一致() {
    use crate::tools::exec;
    use crate::tools::tasks::{
        DEFAULT_OUTPUT_LINES, DEFAULT_POLL_INTERVAL_SECS, DEFAULT_WAIT_SECS, MAX_OUTPUT_LINES,
        MAX_POLL_INTERVAL_SECS, MIN_POLL_INTERVAL_SECS,
    };

    let defs = BuiltinTools::builtin_defs();
    let by_name = |n: &str| {
        defs.iter()
            .find(|d| d.name == n)
            .unwrap_or_else(|| panic!("内置工具里没有 {n}"))
    };

    // (工具名, 是否查 schema 文本, 期望出现的字面量)
    // schema 文本 = 参数描述里也会写默认值，同样要跟常量同步。
    let mut bad = Vec::new();
    let mut check = |tool: &str, in_schema: bool, needle: String| {
        let d = by_name(tool);
        let hay = if in_schema {
            format!(
                "{}
{}",
                d.description, d.parameters
            )
        } else {
            d.description.clone()
        };
        if !hay.contains(&needle) {
            bad.push(format!("{tool}: 找不到「{needle}」"));
        }
    };

    // run_command：主体描述
    check(
        "run_command",
        false,
        format!("默认 {}s", exec::SYNC_DEFAULT_TIMEOUT),
    );
    check(
        "run_command",
        false,
        format!("最大 {}s", exec::SYNC_HARD_LIMIT),
    );
    check(
        "run_command",
        false,
        format!("超过 {} 行", exec::TRUNC_LINES),
    );
    check(
        "run_command",
        false,
        format!("{}KB", exec::MAX_BYTES / 1024),
    );

    // background_run：主体描述 + schema 的 timeout_secs 说明
    check(
        "background_run",
        false,
        format!("最大 {} 小时", exec::ASYNC_HARD_LIMIT / 3600),
    );
    check(
        "background_run",
        true,
        format!("默认 {}", exec::ASYNC_DEFAULT_TIMEOUT),
    );
    check("background_run", false, "timeout_secs=0".to_string());

    // background_wait：主体描述与 schema 都写了默认等待与退避参数
    check(
        "background_wait",
        false,
        format!("默认只等 {DEFAULT_WAIT_SECS} 秒"),
    );
    check("background_wait", true, format!("默认 {DEFAULT_WAIT_SECS}"));
    check("background_wait", false, "timeout_secs=0".to_string());
    check("background_wait", true, "0 = 等到任务结束".to_string());
    check(
        "background_wait",
        true,
        format!("默认 {DEFAULT_POLL_INTERVAL_SECS}"),
    );
    check(
        "background_wait",
        true,
        format!("最小 {MIN_POLL_INTERVAL_SECS}"),
    );
    check(
        "background_wait",
        true,
        format!("封顶 {MAX_POLL_INTERVAL_SECS}"),
    );
    check(
        "background_wait",
        false,
        format!("最大 {}", exec::ASYNC_HARD_LIMIT),
    );

    // background_output：schema 的 max_lines 说明
    check(
        "background_output",
        true,
        format!("默认 {DEFAULT_OUTPUT_LINES}"),
    );
    check("background_output", true, format!("{MAX_OUTPUT_LINES}"));

    // search_code：schema 里的 max_results / context 上界
    use crate::tools::search::{DEFAULT_MAX_RESULTS, MAX_CONTEXT_LINES, MAX_RESULTS};
    check("search_code", true, format!("默认 {DEFAULT_MAX_RESULTS}"));
    check("search_code", true, format!("最多 {MAX_RESULTS}"));
    check("search_code", true, format!("0-{MAX_CONTEXT_LINES}"));

    assert!(
        bad.is_empty(),
        "工具描述与执行常量不一致（模型会按错的阈值推理）：
  {}",
        bad.join(
            "
  "
        )
    );
}

/// `ToolContext` 的「运行中插入」带外通道：无 run 上下文（`insert == None`）时
/// `has_pending_insert()` 必须为 false、`insert_arrived()` **永不**返回——
/// 与 `cancelled()` 同一口径：`select!` 里退化为「只有另一个分支有效」，不会伪造一次插入。
#[tokio::test]
async fn tool_context_无插入通道时insert_arrived永不返回() {
    let ctx = ToolContext::new(std::env::temp_dir(), false);
    assert!(ctx.insert.is_none(), "初始无插入通道");
    assert!(!ctx.has_pending_insert(), "无插入源时应为 false");

    let waited =
        tokio::time::timeout(std::time::Duration::from_millis(150), ctx.insert_arrived()).await;
    assert!(
        waited.is_err(),
        "insert == None 时 insert_arrived() 必须永久挂起（否则会把无 run 上下文误判成有插入）"
    );
    assert!(!ctx.has_pending_insert());
}
