//! hook 判据的单元测试：**结论折叠**（多条 handler 怎么折成一条）与**装配**（落点、去重、
//! 开关）。每条都标注反向对照——改坏哪一行会让它变红。

use super::*;

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "coder-hooks-{tag}-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn set() -> HookSet {
    // 空落点：本用例只关心折叠判据，不读任何真实配置。
    HookSet::load_from(".", Vec::new())
}

fn handler(cmd: &str) -> ResolvedHandler {
    ResolvedHandler {
        handler: Handler {
            command: cmd.to_string(),
            args: Vec::new(),
            timeout_ms: 5_000,
            detached: false,
            on_failure_block: false,
        },
        layer: "test".to_string(),
        path: std::path::PathBuf::from("test.json"),
    }
}

fn out(stdout: &str, stderr: &str, exit: Option<i32>) -> exec::RunOutput {
    exec::RunOutput {
        exit,
        stdout: stdout.into(),
        stderr: stderr.into(),
        timed_out: false,
        start_error: None,
        stdout_truncated: false,
        stdout_error: None,
        duration_ms: 1,
    }
}

/// 同 [`out`]，但标记 stdout 被采集上限截断。
fn out_truncated(stdout: &str) -> exec::RunOutput {
    exec::RunOutput {
        stdout_truncated: true,
        ..out(stdout, "", Some(0))
    }
}

/// 同 [`out`]，但标记 stdout 读取失败（IO 错误）。
fn out_read_failed() -> exec::RunOutput {
    exec::RunOutput {
        stdout_error: Some("io error".into()),
        ..out("", "", Some(0))
    }
}

/// 拒绝优先；理由取**第一条**拒绝给出的那份（后一条不得覆盖它）。
/// 反向对照：把 `if !out.blocked` 去掉 → 第二条拒绝的理由会覆盖第一条，本用例红。
#[test]
fn 拒绝优先且理由取第一条() {
    let s = set();
    let mut o = Outcome::default();
    s.fold(
        "PreToolUse",
        &handler("a"),
        out(
            r#"{"hookSpecificOutput":{"permissionDecision":"deny","permissionDecisionReason":"第一条"}}"#,
            "",
            Some(0),
        ),
        &mut o,
    );
    s.fold(
        "PreToolUse",
        &handler("b"),
        out(
            r#"{"hookSpecificOutput":{"permissionDecision":"deny","permissionDecisionReason":"第二条"}}"#,
            "",
            Some(0),
        ),
        &mut o,
    );
    assert!(o.blocked);
    assert_eq!(o.reason, "第一条");
    assert_eq!(o.ran, 0, "ran 由 dispatch 计，fold 不重复计");
}

/// `ask` / `defer` 不能被当成放行：本仓没有权限询问通道，必须降级为拒绝并点名。
/// 反向对照：把 `"ask" | "defer"` 那一支改成 `_ => None` → 本用例红（守卫静默失效）。
#[test]
fn ask与defer降级为拒绝并点名() {
    let s = set();
    for d in ["ask", "defer"] {
        let mut o = Outcome::default();
        s.fold(
            "PreToolUse",
            &handler("x"),
            out(
                &format!(
                    r#"{{"hookSpecificOutput":{{"permissionDecision":"{d}","permissionDecisionReason":"要确认"}}}}"#
                ),
                "",
                Some(0),
            ),
            &mut o,
        );
        assert!(o.blocked, "{d} 必须降级为拒绝");
        assert!(
            o.reason.contains("没有权限询问通道"),
            "理由要点名降级: {}",
            o.reason
        );
        assert!(o.reason.contains("要确认"), "原理由要保留: {}", o.reason);
    }
}

/// `allow` 不阻塞；`additionalContext` 与 `systemMessage` 都要留下。
#[test]
fn allow不阻塞但保留上下文与提示() {
    let s = set();
    let mut o = Outcome::default();
    s.fold(
        "PreToolUse",
        &handler("x"),
        out(
            r#"{"systemMessage":"提醒","hookSpecificOutput":{"permissionDecision":"allow","additionalContext":"补充事实"}}"#,
            "",
            Some(0),
        ),
        &mut o,
    );
    assert!(!o.blocked);
    assert_eq!(o.context_text().as_deref(), Some("补充事实"));
    assert_eq!(o.system_messages, vec!["提醒".to_string()]);
}

