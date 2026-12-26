//! `tokens` 的用例：配置解析、虚拟标识的稳定派生、双向替换、兜底清洗，以及**工具漏斗**上的
//! 端到端行为（读文件 / 写文件 / 跑命令 / 检索）。
//!
//! 全部用例都做了反向对照：删掉对应的替换 / 还原调用，它们都会因为「真实 token 出现在结果里」
//! 或「磁盘上没有真实 token」而变红。逐条写在各用例的文档注释里。
//!
//! 数据目录一律经 `pin_config_at` **线程局部**注入：`crate::security::tokens::load` 走
//! `paths::data_dir()`，而那是**进程级** `CODER_DATA_DIR`——用例若改它，同进程里其它读
//! data_dir 的用例会在窗口期内读到本用例的临时目录（实测会让 `tools::limit` 与
//! `ahk_lsp::assets` 的用例间歇性红）。线程局部注入只影响调用它的那条用例。

use super::*;

const PREFIX: &str = "github-pat";
const DISPLAY: &str = "我的个人github token";
/// 形如 GitHub PAT 的真实值（本仓任何地方都不许出现它）。
const REAL: &str = "ghp_9f3ab2c7d1e4f5a6b7c8d9e0f1a2b3c4d5e6";

fn entry() -> TokenEntry {
    TokenEntry {
        prefix: PREFIX.to_string(),
        display: DISPLAY.to_string(),
        real: REAL.to_string(),
    }
}

/// 往数据目录写一份单条配置。
fn write_config(dir: &std::path::Path) {
    std::fs::write(
        dir.join(CONFIG_FILE),
        format!("{PREFIX}|{DISPLAY}|{REAL}\n"),
    )
    .expect("写 token 配置失败");
}

/// 造一对「工作区 + 已钉住的数据目录」，调用方负责清理。
struct Fixture {
    ws: std::path::PathBuf,
    data: std::path::PathBuf,
}

fn fixture(tag: &str) -> Fixture {
    let ws = crate::test_support::fresh_temp_dir(&format!("{tag}-ws"));
    let data = crate::test_support::fresh_temp_dir(&format!("{tag}-data"));
    write_config(&data);
    Fixture { ws, data }
}

impl Fixture {
    fn pin(&self) -> super::ConfigPin {
        pin_config_at(self.data.join(CONFIG_FILE))
    }

    fn tools(&self) -> (crate::tools::BuiltinTools, crate::tools::ToolContext) {
        (
            crate::tools::BuiltinTools::new(),
            crate::tools::ToolContext::new(&self.ws, false),
        )
    }

    fn cleanup(&self) {
        let _ = std::fs::remove_dir_all(&self.ws);
        let _ = std::fs::remove_dir_all(&self.data);
    }
}

// ---------------------------------------------------------------------------
// 配置解析
// ---------------------------------------------------------------------------

/// 守的失败模式：坏行被**静默**当成「没配」，或者反过来——一行写错就让整份配置作废。
///
/// 反向对照：把 `parse` 里的 `parts.len() != 3` 判断删掉（缺段/多段都收），本用例的
/// `bad.len()` 断言即红。
#[test]
fn 配置解析要求三段且坏行逐条计入() {
    let (entries, bad) = parse(&format!("{PREFIX}|{DISPLAY}|{REAL}\n"));
    assert_eq!(entries.len(), 1, "{bad:?}");
    assert!(bad.is_empty(), "{bad:?}");
    assert_eq!(entries[0].real, REAL);

    let text = format!(
        "a|b|{REAL}|多余段\n{PREFIX}||{REAL}\n# 注释行\n\nx|y|short\n{PREFIX}|{DISPLAY}|{REAL}\n{PREFIX}|又一个名字|{REAL}\n"
    );
    let (entries, bad) = parse(&text);
    assert_eq!(entries.len(), 1, "只有最后那条合法：{bad:?}");
    assert_eq!(bad.len(), 4, "四行有问题：{bad:?}");
}

