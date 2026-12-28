//! 上下文装配（build_context / 会话上下文裁剪 / 图片）的用例。
//!
//! 由 `polish/tests.rs` 按关心点切分而来（只搬位置，断言一行未改）；共用夹具在父模块 `mod.rs`。

use super::*;

/// 上下文必须带上工作区里的 `AGENTS.md` 与规则正文——否则「优化器看到的约束」与
/// 「真跑时看到的约束」不一致，改写出来的指令会违反本项目纪律。
#[test]
fn 上下文包含工作区规则与记忆索引() {
    let (state, dir) = mk_state("polish-ctx");
    let cwd = dir.to_string_lossy().to_string();
    std::fs::write(dir.join("AGENTS.md"), "本仓禁止使用 GIT_INDEX_FILE").unwrap();
    std::fs::create_dir_all(dir.join(".coder/rules")).unwrap();
    std::fs::write(
        dir.join(".coder/rules/x.md"),
        "---\nalwaysApply: true\n---\n提交信息用祈使语气",
    )
    .unwrap();
    std::fs::create_dir_all(dir.join(".coder/memory")).unwrap();
    std::fs::write(
        dir.join(".coder/memory/facts.md"),
        "---\ndescription: 一条记忆\n---\n正文\n",
    )
    .unwrap();
    let sid = state.db.create_session(&cwd).unwrap().id;

    let ctx = build_context(&cwd, &state, &sid, "把 A 改成 B").text;
    assert!(
        ctx.contains("GIT_INDEX_FILE"),
        "AGENTS.md 必须在上下文里: {ctx}"
    );
    assert!(ctx.contains("提交信息用祈使语气"), "规则正文必须在: {ctx}");
    assert!(ctx.contains("一条记忆"), "记忆索引必须在: {ctx}");
    assert!(ctx.contains("## 工作区"), "要说明是哪个工作区: {ctx}");
}

/// 空会话 / 空工作区：不带「最近的对话」段，也不该出现空标题。
#[test]
fn 空会话不产生空的最近对话段() {
    let (state, dir) = mk_state("polish-ctx-empty");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;
    let ctx = build_context(&cwd, &state, &sid, "把 A 改成 B").text;
    assert!(!ctx.contains("最近的对话"), "没有历史时不得留空段: {ctx}");
}

/// 最近对话只取 user / assistant 正文，且**跳过**首轮上下文段（技能/MCP 清单）。
#[test]
fn 最近对话只取正文且跳过上下文段() {
    let (state, dir) = mk_state("polish-ctx-recent");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;
    state
        .db
        .insert_context_message(&sid, "## 可用技能\n- 一堆清单")
        .unwrap();
    state
        .db
        .insert_message(
            &sid,
            crate::platform::db::NewMessage::user("把 lib.rs 拆一下"),
        )
        .unwrap();
    state
        .db
        .insert_message(
            &sid,
            crate::platform::db::NewMessage::assistant("好的，我先看依赖"),
        )
        .unwrap();

    let ctx = build_context(&cwd, &state, &sid, "把 A 改成 B").text;
    assert!(ctx.contains("把 lib.rs 拆一下"), "用户原话要在: {ctx}");
    assert!(ctx.contains("好的，我先看依赖"), "助手回应要在: {ctx}");
    assert!(
        !ctx.contains("一堆清单"),
        "首轮上下文段不是人说的话，不得混进最近对话: {ctx}"
    );
}