/// 退出码 2 且没有 JSON 结论 → 理由是 stderr（claude 契约）。
/// 反向对照：把 `else if run.blocked_by_exit()` 那一支删掉 → 本用例红（守卫静默放行）。
#[test]
fn 退出码2用stderr作为理由() {
    let s = set();
    let mut o = Outcome::default();
    s.fold(
        "PreToolUse",
        &handler("x"),
        out("", "危险命令", Some(2)),
        &mut o,
    );
    assert!(o.blocked);
    assert_eq!(o.reason, "危险命令");
    assert!(
        o.errors.is_empty(),
        "退出码 2 是结论，不是执行失败: {:?}",
        o.errors
    );
}

/// 失败缺省**不阻塞**（与 claude 一致），但要留下可观测的错误行。
/// 反向对照：把 `if r.handler.on_failure_block` 改成无条件阻塞 → 本用例红。
#[test]
fn 执行失败缺省不阻塞但必须留痕() {
    let s = set();
    let mut o = Outcome::default();
    let mut run = out("", "", Some(1));
    run.start_error = Some("启动失败: 找不到命令".into());
    s.fold("PreToolUse", &handler("no-such"), run, &mut o);
    assert!(!o.blocked, "缺省不阻塞");
    assert_eq!(o.errors.len(), 1);
    assert!(o.errors[0].contains("找不到命令"), "{:?}", o.errors);
}

/// `onFailure: "block"` → 失败即拒绝（守卫型 hook 的唯一正确形态）。
#[test]
fn onFailure_block让失败变成拒绝() {
    let s = set();
    let mut h = handler("no-such");
    h.handler.on_failure_block = true;
    let mut o = Outcome::default();
    s.fold("PreToolUse", &h, out("", "", Some(1)), &mut o);
    assert!(o.blocked);
    assert!(o.reason.contains("onFailure=block"), "{}", o.reason);

    // Stop 事件没有例外：守卫型 Stop hook 起不来/超时同样必须拒绝（续跑有上限封顶）。
    // 反向对照：把 `&& event != "Stop"` 加回去 → 这里 `blocked` 变 false，本用例红。
    let mut stop = Outcome::default();
    s.fold("Stop", &h, out("", "", Some(1)), &mut stop);
    assert!(stop.blocked, "Stop 事件也必须遵守 onFailure=block");
    assert!(stop.reason.contains("onFailure=block"), "{}", stop.reason);
}

/// 超时同样走失败面（而不是「静默放行」）。
#[test]
fn 超时算失败() {
    let s = set();
    let mut o = Outcome::default();
    let mut run = out("", "", None);
    run.timed_out = true;
    s.fold("PreToolUse", &handler("slow"), run, &mut o);
    assert_eq!(o.errors.len(), 1);
    assert!(o.errors[0].contains("超时"), "{:?}", o.errors);
}

/// `updatedInput` 取最后一条（后跑的覆盖先跑的）。
#[test]
fn updatedInput最后一条胜出() {
    let s = set();
    let mut o = Outcome::default();
    s.fold(
        "PreToolUse",
        &handler("a"),
        out(
            r#"{"hookSpecificOutput":{"updatedInput":{"file_path":"A"}}}"#,
            "",
            Some(0),
        ),
        &mut o,
    );
    s.fold(
        "PreToolUse",
        &handler("b"),
        out(
            r#"{"hookSpecificOutput":{"updatedInput":{"file_path":"B"}}}"#,
            "",
            Some(0),
        ),
        &mut o,
    );
    assert_eq!(o.updated_input.unwrap()["file_path"], "B");
}

/// 纯文本 stdout 只有 `UserPromptSubmit` / `Stop` 才有「上下文」语义（claude 口径）。
/// 反向对照：把 `matches!(event, "UserPromptSubmit" | "Stop")` 改成 `true` →
/// 工具事件里的日志文本会进模型上下文，本用例红。
#[test]
fn 纯文本上下文只对两个事件生效() {
    let s = set();
    let mut o = Outcome::default();
    s.fold(
        "PreToolUse",
        &handler("x"),
        out("这只是一行日志", "", Some(0)),
        &mut o,
    );
    assert!(o.context_text().is_none(), "工具事件不认纯文本上下文");

    let mut o = Outcome::default();
    s.fold(
        "Stop",
        &handler("x"),
        out("跑测试之前不许收尾", "", Some(0)),
        &mut o,
    );
    assert_eq!(o.context_text().as_deref(), Some("跑测试之前不许收尾"));
}