/// 守的失败模式：坏行说明里带上行内容，等于把真实 token 打进日志。
///
/// 反向对照：把 `bad.push(format!("第 {} 行：{line}", …))` 改回带原文，本用例即红。
#[test]
fn 坏行说明不得泄漏真实值() {
    let text = format!("{REAL}\na|b|{REAL}|多\n{PREFIX}||{REAL}\n");
    let (_entries, bad) = parse(&text);
    assert!(!bad.is_empty());
    for reason in &bad {
        assert!(
            !reason.contains(REAL),
            "坏行说明里出现了真实 token（会进日志）：{reason}"
        );
    }
}

/// 守的失败模式：真实值重复时派生两个不同标识，同一个凭据在两个标识之间来回替换。
///
/// 反向对照：删掉 `entries.iter().any(|e| e.real == real)` 那段去重，本用例的
/// `entries.len() == 1` 即红。
#[test]
fn 同一真实值只保留一条() {
    let text = format!("{PREFIX}|一|{REAL}\n{PREFIX}|二|{REAL}\n");
    let (entries, bad) = parse(&text);
    assert_eq!(entries.len(), 1, "{bad:?}");
    assert_eq!(entries[0].display, "一");
    assert_eq!(bad.len(), 1);
}

/// 配置文件不存在 = 没配（不是错误）。
#[test]
fn 没有配置文件时按未配置处理() {
    let dir = crate::test_support::fresh_temp_dir("tokens-missing");
    let _pin = pin_config_at(dir.join(CONFIG_FILE));
    assert!(load().is_empty());
    assert!(prompt_section().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 虚拟标识
// ---------------------------------------------------------------------------

/// 守的失败模式：标识不是由 sha256 派生的（换了实现 / 取错位数 / 大写 hex），
/// 于是同一 token 在不同版本给出不同标识——提示词抖动、历史里的标识对不上。
///
/// 用公开的测试向量钉住算法本身（`sha256("abc") = ba7816bf…`），而不是「算两遍一样」。
#[test]
fn 虚拟标识是sha256前12位小写hex() {
    let e = TokenEntry {
        prefix: PREFIX.to_string(),
        display: DISPLAY.to_string(),
        real: "abc".to_string(),
    };
    assert_eq!(e.virtual_name(), "github-pat-ba7816bf8f01");
    assert_eq!(
        e.virtual_label(),
        format!("github-pat-ba7816bf8f01|{DISPLAY}")
    );
    // 稳定：同一真实值 ⇒ 同一标识（重启 / 换机器都不变）
    assert_eq!(e.virtual_name(), entry_at("abc").virtual_name());
}

fn entry_at(real: &str) -> TokenEntry {
    TokenEntry {
        prefix: PREFIX.to_string(),
        display: DISPLAY.to_string(),
        real: real.to_string(),
    }
}

// ---------------------------------------------------------------------------
// 双向替换
// ---------------------------------------------------------------------------

/// 守的失败模式：替换把别的文本一起改了（这是「替换不得改写其它文本」那条要求）。
///
/// 反向对照：把 `mask_with` 的 `out.replace(...)` 换成「整段返回虚拟标识」，本用例的
/// 「前后缀逐字保留」断言即红。
#[test]
fn 替换只动token本身且其余文本逐字不变() {
    let entries = vec![entry()];
    let src = format!("前 {REAL} 后\n第二行：{REAL}");
    let masked = mask_with(&entries, &src);
    assert!(!masked.contains(REAL));
    assert!(masked.starts_with("前 "), "{masked}");
    assert!(masked.contains(" 后\n第二行："), "{masked}");
    assert_eq!(masked.matches(&entries[0].virtual_label()).count(), 2);

    // 还原回原文（逐字节）
    assert_eq!(restore_with(&entries, &masked), src);

    // 幂等：再遮蔽一次不变
    assert_eq!(mask_with(&entries, &masked), masked);

    // 不含 token 的文本一个字节都不动
    let plain = "没有任何凭据的正文";
    assert_eq!(mask_with(&entries, plain), plain);
    assert_eq!(restore_with(&entries, plain), plain);
}

/// 守的失败模式：还原顺序颠倒（先换裸前缀）时，完整标识被切成「真实值|展示名」，
/// 展示名当成凭据的一部分留在文件 / 命令里。
///
/// 反向对照：把 `restore_with` 里两轮循环的先后对调，本用例第二条断言即红。
#[test]
fn 还原先换完整标识再换裸前缀() {
    let entries = vec![entry()];
    let label = entries[0].virtual_label();
    let name = entries[0].virtual_name();
    assert_eq!(restore_with(&entries, &label), REAL);
    assert_eq!(
        restore_with(&entries, &format!("clone https://{name}@host/x")),
        format!("clone https://{REAL}@host/x")
    );
}

/// 守的失败模式：对外的那两个单文本接口（`real_to_virtual` / `virtual_to_real`）与批量版本
/// 走了两条判据（例如一个忘了读配置），于是「用单文本接口拼出来的东西」还原不回来。
#[test]
fn 对外单文本接口与批量版本同一判据() {
    let dir = crate::test_support::fresh_temp_dir("tokens-public");
    write_config(&dir);
    let _pin = pin_config_at(dir.join(CONFIG_FILE));
    let masked = real_to_virtual(&format!("x {REAL} y"));
    assert!(!masked.contains(REAL), "{masked}");
    assert_eq!(masked, format!("x {} y", load()[0].virtual_label()));
    assert_eq!(virtual_to_real(&masked), format!("x {REAL} y"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// 守的失败模式：兜底清洗只覆盖顶层字符串（嵌套对象 / 数组里的凭据漏出去）。
///
/// 反向对照：把 `scrub_json_with` 的 Array / Object 分支删掉，本用例的 `to_string()` 断言即红。
#[test]
fn json兜底清洗覆盖嵌套与键名() {
    let entries = vec![entry()];
    let mut inner = serde_json::Map::new();
    inner.insert(REAL.to_string(), serde_json::json!("键名里也是真实值"));
    let mut v = serde_json::json!({
        "output": format!("看到 {REAL}"),
        "nested": [ { "k": REAL } ],
        "obj": inner,
    });
    scrub_json_with(&entries, &mut v);
    let dumped = v.to_string();
    assert!(!dumped.contains(REAL), "兜底清洗漏了嵌套内容: {dumped}");
    assert!(dumped.contains(&entries[0].virtual_name()), "{dumped}");
}

/// 守的失败模式：还原时把参数**键**也换了（工具认不出参数）。
#[test]
fn 入参还原只动值不动键() {
    let entries = vec![entry()];
    let mut args = serde_json::json!({
        "content": entries[0].virtual_label(),
        "path": "a.txt",
    });
    restore_json_with(&entries, &mut args);
    assert_eq!(args["content"], REAL);
    assert_eq!(args["path"], "a.txt");
}

// ---------------------------------------------------------------------------
// system env 段
// ---------------------------------------------------------------------------

/// 守的失败模式：提示词里出现真实 token（最严重的一条：它会被发给上游）。
///
/// 同时守着这段正文的**可用性**：三件事必须说到——完整标识与裸标识两种写法、写入即被替换、
/// 替换的目的（不进上下文 / 不被第三方提供商存下）。说不清就会重演「AI 去环境变量里
/// 另找凭据」那一幕。
///
/// 反向对照：把 `prompt_section` 里 `e.virtual_label()` 换成 `e.real` → 第四条断言红；
/// 删掉「裸标识」那一行 → `contains("裸标识")` 红。
#[test]
fn env段的token清单只含虚拟标识与使用说明() {
    let dir = crate::test_support::fresh_temp_dir("tokens-prompt");
    write_config(&dir);
    let _pin = pin_config_at(dir.join(CONFIG_FILE));
    let section = prompt_section();
    let e = entry();
    assert!(
        section.contains(&format!("`{}`", e.virtual_label())),
        "缺完整标识：{section}"
    );
    assert!(
        section.contains(&format!("`{}`", e.virtual_name())),
        "缺裸标识（拼 URL / 命令时的省事写法）：{section}"
    );
    assert!(section.contains("当成凭据本身"), "缺用法：{section}");
    assert!(
        section.contains("避免凭据**意外**泄露"),
        "缺目的：{section}"
    );
    assert!(
        section.contains("第三方"),
        "缺「不被第三方存下」这一句：{section}"
    );
    assert!(
        section.contains("输出侧的文本替换") && section.contains("挡不住蓄意外带"),
        "缺边界说明——这一句缺了，下一个人就会把预算花在加固遮蔽器上：{section}"
    );
    assert!(
        !section.contains(REAL),
        "env 段里出现了真实 token（会随 system 发给上游）：{section}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 工具漏斗（端到端）
// ---------------------------------------------------------------------------

/// 守的失败模式：`prompt_section` 写好了，但模板里没有引用它 —— 那段正文写了却不下发，
/// 而模型因此以为「本机没有可用的 token」，只能让用户手工粘贴真实值。
///
/// 反向对照：把 `SYSTEM_TEMPLATE` 的 `{{ tokens }}` 删掉，本用例第一条断言即红。
#[tokio::test]
async fn system的env段带上token清单且整份不含真实值() {
    let fx = fixture("tokens-system");
    let _pin = fx.pin();
    let (state, _data) = crate::test_support::state("tokens-system-state");
    let cwd = fx.ws.to_string_lossy().to_string();
    let system =
        crate::engine::agent::build_system_text(&state.db, &state, &cwd, None, None, &[]).await;
    assert!(
        system.contains(&format!("{PREFIX}-")),
        "system 里没有 token 清单（模板可能没引用 {{{{ tokens }}}}）"
    );
    assert!(system.contains(DISPLAY));
    assert!(system.contains("凭据系统"), "缺凭据系统这一段");
    assert!(
        !system.contains(REAL),
        "整份 system 里出现了真实 token（它会被发给上游）"
    );
    fx.cleanup();
}

/// 守的失败模式：`read_file` 把文件里的真实 token 原样交出去（进上下文、进 `messages`）。
///
/// 反向对照：删掉 `BuiltinTools::execute` 里的 `crate::security::tokens::scrub_response(&mut resp)`，
/// 本用例的 `!dump.contains(REAL)` 即红。
#[tokio::test]
async fn 读文件结果只显示虚拟标识() {
    let fx = fixture("tokens-read");
    let _pin = fx.pin();
    std::fs::write(fx.ws.join("conf.txt"), format!("token = {REAL}\n")).unwrap();
    let (tools, ctx) = fx.tools();

    let out = tools
        .execute("read_file", serde_json::json!({ "path": "conf.txt" }), &ctx)
        .await;
    let dump = out.to_string();
    assert_eq!(out["ok"], true, "{dump}");
    assert!(!dump.contains(REAL), "read_file 结果泄漏真实 token: {dump}");
    assert!(dump.contains(&format!("{PREFIX}-")), "{dump}");
    fx.cleanup();
}

/// 守的失败模式：模型按提示词写虚拟标识，磁盘上却落了一串假标识（工具「成功地」做错事）。
///
/// 反向对照：删掉 `BuiltinTools::execute` 里的 `crate::security::tokens::restore_json_in_place`，
/// 第一条断言（磁盘内容）即红。
#[tokio::test]
async fn 写文件时虚拟标识被还原成真实值() {
    let fx = fixture("tokens-write");
    let _pin = fx.pin();
    let label = load()[0].virtual_label();
    let (tools, ctx) = fx.tools();

    let out = tools
        .execute(
            "write_file",
            serde_json::json!({ "path": "out.txt", "content": format!("A={label}\n") }),
            &ctx,
        )
        .await;
    let disk = std::fs::read_to_string(fx.ws.join("out.txt")).unwrap();
    assert_eq!(disk, format!("A={REAL}\n"), "磁盘上必须是真实 token");
    let dump = out.to_string();
    assert!(!dump.contains(REAL), "工具结果泄漏真实 token: {dump}");
    fx.cleanup();
}

/// 守的失败模式：命令里填虚拟标识后**没有还原**（命令拿到假串，执行得「成功」但没效果）。
///
/// 判据不能只看「结果里有没有虚拟标识」——遮蔽会把两种情形抹平（还原后被再遮蔽的正是同一个
/// 标识）。因此让**命令自己比较**：只有真的收到真实 token，`-eq` 才是 `True`。
///
/// 同时守着回显遮蔽：命令真的收到了真实 token，而结果里只出现虚拟标识。
/// 反向对照：删掉还原 → `True` 那条断言红；删掉遮蔽 → `!contains(REAL)` 那条红。
#[tokio::test]
async fn 命令用虚拟标识执行且回显被遮蔽() {
    let fx = fixture("tokens-cmd");
    let _pin = fx.pin();
    let label = load()[0].virtual_label();
    let (tools, ctx) = fx.tools();

    let command = format!("$v = '{label}'; Write-Output ($v -eq '{REAL}'); Write-Output $v");
    let out = tools
        .execute(
            "run_command",
            serde_json::json!({ "command": command }),
            &ctx,
        )
        .await;
    let dump = out.to_string();
    assert_eq!(out["exit_code"], 0, "命令没跑成功: {dump}");
    assert!(
        dump.contains("True"),
        "命令拿到的是虚拟标识而不是真实 token（还原没生效）: {dump}"
    );
    assert!(
        !dump.contains(REAL),
        "run_command 结果泄漏真实 token: {dump}"
    );
    assert!(
        dump.contains(&label),
        "回显里的真实 token 没被换成虚拟标识: {dump}"
    );
    fx.cleanup();
}

/// 守的失败模式：检索结果把文件正文里的真实 token 带进上下文。
///
/// 反向对照：删掉 `scrub_response`，本用例即红。
#[tokio::test]
async fn 检索结果只显示虚拟标识() {
    let fx = fixture("tokens-search");
    let _pin = fx.pin();
    std::fs::write(fx.ws.join("conf.txt"), format!("token = {REAL}\n")).unwrap();
    let (tools, ctx) = fx.tools();

    let out = tools
        .execute(
            "search_code",
            serde_json::json!({ "pattern": REAL, "path": "." }),
            &ctx,
        )
        .await;
    let dump = out.to_string();
    assert!(
        !dump.contains(REAL),
        "search_code 结果泄漏真实 token: {dump}"
    );
    assert!(dump.contains(&format!("{PREFIX}-")), "{dump}");
    fx.cleanup();
}

/// 守的失败模式：命令**绕过 `read_file`** 直接读一份含凭据的文件（`Get-Content tokens.txt` 这种），
/// 输出超预算被裁剪并落盘——结果那一小段被遮了，**落盘副本**却留着原文，模型照着 `stored`
/// 路径一读就拿到真值。
///
/// 真值放在整份正文的**末尾**：超预算裁剪只保尾部，所以它既落在结果里（能验证结果真被替换过，
/// 而不是被裁掉了才「没有真值」），也落在落盘全文里（能验证纯盘副本被洗过）。
///
/// 反向对照：删掉 `tools/mod.rs` 里的 `crate::security::tokens::scrub_spill_file(path)` → 最后两条断言红
/// （落盘副本仍是原文）；删掉 `crate::security::tokens::scrub_response(&mut resp)` → 前两条断言红。
#[tokio::test]
async fn 命令输出超预算落盘时纯盘副本也只存标识() {
    let fx = fixture("tokens-spill");
    let _pin = fx.pin();
    let pad = "z".repeat(120);
    let mut body = String::new();
    for _ in 0..1200 {
        body.push_str(&pad);
        body.push('\n');
    }
    // 末尾这一行必须活过裁剪（只保尾部 50KB）。
    body.push_str(&format!("# {REAL}\n"));
    std::fs::write(fx.ws.join("big.txt"), &body).unwrap();
    let (tools, ctx) = fx.tools();

    let out = tools
        .execute(
            "run_command",
            serde_json::json!({ "command": "Get-Content -Raw big.txt" }),
            &ctx,
        )
        .await;
    let dump = out.to_string();
    // 断言消息只放长度：正文有上百 KB，塞进消息会把真正的失败行挤出工具输出。
    assert!(
        !dump.contains(REAL),
        "结果里泄漏真实 token（结果 {} 字节）",
        dump.len()
    );
    assert!(
        dump.contains(&format!("{PREFIX}-")),
        "结果里没换成标识（结果 {} 字节）",
        dump.len()
    );
    let stored = out["stored"]
        .as_str()
        .expect("超预算的命令输出必须落盘")
        .to_string();
    let disk = std::fs::read_to_string(&stored).unwrap_or_default();
    assert!(
        !disk.contains(REAL),
        "落盘副本里还是原文——模型回读它就拿到真值：{stored}（{} 字节）",
        disk.len()
    );
    assert!(
        disk.contains(&format!("{PREFIX}-")),
        "落盘副本没换成标识：{stored}"
    );
    let _ = std::fs::remove_file(&stored);
    fx.cleanup();
}

/// 守的失败模式：发往上游的消息体里出现真实 token（最后一道闸失效）。
///
/// 反向对照：删掉 `build_request_with` 里的 `crate::security::tokens::scrub_json_slice(&mut msgs)`，
/// 本用例即红。
#[test]
fn 发往上游的请求体里不出现真实token() {
    use crate::model::llm::{ChatMessage, LlmConfig};
    let dir = crate::test_support::fresh_temp_dir("tokens-request");
    write_config(&dir);
    let _pin = pin_config_at(dir.join(CONFIG_FILE));
    let cfg = LlmConfig {
        base_url: "http://127.0.0.1:1".to_string(),
        api_key: "k".to_string(),
        model: "m".to_string(),
        context_window: 0,
        max_tokens: 16,
        vision: false,
        thinking: crate::model::thinking::Plan::follow(),
        session_id: String::new(),
    };
    let messages = vec![
        ChatMessage {
            role: "system".into(),
            content: Some(format!("手里有 {REAL}")),
            tool_calls: None,
            tool_call_id: None,
            images: Vec::new(),
            reasoning: None,
        },
        ChatMessage {
            role: "tool".into(),
            content: Some(format!("回显 {REAL}")),
            tool_calls: None,
            tool_call_id: Some("call_1".into()),
            images: Vec::new(),
            reasoning: None,
        },
    ];
    let (req, _) =
        crate::model::llm::build_request_with(&cfg, &messages, &[], false, &cfg.thinking, None);
    let body = req.to_string();
    assert!(!body.contains(REAL), "请求体里出现了真实 token: {body}");
    assert!(body.contains(&format!("{PREFIX}-")), "{body}");
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 落库闸
// ---------------------------------------------------------------------------

/// **运行中补入输入（`run_inputs`）与 `finish_run` 的终态补写同样是落库**：
/// `pending_inputs` 会回显它们、终态时未消费的输入还会被转写进 `messages`，真实 token
/// 不得经这两条路进库。
///
/// 反向对照：删掉 `push_run_input` 的 `real_to_virtual` 或 `finish_run` 补写处的遮蔽 →
/// 对应断言红。
#[test]
fn 补入输入与终态补写只存虚拟标识() {
    let dir = crate::test_support::fresh_temp_dir("tokens-run-input");
    write_config(&dir);
    let _pin = pin_config_at(dir.join(CONFIG_FILE));
    let db = crate::test_support::open_db(&dir);
    let sid = db.create_session("D:/ws").unwrap().id;
    let run = db.create_run(&sid, "任务", None).unwrap();

    let input = db
        .push_run_input(&run.id, &format!("纠偏 {REAL}"), None, None)
        .unwrap()
        .expect("活跃 run 应接受输入");
    assert!(
        !input.content.contains(REAL),
        "run_inputs 落库含真实 token: {}",
        input.content
    );
    assert!(
        input.content.contains(&format!("{PREFIX}-")),
        "{}",
        input.content
    );

    // 直接注入一条「历史遗留的未遮蔽行」：即使上游入口都遮了，`finish_run` 补写
    // 进 `messages` 时也必须再洗一次（它绕过 `insert_message_on`）。
    db.lock()
        .unwrap()
        .execute(
            "INSERT INTO run_inputs(run_id, content, consumed, message_id, created_at)
             VALUES(?1,?2,0,NULL,?3)",
            rusqlite::params![
                run.id,
                format!("历史行 {REAL}"),
                crate::platform::clock::now_rfc3339()
            ],
        )
        .unwrap();
    db.finish_run(&run.id, "done", None).unwrap();
    let stored = db
        .list_messages(&sid)
        .unwrap()
        .into_iter()
        .filter_map(|m| m.content)
        .collect::<String>();
    assert!(
        !stored.contains(REAL),
        "finish_run 补写进 messages 的真实 token 未遮蔽: {stored}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 守的失败模式：真实 token 被写进 `messages` 表。那是**长期留存的副本**——备份、导出的会话、
/// F5 后的重拉都会把它带出来，写进去就再也追不回来。最现实的入口是用户把真实值贴进聊天框：
/// 那条路不经过任何工具漏斗，只经过落库。
///
/// 反向对照：删掉 `Db::insert_message_on` 里的那五行 `scrub_opt_text`，本用例三条断言全红。
#[test]
fn 消息落库只存虚拟标识() {
    let dir = crate::test_support::fresh_temp_dir("tokens-db");
    write_config(&dir);
    let _pin = pin_config_at(dir.join(CONFIG_FILE));
    let db = crate::test_support::open_db(&dir);
    let sid = db.create_session("D:/ws").unwrap().id;

    let user = db
        .insert_message(
            &sid,
            crate::platform::db::NewMessage::user(&format!("我的 token 是 {REAL}")),
        )
        .unwrap();
    let tool = db
        .insert_message(
            &sid,
            crate::platform::db::NewMessage::tool_result(
                "call_1",
                "run_command",
                &format!("{{\"command\":\"echo {REAL}\"}}"),
                &format!("回显 {REAL}"),
            ),
        )
        .unwrap();
    let text = format!("好的，用 {REAL}");
    let thinking = format!("用户给了 {REAL}");
    let assistant = db
        .insert_message(
            &sid,
            crate::platform::db::NewMessage {
                reasoning: Some(&thinking),
                ..crate::platform::db::NewMessage::assistant(&text)
            },
        )
        .unwrap();

    // 回执也要遮：调用方拿它立刻广播 / 渲染，那一份同样是模型与用户能看到的文本。
    let dump = |m: &crate::platform::db::Message| {
        format!(
            "{:?}{:?}{:?}{:?}",
            m.content, m.tool_args, m.tool_result, m.reasoning
        )
    };
    for m in [&user, &tool, &assistant] {
        let d = dump(m);
        assert!(!d.contains(REAL), "落库回执泄漏真实 token: {d}");
        assert!(d.contains(&format!("{PREFIX}-")), "没换成标识: {d}");
    }
    // 库里那一份（唯一的权威副本）同样不得含真实值。
    let stored = db.list_messages(&sid).unwrap();
    let d = stored.iter().map(dump).collect::<String>();
    assert!(!d.contains(REAL), "库里有真实 token: {d}");
    let _ = std::fs::remove_dir_all(&dir);
}