/// **新开会话与会话中拼的东西不同**：新会话不能把历史塞进去，会话中必须带上最近几轮。
///
/// 反向对照：把 `build_context` 里的 `session_ctx` 删掉（永远只给新会话那四段）→
/// 本用例第 ② 段红（会话中就看不到「之前聊过的事」了）。
#[test]
fn 新会话不带历史而会话中只取最近几轮() {
    // 必须钉住 `CODER_DATA_DIR`：`rules::collect` 会读全局层 `<数据目录>/rules/*.md`，
    // 本机那个目录里确实有规则——不钉住时下面的 `!c.substantive` 测到的是「这台机器的配置」。
    let _pin = crate::test_support::pin_data_dir("polish-scene");
    let (state, dir) = mk_state("polish-scene");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;

    // ① 新会话：没有历史→场景是 New，且没有会话上下文 / 原始指令段以外的对话段
    let c = build_context(&cwd, &state, &sid, "把 A 改成 B");
    assert_eq!(c.scene, Scene::New, "没有历史时必须判成新会话");
    assert!(
        !c.text.contains("## 会话上下文"),
        "新会话不得带会话上下文: {}",
        c.text
    );
    assert!(
        c.text.contains("## 用户原始指令") && c.text.contains("把 A 改成 B"),
        "原始指令必须在上下文里: {}",
        c.text
    );
    assert!(
        !c.substantive,
        "只有工作区路径 + 原始指令时不算实质上下文（否则 `has_context` 恒为 true）"
    );

    // ② 会话中：写入**超过** RECENT_TURNS 轮的历史，最后取到的只有最近几轮
    for i in 0..(RECENT_TURNS + 3) {
        state
            .db
            .insert_message(
                &sid,
                crate::platform::db::NewMessage::user(&format!("第{i}轮要求")),
            )
            .unwrap();
        state
            .db
            .insert_message(
                &sid,
                crate::platform::db::NewMessage::assistant(&format!("第{i}轮回应")),
            )
            .unwrap();
    }
    let c = build_context(&cwd, &state, &sid, "接着说");
    assert_eq!(c.scene, Scene::InSession, "有历史时必须判成会话中");
    assert!(c.substantive, "有历史时是实质上下文");
    let last = RECENT_TURNS + 3 - 1;
    assert!(
        c.text.contains(&format!("第{last}轮要求")),
        "最新的那轮必须在: {}",
        c.text
    );
    assert!(
        !c.text.contains("第0轮要求"),
        "超出 RECENT_TURNS 的早期轮次必须被裁掉（不整段塞历史）: {}",
        c.text
    );
}

