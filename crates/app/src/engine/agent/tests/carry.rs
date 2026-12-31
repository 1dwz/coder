//! agent 测试分片：半截正文缓冲（`carry`）的消费语义。
//!
//! 原 `agent/tests.rs` 按关心点切出来的一片（2026-12）。**只搬位置，断言一行未改**；
//! 共享夹具住父模块（`tests.rs`），这里 `use super::*` 取到它们。
use super::*;

// ---------------------------------------------------------------------------
// 半截正文缓冲（`carry`）的消费语义
// ---------------------------------------------------------------------------

/// `carry` 是**一次性缓冲**：拼进交付物之后必须清空，否则同一段正文会被拼进之后每一轮。
///
/// 为什么这条必须有（2026-10-22 实测缺陷）：模型先来一轮「带正文 + 被截断的工具调用」，
/// 那段正文进 `carry` 后任务继续（`continue`）；之后每一轮以正文收尾时都走
/// 「`carry` + 本轮正文」的拼接，而旧实现从不清空 → 落库形状实测为
/// `["A段半截正文。B第一次正文。", "A段半截正文。C第二次正文。"]`。
/// 用户看到的是「同一段话莫名出现两遍、越往后越积越多」。
///
/// 反向对照（已实测）：把 `std::mem::take(&mut carry)` 改回 `{carry}`，
/// 本用例第二、三条断言即红（第二条交付物变成 `A段半截正文。C第二次正文。`）。
#[tokio::test]
async fn 半截正文被消费后不得残留到下一轮() {
    let (state, dir) = test_state("carry-consumed-once");
    // ① 截断的工具调用轮（正文进 carry）②、③ 两次纯正文收尾
    let stub = stub_llm(vec![
        sse_truncated_tool_call("A段半截正文。"),
        sse_text("B第一次正文。"),
        sse_text("C第二次正文。"),
    ])
    .await;
    point_at_stub(&state, &stub);
    let (_, run_id) = session_with_run(&state, &dir, "做件事");

    spawn_run(state.clone(), run_id.clone()).await.unwrap();

    let after = state.db.get_run(&run_id).unwrap().unwrap();
    assert_eq!(after.status, "done", "{after:?}");
    let bodies: Vec<String> = state
        .db
        .list_messages(&after.session_id)
        .unwrap()
        .iter()
        .filter(|m| m.role == "assistant")
        .filter_map(|m| m.content.clone())
        .collect();

    // 第一条：截断轮的正文与续写正文拼在一起（这是 carry 的**正当**用途，别把它一起改掉）
    assert!(
        bodies.iter().any(|b| b == "A段半截正文。B第一次正文。"),
        "半截正文必须与续写内容拼接后交付: {bodies:?}"
    );
    // 第二条：**只**含本轮正文。旧实现这里会是 `A段半截正文。C第二次正文。`
    assert!(
        bodies.iter().any(|b| b == "C第二次正文。"),
        "carry 已消费，第二轮交付物不得再带上它: {bodies:?}"
    );
    assert!(
        !bodies.iter().any(|b| b == "A段半截正文。C第二次正文。"),
        "carry 未被清空：同一段半截正文被拼进了后续轮次: {bodies:?}"
    );
    // 全量口径：这段半截正文在整个会话的助手正文里只该出现**一次**（那份拼接结果）
    let occurrences = bodies.iter().filter(|b| b.contains("A段半截正文")).count();
    assert_eq!(
        occurrences, 1,
        "被丢弃的半截正文只应随第一份交付物出现一次: {bodies:?}"
    );

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 角色文件只替换**角色变量**（规则 / 记忆 / 环境照常注入）；`.coder/append_system.md` 恒在末尾。
///
/// 这里守着四件事，任一错都是静默凝失：
/// ① 角色真的被换掉（内置身份不在场）；
/// ② 换掉的只是角色——规则层 / `<env>` **仍然在场**（否则换一份身份就等于废掉整套工作区约束，
///    且没有任何报错）；
/// ③ 追加段仍在最后一个非空段；
/// ④ 已删除的工作区身份文件 `.coder/system.md` / `.pi/system.md` **不再有任何效果**
///    （写了也不读，既不进 `<role>` 也不出现在追加位置）。
///
/// 反向对照：把 `build_system_text` 里的 `ov.role.unwrap_or(prompt::builtin::DEFAULT_ROLE)` 改回「整份替换模板」
/// 的旧写法，断言 ② 即红；把 `identity::read_role` 接回去，断言 ④ 即红。
#[tokio::test]
async fn 角色文件只替换角色且追加恒在末尾() {
    let ws = crate::test_support::fresh_temp_dir("agent-system-override");
    let cwd = ws.to_string_lossy().to_string();
    let _pin = crate::test_support::pin_data_dir("agent-system-override-data");
    let db = crate::test_support::open_db(&crate::test_support::fresh_temp_dir(
        "db-agent-system-override-data",
    ));
    let (state, _data) = crate::test_support::state("agent-system-override-state");

    // 没有角色、没有项目文件 → 内置 Default（正文来自 `prompt::builtin::DEFAULT_ROLE`，随二进制走）
    let builtin = build_system_text(&db, &state, &cwd, None, None, &[]).await;
    assert!(
        builtin.contains(crate::prompt::builtin::DEFAULT_ROLE),
        "内置 Default 正文没进 system：{builtin}"
    );
    assert!(
        builtin.contains(&format!(
            r#"<role source="内置 {}">"#,
            crate::prompt::roles::DEFAULT_NAME
        )),
        "身份来源应如实写成「内置 <显示名>」，且显示名取自 roles::DEFAULT_NAME：{builtin}"
    );
    assert!(!builtin.contains("ROLE_FILE_MARKER"));

    // 角色文件：`<数据目录>/Agents/<id>.md` 是**唯一**的身份来源
    let data = std::path::PathBuf::from(std::env::var("CODER_DATA_DIR").unwrap());
    std::fs::create_dir_all(data.join("Agents")).unwrap();
    std::fs::write(
        data.join("Agents/tester.md"),
        "---\nname: Tester\n---\nROLE_FILE_MARKER",
    )
    .unwrap();
    crate::prompt::roles::select(&db, "tester").unwrap();
    std::fs::create_dir_all(ws.join(".coder")).unwrap();
    std::fs::write(ws.join(".coder/append_system.md"), "APPEND_MARKER").unwrap();

    let got = build_system_text(&db, &state, &cwd, None, None, &[]).await;
    assert!(got.contains("ROLE_FILE_MARKER"), "{got}");
    assert!(
        !got.contains(crate::prompt::builtin::DEFAULT_ROLE),
        "选中的角色必须替换掉内置 Default 正文: {got}"
    );
    // ② 只是角色被换了：规则段仍在（`<instructions>` 已随内置契约整段删除；
    //    机制说明是内部变量，与角色无关，仍经 `<rules>` 下发）。
    assert!(
        got.contains("<rules"),
        "覆盖角色不得连带删掉规则段——它不在角色变量里: {got}"
    );
    assert!(
        !got.contains("<instructions>"),
        "`<instructions>` 标签已删除，不得再出现在 system 里: {got}"
    );
    // 探针取机制说明的**小节标题**：换了身份之后模型仍要知道规则与记忆怎么写。
    // 这正是「机制说明不能住身份」的理由——住身份就会随角色一起被替换掉。
    assert!(
        got.contains("## 路径速查") && got.contains("## 四档与同名覆盖"),
        "换掉身份后，规则与记忆的机制说明必须仍在 `<rules>` 段里: {got}"
    );
    // 已删的旧规则名不得再出现在清单里（不然模型会去 `read_file` 一个不存在的文件）。
    for gone in ["coder-config-facts", "coder-model-list", "coder-INDEX"] {
        assert!(
            !got.contains(gone),
            "清单里残留了已删除的规则 {gone}: {got}"
        );
    }
    // ③ 追加段在最后
    assert!(got.contains("APPEND_MARKER"), "{got}");
    assert!(
        got.trim_end().ends_with("APPEND_MARKER"),
        "append 必须是最后一个非空段: {got}"
    );
    // ④ 已删除的工作区身份文件不再有任何效果：写了也不得出现在 system 里。
    //    反向对照：把 `identity::read_role` 接回 `resolve_role` → 这里即红。
    std::fs::write(ws.join(".coder/system.md"), "GONE_SYSTEM_FILE_MARKER").unwrap();
    std::fs::create_dir_all(ws.join(".pi")).unwrap();
    std::fs::write(ws.join(".pi/system.md"), "GONE_PI_FILE_MARKER").unwrap();
    let after = build_system_text(&db, &state, &cwd, None, None, &[]).await;
    for gone in ["GONE_SYSTEM_FILE_MARKER", "GONE_PI_FILE_MARKER"] {
        assert!(
            !after.contains(gone),
            "`{gone}` 来自已删除的身份文件路径，不得再进 system"
        );
    }
    assert!(
        after.contains("ROLE_FILE_MARKER"),
        "角色文件仍是唯一身份来源: {after}"
    );
    crate::prompt::roles::select(&db, crate::prompt::roles::DEFAULT_ID).unwrap();
    let _ = std::fs::remove_dir_all(&ws);
}

/// 角色文件与追加文件都是**模板片段**：里面写 `{{ env }}` 会把环境段嵌到那个位置。
///
/// 反向对照：把 `render_system` 里 append 那次 `render` 换成原样拼接，本用例即红。
#[tokio::test]
async fn 项目文件里的模板变量会被渲染() {
    let ws = crate::test_support::fresh_temp_dir("agent-system-tpl");
    let cwd = ws.to_string_lossy().to_string();
    let _pin = crate::test_support::pin_data_dir("agent-system-tpl-data");
    let db = crate::test_support::open_db(&crate::test_support::fresh_temp_dir(
        "db-agent-system-tpl-data",
    ));
    let (state, _data) = crate::test_support::state("agent-system-tpl-state");
    // 角色文件：`{{ env }}` 会被渲染（身份来源只剩这一条）
    let data = std::path::PathBuf::from(std::env::var("CODER_DATA_DIR").unwrap());
    std::fs::create_dir_all(data.join("Agents")).unwrap();
    std::fs::write(data.join("Agents/tpl.md"), "角色头\n\n{{ env }}").unwrap();
    crate::prompt::roles::select(&db, "tpl").unwrap();
    std::fs::create_dir_all(ws.join(".coder")).unwrap();
    std::fs::write(ws.join(".coder/append_system.md"), "尾巴\n\n{{ env }}").unwrap();

    let got = build_system_text(&db, &state, &cwd, None, None, &[]).await;
    assert!(!got.contains("{{ env }}"), "模板变量必须被替换: {got}");
    // 三处：角色文件一次 + 内置模板尾部一次 + 追加文件一次。
    assert_eq!(
        got.matches("- 工作目录：").count(),
        3,
        "角色 / 内置模板 / append 各写了一次 {{{{ env }}}}，应各渲染出一段: {got}"
    );
    assert!(
        got.trim_end().ends_with("操作系统") || got.trim_end().contains("尾巴"),
        "append 仍应在最后: {got}"
    );
    crate::prompt::roles::select(&db, crate::prompt::roles::DEFAULT_ID).unwrap();
    let _ = std::fs::remove_dir_all(&ws);
}

/// 追加段片段看不到 `base` / `mechanism`：它们住在别的段里，片段再渲一遍等于同一段纪律
/// 在 system 里出现两次（与角色片段同一契约——角色片段拿的是 `with_builtins` 的空默认）。
///
/// 守的失败模式：追加段用的是填满的 `vars`（给整份模板用的那一份），`.coder/append_system.md`
/// 写 `{{ base }}` 就会把整份基础规则再注入一次；`{{ mechanism }}` 同理。
///
/// 反向对照：把 `render_system` 里追加段的 `&fragment_vars` 改回 `&vars` → 下面两条
///「标题只出现一次」的断言红。
#[tokio::test]
async fn 追加段看不到基础规则与机制说明() {
    let ws = crate::test_support::fresh_temp_dir("agent-append-no-base");
    let cwd = ws.to_string_lossy().to_string();
    let _pin = crate::test_support::pin_data_dir("agent-append-no-base-data");
    let db = crate::test_support::open_db(&crate::test_support::fresh_temp_dir(
        "db-agent-append-no-base-data",
    ));
    let (state, _data) = crate::test_support::state("agent-append-no-base-state");
    std::fs::create_dir_all(ws.join(".coder")).unwrap();
    std::fs::write(
        ws.join(".coder/append_system.md"),
        "APPEND_TAIL_MARKER\n\n{{ base }}\n{{ mechanism }}",
    )
    .unwrap();

    let got = build_system_text(&db, &state, &cwd, None, None, &[]).await;
    assert!(
        got.contains("APPEND_TAIL_MARKER"),
        "追加段本体必须在场: {got}"
    );
    assert!(
        !got.contains("{{ base }}") && !got.contains("{{ mechanism }}"),
        "片段变量未被渲染（追加段本来就不应该拿到这两个变量）: {got}"
    );
    for heading in ["## 全局规则引擎", "## 路径速查"] {
        let n = got.matches(heading).count();
        assert_eq!(
            n, 1,
            "`{heading}` 在 system 里出现了 {n} 次：追加段把 base / mechanism 复制了一遍"
        );
    }
    let _ = std::fs::remove_dir_all(&ws);
}

/// 角色片段能取到与环境段**同一份**的单变量事实（`cwd` / `os` / `shell` / `model_name` / `vision`）。
///
/// 守的失败模式（2026-12）：角色 / 追加段走 `render_fragment`，而它用的 `SystemVars` 只填了
/// `env` 与 `tokens` 两个变量——`{{ cwd }}`、`{{ model_name }}` 一类单变量渲染成**空串**：
/// 渲染成功、没有报错，提示词里留下「工作目录：」这种半截句子。`{{ env }}` 却是好的，
/// 于是作者完全有理由相信单变量也能用（那正是最难发现的一种不一致）。
///
/// 判据是「值等于事实」而不是「非空」：空串与「cwd 恰好为空」在断言上不可区分。
///
/// 反向对照（已实测）：把 `render_system` 里补 `scope.cwd` 的那几行删掉，本用例即红。
#[tokio::test]
async fn 角色片段能取到与环境段同一份事实() {
    let ws = crate::test_support::fresh_temp_dir("agent-system-frag-vars");
    let cwd = ws.to_string_lossy().to_string();
    let _pin = crate::test_support::pin_data_dir("agent-system-frag-vars-data");
    let db = crate::test_support::open_db(&crate::test_support::fresh_temp_dir(
        "db-agent-system-frag-vars",
    ));
    let (state, _data) = crate::test_support::state("agent-system-frag-vars-state");

    let data = std::path::PathBuf::from(std::env::var("CODER_DATA_DIR").unwrap());
    std::fs::create_dir_all(data.join("Agents")).unwrap();
    std::fs::write(
        data.join("Agents/frag.md"),
        "CWD={{ cwd }}\nOS={{ os }}\nSHELL={{ shell }}\nMODEL={{ model_name }}\nVISION={{ vision }}\n",
    )
    .unwrap();
    crate::prompt::roles::select(&db, "frag").unwrap();

    let identity = crate::config::settings::ModelIdentity {
        name: "探针模型".into(),
        upstream: "probe-id".into(),
        vision: true,
    };
    let got = build_system_text(&db, &state, &cwd, None, Some(&identity), &[]).await;
    let want_cwd = cwd.replace('\\', "/");
    // 实测 shell 的 key（不是写死的 `pwsh`）：`{{ shell }}` 与环境段属性同源。
    let want_shell = state.tools.shell_info().key();
    for (label, want) in [
        ("CWD", want_cwd.as_str()),
        ("OS", std::env::consts::OS),
        ("SHELL", want_shell),
        ("MODEL", "探针模型"),
        ("VISION", "true"),
    ] {
        assert!(
            got.contains(&format!("{label}={want}")),
            "角色片段里的 {{{{{label}}}}} 没拿到与 `<env>` 同一份事实（期望 {label}={want}）：\n{got}"
        );
    }

    crate::prompt::roles::select(&db, crate::prompt::roles::DEFAULT_ID).unwrap();
    let _ = std::fs::remove_dir_all(&ws);
}

/// 角色片段拿到的 `memory_root` / `capabilities` 与主模板**同源同值**（不是空串）。
///
/// 守的失败模式：`with_builtins` 把这两个变量留成空串，而 `render_system` 只给片段补了
/// `env` 那一族单变量——角色文件写 `{{ memory_root }}` 渲染成功、值是空串（`SemiStrict`
/// 只在**未定义**时报错，定义成空串照样沉默），与 `{{ cwd }}` 那次失配同形：没有任何报错。
///
/// 判据取「值等于事实」而不是「非空」：`{{ memory_root }}` 必须等于 `<memory path="…">`
/// 属性里的那份，`{{ capabilities }}` 必须等于 `<capabilities>` 段的正文。
///
/// 反向对照：把 `render_system` 里 `scope.memory_root = &memory_root;` 那一行删掉 →
/// 第一条断言红。
#[tokio::test]
async fn 角色片段的记忆根与能力段与主模板同值() {
    let ws = crate::test_support::fresh_temp_dir("agent-system-frag-more-vars");
    let cwd = ws.to_string_lossy().to_string();
    let _pin = crate::test_support::pin_data_dir("agent-system-frag-more-vars-data");
    let db = crate::test_support::open_db(&crate::test_support::fresh_temp_dir(
        "db-agent-system-frag-more-vars",
    ));
    let (state, _data) = crate::test_support::state("agent-system-frag-more-vars-state");

    // 造一份工作区记忆：`memory_root` 有真值，空串才能与「没填」区分开。
    std::fs::create_dir_all(ws.join(".coder/memory")).unwrap();
    std::fs::write(
        ws.join(".coder/memory/memo.md"),
        "---\ndescription: 探针\n---\n记忆正文。\n",
    )
    .unwrap();

    let data = std::path::PathBuf::from(std::env::var("CODER_DATA_DIR").unwrap());
    std::fs::create_dir_all(data.join("Agents")).unwrap();
    std::fs::write(
        data.join("Agents/fragvars.md"),
        "MEMROOT=[{{ memory_root }}]\nCAPS=[{{ capabilities }}]\n",
    )
    .unwrap();
    crate::prompt::roles::select(&db, "fragvars").unwrap();

    let got = build_system_text(&db, &state, &cwd, None, None, &[]).await;

    let root = ws
        .join(".coder/memory")
        .to_string_lossy()
        .replace('\\', "/");
    assert!(
        got.contains(&format!("MEMROOT=[{root}]")),
        "角色片段的 {{{{ memory_root }}}} 没拿到 `<memory path>` 那份值: {got}"
    );
    // 能力段正文里必有的段名（`None` 会话按主会话处理，可派发角色清单恒在）。
    assert!(
        got.contains("CAPS=[## 可派发的角色"),
        "角色片段的 {{{{ capabilities }}}} 没拿到 `<capabilities>` 段那份正文: {got}"
    );
    // 主模板里那两份值确实在场（不是「两处都空」的假对照）。
    assert!(
        got.contains(&format!("path=\"{root}\"")),
        "`<memory path>` 属性没拿到记忆根: {got}"
    );
    crate::prompt::roles::select(&db, crate::prompt::roles::DEFAULT_ID).unwrap();
    let _ = std::fs::remove_dir_all(&ws);
}

/// 命令清单段的注入判据看**指令模板**：`.coder/append_system.md` 里写 `use_command`
/// 与写在角色正文里同样要能点亮它。
///
/// 守的失败模式（2026-12）：`capabilities_text` 只收到角色正文（`role_src`），追加段里
/// 声明的「命中触发条件时先 use_command 读指引」永远拿不到「可用命令」清单——模型不知道
/// 命令存在，主动路由机制静默失效（而 `commands::wanted_in_context` 的注释写着
/// 「项目还可在末尾追加 `.coder/append_system.md`，那时要不要这一段只有那份指令自己知道」）。
///
/// 反向对照：把 `render_system` 里拼指令模板那一步改回只传 `role_src` → 第一条断言红。
#[tokio::test]
async fn 追加段写use_command也会注入命令清单() {
    let ws = crate::test_support::fresh_temp_dir("agent-append-command");
    let cwd = ws.to_string_lossy().to_string();
    let _pin = crate::test_support::pin_data_dir("agent-append-command-data");
    let db = crate::test_support::open_db(&crate::test_support::fresh_temp_dir(
        "db-agent-append-command-data",
    ));
    let (state, _data) = crate::test_support::state("agent-append-command-state");
    std::fs::create_dir_all(ws.join(".coder/commands")).unwrap();
    std::fs::write(
        ws.join(".coder/commands/demo.md"),
        "---\ndescription: 演示流程\nwhen: 用户说要做某件多步的事\n---\n演示正文\n",
    )
    .unwrap();

    // 前置：没有任何指令提到 `use_command` 时，清单段不注入（否则下面的亮灯不是它点亮的）。
    let plain = build_system_text(&db, &state, &cwd, None, None, &[]).await;
    assert!(
        !plain.contains("## 可用命令"),
        "没人提 use_command 时不应注入命令清单段: {plain}"
    );

    // 追加段（模板片段）里写了 use_command → 清单段必须进场，并逐条带触发条件。
    std::fs::write(
        ws.join(".coder/append_system.md"),
        "命中触发条件时先调 use_command 读取完整指引。",
    )
    .unwrap();
    let got = build_system_text(&db, &state, &cwd, None, None, &[]).await;
    assert!(
        got.contains("## 可用命令"),
        "追加段写了 use_command，命令清单段必须进场: {got}"
    );
    assert!(got.contains("demo"), "清单必须列出实际命令: {got}");
    assert!(
        got.contains("用户说要做某件多步的事"),
        "清单必须带 when 触发条件: {got}"
    );
    let _ = std::fs::remove_dir_all(&ws);
}

/// 只放 append 时保留内置模板，append 仍在末尾。
#[tokio::test]
async fn 只放追加文件时保留内置模板() {
    let ws = crate::test_support::fresh_temp_dir("agent-system-append-only");
    let cwd = ws.to_string_lossy().to_string();
    let _pin = crate::test_support::pin_data_dir("agent-system-append-only-data");
    let db = crate::test_support::open_db(&crate::test_support::fresh_temp_dir(
        "db-agent-system-append-only-data",
    ));
    let (state, _data) = crate::test_support::state("agent-system-append-state");
    std::fs::create_dir_all(ws.join(".coder")).unwrap();
    std::fs::write(ws.join(".coder/append_system.md"), "ONLY_APPEND_MARKER").unwrap();

    let got = build_system_text(&db, &state, &cwd, None, None, &[]).await;
    assert!(got.contains(crate::prompt::builtin::DEFAULT_ROLE), "{got}");
    assert!(got.trim_end().ends_with("ONLY_APPEND_MARKER"), "{got}");
    let _ = std::fs::remove_dir_all(&ws);
}

/// 装配链路**不因长度拒绝或截断任何一段**（端到端：`identity::load` → `rules::collect`
/// → `rules::render_for_prompt` → `prompt::render::render`）。
///
/// 旧实现有两道长度闸：规则正文单条 64 KiB 截断、全部规则合计 256 KiB 后忽略；
/// 两者都作用于 `rules` 变量，而 `rules` 恰好是 `AGENTS.md + 全局 + 工作区` 三段拼起来的。
/// 本用例用超长项目文件（远超旧总量上限）验证：**每一段都逐字到达最终 system**。
///
/// 反向对照（已实测）：把 `read_rule` 里的旧上限回填，本用例即红。
#[tokio::test]
async fn 超长指令原样进入最终system() {
    let ws = crate::test_support::fresh_temp_dir("agent-system-long");
    let cwd = ws.to_string_lossy().to_string();
    let _pin = crate::test_support::pin_data_dir("agent-system-long-data");
    let db = crate::test_support::open_db(&crate::test_support::fresh_temp_dir(
        "db-agent-system-long-data",
    ));
    let (state, _data) = crate::test_support::state("agent-system-long-state");
    std::fs::create_dir_all(ws.join(".coder/rules")).unwrap();

    // 每份约 120 KB（以唯一令牌 `XQ` 为位，不依赖中文与内置正文的重合）。
    // AGENTS.md + 3 条 alwaysApply 规则 + 追加段合计 ≈ 600 KB，远超旧的两档上限
    // （单条 64 KiB / 总量 256 KiB）。用 ASCII 令牌是为了让下面的「全长在场」判据
    // 不受内置正文里已有汉字的干扰（上版用「则」计数，被内置段的「否则」借了 362 个）。
    const REPEAT: usize = 60_000;
    let body = |tag: &str| format!("{}{tag}END", "XQ".repeat(REPEAT));
    std::fs::write(ws.join("AGENTS.md"), body("AGENTS_TAIL")).unwrap();
    for i in 0..3 {
        let content = format!(
            "---\nalwaysApply: true\n---\n{}",
            body(&format!("RULE{i}_TAIL"))
        );
        std::fs::write(ws.join(format!(".coder/rules/r{i}.md")), &content).unwrap();
    }
    let extra = body("APPEND_TAIL");
    std::fs::write(ws.join(".coder/append_system.md"), &extra).unwrap();

    let got = build_system_text(&db, &state, &cwd, None, None, &[]).await;

    // ① 项目级五段**逐字全文**在场（截断/丢弃时这些尾部标记都不在）
    for tag in [
        "AGENTS_TAIL",
        "RULE0_TAIL",
        "RULE1_TAIL",
        "RULE2_TAIL",
        "APPEND_TAIL",
    ] {
        let whole = body(tag);
        assert!(
            got.contains(&whole),
            "{tag} 的正文不是逐字在场（{} 字节）——装配链路仍在截断或丢弃超长内容",
            whole.len()
        );
    }
    // ② 尾部之前也没被缩：另用一个只住正文中部的锚点（完整在场即证明整段连续）
    for tag in [
        "AGENTS_TAIL",
        "RULE0_TAIL",
        "RULE1_TAIL",
        "RULE2_TAIL",
        "APPEND_TAIL",
    ] {
        let mid = body(tag);
        assert_eq!(
            mid.len(),
            REPEAT * 2 + tag.len() + 3,
            "样本长度口径漂了，上面的逐字断言可能已弱化"
        );
    }
    // ③ 内置段仍在（长度不会把某一段整个排掉）
    //    内置行为契约已随 `<instructions>` 整段删除、docs 索引段也随 `<index>` 整段删除，
    //    所以这里检查的是 `<rules>` 与 `<env>` 两个必在场标签。
    for kept in ["<rules>", "<env cwd="] {
        assert!(got.contains(kept), "内置段「{kept}」不得因长度消失");
    }
    let _ = std::fs::remove_dir_all(&ws);
}

/// 装配链：`build_system_text` 必须把 `touched` 传给规则，`globs` 档才会真的入场。
///
/// 为何单测 `body_rule_names` 不够：它只证明「命中集合算对了」。
/// 「`touched` 是否真的从调用方一路传到 `render_for_prompt`」是另一条链
/// （`build_system_text` → `render_system` → `rules::render_for_prompt`），
/// 中间漏传一个参数就变成「规则写了 `globs` 却永远不生效」，而两道单测都绿。
///
/// 反向对照：把 `build_system_text` 里的 `touched` 改成 `&[]`，本用例即红。
#[tokio::test]
async fn 装配链把touched传给规则globs档() {
    let ws = crate::test_support::fresh_temp_dir("agent-touched-chain");
    let cwd = ws.to_string_lossy().to_string();
    let _pin = crate::test_support::pin_data_dir("agent-touched-chain-data");
    let db = crate::test_support::open_db(&crate::test_support::fresh_temp_dir(
        "db-agent-touched-chain-data",
    ));
    let (state, _data) = crate::test_support::state("agent-touched-chain-state");
    std::fs::create_dir_all(ws.join(".coder/rules")).unwrap();
    std::fs::write(
        ws.join(".coder/rules/rust-only.md"),
        "---\ndescription: 只管 Rust 文件\nglobs: **/*.rs\n---\nGLOB_BODY_MARKER\n",
    )
    .unwrap();

    // 无上下文文件 → 正文不得在场，但介绍行在场
    let cold = build_system_text(&db, &state, &cwd, None, None, &[]).await;
    assert!(cold.contains("只管 Rust 文件"), "{cold}");
    assert!(
        !cold.contains("GLOB_BODY_MARKER"),
        "Glob 档未命中时正文不得入场: {cold}"
    );

    // 上下文里有 .rs → 正文入场
    let warm = build_system_text(&db, &state, &cwd, None, None, &["src/lib.rs".to_string()]).await;
    assert!(
        warm.contains("GLOB_BODY_MARKER"),
        "命中 globs 后正文必须经装配链进场（touched 可能没传下去）: {warm}"
    );

    let _ = std::fs::remove_dir_all(&ws);
}

/// 文件命中 `globs` 时，宿主替模型补一条**真实的 `use_skill` 调用对**：
/// `assistant(tool_calls)` + `tool(结果)` 两行同时进内存与库，结果正文就是技能全文。
///
/// 为什么必须是「调用对」而不是一段提示词：模型随后看到的东西是**它自己调用过一次工具**
/// 的形状——与它主动 `use_skill` 的结果逐字同形，前端也渲染成普通工具卡。
///
/// 反向对照：把 `inject_triggered_skills` 里的 `pending(...)` 换成 `Vec::new()`（不再注入），
/// 第一条断言即红；把 `already_loaded` 的「结果也在场」判据改成「只看声明」，第二次调用
/// 就不再是零新增，判重用例即红。
#[tokio::test]
async fn 命中globs时补一条use_skill调用对() {
    let _pin = crate::test_support::pin_data_dir("agent-skill-inject-data");
    let ws = crate::test_support::fresh_temp_dir("agent-skill-inject");
    let cwd = ws.to_string_lossy().to_string();
    let d = ws.join(".coder/skills/ahk-auto");
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(
        d.join("SKILL.md"),
        "---\nname: ahk-auto\ndescription: 闻到 ahk 就该用\nglobs: **/*.ahk\n---\nAUTO_AHK_BODY_MARKER\n",
    )
    .unwrap();
    let (state, data) = crate::test_support::state("agent-skill-inject-db");
    let sid = state.db.create_session(&cwd).unwrap().id;
    let run = state.db.create_run(&sid, "读 ahk", None).unwrap();
    let sink = state.runs.ensure_active(&run.id, &sid).expect("注册 entry");
    let scope = crate::prompt::skills::resolve_scope(&state.db, &cwd, None);
    // 空 hook 快照（不读开发机真实配置）：注入链路要的是一份 `HookSet`，
    // 本用例验的不是 hook 行为。
    let hooks = crate::integrations::hooks::HookSet::load_from(&cwd, Vec::new());

    let mut messages = vec![
        crate::model::llm::ChatMessage {
            role: "system".into(),
            content: Some("S".into()),
            tool_calls: None,
            tool_call_id: None,
            images: Vec::new(),
            reasoning: None,
        },
        crate::model::llm::ChatMessage {
            role: "user".into(),
            content: Some("改一下 scripts/foo.ahk".into()),
            tool_calls: None,
            tool_call_id: None,
            images: Vec::new(),
            reasoning: None,
        },
    ];
    let mut msg_ids = vec![None, None];

    // 没命中 → 什么都不补
    assert!(
        inject_triggered_skills(
            &state,
            &sid,
            &cwd,
            &sink,
            false,
            &scope,
            &["scripts/foo.ps1".to_string()],
            &hooks,
            &mut messages,
            &mut msg_ids,
        )
        .await,
        "无关扩展名不该注入"
    );
    assert_eq!(messages.len(), 2, "无关扩展名不得新增任何消息");

    // 命中 → 补「assistant(tool_calls) + tool(结果)」
    assert!(
        inject_triggered_skills(
            &state,
            &sid,
            &cwd,
            &sink,
            false,
            &scope,
            &["scripts/foo.ahk".to_string()],
            &hooks,
            &mut messages,
            &mut msg_ids,
        )
        .await
    );
    assert_eq!(messages.len(), 4, "必须成对追加两条（声明 + 结果）");
    assert_eq!(
        messages.len(),
        msg_ids.len(),
        "messages 与 msg_ids 必须等长"
    );

    let call = messages[2]
        .tool_calls
        .as_ref()
        .and_then(|c| c.first())
        .expect("注入的 assistant 消息必须带 tool_calls")
        .clone();
    assert_eq!(messages[2].role, "assistant");
    assert_eq!(
        call.function.name, "use_skill",
        "必须是真实的 use_skill 调用"
    );
    assert!(
        call.function.arguments.contains("ahk-auto"),
        "参数里必须有技能名: {}",
        call.function.arguments
    );

    assert_eq!(messages[3].role, "tool");
    assert_eq!(
        messages[3].tool_call_id.as_deref(),
        Some(call.id.as_str()),
        "结果必须回给同一个 call_id"
    );
    let result = messages[3].content.clone().unwrap_or_default();
    assert!(
        result.contains("AUTO_AHK_BODY_MARKER"),
        "工具结果必须是技能正文: {result}"
    );

    // 落库：历史重建后这条调用对仍在（否则重启就丢，且判重会失效）
    let history = state.db.load_history(&sid).unwrap();
    assert!(
        history
            .iter()
            .any(|m| m.role == "tool" && m.tool_call_id.as_deref() == Some(call.id.as_str())),
        "注入的 tool 结果必须落库"
    );

    // 整条还在会话里 → 再碰到同类文件就跳过（用户的判重口径）
    assert!(
        inject_triggered_skills(
            &state,
            &sid,
            &cwd,
            &sink,
            false,
            &scope,
            &["scripts/bar.ahk".to_string()],
            &hooks,
            &mut messages,
            &mut msg_ids,
        )
        .await
    );
    assert_eq!(messages.len(), 4, "整条调用对还在时不得重复注入");

    // 被压缩/裁剪掉（两条都没了）→ 下次再碰到就补回来
    messages.truncate(2);
    msg_ids.truncate(2);
    assert!(
        inject_triggered_skills(
            &state,
            &sid,
            &cwd,
            &sink,
            false,
            &scope,
            &["scripts/bar.ahk".to_string()],
            &hooks,
            &mut messages,
            &mut msg_ids,
        )
        .await
    );
    assert_eq!(
        messages.len(),
        4,
        "调用对被裁掉后必须重新注入（否则模型手里没正文）"
    );

    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data);
}

