//! 子代理工具测试。
//!
//! 这里的用例**不依赖本机装没装 codex**：真正要跑 codex 的用例在
//! `真实codex可派发` 里，它以 `find_codex()` 为闸门，没装就跳过并打印原因。
//! 其余用例只验证「参数判据」与「命令行拼装」——那两条决定了派出去的是什么，
//! 而它们与本机环境无关。

use super::*;

fn args(v: serde_json::Value) -> serde_json::Value {
    v
}

/// 任务正文为空必须拒绝：子代理看不到本会话历史，空任务等于让它自由发挥。
#[test]
fn 空任务被拒绝() {
    let e = parse_args(&args(serde_json::json!({ "task": "   " }))).unwrap_err();
    assert!(e.contains("task 不能为空"), "实际: {e}");
    let e = parse_args(&args(serde_json::json!({}))).unwrap_err();
    assert!(e.contains("task 不能为空"), "实际: {e}");
}

/// timeout 三档：缺省用默认值、显式 0 = 不等、超过硬顶被夹住。
///
/// 反向对照：把 `Some(0) => ASYNC_WAIT_SECS` 那行删掉，`显式零表示不等` 会拿到
/// DEFAULT_WAIT_SECS 而失败。
#[test]
fn 超时三档() {
    let a = parse_args(&args(serde_json::json!({ "task": "x" }))).unwrap();
    assert_eq!(a.timeout_secs, DEFAULT_WAIT_SECS, "缺省用默认上限");

    let a = parse_args(&args(serde_json::json!({ "task": "x", "timeout_secs": 0 }))).unwrap();
    assert_eq!(a.timeout_secs, ASYNC_WAIT_SECS, "显式 0 表示不等");

    let a = parse_args(&args(
        serde_json::json!({ "task": "x", "timeout_secs": 999_999 }),
    ))
    .unwrap();
    assert_eq!(a.timeout_secs, MAX_WAIT_SECS, "超过硬顶被夹到上限");
}

/// 沙箱档位：缺省只读，写权限必须显式要，未知档位拒绝。
///
/// 这条守的是安全默认值：想改文件却没传 workspace-write 时，
/// codex 会在任务中途失败——比默默给它写权限好，但必须让它成为可预期的失败。
#[test]
fn 沙箱档位判据() {
    let a = parse_args(&args(serde_json::json!({ "task": "x" }))).unwrap();
    assert_eq!(a.sandbox, "read-only", "缺省必须是只读");

    let a = parse_args(&args(
        serde_json::json!({ "task": "x", "sandbox": "workspace-write" }),
    ))
    .unwrap();
    assert_eq!(a.sandbox, "workspace-write");

    let e = parse_args(&args(
        serde_json::json!({ "task": "x", "sandbox": "danger-full-access" }),
    ))
    .unwrap_err();
    assert!(e.contains("只支持"), "未开放的档位必须拒绝，实际: {e}");
}

/// 命令行拼装：四个实测陷阱必须都在。
///
/// 这条是结构判据（断言参数序列），不是行为判据——因为陷阱 1/2 表现为
/// 「进程根本起不来」或「起来了但等 stdin」，靠行为断言在 CI 上很不稳。
#[test]
fn 命令行包含全部必需开关() {
    let a = Args {
        task: "改一下 README".into(),
        timeout_secs: DEFAULT_WAIT_SECS,
        sandbox: "workspace-write".into(),
        model: None,
    };
    let v = codex_args(&a, Path::new("D:/proj"));
    assert_eq!(v[0], "exec");
    // 工作目录必须显式传（否则 codex 用 coder 自己的启动目录）
    let i = v.iter().position(|x| x == "-C").expect("-C 必须存在");
    assert_eq!(v[i + 1], "D:/proj");
    // 非 git 目录不加它直接拒跑
    assert!(v.iter().any(|x| x == "--skip-git-repo-check"));
    // 沙箱档位
    let i = v.iter().position(|x| x == "-s").expect("-s 必须存在");
    assert_eq!(v[i + 1], "workspace-write");
    // 事件流：正文从 stdout 取
    assert!(v.iter().any(|x| x == "--json"));
    // **不得**再传 `-o`：那个文件实测会写成空（最后一条 agent_message 是空文本），
    // 而「文件空」会被误判成「子代理什么都没写」。反向对照：把 `-o` 加回来本行就红。
    assert!(!v.iter().any(|x| x == "-o"), "-o 已废弃，正文从 stdout 取");
    // 任务正文是**最后一个**参数（前面都是开关）
    assert_eq!(v.last().unwrap(), "改一下 README");
    // 没指定模型时不得出现 -m
    assert!(!v.iter().any(|x| x == "-m"));
}

/// 指定模型时追加 `-m <model>`，且仍以任务正文结尾。
#[test]
fn 指定模型时追加m参数() {
    let a = Args {
        task: "x".into(),
        timeout_secs: DEFAULT_WAIT_SECS,
        sandbox: "read-only".into(),
        model: Some("gpt-5-codex".into()),
    };
    let v = codex_args(&a, Path::new("."));
    let i = v.iter().position(|x| x == "-m").expect("-m 必须存在");
    assert_eq!(v[i + 1], "gpt-5-codex");
    assert_eq!(v.last().unwrap(), "x", "任务正文必须仍在最后");
}

