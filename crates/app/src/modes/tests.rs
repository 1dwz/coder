//! 模式系统测试：内置表契约、工作区覆盖、解析三口（读库宽松 / 请求严格 / 锁定）、
//! 只认容器布局、内部模式（`plan`）的对外可见性。

use super::*;
use std::path::Path;

fn tmp_dir(tag: &str) -> std::path::PathBuf {
    crate::test_support::fresh_temp_dir(&format!("modes-{tag}"))
}

/// 写一份模式定义。**参数是容器目录名**（= 模式名），传 `<名字>.md` 也接受（自动去后缀）。
///
/// 去后缀是为了让上百处历史调用点不必逐个改写；**新写的测试请直接传模式名**。
fn write_mode(dir: &Path, file: &str, content: &str) {
    let name = file.strip_suffix(".md").unwrap_or(file);
    let p = dir.join(MODES_DIR).join(name).join(MODE_FILE);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

/// 无工作区的固定路径（用于「只看内置」的断言）。
const NO_WS: &str = "Z:/__coder_modes_不存在的工作区__";

// ---------------------------------------------------------------------------
// 内置表契约
// ---------------------------------------------------------------------------

/// 指令正文不设长度上限：手写超长模式定义读回时不得截断。
#[test]
fn 超长模式指令不被截断() {
    let dir = tmp_dir("long-prompt");
    let long = "长".repeat(20_000); // 60 KB UTF-8，超过旧 32 KiB 上限
    write_mode(
        &dir,
        "long",
        &format!("---\ndescription: 超长\n---\n{long}\n"),
    );
    let m = get(dir.to_str().unwrap(), "long").expect("超长定义应能解析");
    assert_eq!(m.prompt.chars().filter(|c| *c == '长').count(), 20_000);
    assert!(!m.prompt.contains("已截断"), "不得再附截断提示");
    let _ = std::fs::remove_dir_all(&dir);
}

/// `default` 必须存在且排第一（省略 mode 即选它）。
#[test]
fn 内置含默认且排第一() {
    let names: Vec<String> = builtin().iter().map(|m| m.name.clone()).collect();
    assert_eq!(names.first().map(String::as_str), Some(preset::DEFAULT));
    assert!(names.iter().any(|n| n == preset::MINIMAL));
    assert!(names.iter().any(|n| n == preset::PLAN));
}

/// 每个内置模式都必须带**完整的系统提示词模板**（模式 = 一个独立智能体）：
/// 空 prompt 的模式与「无指令」没有区别；模板还要**显式写出两个占位符**，把环境与项目上下文
/// 放在设计的段位（不写也会有宿主兜底补齐，但那只是兜底，不属于内置模板的写法）。
#[test]
fn 每个内置模式都有系统提示词() {
    for m in builtin() {
        assert!(
            !m.prompt.trim().is_empty(),
            "内置模式 {} 缺系统提示词",
            m.name
        );
        assert!(
            m.prompt.contains("{{env}}"),
            "内置模式 {} 缺 {{{{env}}}} 占位符",
            m.name
        );
        assert!(
            m.prompt.contains("{{project_context}}"),
            "内置模式 {} 缺 {{{{project_context}}}} 占位符",
            m.name
        );
    }
}

/// 每个模式的专属指令**各自独立**：不得出现「两段文案逐字相同」。
///
/// 同一句话属于两个模式时，改一段就漏一段，而模型只看得见本次生效的那一段——
/// 漏改的那段会长期以旧纪律指挥模型，没有任何报错。
#[test]
fn 各模式专属指令互不重复() {
    let mut seen: Vec<(String, String)> = Vec::new();
    for m in builtin() {
        let p = m.prompt.trim().to_string();
        if p.is_empty() {
            continue;
        }
        for (other, prev) in &seen {
            assert_ne!(
                &p, prev,
                "模式 {} 与 {} 的专属指令逐字相同（应各写各的）",
                m.name, other
            );
        }
        seen.push((m.name.clone(), p));
    }
    assert!(seen.len() >= 2, "至少要检查两个具名模式: {seen:?}");
}

/// 极简模式是**白名单限定能力**：roster 内可用，roster 外一律拒绝。
///
/// 它**不是只读模式**（`read_only = false`）：roster 里含写类与执行类工具，
/// 能力边界完全由这份白名单给出。
///
/// 持 `ENV_LOCK`：`get(NO_WS, ..)` 会读进程级的 `CODER_DATA_DIR`（见
/// `只读模式拒写类而极简靠白名单` 的同类说明——不持锁会读到别的用例临时指向的数据目录）。
#[test]
fn 极简roster限定能力() {
    let _env = crate::paths::EnvGuard::lock_now();
    let m = get(NO_WS, preset::MINIMAL).expect("minimal 必须存在");
    assert!(!m.read_only, "极简不是只读：靠 roster 限定能力");
    let tools = m.tools.as_ref().expect("极简必须是白名单");
    for must in [
        "read_file",
        "write_file",
        "edit_file",
        "list_dir",
        "run_command",
        "update_plan",
        "finish_task",
    ] {
        assert!(tools.iter().any(|t| t == must), "极简 roster 必须含 {must}");
    }
    // 派发不可用：极简 roster 里没有任何子代理工具
    assert!(
        !tools.iter().any(|t| t == "spawn_subagent"),
        "极简 roster 不得含 spawn_subagent（它不派发）"
    );
    assert!(m.lock, "极简是会话级锁定模式");
}

/// 已删除的 `subagent_mode` 键**必须被安静忽略**（不是解析报错，也不是生效）。
///
/// 这条守的是「删字段」的**兼容面**：线上已有用户按老写法写了这个键，升级后那些文件
/// 必须照常可用（其余键照常生效），只是那个键不再有任何作用。
///
/// 反向对照：在 `modes::parse_file` 里加回对它的读取，本用例的「对外形状无该字段」即红。
#[test]
fn 旧的subagent_mode键被安静忽略() {
    let dir = tmp_dir("subagent-mode-gone");
    write_mode(
        &dir,
        "legacy.md",
        "---\ndescription: 旧写法\nread_only: true\nsubagent_mode: minimal\n---\n正文\n",
    );
    let cwd = dir.to_str().unwrap();
    let m = get(cwd, "legacy").expect("带旧键的定义仍应能解析出来");
    // 其余键照常生效（不是整份被跳过）
    assert!(m.read_only, "同文件里的其它键必须照常解析");
    assert_eq!(m.prompt.trim(), "正文");
    // 对外形状里不得再出现那个键——留着会让界面以为它还有用
    let v = crate::routes::mode_json_for_test(cwd, &m);
    assert!(
        v.get("subagent_mode").is_none(),
        "对外 JSON 不得再有 subagent_mode 字段: {v}"
    );
    // 内置表里也不得再有（逐个人肉检查是脆的，这里按 JSON 形状统一断言）
    for name in [preset::DEFAULT, preset::MINIMAL, preset::PLAN] {
        let b = get(cwd, name).expect("内置模式必须在");
        let bv = crate::routes::mode_json_for_test(cwd, &b);
        assert!(
            bv.get("subagent_mode").is_none(),
            "内置模式 {name} 的 JSON 里不得再有 subagent_mode"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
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

/// 只读模式（内部 `plan`）必须真的拒写类；极简**不**是只读模式。
///
/// 两者的分工：`plan` 靠 `read_only` 抽掉写类（roster 是全量）；极简靠 **roster 白名单**
/// 限定能力（它名单里就有 `write_file` / `edit_file`）。把极简也标成 `read_only` 会让
/// 「极简能改文件」这个用户可见契约失效（名单里的写类工具会被 deny 掉）。
///
/// **必须持 `ENV_LOCK`**：本用例经 `get(NO_WS, ..)` → `paths::modes_dir()` 读**进程级**的
/// `CODER_DATA_DIR`。不持锁时，并行的 `with_global_modes` 用例可以在中途把该变量指向自己的
/// 临时数据目录，而那个目录里可能正好有一份全局 `minimal` 覆盖（`全局层覆盖内置模式` 就写它）
/// —— 于是本用例会读到**别人的**模式定义并失败。实测过这个失败（「极简必须放行 write_file」），
/// 症状正是「单独跑绿、全量跑红」。持锁后本用例与那些用例互斥，读到的一定是自己的环境。
#[test]
fn 只读模式拒写类而极简靠白名单() {
    let _env = crate::paths::EnvGuard::lock_now();
    let p = get(NO_WS, preset::PLAN).unwrap();
    assert!(p.read_only, "plan 必须只读");
    for banned in crate::run_mode::MUTATING_TOOLS {
        assert!(p.blocked(banned), "plan 必须拒 {banned}");
    }
    assert!(!p.blocked("read_file"), "plan 不该误伤读类");

    let m = get(NO_WS, preset::MINIMAL).unwrap();
    assert!(!m.read_only, "极简不是只读模式");
    for ok in [
        "read_file",
        "write_file",
        "edit_file",
        "list_dir",
        "run_command",
    ] {
        assert!(!m.blocked(ok), "极简必须放行 {ok}");
    }
    for banned in [
        "run_background",
        "kill_task",
        "mcp_reconnect",
        "search_code",
        "ask_user_question",
        "spawn_subagent",
        "use_skill",
        // roster 是绝对白名单：外部工具也按名字剔除
        "mcp__github__create_issue",
        "ex__plugin__do_it",
    ] {
        assert!(m.blocked(banned), "极简必须拒 {banned}（roster 是白名单）");
    }
}

/// `plan` 是**内部模式**：不出现在对外清单，但判据面（`names`）仍认得它。
/// 自定义 `.coder/modes/plan.md` 同名覆盖后它转为对外提供（`internal = false`）。
#[test]
fn 内部模式不对外提供但可被工作区收回() {
    let _env = crate::paths::EnvGuard::lock_now();
    let all = names(NO_WS);
    assert!(all.iter().any(|n| n == preset::PLAN), "判据面必须认得 plan");
    let shown = selectable_names(NO_WS);
    assert!(
        !shown.iter().any(|n| n == preset::PLAN),
        "对外清单不得含内部模式: {shown:?}"
    );
    for must in [preset::DEFAULT, preset::MINIMAL] {
        assert!(shown.iter().any(|n| n == must), "对外清单必须含 {must}");
    }

    // 反向对照：工作区写一份 plan.md 就把它拿回界面（覆盖后以文件为准）
    let dir = tmp_dir("plan-unlock");
    write_mode(
        &dir,
        "plan.md",
        "---\ndescription: 我的只读\nread_only: true\n---\n先看再说。\n",
    );
    let cwd = dir.to_str().unwrap();
    let shown = selectable_names(cwd);
    assert!(
        shown.iter().any(|n| n == preset::PLAN),
        "工作区覆盖后 plan 应转为对外提供: {shown:?}"
    );
    assert_eq!(get(cwd, preset::PLAN).unwrap().prompt, "先看再说。");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 极简不加载外部扩展（MCP / 插件 / 技能）；其余内置模式照常加载。
#[test]
fn 极简不加载外部扩展() {
    let _env = crate::paths::EnvGuard::lock_now();
    let m = get(NO_WS, preset::MINIMAL).unwrap();
    assert!(!m.external, "极简必须声明 external=false");
    for name in [preset::DEFAULT, preset::PLAN] {
        assert!(
            get(NO_WS, name).unwrap().external,
            "{name} 必须加载外部扩展"
        );
    }
    // 工作区 `.md` **缺省**加载：不写 external 的模式与内置默认行为一致
    let dir = tmp_dir("external-default");
    write_mode(&dir, "plain.md", "---\ndescription: 普通\n---\n正文\n");
    assert!(
        get(dir.to_str().unwrap(), "plain").unwrap().external,
        "external 缺省为 true"
    );
    write_mode(
        &dir,
        "bare.md",
        "---\ndescription: 不加载\nexternal: false\ntools: [read_file]\n---\n正文\n",
    );
    assert!(!get(dir.to_str().unwrap(), "bare").unwrap().external);
    let _ = std::fs::remove_dir_all(&dir);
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

/// 容器布局的不变量：**模式名取自容器目录名**（文件恒为 `mode.md`），
/// `Mode::file` 指向容器内的定义文件，专属技能目录由它推导出来。
///
/// 反向对照：把 `parse_container` 里的 `parse_file(&path, origin, &fallback_name)` 换成
/// 传 `""`（或改回从文件名取名字），本用例的模式名与 `file` 断言即变红。
#[test]
fn 模式名取自容器目录名且专属技能目录可推导() {
    let dir = tmp_dir("container");
    // 目录名 = 模式名，定义文件恒为 mode.md；目录名不合法则整个容器被跳过
    write_mode(&dir, "my-mode", "---\ndescription: 容器模式\n---\n正文。\n");
    let cwd = dir.to_str().unwrap();
    let m = get(cwd, "my-mode").expect("容器目录名即模式名");

    let file = m.file.as_deref().expect("文件定义必须带 file");
    assert!(
        file.ends_with("mode.md"),
        "定义文件必须是容器内的 mode.md: {file}"
    );
    assert!(
        file.replace('\\', "/").ends_with("my-mode/mode.md"),
        "容器路径必须含模式名目录: {file}"
    );
    assert_eq!(
        crate::skills::mode_skills_dir_of(m.file.as_deref().map(std::path::Path::new)),
        Some(dir.join(MODES_DIR).join("my-mode").join("skills")),
        "专属技能目录必须落在同一容器内"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 容器里没有 `mode.md`（用户手工建的半成品目录）→ 整体跳过，不影响其余模式。
///
/// 反向对照：把 `parse_container` 里那条 `if !path.is_file() { return Err(..) }` 去掉，
/// 本用例会因为「空目录被当成模式」而拿到一个名字来自目录、内容全默认的假模式。
#[test]
fn 容器缺mode文件时被跳过() {
    let dir = tmp_dir("container-empty");
    std::fs::create_dir_all(dir.join(MODES_DIR).join("halfbaked")).unwrap();
    write_mode(&dir, "good", "---\ndescription: 好的\n---\n正文。\n");
    let cwd = dir.to_str().unwrap();
    assert!(get(cwd, "good").is_some(), "其余模式不受影响");
    assert!(
        get(cwd, "halfbaked").is_none(),
        "缺 mode.md 的目录不得被当成模式"
    );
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
// 全局层（数据目录 `<数据目录>/modes/*.md`）：优先级 内置 < 全局 < 项目级
// ---------------------------------------------------------------------------

/// 把 `CODER_DATA_DIR` 指向一个临时目录并建出 `modes/`，返回 (数据目录, 守卫)。
/// 守卫必须绑到变量上（`_guard`），否则立即 drop 会把环境变量还原。
///
/// **必须先拿锁再 set_var**（见 `modes_admin` 里同名 helper 的说明）。
fn with_global_modes(tag: &str) -> (std::path::PathBuf, crate::paths::EnvGuard) {
    let dir = tmp_dir(tag);
    std::fs::create_dir_all(&dir).unwrap();
    let guard = crate::paths::EnvGuard::lock_now();
    let prev = std::env::var("CODER_DATA_DIR").ok();
    std::env::set_var("CODER_DATA_DIR", dir.to_str().unwrap());
    let guard = guard.with_prev(prev);
    std::fs::create_dir_all(crate::paths::modes_dir()).unwrap();
    (dir, guard)
}

/// 写一份**全局层**模式定义。参数是容器目录名（= 模式名），传 `<名字>.md` 也接受（自动去后缀）。
fn write_global(file: &str, content: &str) {
    let name = file.strip_suffix(".md").unwrap_or(file);
    let p = crate::paths::modes_dir().join(name).join(MODE_FILE);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

/// 全局层能被加载出来，且**标记来源为 Global**（界面据此把它标为「全局」并允许在全局层编辑）。
///
/// 反向对照：把 `collect` 里那行 `scan_dir(&crate::paths::modes_dir(), ModeOrigin::Global, ..)` 删掉，
/// 本用例即红（全局模式消失）。
#[test]
fn 全局层可加载且来源标记为全局() {
    let (_data, _guard) = with_global_modes("global-load");
    write_global(
        "g1.md",
        "---\ndescription: 全局模式\ntools: [read_file]\n---\n全局专属指令。\n",
    );
    // 无工作区也要能读到全局层
    let m = get(NO_WS, "g1").expect("全局模式必须被加载");
    assert_eq!(m.description, "全局模式");
    assert_eq!(m.prompt, "全局专属指令。");
    assert!(!m.builtin, "全局层是自定义定义，不是内置");
    assert_eq!(m.origin, ModeOrigin::Global, "来源必须是 Global");
    assert_eq!(m.origin.label(), "global");
    let _ = std::fs::remove_dir_all(&_data);
}

/// **项目级覆盖全局**（同名时后者生效，且来源标记跟着变成 Project）。
///
/// 这条是本次改动的核心语义。反向对照：把 `collect` 里项目级那次 `scan_dir` 挪到全局之前，
/// 或把 `scan_dir` 的同名覆盖改成「先到先得」，本用例即红。
#[test]
fn 项目级覆盖全局同名模式() {
    let (data, _guard) = with_global_modes("global-vs-project");
    write_global(
        "shared.md",
        "---\ndescription: 来自全局\ntools: [read_file]\n---\n全局正文。\n",
    );
    let dir = tmp_dir("global-vs-project-ws");
    write_mode(
        &dir,
        "shared.md",
        "---\ndescription: 来自项目\ntools: [read_file, edit_file]\n---\n项目正文。\n",
    );
    let cwd = dir.to_str().unwrap();
    let m = get(cwd, "shared").expect("同名模式必须存在");
    assert_eq!(m.description, "来自项目", "项目级必须覆盖全局");
    assert_eq!(m.prompt, "项目正文。");
    assert_eq!(m.origin, ModeOrigin::Project, "覆盖后来源为 Project");
    // 无工作区时看到的仍是全局那份
    assert_eq!(get(NO_WS, "shared").unwrap().description, "来自全局");
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&data);
}

/// **全局覆盖内置**：全局层放一份 `minimal.md` 即覆盖内置定义（与项目级覆盖内置同一语义）。
#[test]
fn 全局层覆盖内置模式() {
    let (data, _guard) = with_global_modes("global-vs-builtin");
    write_global(
        "minimal.md",
        "---\ndescription: 全局的极简\ntools: [read_file]\n---\n全局极简。\n",
    );
    let m = get(NO_WS, preset::MINIMAL).unwrap();
    assert_eq!(m.description, "全局的极简");
    assert_eq!(m.tools.as_deref(), Some(&["read_file".to_string()][..]));
    assert_eq!(m.origin, ModeOrigin::Global);
    assert!(
        m.builtin,
        "覆盖的是内置位置：builtin 标记必须保留（该名字仍是保留名）"
    );
    let _ = std::fs::remove_dir_all(&data);
}

/// 全局层与项目层**各写各的**互不影响：不同名的两个自定义模式都出现，顺序按名称。
#[test]
fn 全局与项目层不同名模式并存() {
    let (data, _guard) = with_global_modes("global-coexist");
    write_global("g-only.md", "---\ndescription: 只有全局有\n---\nG\n");
    let dir = tmp_dir("global-coexist-ws");
    write_mode(&dir, "p-only.md", "---\ndescription: 只有项目有\n---\nP\n");
    let listed = names(dir.to_str().unwrap());
    assert!(listed.contains(&"g-only".to_string()), "{listed:?}");
    assert!(listed.contains(&"p-only".to_string()), "{listed:?}");
    assert_eq!(
        get(dir.to_str().unwrap(), "g-only").unwrap().origin,
        ModeOrigin::Global
    );
    assert_eq!(
        get(dir.to_str().unwrap(), "p-only").unwrap().origin,
        ModeOrigin::Project
    );
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&data);
}

// ---------------------------------------------------------------------------
// 布局：只认容器布局（旧扁平布局的迁移与读取都已移除）
// ---------------------------------------------------------------------------

/// `<层>/modes/<名>.md` 不再被读取：模式只从 `<名>/mode.md` 容器加载。
///
/// 旧版本启动时会一次性把扁平布局搬进容器；既然本仓不再考虑兼容，迁移与读取一并删除。
/// 若谁把「扁平文件当模式」加回来，本用例会红。
#[test]
fn 旧扁平布局不再被读取() {
    let dir = tmp_dir("flat-ignored");
    let modes_dir = dir.join(crate::modes::MODES_DIR);
    std::fs::create_dir_all(&modes_dir).unwrap();
    std::fs::write(
        modes_dir.join("legacy.md"),
        "---\ndescription: 旧布局模式\n---\n旧布局正文\n",
    )
    .unwrap();
    let cwd = dir.to_str().unwrap();
    assert!(
        get(cwd, "legacy").is_none(),
        "旧扁平布局文件不得再被当成模式"
    );
    assert!(
        !selectable_names(cwd).iter().any(|n| n == "legacy"),
        "模式清单不得列出旧扁平布局: {:?}",
        selectable_names(cwd)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 会话级锁定合成
// ---------------------------------------------------------------------------

/// 未锁定：取请求模式，并把它作为锁定值写回。
#[test]
fn 未锁定取请求并写锁() {
    let r = resolve_with_lock(Some("minimal"), None).unwrap();
    assert_eq!(r.effective.as_deref(), Some("minimal"));
    assert_eq!(r.lock_to, Some(Some("minimal".to_string())));
    // 省略模式 → 锁成默认全能力（None）
    let r = resolve_with_lock(None, None).unwrap();
    assert_eq!(r.effective, None);
    assert_eq!(r.lock_to, Some(None));
}

/// 已锁定：一律以锁定值为准；带**相同**显式模式不报错，带**不同**的才报错。
#[test]
fn 已锁定以锁定值为准() {
    let locked = Some(Some("minimal".to_string()));
    // 省略模式 → 用锁定值，不再写锁
    let r = resolve_with_lock(None, locked.clone()).unwrap();
    assert_eq!(r.effective.as_deref(), Some("minimal"));
    assert_eq!(r.lock_to, None, "已锁定不得重复写锁");
    // 显式相同 → 放行
    let r = resolve_with_lock(Some("minimal"), locked.clone()).unwrap();
    assert_eq!(r.effective.as_deref(), Some("minimal"));
    // 显式不同 → 报错（绝不静默忽略）。用 default 作为「不同」值：它是合法模式名。
    let e = resolve_with_lock(Some("plan"), locked).unwrap_err();
    assert!(e.contains("plan"), "报错必须回显收到的模式: {e}");
    assert!(e.contains("minimal"), "并说明当前锁定值: {e}");
}

/// 锁定为「默认全能力」（`Some(None)`）时：请求带一个具体模式必须报错，
/// 请求省略或显式 `default` 放行。
#[test]
fn 锁定为默认时拒具体模式() {
    let locked = Some(None);
    assert!(resolve_with_lock(None, locked.clone()).is_ok());
    assert!(resolve_with_lock(Some("default"), locked.clone()).is_ok());
    let e = resolve_with_lock(Some("minimal"), locked).unwrap_err();
    assert!(e.contains("minimal"), "{e}");
}

// ---------------------------------------------------------------------------
// 分层精确寻址（get_in）：编辑器按「这条定义自己所在的层」读，而不是按名读生效层
// ---------------------------------------------------------------------------

/// `get_in` 精确读某一层：两层同名时，按名读（`get`）只能拿到生效的那一份，
/// 于是「点全局那行的编辑」会加载到项目级的内容——用户既改不到、也看不到自己要点的那条。
///
/// 反向对照：把 `get_in` 的 `ModeOrigin::Global` 分支改成回落 `get(cwd, name)`，本用例即红
/// （读全局会拿到项目级那份的描述）。
#[test]
fn 分层精确寻址能区分两层同名定义() {
    let ws = tmp_dir("get-in-two-layers");
    let (_data, _guard) = with_global_modes("get-in-two-layers-global");
    write_global("dup", "---\ndescription: 全局那份\n---\n\nglobal body");
    write_mode(
        &ws,
        "dup",
        "---\ndescription: 项目级那份\n---\n\nproject body",
    );
    let cwd = ws.to_str().unwrap();

    // 生效层（层叠）：项目级优先。
    let effective = get(cwd, "dup").expect("应当能按名取到生效的那一份");
    assert_eq!(effective.description, "项目级那份");
    assert_eq!(effective.origin, ModeOrigin::Project);

    // 精确层：两层各自可读，且内容不同。
    let g = get_in(cwd, "dup", ModeOrigin::Global).expect("全局层那一份必须可读");
    assert_eq!(g.description, "全局那份", "读全局层不得拿到项目级的内容");
    assert_eq!(g.origin, ModeOrigin::Global);
    let p = get_in(cwd, "dup", ModeOrigin::Project).expect("项目级那一份必须可读");
    assert_eq!(p.description, "项目级那份");
    assert_eq!(p.origin, ModeOrigin::Project);
}

/// 该层没有这份定义时返回 `None`，**不回落**下一层：回落正是本函数要修掉的那个错。
///
/// 反向对照：把 `ModeOrigin::Global` 分支写成 `get(cwd, name)`（即回落生效层），本用例即红
/// ——项目级存在同名时它会把项目级那份当成全局那份返回。
#[test]
fn 精确寻址不向生效层回落() {
    let ws = tmp_dir("get-in-no-fallback");
    let (_data, _guard) = with_global_modes("get-in-no-fallback-global");
    // 只有项目级有，全局层没有。
    write_mode(
        &ws,
        "onlyproject",
        "---\ndescription: 只在项目级\n---\n\nbody",
    );
    let cwd = ws.to_str().unwrap();

    assert!(get(cwd, "onlyproject").is_some(), "生效层当然取得到");
    assert!(
        get_in(cwd, "onlyproject", ModeOrigin::Global).is_none(),
        "全局层没有这份定义时必须返回 None，不得回落到项目级那份"
    );
}

/// 内置层：`get_in` 按内置表查（名字相同即命中），与 `cwd` 无关。
///
/// 反向对照：把 `ModeOrigin::Builtin` 分支改成 `collect(cwd)` 里按名找，本用例在
/// 「项目级手写覆盖了内置名」时会红（拿到的是覆盖文件而非内置表那一份）。
#[test]
fn 内置层按内置表取而不受覆盖文件影响() {
    let ws = tmp_dir("get-in-builtin");
    write_mode(
        &ws,
        "minimal",
        "---\ndescription: 覆盖了内置 minimal\n---\n\nlocal",
    );
    let cwd = ws.to_str().unwrap();

    // 生效层被覆盖文件顶掉（这仍是 collect 的既定行为）。
    let effective = get(cwd, "minimal").unwrap();
    assert_eq!(effective.description, "覆盖了内置 minimal");

    // 而「内置表那一层」读到的仍是内置定义本身。
    let b = get_in(cwd, "minimal", ModeOrigin::Builtin).expect("内置表里必须有 minimal");
    assert_ne!(
        b.description, "覆盖了内置 minimal",
        "内置层不得被文件覆盖结果污染"
    );
    assert!(b.builtin, "内置表那一份必须带 builtin 标记");
    assert!(b.file.is_none(), "内置表那一份没有文件载体");
}

/// `cwd` 为空时项目级那一层不存在（返回 `None`），与 `collect` 同判据。
#[test]
fn 无工作区时项目级层不存在() {
    assert!(get_in("", "whatever", ModeOrigin::Project).is_none());
}

/// `shadowed_in` 只报**真被压住**的那一层：同名不存在、或它自己就是生效层时返回 `None`。
///
/// 反向对照：把 `shadowed_in` 里的 `if effective.origin == origin { return None; }` 删掉，
/// 本用例的第三段即红（生效层那份会被误报成「被覆盖」）。
#[test]
fn 被覆盖层只在真有更高优先同名时报出() {
    let ws = tmp_dir("shadowed-in");
    let (_data, _guard) = with_global_modes("shadowed-in-global");
    let cwd = ws.to_str().unwrap();

    // 只有项目级有：没有任何层被覆盖。
    write_mode(&ws, "solo", "---\ndescription: 只在项目级\n---\n\nb");
    assert!(
        shadowed_in(cwd, "solo", ModeOrigin::Global).is_none(),
        "全局层根本没有同名，不该报「被覆盖」"
    );
    assert!(
        shadowed_in(cwd, "solo", ModeOrigin::Project).is_none(),
        "它就是生效层，不是被覆盖的那份"
    );

    // 两层同名：全局那份被项目级压住。
    write_global("dup2", "---\ndescription: 全局那份\n---\n\ng");
    write_mode(&ws, "dup2", "---\ndescription: 项目级那份\n---\n\np");
    let hidden = shadowed_in(cwd, "dup2", ModeOrigin::Global).expect("全局那份应当被报为已覆盖");
    assert_eq!(hidden.description, "全局那份", "报出的必须是被压住的那一份");
    assert!(
        shadowed_in(cwd, "dup2", ModeOrigin::Project).is_none(),
        "项目级那份才是生效的，不该被报为已覆盖"
    );
}