/// JSON 前后带日志行也必须能解析出结论（脚本里 `echo` 一行是常态）。
/// 反向对照：把「取第一个 `{` 到最后一个 `}`」换成 `from_str(整段)` → 本用例红。
#[test]
fn json两侧有日志仍能解析() {
    let p = parse_stdout("hook running\n{\"decision\":\"block\",\"reason\":\"没跑测试\"}\ndone\n");
    assert_eq!(p.decision.as_deref(), Some("block"));
    assert_eq!(p.reason.as_deref(), Some("没跑测试"));
    // 不是对象 / 坏 JSON → 没有结构化结论（不能 panic，也不能被当 JSON）
    assert!(parse_stdout("[1,2]").json.is_none());
    assert!(parse_stdout("{ 坏的 ").json.is_none());
}

/// 装配：同一条命令在两个落点各写一份只跑一次（去重键 = 事件 + matcher + command）。
#[test]
fn 同一命令跨落点去重() {
    let dir = temp_dir("dedupe");
    let body = r#"{"hooks":{"PreToolUse":[{"matcher":"Bash","hooks":[
        {"type":"command","command":"echo dup"}]}]}}"#;
    let a = dir.join("a.json");
    let b = dir.join("b.json");
    std::fs::write(&a, body).unwrap();
    std::fs::write(&b, body).unwrap();
    let s = HookSet::load_from(
        dir.to_str().unwrap(),
        vec![(a, "user:claude"), (b, "project:codex")],
    );
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(s.describe()["handlers"], 1, "{}", s.describe());
}

/// `disableAllHooks` 三态折叠：用户层 true 会被项目层 false 推翻，反之亦然。
/// 反向对照：把 `disable = Some(v)` 改成 `disable = Some(true)`（只记 true）→ 第二段红。
#[test]
fn disableAllHooks按层覆盖() {
    let dir = temp_dir("disable");
    let user = dir.join("user.json");
    let project = dir.join("project.json");
    std::fs::write(
        &user,
        r#"{"disableAllHooks":true,"hooks":{"PreToolUse":[{"hooks":[{"type":"command","command":"echo u"}]}]}}"#,
    )
    .unwrap();
    std::fs::write(
        &project,
        r#"{"disableAllHooks":false,"hooks":{"PreToolUse":[{"hooks":[{"type":"command","command":"echo p"}]}]}}"#,
    )
    .unwrap();
    let s = HookSet::load_from(
        dir.to_str().unwrap(),
        vec![
            (user.clone(), "user:claude"),
            (project.clone(), "project:claude"),
        ],
    );
    assert!(
        !s.is_empty(),
        "项目层 false 必须让钩子重新生效: {}",
        s.describe()
    );
    assert_eq!(s.describe()["enabled"], true);

    let s = HookSet::load_from(
        dir.to_str().unwrap(),
        vec![(project, "project:claude"), (user, "user:claude")],
    );
    let _ = std::fs::remove_dir_all(&dir);
    assert!(s.is_empty(), "用户层 true 生效时必须一条都不装配");
    assert_eq!(s.describe()["enabled"], false);
}

/// `describe()` 始终带 `warning` 键：正常解析时为 `null`，路由降级时覆写成说明字符串。
/// 反向对照：删掉 `describe()` 里的 `"warning"` → 本用例红（前端 contract 门禁也会红）。
#[test]
fn describe始终带warning且正常时为null() {
    let dir = temp_dir("describe-warning");
    let s = HookSet::load_from(dir.to_str().unwrap(), Vec::new());
    let _ = std::fs::remove_dir_all(&dir);
    let v = s.describe();
    assert!(
        v.as_object().is_some_and(|o| o.contains_key("warning")),
        "warning 键必须始终在场: {v}"
    );
    assert!(
        v["warning"].is_null(),
        "正常解析时 warning 必须是 null: {v}"
    );
}