/// 参数判据的反向对照入口：确认 `parse_args` 真的在拦截，而不是恰好都绿。
#[test]
fn 未知沙箱档位必须拒绝而不是静默降级() {
    // 静默降级成 read-only 会让「我明明说了能写」变成运行到一半才失败。
    let e = parse_args(&args(
        serde_json::json!({ "task": "x", "sandbox": "write" }),
    ))
    .unwrap_err();
    assert!(e.contains("sandbox 只支持"), "实际: {e}");
}

/// 事件流解析：必须取**最后一条非空** `agent_message`。
///
/// 这条是本轮实测抓到的真实缺陷的回归护栏：`codex exec -o <file>` 写的是最后一条
/// `agent_message`，而实测事件流最后一条是**空文本**——于是 `-o` 文件为空、「正常退出 +
/// 空正文」被误判成「子代理什么都没写」。
///
/// 反向对照：把 `if !text.trim().is_empty()` 去掉（改成无条件覆盖 `last`），
/// 本用例会拿到空串而失败。
#[test]
fn 取最后一条非空agent消息() {
    let stream = [
        r#"{"type":"thread.started","thread_id":"t1"}"#,
        r#"{"type":"turn.started"}"#,
        r#"{"type":"item.completed","item":{"id":"i0","type":"reasoning","text":"想一想"}}"#,
        r#"{"type":"item.completed","item":{"id":"i1","type":"agent_message","text":"pong"}}"#,
        // ↓ 实测真实存在的空文本尾条：-o 写的就是它
        r#"{"type":"item.completed","item":{"id":"i2","type":"agent_message","text":""}}"#,
        r#"{"type":"turn.completed","usage":{"output_tokens":3}}"#,
    ]
    .join("\n");
    assert_eq!(
        last_agent_message(&stream).as_deref(),
        Some("pong"),
        "必须跳过空文本尾条，否则拿到的是空串"
    );
}

/// 多轮时取**最后一条**非空，不是第一条。
#[test]
fn 多轮取最后一条() {
    let stream = [
        r#"{"type":"item.completed","item":{"type":"agent_message","text":"第一轮"}}"#,
        r#"{"type":"item.completed","item":{"type":"agent_message","text":"第二轮"}}"#,
    ]
    .join("\n");
    assert_eq!(last_agent_message(&stream).as_deref(), Some("第二轮"));
}

/// 非 JSON 行（`Reading additional input from stdin...`）必须被跳过，不能当成正文。
#[test]
fn 非JSON行被跳过() {
    let stream = [
        "Reading additional input from stdin...",
        r#"{"type":"item.completed","item":{"type":"agent_message","text":"ok"}}"#,
        "",
    ]
    .join("\n");
    assert_eq!(last_agent_message(&stream).as_deref(), Some("ok"));
}

/// 完全没有 agent_message 时返回 None（而不是 Some("")）——
/// 「什么都没说」与「说了一段空的」必须可区分，前者要报错。
#[test]
fn 没有正文时返回None() {
    let stream = r#"{"type":"turn.started"}
{"type":"turn.completed"}"#;
    assert!(last_agent_message(stream).is_none());
}

/// 并发名额：取满后必须立刻拒绝，且守卫 Drop 后名额归还。
///
/// 反向对照：把 `SlotGuard::drop` 里的 `fetch_sub` 删掉，第二次取名额会全部失败。
#[test]
fn 并发名额取满即拒绝且可归还() {
    let mut guards = Vec::new();
    for _ in 0..MAX_CONCURRENT {
        guards.push(SlotGuard::acquire().expect("上限内必须能拿到"));
    }
    assert!(SlotGuard::acquire().is_none(), "满额后必须拒绝");
    drop(guards);
    assert!(
        SlotGuard::acquire().is_some(),
        "守卫释放后名额必须归还（否则跑一阵就开始永久拒绝）"
    );
}

/// 真实 codex 派发：本机装了 codex 才跑。
///
/// 它验证的是端到端那条链：`.cmd` 包装能起、stdin 不阻塞、`-o` 文件读得回正文。
/// 没装 codex 时打印原因并跳过——**不**把它写成静默通过，那样这道门禁就是假的。
#[tokio::test]
async fn 真实codex可派发() {
    let Some(bin) = find_codex() else {
        eprintln!("跳过：本机没有 codex 可执行文件（find_codex 返回 None）");
        return;
    };
    eprintln!("使用 codex: {}", bin.display());
    let dir = std::env::temp_dir().join(format!("coder-subagent-e2e-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let r = execute(
        &dir,
        &serde_json::json!({
            "task": "只回复一个词：pong",
            "sandbox": "read-only",
            "timeout_secs": 180
        }),
        None,
    )
    .await;
    let _ = std::fs::remove_dir_all(&dir);
    assert!(r.ok, "codex 应当成功返回，实际错误: {:?}", r.error);
    let out = r.output.unwrap_or_default();
    assert!(
        out.to_lowercase().contains("pong"),
        "应当拿到最终正文，实际: {out:?}"
    );
}