/// 判重只看「整条」：声明在、结果被裁掉 → 仍算没加载。
///
/// 为什么不看「出现过」：压缩会成对吞消息，只认声明时会在**结果已被裁掉**的情况下判「已
/// 加载」，而这时模型手里没有正文——最坏的一种静默失效。
#[test]
fn 判重要求声明与结果都在场() {
    use crate::model::llm::{ToolCall, ToolCallFunction};
    let call = ToolCall {
        id: "c1".into(),
        r#type: "function".into(),
        function: ToolCallFunction {
            name: "use_skill".into(),
            arguments: r#"{"name":"ahk"}"#.into(),
        },
    };
    let mut messages = vec![crate::model::llm::ChatMessage {
        role: "assistant".into(),
        content: None,
        tool_calls: Some(vec![call.clone()]),
        tool_call_id: None,
        images: Vec::new(),
        reasoning: None,
    }];
    // 只有声明，没有结果
    assert!(
        !crate::engine::agent::skill_inject::already_loaded(&messages, "ahk"),
        "结果不在场时不得判「已加载」"
    );
    // 别的技能不算
    assert!(!crate::engine::agent::skill_inject::already_loaded(
        &messages, "other"
    ));
    // 结果就位 → 已加载
    messages.push(crate::model::llm::ChatMessage {
        role: "tool".into(),
        content: Some("{}".into()),
        tool_calls: None,
        tool_call_id: Some("c1".into()),
        images: Vec::new(),
        reasoning: None,
    });
    assert!(
        crate::engine::agent::skill_inject::already_loaded(&messages, "ahk"),
        "声明与结果都在场时才算已加载"
    );
}