/// 事件级端到端：真的跑一条命令（`exit 2` 在 bash 与 pwsh 下语义一致）。
///
/// 反向对照：把 `HookSet::pre_tool_use` 里的 `dispatch` 改成直接返回
/// `Outcome::default()` → 本用例红。
#[tokio::test]
async fn preToolUse真的跑命令且拒绝生效() {
    let dir = temp_dir("e2e");
    let cfg = dir.join("hooks.json");
    std::fs::write(
        &cfg,
        r#"{"hooks":{"PreToolUse":[{"matcher":"Bash","hooks":[
            {"type":"command","command":"exit 2","timeout":10}]}]}}"#,
    )
    .unwrap();
    let s = HookSet::load_from(dir.to_str().unwrap(), vec![(cfg, "project:coder")]);
    // Bash 守卫必须命中本仓的 run_command（别名），而不是只有叫 Bash 的工具才能命中。
    let o = s
        .pre_tool_use(
            "s1",
            "r1",
            ToolCall {
                canonical: "run_command",
                raw_name: "run_command",
                call_id: "call1",
                args: &serde_json::json!({"command":"ls"}),
            },
        )
        .await;
    // 未命中别名的工具不受影响
    let untouched = s
        .pre_tool_use(
            "s1",
            "r1",
            ToolCall {
                canonical: "finish_task",
                raw_name: "finish_task",
                call_id: "call2",
                args: &serde_json::json!({}),
            },
        )
        .await;
    let _ = std::fs::remove_dir_all(&dir);
    assert!(o.blocked, "matcher=Bash 应命中 run_command 并拒绝: {o:?}");
    assert_eq!(o.ran, 1);
    assert!(!untouched.blocked);
    assert_eq!(untouched.ran, 0, "matcher 不命中就一条都不跑");
}

/// `Stop` 的 matcher 被忽略（claude 口径：该事件不支持 matcher），
/// 否则写错一个字符就永不触发，而配置看起来是好的。
#[tokio::test]
async fn stop事件的matcher被忽略() {
    let dir = temp_dir("stopmatcher");
    let cfg = dir.join("hooks.json");
    std::fs::write(
        &cfg,
        r#"{"hooks":{"Stop":[{"matcher":"SomeTool","hooks":[
            {"type":"command","command":"exit 2","timeout":10}]}]}}"#,
    )
    .unwrap();
    let s = HookSet::load_from(dir.to_str().unwrap(), vec![(cfg, "project:coder")]);
    let o = s.stop("s1", "r1", "交付正文", false).await;
    let _ = std::fs::remove_dir_all(&dir);
    assert!(o.blocked, "Stop 的 matcher 必须被忽略: {o:?}");
    assert_eq!(o.ran, 1);
}

