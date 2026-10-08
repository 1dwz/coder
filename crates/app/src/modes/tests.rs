//! 模式系统测试：内置表契约、工作区覆盖、解析三口（读库宽松 / 请求严格 / 锁定）、禁用判据。

use super::*;
use std::path::Path;

fn tmp_dir(tag: &str) -> std::path::PathBuf {
    crate::test_support::fresh_temp_dir(&format!("modes-{tag}"))
}

fn write_mode(dir: &Path, file: &str, content: &str) {
    let p = dir.join(MODES_DIR).join(file);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

/// 无工作区的固定路径（用于「只看内置」的断言）。
const NO_WS: &str = "Z:/__coder_modes_不存在的工作区__";

// ---------------------------------------------------------------------------
// 内置表契约
// ---------------------------------------------------------------------------

/// `default` 必须存在且排第一（省略 mode 即选它）。
#[test]
fn 内置含默认且排第一() {
    let names: Vec<String> = builtin().iter().map(|m| m.name.clone()).collect();
    assert_eq!(names.first().map(String::as_str), Some(preset::DEFAULT));
    assert!(names.iter().any(|n| n == preset::ORCHESTRATOR));
    assert!(names.iter().any(|n| n == preset::MINIMAL));
    assert!(names.iter().any(|n| n == preset::PLAN));
}

/// 每个非默认内置模式都必须带**专属系统指令**：模式的价值就是「换一种干活方式」，
/// 空 prompt 的模式与默认模式没有区别（用户会以为选了却没生效）。
#[test]
fn 每个具名内置模式都有专属指令() {
    for m in builtin() {
        if m.name == preset::DEFAULT {
            assert!(m.prompt.trim().is_empty(), "默认模式不该有专属指令");
            continue;
        }
        assert!(
            !m.prompt.trim().is_empty(),
            "内置模式 {} 缺专属系统指令 — 模式的价值就在于换一种工作方式",
            m.name
        );
    }
}

/// 编排者模式：**只调度不亲自动手**（机械保证，不靠提示词自律）。
///
/// 这是本模式存在的全部理由，必须钉住：
/// - roster 白名单内**不得**出现任何写类 / 执行类工具；
/// - roster 必须含 `spawn_subagent`（唯一执行手段）与协议工具（否则无法收尾）。
#[test]
fn 编排者不亲自动手() {
    let m = get(NO_WS, ORCHESTRATOR).expect("orchestrator 必须存在");
    assert!(!m.read_only, "编排者不是只读：它能派发子代理替它动手");
    let tools = m.tools.as_ref().expect("编排者必须是白名单");
    // 写类 / 执行类一个都不许有
    for banned in crate::run_mode::MUTATING_TOOLS {
        assert!(
            !tools.iter().any(|t| t == banned),
            "编排者 roster 不得含 {banned}（那就是「亲自动手」）"
        );
    }
    // 唯一执行手段与协议工具必须在
    for must in ["spawn_subagent", "update_plan", "finish_task"] {
        assert!(
            tools.iter().any(|t| t == must),
            "编排者 roster 必须含 {must}"
        );
    }
    // 只读侦察必须在：拆解任务前要能看清现状
    for must in ["read_file", "list_dir", "search_code"] {
        assert!(
            tools.iter().any(|t| t == must),
            "编排者 roster 必须含 {must}"
        );
    }
    // 指令必须写明「不亲自动手」与「并行派发」两条可判定纪律
    assert!(m.prompt.contains("不写文件"), "{}", m.prompt);
    assert!(m.prompt.contains("spawn_subagent"), "{}", m.prompt);
    assert!(m.lock, "编排者是会话级锁定模式");
}

/// roster 里列的每个名字都必须是**真实存在**的工具，否则模型会看到一个永远调不动的名字。
#[test]
fn 内置roster只含真实工具() {
    let known: Vec<String> = crate::tools::BuiltinTools::builtin_tool_names()
        .into_iter()
        .chain([
            "update_plan".to_string(),
            "finish_task".to_string(),
            "spawn_subagent".to_string(),
            "use_skill".to_string(),
            "mcp_reconnect".to_string(),
            "ask_user_question".to_string(),
            "get_task_output".to_string(),
            "wait_task".to_string(),
        ])
        .collect();
    for m in builtin() {
        if let Some(tools) = &m.tools {
            for t in tools {
                assert!(known.contains(t), "模式 {} 列了不存在的工具 {t}", m.name);
            }
        }
    }
}

/// 只读模式必须真的拒写类（restriction 生效）。
#[test]
fn 只读模式拒写类() {
    for name in [preset::PLAN, preset::MINIMAL] {
        let m = get(NO_WS, name).unwrap();
        assert!(m.read_only, "{name} 必须只读");
        for banned in crate::run_mode::MUTATING_TOOLS {
            assert!(m.blocked(banned), "{name} 必须拒 {banned}");
        }
        assert!(!m.blocked("read_file"), "{name} 不该误伤读类");
    }
}

// ---------------------------------------------------------------------------
// 工作区覆盖 / 新增
// ---------------------------------------------------------------------------

/// 工作区 `.coder/modes/*.md` 能**新增**自定义模式，正文即专属系统指令。
#[test]
fn 工作区可新增自定义模式() {
    let dir = tmp_dir("custom");
    write_mode(
        &dir,
        "rust.md",
        "---\ndescription: Rust 专用\nlock: true\ntools: [read_file, edit_file]\n---\n本项目一律用 cargo fmt 后再提交。\n",
    );
    let m = get(dir.to_str().unwrap(), "rust").expect("文件名即模式名（name 缺省）");
    assert_eq!(m.description, "Rust 专用");
    assert!(!m.builtin);
    assert!(m.lock);
    assert_eq!(
        m.tools.as_deref(),
        Some(&["read_file".to_string(), "edit_file".to_string()][..])
    );
    assert_eq!(m.prompt, "本项目一律用 cargo fmt 后再提交。");
    let _ = std::fs::remove_dir_all(&dir);
}

/// `name:` 显式声明优先于文件名。
#[test]
fn 显式name优先于文件名() {
    let dir = tmp_dir("explicit-name");
    write_mode(&dir, "file-name.md", "---\nname: real-name\n---\n正文。\n");
    assert!(get(dir.to_str().unwrap(), "real-name").is_some());
    assert!(get(dir.to_str().unwrap(), "file-name").is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

/// 工作区同名文件**覆盖**内置模式（与子代理「内置不可覆盖」相反：模式是用户自己的工作方式）。
#[test]
fn 工作区覆盖内置模式() {
    let dir = tmp_dir("override");
    write_mode(
        &dir,
        "minimal.md",
        "---\ndescription: 我自己的极简\ntools: [read_file]\n---\n只看一个文件就答。\n",
    );
    let m = get(dir.to_str().unwrap(), preset::MINIMAL).unwrap();
    assert_eq!(m.description, "我自己的极简", "工作区定义必须覆盖内置");
    assert_eq!(m.tools.as_deref(), Some(&["read_file".to_string()][..]));
    assert_eq!(m.prompt, "只看一个文件就答。");
    assert!(!m.read_only, "覆盖后 read_only 缺省为 false（以文件为准）");
    // 覆盖后仍占内置的那个位置（顺序稳定）
    let names = names(dir.to_str().unwrap());
    assert_eq!(names[0], preset::DEFAULT);
    let _ = std::fs::remove_dir_all(&dir);
}

/// `tools` 键：**区分「没写」与「写了空」**——两者语义完全不同。
#[test]
fn tools缺省与空清单语义不同() {
    let dir = tmp_dir("tools-empty");
    write_mode(&dir, "no-tools.md", "---\ndescription: 不裁剪\n---\n");
    write_mode(
        &dir,
        "empty-tools.md",
        "---\ndescription: 全拒\ntools: []\n---\n",
    );
    let none = get(dir.to_str().unwrap(), "no-tools").unwrap();
    assert!(none.tools.is_none(), "没写 tools = 不裁剪");
    let empty = get(dir.to_str().unwrap(), "empty-tools").unwrap();
    assert_eq!(empty.tools.as_deref(), Some(&[][..]), "写了 [] = 全拒");
    assert!(empty.blocked("read_file"), "空 roster 必须全拒");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 坏文件逐项跳过：一个 `.md` 写坏不得让整个模式清单消失。
#[test]
fn 坏文件不影响其余模式() {
    let dir = tmp_dir("bad-file");
    write_mode(&dir, "good.md", "---\ndescription: 好\n---\n正文\n");
    // 非 UTF-8 + NUL → 视为二进制跳过
    let bad = dir.join(MODES_DIR).join("bad.md");
    std::fs::write(&bad, [0u8, 1, 2, 3, 0, 255, 254]).unwrap();
    let listed = names(dir.to_str().unwrap());
    assert!(
        listed.contains(&"good".to_string()),
        "好文件必须仍在: {listed:?}"
    );
    assert!(listed.contains(&preset::DEFAULT.to_string()), "内置仍在");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 名字非法（含路径分隔符等）必须被拒——模式名是攻击面（会被当文件名/URL 段）。
#[test]
fn 非法模式名被拒() {
    let dir = tmp_dir("bad-name");
    write_mode(&dir, "x.md", "---\nname: ../evil\n---\n正文\n");
    write_mode(&dir, "y.md", "---\nname: a b\n---\n正文\n");
    let listed = names(dir.to_str().unwrap());
    assert!(!listed.iter().any(|n| n.contains("evil")), "{listed:?}");
    assert!(!listed.iter().any(|n| n == "a b"), "{listed:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 目录不存在时退化为只看内置（不得 panic）。
#[test]
fn 无工作区只用内置() {
    let listed = names(NO_WS);
    assert!(listed.contains(&preset::DEFAULT.to_string()));
    assert!(get(NO_WS, "ghost").is_none());
}

// ---------------------------------------------------------------------------
// 禁用判据：工作区有身份文件 ⇒ 模式系统禁用
// ---------------------------------------------------------------------------

/// 存在 `.coder/system.md`（或 `.pi/system.md`）⇒ 禁用，且原因里必须点名该文件。
#[test]
fn 身份文件存在则禁用模式() {
    let dir = tmp_dir("identity-off");
    assert!(
        disabled_reason(dir.to_str().unwrap()).is_none(),
        "无身份文件应为可用"
    );
    std::fs::create_dir_all(dir.join(".coder")).unwrap();
    std::fs::write(dir.join(".coder/system.md"), "我是自定义身份").unwrap();
    let reason = disabled_reason(dir.to_str().unwrap()).expect("有身份文件必须禁用");
    assert!(
        reason.contains(".coder/system.md"),
        "原因必须点名文件: {reason}"
    );
    // `.pi/system.md` 同样触发
    let dir2 = tmp_dir("identity-off-pi");
    std::fs::create_dir_all(dir2.join(".pi")).unwrap();
    std::fs::write(dir2.join(".pi/system.md"), "pi 身份").unwrap();
    assert!(disabled_reason(dir2.to_str().unwrap()).is_some());
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&dir2);
}

/// **反向对照**：只删掉身份文件，禁用必须消失（证明判据真的读的是那个文件，
/// 而不是恒真/恒假）。
#[test]
fn 删掉身份文件后恢复可用() {
    let dir = tmp_dir("identity-recover");
    std::fs::create_dir_all(dir.join(".coder")).unwrap();
    std::fs::write(dir.join(".coder/system.md"), "身份").unwrap();
    assert!(disabled_reason(dir.to_str().unwrap()).is_some());
    std::fs::remove_file(dir.join(".coder/system.md")).unwrap();
    assert!(
        disabled_reason(dir.to_str().unwrap()).is_none(),
        "删掉身份文件后必须恢复可用"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 全局身份文件（`<数据目录>/system.md`）**不**禁用模式：禁用只由本工作区自己写的身份文件触发。
#[test]
fn 全局身份不禁用模式() {
    let dir = tmp_dir("global-identity");
    let data = tmp_dir("global-identity-data");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("system.md"), "全局身份").unwrap();
    let _guard = crate::paths::ENV_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let prev = std::env::var("CODER_DATA_DIR").ok();
    std::env::set_var("CODER_DATA_DIR", &data);
    let reason = disabled_reason(dir.to_str().unwrap());
    match prev {
        Some(v) => std::env::set_var("CODER_DATA_DIR", v),
        None => std::env::remove_var("CODER_DATA_DIR"),
    }
    assert!(
        reason.is_none(),
        "全局身份不该禁用本工作区的模式: {reason:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&data);
}

// ---------------------------------------------------------------------------
// 会话级锁定合成
// ---------------------------------------------------------------------------

/// 未锁定：取请求模式，并把它作为锁定值写回。
#[test]
fn 未锁定取请求并写锁() {
    let r = resolve_with_lock(Some("orchestrator"), None).unwrap();
    assert_eq!(r.effective.as_deref(), Some("orchestrator"));
    assert_eq!(r.lock_to, Some(Some("orchestrator".to_string())));
    // 省略模式 → 锁成默认全能力（None）
    let r = resolve_with_lock(None, None).unwrap();
    assert_eq!(r.effective, None);
    assert_eq!(r.lock_to, Some(None));
}

/// 已锁定：一律以锁定值为准；带**相同**显式模式不报错，带**不同**的才报错。
#[test]
fn 已锁定以锁定值为准() {
    let locked = Some(Some("orchestrator".to_string()));
    // 省略模式 → 用锁定值，不再写锁
    let r = resolve_with_lock(None, locked.clone()).unwrap();
    assert_eq!(r.effective.as_deref(), Some("orchestrator"));
    assert_eq!(r.lock_to, None, "已锁定不得重复写锁");
    // 显式相同 → 放行
    let r = resolve_with_lock(Some("orchestrator"), locked.clone()).unwrap();
    assert_eq!(r.effective.as_deref(), Some("orchestrator"));
    // 显式不同 → 报错（绝不静默忽略）
    let e = resolve_with_lock(Some("minimal"), locked).unwrap_err();
    assert!(e.contains("minimal"), "报错必须回显收到的模式: {e}");
    assert!(e.contains("orchestrator"), "并说明当前锁定值: {e}");
}

/// 锁定为「默认全能力」（`Some(None)`）时：请求带一个具体模式必须报错，
/// 请求省略或显式 `default` 放行。
#[test]
fn 锁定为默认时拒具体模式() {
    let locked = Some(None);
    assert!(resolve_with_lock(None, locked.clone()).is_ok());
    assert!(resolve_with_lock(Some("default"), locked.clone()).is_ok());
    let e = resolve_with_lock(Some("plan"), locked).unwrap_err();
    assert!(e.contains("plan"), "{e}");
}