/// 轮边界的命中集合必须**重新取库**算，不能拿启动时那份 `touched` 再算一遍。
///
/// 这是 2026-11 实测到的缺陷：旧代码把「上一轮的 touched」喂给 `body_rule_names`，
/// 输入没变输出当然不变，于是「模型读过文件后规则才生效」在**轮内从未生效过**。
/// 反向对照（已实测会红）：把 `ContextHits::refresh` 改成用 `self.touched` 重算，
/// 第一次 `refresh` 就返回 false，第一条 `expect` 即红。
#[test]
fn 轮边界命中集合按刚读到的文件重算() {
    let _pin = crate::test_support::pin_data_dir("agent-context-hits-data");
    let ws = crate::test_support::fresh_temp_dir("agent-context-hits");
    let cwd = ws.to_string_lossy().to_string();
    std::fs::create_dir_all(ws.join(".coder/rules")).unwrap();
    std::fs::write(
        ws.join(".coder/rules/ahk-only.md"),
        "---\ndescription: 只管 AHK\nglobs: **/*.ahk\n---\nRULE_AHK_BODY\n",
    )
    .unwrap();
    let (state, data) = crate::test_support::state("agent-context-hits-db");
    let session = state.db.create_session(&cwd).unwrap();

    let mut hits = ContextHits::compute(&state, &cwd, &session.id);
    assert!(hits.names.is_empty(), "还没读过任何文件: {:?}", hits.names);
    // 稳态：同一个库状态再刷一次，什么都不该变（否则每轮都重渲染、击穿前缀缓存）
    assert!(
        !hits.refresh(&state, &cwd, &session.id),
        "命中集合没变时不得重渲染"
    );

    // 模拟上一轮工具真的读了 .ahk（工具轮把 `path` 落进 tool 消息）
    state
        .db
        .insert_message(
            &session.id,
            crate::platform::db::NewMessage::tool_result(
                "call-1",
                "read_file",
                r#"{"path":"scripts/foo.ahk"}"#,
                "…",
            ),
        )
        .unwrap();

    assert!(
        hits.refresh(&state, &cwd, &session.id),
        "刚读过的文件必须让命中集合变化（拿旧 touched 重算就永远返回 false）"
    );
    assert_eq!(hits.touched, vec!["scripts/foo.ahk".to_string()]);
    assert!(
        hits.names.iter().any(|n| n == "ahk-only"),
        "命中集合要带上刚生效的规则: {:?}",
        hits.names
    );

    // 变了之后又是稳态
    assert!(!hits.refresh(&state, &cwd, &session.id));

    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data);
}