/// **claude 脚本的真实兼容面**：一个只会读 stdin JSON、只认 `$CLAUDE_PROJECT_DIR` 的脚本，
/// 必须拿到 claude 契约里的字段（`tool_input.file_path`、`tool_name` 是别名），并且 `exit 2`
/// 能真的拦下这次调用。
///
/// 为什么不满足于结构相等：payload 是**一次真实子进程**的 stdin，序列化 / 环境注入 /
/// shell 选择任一环写错，结构断言都还是绿的。
///
/// 反向对照：把 `matcher::claude_input` 改成直接返回本仓参数（`path` 而不是 `file_path`）
/// → 脚本读到 `null`，本用例红；把 `exec::run` 的 `CLAUDE_PROJECT_DIR` 注入删掉 → 环境断言红。
#[tokio::test]
async fn claude脚本能读到file_path与CLAUDE_PROJECT_DIR() {
    let dir = temp_dir("compat");
    let cwd = dir.join("proj");
    std::fs::create_dir_all(&cwd).unwrap();
    let dump = dir.join("dump.json");
    let envdump = dir.join("env.txt");
    let sh = super::hook_shell();
    // 只做两件事：把 stdin 原样落盘、把项目根环境变量落盘。两种 shell 各写一份，
    // 判据（脚本能看到什么）完全相同。
    let command = if sh.is_powershell {
        format!(
            "[Console]::In.ReadToEnd() | Set-Content -NoNewline '{}'; \
             $env:CLAUDE_PROJECT_DIR | Set-Content -NoNewline '{}'; exit 2",
            dump.display(),
            envdump.display()
        )
    } else {
        format!(
            "cat > '{}'; printf '%s' \"$CLAUDE_PROJECT_DIR\" > '{}'; exit 2",
            dump.to_string_lossy().replace('\\', "/"),
            envdump.to_string_lossy().replace('\\', "/")
        )
    };
    let cfg = dir.join("settings.json");
    std::fs::write(
        &cfg,
        serde_json::json!({"hooks":{"PreToolUse":[{"matcher":"Write","hooks":[
            {"type":"command","command":command,"timeout":30}]}]}})
        .to_string(),
    )
    .unwrap();
    let s = HookSet::load_from(cwd.to_str().unwrap(), vec![(cfg, "project:coder")]);
    let target = cwd.join("src").join("a.rs");
    let o = s
        .pre_tool_use(
            "s1",
            "r1",
            ToolCall {
                canonical: "write_file",
                raw_name: "write_file",
                call_id: "call9",
                args: &serde_json::json!({"path": target.to_string_lossy(), "content": "x"}),
            },
        )
        .await;
    let dumped = std::fs::read_to_string(&dump).unwrap_or_default();
    let env_seen = std::fs::read_to_string(&envdump).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&dir);

    assert!(o.blocked, "exit 2 必须拦下这次调用: {o:?}");
    assert_eq!(o.ran, 1, "脚本必须真的跑过一次");
    let v: serde_json::Value = serde_json::from_str(&dumped)
        .unwrap_or_else(|e| panic!("脚本读到的 stdin 不是 JSON（{e}）：{dumped}"));
    assert_eq!(v["hook_event_name"], "PreToolUse");
    assert_eq!(v["tool_name"], "Write", "claude 侧看到的必须是别名");
    assert_eq!(v["coder"]["tool_name"], "write_file", "本仓规范名仍要可见");
    let fp = v["tool_input"]["file_path"].as_str().unwrap_or_default();
    assert!(
        fp.ends_with("a.rs"),
        "脚本必须能按 claude 口径读到 file_path：{dumped}"
    );
    assert!(
        !fp.contains('/'),
        "Windows 上必须给反斜杠绝对路径（claude 脚本会拿它做字符串比较）：{fp}"
    );
    // POSIX shell 拿正斜杠（`C:\Users` 在 bash 里会被吃成 `C:Users`），PowerShell 保留反斜杠。
    let want_dir = if sh.is_powershell {
        cwd.to_string_lossy().into_owned()
    } else {
        cwd.to_string_lossy().replace('\\', "/")
    };
    assert_eq!(
        env_seen.trim(),
        want_dir,
        "CLAUDE_PROJECT_DIR 必须是工作区根"
    );
}

/// **stdout 被截断 = 结论不可判定 → 按拒绝处理**（2026-12 对抗审查 P2）。
///
/// 读侧是 `take(MAX)`，读满即当 EOF：一个「先打一大段日志、最后才写 deny JSON」的 hook
/// 得到一个没有结论的输出，而旧代码把「没有结论」当放行——守卫可以被打日志这个动作解除，
/// 且事后完全看不出来（工具照常执行、`errors` 空）。
///
/// 三条断言：
/// 1. 截断即拒绝（fail-closed）；
/// 2. 理由点名「超过 N KiB」并给出修法（否则用户只会看到一条莫名其妙的拒绝）；
/// 3. 未截断时同一条输出**不**被拒（否则任何 hook 都会拦下一切）。
///
/// 反向对照：把 `if run.stdout_truncated && !out.blocked` 整段删掉 → 第 1 条红。
#[test]
fn 输出被截断时按拒绝处理() {
    let s = set();
    let mut o = Outcome::default();
    // 截断 + 空 stdout：结论本来就在被截掉的那一截里
    s.fold("PreToolUse", &handler("a"), out_truncated(""), &mut o);
    assert!(o.blocked, "截断必须 fail-closed，而不是当放行");
    assert!(
        o.reason.contains("输出超过") && o.reason.contains("KiB"),
        "理由必须点名原因与修法，实际: {}",
        o.reason
    );

    // 未截断的同款输出不得被拒
    let mut ok = Outcome::default();
    s.fold("PreToolUse", &handler("a"), out("", "", Some(0)), &mut ok);
    assert!(!ok.blocked, "未截断时必须按原结论走（这里没有 deny）");
}