/// 会话上下文只收三类东西：用户输入、提问决策（`ask_user_question`）、结论（`finish_task`）。
///
/// 工具结果（读文件 / 跑命令）**一个都不进**：它们体积最大、对「改写这句话」零信息量，
/// 而把整段历史塞进来会让最近几轮反而看不见。
///
/// 反向对照：把 `ContextRow::as_context_item` 的 `"tool"` 分支改成「所有工具都收」→
/// 本用例中「读文件内容不得出现」那条红。
#[test]
fn 会话上下文只收用户输入提问决策与结论() {
    const ASK_ARGS: &str = r#"{"questions":[{"question":"用哪个方案？","header":"方案","options":[{"label":"A","description":"甲"}]}]}"#;
    const FINISH_ARGS: &str = r#"{"blocks":[{"t":"text","v":"登录跳转已修好"}]}"#;
    let (state, dir) = mk_state("polish-scene-items");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;

    state
        .db
        .insert_message(
            &sid,
            crate::platform::db::NewMessage::user("把登录页改一下"),
        )
        .unwrap();
    // 一个普通工具结果：绝不该进上下文
    state
        .db
        .insert_message(
            &sid,
            crate::platform::db::NewMessage {
                role: "tool",
                tool_call_id: Some("c1"),
                tool_name: Some("read_file"),
                tool_args: Some(r#"{"path":"src/login.ts"}"#),
                tool_result: Some("这是一大段文件内容不该进上下文"),
                ..crate::platform::db::NewMessage::user("")
            },
        )
        .unwrap();
    // 提问 + 用户选择
    state
        .db
        .insert_message(
            &sid,
            crate::platform::db::NewMessage {
                role: "tool",
                tool_call_id: Some("c2"),
                tool_name: Some(crate::engine::ask::TOOL_NAME),
                tool_args: Some(ASK_ARGS),
                tool_result: Some("用户已回答你的提问：\n- \"用哪个方案？\" = \"A\""),
                ..crate::platform::db::NewMessage::user("")
            },
        )
        .unwrap();
    // 上一轮结论
    state
        .db
        .insert_message(
            &sid,
            crate::platform::db::NewMessage {
                role: "tool",
                tool_call_id: Some("c3"),
                tool_name: Some(crate::engine::finish::TOOL_NAME),
                tool_args: Some(FINISH_ARGS),
                tool_result: Some("{\"ok\":true}"),
                ..crate::platform::db::NewMessage::user("")
            },
        )
        .unwrap();

    let c = build_context(&cwd, &state, &sid, "那接着把测试补上");
    assert!(
        c.text.contains("把登录页改一下"),
        "用户输入必须在: {}",
        c.text
    );
    assert!(
        c.text.contains("用哪个方案？") && c.text.contains("提问与决策"),
        "提问与用户的决策必须在（改写器必须知道已定过的取舍）: {}",
        c.text
    );
    assert!(
        c.text.contains("登录跳转已修好"),
        "上一轮交付的内容必须在: {}",
        c.text
    );
    assert!(
        !c.text.contains("这是一大段文件内容不该进上下文"),
        "普通工具结果不得进会话上下文: {}",
        c.text
    );
}

/// 会话上下文**超预算时保住最新的几轮**，而不是最旧的（与旧 `render_recent` 同一条原理）。
///
/// 反向对照：把 `render_session_context` 里的倒着累加改成先拼后截 → 本用例第 ② 条红。
#[test]
fn 会话上下文超预算时保住最新的几轮() {
    let (state, dir) = mk_state("polish-scene-budget");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;
    // 每轮都写满 `PER_ITEM_CHARS`，3 轮就能把 4000 字符预算吃光。
    // **必须远超 `RECENT_TURNS`**：预算挤爆与「轮数上限」是两条不同的裁剪路径，
    // 只用 3 轮时先命中的是后者（怎么排都只剩 3 条），测不到「超预算时保最新」这件事。
    for i in 0..(RECENT_TURNS + 2) {
        let body = format!("第{i}轮开头|{}|尾巴", "填".repeat(PER_ITEM_CHARS));
        state
            .db
            .insert_message(&sid, crate::platform::db::NewMessage::user(&body))
            .unwrap();
    }
    let out = render_session_context(&state, &sid);
    assert!(
        out.chars().count() <= MAX_SESSION_CONTEXT_CHARS,
        "不得超预算: {} 字符",
        out.chars().count()
    );
    assert!(
        out.contains(&format!("第{}轮开头", RECENT_TURNS + 1)),
        "最新那轮必须在（否则改写器拿旧意图改当前这句话）: {out}"
    );
    assert!(
        !out.contains("第0轮开头"),
        "最旧那轮该被挤出去（预算优先给最近的对话）: {out}"
    );
}

/// 空会话时 `render_session_context` 返回空串（不是「一条空行」那种假数据）。
#[test]
fn 会话上下文对空会话返回空串() {
    let (state, dir) = mk_state("polish-context-empty");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;
    assert!(render_session_context(&state, &sid).is_empty());
}

/// **图片也要交给模型**（操作者要求）：草稿里的图与历史里的图都进 `image_url` 块。
///
/// 三条判据，每一条都对应一个具体错误实现：
/// ① 模型**支持视觉**时，请求体的 user 消息必须是数组，且带 `image_url` 块（否则模型只看得到
///    「按这个改」而不知道「这个」是什么）；
/// ② 模型**不支持视觉**时**一张都不发**（`image_url` 对它是 400，而改写是一次点击动作，
///    与其让上游报错不如不发）；
/// ③ 总数有上限（[`MAX_CONTEXT_IMAGES`]）：图像块直接计入请求体积，不当兜底会失控。
///
/// 反向对照：把 `prepare` 里的 `images:` 改成 `Vec::new()` → 第 ① 条红。
#[tokio::test]
async fn 图片随草稿一起交给模型() {
    let (state, dir) = mk_state("polish-images");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;
    let (base, bodies) = stub_gateway(StubMode::Tool, 0).await;
    let mut cfg = crate::config::settings::ModelCfg {
        name: "stub".into(),
        base_url: base.clone(),
        api_key: "k".into(),
        model: "deepseek-v4".into(),
        vision: true,
        ..crate::config::settings::ModelCfg::default()
    };
    crate::config::settings::save_models(&state.db, &[cfg.clone()], "stub").unwrap();

    let img = crate::model::llm::ImagePart {
        mime: "image/png".into(),
        data: "aGVsbG8=".into(),
    };
    let many: Vec<crate::model::llm::ImagePart> =
        (0..(MAX_CONTEXT_IMAGES + 3)).map(|_| img.clone()).collect();
    optimize_with_images(&state, &sid, "按这个截图改登录页", &many)
        .await
        .unwrap();

    // 断言完立刻取完 / 丢锁：下面还要再 await 一次桩网关，持锁跨 await 会让 clippy 报错
    // （而它报得对：真实代码里持锁跨 await 会顶住整个进程的 DB 操作）。
    let (part_count, img_count, first_url) = {
        let sent = bodies.lock().unwrap();
        let user = sent[0]["messages"]
            .as_array()
            .and_then(|a| a.iter().rev().find(|m| m["role"] == "user"))
            .expect("必须有 user 消息");
        let parts = user["content"]
            .as_array()
            .expect("带图时 content 必须是块数组");
        let imgs: Vec<&serde_json::Value> =
            parts.iter().filter(|p| p["type"] == "image_url").collect();
        assert!(!imgs.is_empty(), "图必须发过去: {user}");
        (
            parts.len(),
            imgs.len(),
            imgs[0]["image_url"]["url"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
        )
    };
    assert_eq!(
        img_count, MAX_CONTEXT_IMAGES,
        "总数必须受 MAX_CONTEXT_IMAGES 封顶（图像块直接计入请求体积）"
    );
    assert!(part_count > img_count, "文本块也必须在（不能只剩图）");
    assert!(
        first_url.starts_with("data:image/png;base64,"),
        "必须是 data URL（否则上游收不到图）: {first_url}"
    );
    // ② 模型不支持视觉：一张都不发
    let (base2, bodies2) = stub_gateway(StubMode::Tool, 0).await;
    cfg.base_url = base2;
    cfg.vision = false;
    crate::config::settings::save_models(&state.db, &[cfg], "stub").unwrap();
    optimize_with_images(&state, &sid, "接着改", &many)
        .await
        .unwrap();
    let sent2 = bodies2.lock().unwrap();
    let user2 = sent2[0]["messages"]
        .as_array()
        .and_then(|a| a.iter().rev().find(|m| m["role"] == "user"))
        .unwrap();
    assert!(
        !serde_json::to_string(user2)
            .unwrap_or_default()
            .contains("image_url"),
        "不支持视觉的模型一张图都不得收到（那会让上游 400）: {user2}"
    );
}

/// 只有图片也能点「优化」：草稿一个字没写、只拖了一张图，是正常的一次点击。
///
/// 反向对照：把 `prepare` 的判据改回 `raw.is_empty()` → 本用例红（报「指令为空」）。
#[test]
fn 只有图片时也允许优化() {
    let (state, dir) = mk_state("polish-image-only");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;
    point_model_at(&state, "http://127.0.0.1:1/v1", "deepseek-v4");

    let img = crate::model::llm::ImagePart {
        mime: "image/png".into(),
        data: "aGVsbG8=".into(),
    };
    prepare(&state, &sid, "", &[img]).expect("只有图片时不得报「指令为空」");
    assert!(
        prepare(&state, &sid, "  ", &[]).is_err(),
        "连图带字都没有时仍然要拒（那是一次空点击）"
    );
}