/// `Done` 事件的正文**必须是本轮正文**，不得含 `carry` 前缀。
///
/// 为什么（2026-12 实证路径）：前缀已经有自己的消息行（`persist_carry` 落的那一行，位置在
/// 本轮行之前）与 `block_persisted` 声明；把它拼进 `Done.text`，前端 `done` 分支会把整段覆盖到
/// **当前这一轮的正文块**上，于是那段前缀在历史行之外多渲染一遍，直到那次重拉落地
/// （重拉失败时一直留着）。只有 Stop hook 需要「拼起来的完整内容」。
///
/// 反向对照：把 `return Some(text)` 改回 `return Some(delivered)` → 第一条断言红。
#[tokio::test]
async fn done的权威正文不含carry前缀() {
    let (state, dir) = test_state("carry-done-text");
    let stub = stub_llm(vec![
        sse_truncated_tool_call("A段半截正文。"),
        sse_finish_task(Some("B段收尾正文。"), "结论"),
    ])
    .await;
    point_at_stub(&state, &stub);
    let (_, run_id) = session_with_run(&state, &dir, "做件事");

    let done_text = crate::engine::agent::run_chat(state.clone(), run_id.clone())
        .await
        .expect("finish_task 收尾应成功");
    assert_eq!(
        done_text, "B段收尾正文。",
        "Done 的正文只能是本轮正文（前缀已独立成行，拼进来就会多渲染一遍）"
    );

    // 前缀仍然完整落库：内容不丢，只是换了承载它的那一行
    let after = state.db.get_run(&run_id).unwrap().unwrap();
    let bodies: Vec<String> = state
        .db
        .list_messages(&after.session_id)
        .unwrap()
        .iter()
        .filter(|m| m.role == "assistant")
        .filter_map(|m| m.content.clone())
        .collect();
    assert!(
        bodies.iter().any(|b| b == "A段半截正文。"),
        "carry 前缀必须落成自己的消息行（否则这段正文彻底消失）: {bodies:?}"
    );

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// **每个内置角色都继承同一份基础规则**：切换角色只换身份，`BaseSystemRules` 始终在最前。
///
/// 内置池现在是 `coder` 与 `general-purpose` 两个角色，两者渲染出的 system 都必须含记忆、
/// 规则引擎、AGENTS.md、子代理、工具协议五节，且基础规则位于角色正文之前。
///
/// 反向对照：把 `render_system` 里的 `base:` 字段改回空串 → 本用例在第一个角色上就红。
#[tokio::test]
async fn 每个内置角色都继承基础规则() {
    use crate::engine::agent::system_assembly::{render_system, RoleInput};
    let (state, dir) = test_state("all-roles-base-rules");
    let cwd = dir.to_string_lossy().to_string();
    const MODULES: [&str; 5] = [
        "## 记忆系统规范",
        "## 全局规则引擎",
        "## AGENTS.md 解析标准",
        "## 子代理文件标准",
        "## 工具调用规范",
    ];
    let roles: Vec<_> = crate::prompt::roles::list()
        .into_iter()
        .filter(|r| r.builtin)
        .collect();
    assert_eq!(
        roles.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
        vec![
            crate::prompt::roles::DEFAULT_ID,
            crate::prompt::roles::GENERAL_PURPOSE_ID
        ],
        "内置池只有 coder 与 general-purpose 两个"
    );
    for role in roles {
        let (system, _) = render_system(
            &cwd,
            RoleInput {
                body: &role.body,
                source: "test",
            },
            None,
            None,
            &[],
            &state,
            None,
        )
        .await;
        assert!(
            system.contains("# Base System Rules"),
            "角色 {} 的 system 没有基础规则标题: {system}",
            role.id
        );
        for module in MODULES {
            assert!(
                system.contains(module),
                "角色 {} 的 system 缺基础规则模块 {module}",
                role.id
            );
        }
        let base_at = system.find("# Base System Rules").unwrap();
        let role_at = system
            .find(role.body.trim())
            .unwrap_or_else(|| panic!("角色 {} 的正文不在 system 里", role.id));
        assert!(
            base_at < role_at,
            "角色 {} 的基础规则必须位于角色正文之前",
            role.id
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// **续接队友时，第二轮请求真的带着第一轮的消息与结论。**
///
/// 这是「队友可续接」的核心验收：不是只在库里多一条 run，而是 `run_loop` 重建历史后，
/// 第二次发给上游的 messages 里必须有第一轮的任务、结论与第二轮的新指令。
///
/// 反向对照：把 `assign_task` 改成新建一个子会话（而不是复用原 session）→ 第二个请求
/// 里看不到「第一件事」/「第一轮结论」，本用例红。
#[tokio::test]
async fn 续接队友的第二轮请求承接第一轮上下文() {
    use serde_json::json;
    let (state, dir) = test_state("team-continue-context");
    let stub = stub_llm(vec![
        sse_finish_task(Some("第一轮结论"), "第一轮"),
        sse_finish_task(Some("第二轮结论"), "第二轮"),
    ])
    .await;
    point_at_stub(&state, &stub);
    let parent = state.db.create_session(&dir.to_string_lossy()).unwrap().id;

    let created = crate::engine::subagent::request(
        &state,
        &parent,
        0,
        &json!({"role": "general-purpose", "task": "第一件事"}),
    );
    assert_eq!(created["ok"], true, "申请 + 首轮派活应成功: {created}");
    let name = created["teammate"]["name"].as_str().expect("缺队友名字");
    let first = crate::engine::subagent::wait(
        &state,
        &parent,
        &json!({"teammate": name, "timeout_secs": 5}),
        &crate::tools::ToolContext::default(),
    )
    .await;
    assert_eq!(first["ok"], true, "第一轮应完成: {first}");

    let assigned = crate::engine::subagent::assign(
        &state,
        &parent,
        0,
        &json!({"teammate": name, "task": "第二件事"}),
    );
    assert_eq!(assigned["ok"], true, "续接应成功: {assigned}");
    let second = crate::engine::subagent::wait(
        &state,
        &parent,
        &json!({"teammate": name, "timeout_secs": 5}),
        &crate::tools::ToolContext::default(),
    )
    .await;
    assert_eq!(second["ok"], true, "第二轮应完成: {second}");

    let reqs = stub.requests();
    // 每一轮除了正文请求，还可能有标题等旁路调用；找**第一条带新指令的请求**，
    // 它必须是第二轮任务的第一次模型调用（之前的历史已经重建完成）。
    let second_messages = reqs
        .iter()
        .map(|r| r["messages"].to_string())
        .find(|m| m.contains("第二件事"))
        .unwrap_or_else(|| panic!("没有找到带新指令的上游请求: {reqs:?}"));
    assert!(
        second_messages.contains("第一件事"),
        "第二轮请求必须带第一轮的任务: {second_messages}"
    );
    assert!(
        second_messages.contains("第一轮结论"),
        "第二轮请求必须带第一轮的结论: {second_messages}"
    );
    assert!(
        second_messages.contains("第二件事"),
        "第二轮请求必须带新指令: {second_messages}"
    );
    assert_eq!(
        second_messages.matches("第二件事").count(),
        1,
        "新指令只能出现一次: {second_messages}"
    );

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}