/// **stdout 读取失败 = 结论不可判定 → 按拒绝处理**（与截断同一侧）。
///
/// 守的失败模式：读侧 `let _ = read_to_end(..)` 把 IO 错误吞了，缓冲区里的半截输出
/// 拿不到结论就被当成放行——与 2026-12 对抗审查那条「截断能绕开守卫」同一类。
///
/// 反向对照：把 `fold` 里对 `run.stdout_error` 的处置那段删掉 → 本用例红。
#[test]
fn stdout读失败按拒绝处理() {
    let s = set();
    let mut o = Outcome::default();
    s.fold("PreToolUse", &handler("a"), out_read_failed(), &mut o);
    assert!(o.blocked, "读失败必须 fail-closed，而不是当放行");
    assert!(
        o.reason.contains("读取失败"),
        "理由要点名是读失败，而不是「没有结论」: {}",
        o.reason
    );
}

// ───────────────────────── TodoCreated / TodoCompleted ─────────────────────────

/// 让 hook 把 stdin 原样落盘（可选 `exit 2` 阻断）；两种 shell 各写一份。
fn dump_stdin_command(
    sh: &crate::tools::shell::ShellInfo,
    dump: &std::path::Path,
    block: bool,
) -> String {
    let code = if block { 2 } else { 0 };
    if sh.is_powershell {
        format!(
            "[Console]::In.ReadToEnd() | Set-Content -NoNewline '{}'; exit {code}",
            dump.display()
        )
    } else {
        format!(
            "cat > '{}'; exit {code}",
            dump.to_string_lossy().replace('\\', "/")
        )
    }
}

/// `TodoCreated` / `TodoCompleted` 必须真的装配进事件表（不能落进 `unsupported`）。
///
/// 反向对照：从 `SUPPORTED_EVENTS` 删掉 `TodoCreated` → 该事件进 `unsupported`、
/// `events` 里对应行 handlers 为空，本用例红。
#[test]
fn 待办事件被装配且不记unsupported() {
    let dir = temp_dir("todo-events");
    let cfg = dir.join("hooks.json");
    std::fs::write(
        &cfg,
        r#"{"hooks":{
            "TodoCreated":[{"hooks":[{"type":"command","command":"echo created"}]}],
            "TodoCompleted":[{"hooks":[{"type":"command","command":"echo completed"}]}]
        }}"#,
    )
    .unwrap();
    let s = HookSet::load_from(dir.to_str().unwrap(), vec![(cfg, "project:coder")]);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!s.is_empty(), "配了待办事件不能被当成空 hook 层");
    let v = s.describe();
    let evs: Vec<&str> = v["supported_events"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|x| x.as_str())
        .collect();
    assert!(
        evs.contains(&"TodoCreated") && evs.contains(&"TodoCompleted"),
        "supported_events 缺待办事件: {evs:?}"
    );
    for ev in ["TodoCreated", "TodoCompleted"] {
        let row = v["events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["event"] == ev)
            .unwrap_or_else(|| panic!("events 缺少 {ev}: {v}"));
        let groups = row["handlers"].as_array().unwrap();
        assert_eq!(groups.len(), 1, "{ev} 必须装配 1 组: {v}");
        assert_eq!(
            groups[0]["items"].as_array().unwrap().len(),
            1,
            "{ev} 组里 1 条 handler: {v}"
        );
    }
    let sources = v["sources"].as_array().unwrap();
    for src in sources {
        let unsupported = src["unsupported"].as_array().cloned().unwrap_or_default();
        assert!(
            unsupported
                .iter()
                .all(|u| !u.as_str().unwrap_or("").contains("Todo")),
            "待办事件不得被记进 unsupported: {unsupported:?}"
        );
    }
}

/// `TodoCreated` 的 stdin payload 必须逐字段符合 qwen `TodoCreatedInput`，且退出码 2
/// 能真的阻断；matcher 对 Todo 事件无效（qwen `supportsMatchers(TodoCreated) === false`）。
#[tokio::test]
async fn todo_created事件带完整payload且exit2阻断() {
    let dir = temp_dir("todo-created-e2e");
    let sh = hook_shell();
    let dump = dir.join("dump.json");
    let command = dump_stdin_command(&sh, &dump, true);
    let cfg = dir.join("hooks.json");
    std::fs::write(
        &cfg,
        serde_json::json!({"hooks":{"TodoCreated":[{"matcher":"never-matches","hooks":[
            {"type":"command","command":command,"timeout":30}]}]}})
        .to_string(),
    )
    .unwrap();
    let s = HookSet::load_from(dir.to_str().unwrap(), vec![(cfg, "project:coder")]);
    let all = serde_json::json!([{"id":"a","content":"写代码","status":"pending"}]);
    let o = s
        .todo_created(
            "s1",
            "r1",
            TodoHook {
                todo_id: "a",
                todo_content: "写代码",
                todo_status: "pending",
                previous_status: None,
                all_todos: &all,
                phase: "Validation",
            },
        )
        .await;
    let dumped = std::fs::read_to_string(&dump).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&dir);

    assert!(o.blocked, "退出码 2 必须阻断 TodoCreated: {o:?}");
    assert_eq!(
        o.ran, 1,
        "Todo 事件无 matcher 语义，matcher 写什么都不该屏蔽"
    );
    let v: serde_json::Value = serde_json::from_str(&dumped)
        .unwrap_or_else(|e| panic!("hook stdin 不是 JSON（{e}）：{dumped}"));
    assert_eq!(v["hook_event_name"], "TodoCreated");
    assert_eq!(v["todo_id"], "a");
    assert_eq!(v["todo_content"], "写代码");
    assert_eq!(v["todo_status"], "pending");
    assert_eq!(v["phase"], "Validation");
    assert_eq!(v["all_todos"], all);
    assert!(
        v.get("previous_status").is_none(),
        "TodoCreated 不带 previous_status: {dumped}"
    );
    assert_eq!(v["session_id"], "s1");
    assert_eq!(v["coder"]["run_id"], "r1");
}

/// `TodoCompleted` 的 payload 照 qwen `TodoCompletedInput`（带 `previous_status`、
/// **不带 `todo_status`**），且 `decision:"block"` + `reason` 必须被解析为阻断。
#[tokio::test]
async fn todo_completed事件带previous_status且decision_block被解析() {
    let dir = temp_dir("todo-completed-e2e");
    let sh = hook_shell();
    let dump = dir.join("dump.json");
    let command = if sh.is_powershell {
        format!(
            "[Console]::In.ReadToEnd() | Set-Content -NoNewline '{}'; Write-Output '{}'",
            dump.display(),
            r#"{"decision":"block","reason":"不许完成"}"#
        )
    } else {
        format!(
            "cat > '{}'; printf '%s' '{}'",
            dump.to_string_lossy().replace('\\', "/"),
            r#"{"decision":"block","reason":"不许完成"}"#
        )
    };
    let cfg = dir.join("hooks.json");
    std::fs::write(
        &cfg,
        serde_json::json!({"hooks":{"TodoCompleted":[{"hooks":[
            {"type":"command","command":command,"timeout":30}]}]}})
        .to_string(),
    )
    .unwrap();
    let s = HookSet::load_from(dir.to_str().unwrap(), vec![(cfg, "project:coder")]);
    let all = serde_json::json!([{"id":"a","content":"写代码","status":"completed"}]);
    let o = s
        .todo_completed(
            "s1",
            "r2",
            TodoHook {
                todo_id: "a",
                todo_content: "写代码",
                todo_status: "completed",
                previous_status: Some("in_progress"),
                all_todos: &all,
                phase: "PostWrite",
            },
        )
        .await;
    let dumped = std::fs::read_to_string(&dump).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&dir);

    assert!(o.blocked, "decision:block 必须被解析成阻断: {o:?}");
    assert_eq!(o.reason, "不许完成");
    assert_eq!(o.ran, 1);
    let v: serde_json::Value = serde_json::from_str(&dumped)
        .unwrap_or_else(|e| panic!("hook stdin 不是 JSON（{e}）：{dumped}"));
    assert_eq!(v["hook_event_name"], "TodoCompleted");
    assert_eq!(v["todo_id"], "a");
    assert_eq!(v["todo_content"], "写代码");
    assert_eq!(v["previous_status"], "in_progress");
    assert_eq!(v["phase"], "PostWrite");
    assert_eq!(v["all_todos"], all);
    assert!(
        v.get("todo_status").is_none(),
        "TodoCompleted 照 qwen 的输入类型不塞 todo_status: {dumped}"
    );
}
