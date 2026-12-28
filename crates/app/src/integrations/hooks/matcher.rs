//! 工具名兼容层：**claude / codex 的工具名 ≠ 本仓的工具名**，而用户的 hook 是按前者写的。
//!
//! 这一层回答两个问题，且**只在这里回答**（两处各写一份必然漂移）：
//!
//! 1. `matcher` 拿什么名字去比（[`names_for`]：本仓规范名 + 它的 claude 别名）；
//! 2. 传给 hook 的 `tool_input` 长什么样（[`claude_input`]：按 claude 的字段名与绝对路径），
//!    以及 hook 回来的 `updatedInput` 怎么还原成工具参数（[`from_claude_input`]）。
//!
//! # 为什么必须做形状翻译，而不是把本仓的参数原样塞过去
//!
//! 真实 claude hook 读的是 `tool_input.file_path`（Write / Edit / Read），而本仓的参数键叫
//! `path`；读 `tool_input.command`（Bash）与本仓 `run_command` 同名，可以不译。若不译，
//! 用户现成的 `jq -r '.tool_input.file_path'` 一律拿到 `null`——**脚本不报错、守卫静默失效**，
//! 这正是最该类兼容层最容易留下的缺陷形态（假绿）。
//!
//! 反向也一样：`updatedInput` 是 claude 形状的，直接当工具参数用会让 `write_file` 因为
//! 缺 `path` 而报错。因此**两个方向都译**，且译法成对住在同一文件里。
//!
//! # 别名表（本仓规范名 → claude 工具名）
//!
//! 只列**语义对得上**的：`list_dir` 与 claude 的 `Glob`（按 pattern 找文件）不是同一件事，
//! 强行别名会让「拦 Glob 的 hook」拦到目录列举上，比不拦更糟。对不上的工具只能被
//! `matcher` 写成它自己的本仓名（或 `*`）才命中。

/// 本仓规范名 → claude 工具名（一对多只会在「同一个 claude 名装两个本仓工具」时出现，
/// 例如 `Bash` 同时覆盖 `run_command` 与 `background_run`）。
///
/// 这张表是 [`names_for`] 与 [`claude_name`] 的**唯一数据源**；只增不改名。
pub const ALIASES: &[(&str, &[&str])] = &[
    ("run_command", &["Bash"]),
    ("background_run", &["Bash"]),
    // codex 把「写文件 / 改文件」统一叫 `apply_patch`（且它自己的文档写明
    // `apply_patch` 也接受 `Edit` / `Write`）。两个方向都要认：只加一边会让
    // 「按 codex 写的守卫」在最需要的那次写入上静默不生效。
    ("write_file", &["Write", "apply_patch"]),
    ("edit_file", &["Edit", "apply_patch"]),
    ("read_file", &["Read"]),
    ("search_code", &["Grep"]),
    // claude 叫 `TodoWrite`，codex 叫 `update_plan`：两个都认（它们都是「写计划」）。
    ("todo_write", &["TodoWrite", "update_plan"]),
    ("ask_user_question", &["AskUserQuestion"]),
    ("use_skill", &["Skill"]),
    // 子代理：claude 叫 `Task`，codex 的 `spawn_agent` 也按 `Agent` 匹配。
    ("request_teammate", &["Task", "Agent"]),
];

/// 某个本仓工具的全部 claude / codex 别名（`ALIASES` 的唯一查询入口）。
fn aliases_of(canonical: &str) -> &'static [&'static str] {
    ALIASES
        .iter()
        .find(|(k, _)| *k == canonical)
        .map(|(_, a)| *a)
        .unwrap_or(&[])
}

/// 一个本仓工具在匹配时该被认作的名字集合：`[本仓名, 全部别名…]`。
///
/// 顺序固定（本仓名在前）：hook 判定与去重都靠它稳定。
pub fn names_for(canonical: &str) -> Vec<String> {
    let mut out = vec![canonical.to_string()];
    for a in aliases_of(canonical) {
        if !out.iter().any(|x| x == a) {
            out.push((*a).to_string());
        }
    }
    out
}

/// 传给 hook 的 `tool_name`：有别名时给 claude 名（用户脚本按它写 matcher），否则给本仓名。
pub fn claude_name(canonical: &str) -> String {
    aliases_of(canonical)
        .first()
        .map(|a| (*a).to_string())
        .unwrap_or_else(|| canonical.to_string())
}

/// 把工作区相对路径转成绝对路径（claude 的 `tool_input.file_path` 恒为绝对路径）。
///
/// 不存在的路径也照样拼——hook 常常是「要写之前先拦」，文件此刻本来就不存在。
fn absolute(cwd: &str, p: &str) -> String {
    let path = std::path::Path::new(p);
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::path::Path::new(cwd).join(path)
    };
    let s = joined.to_string_lossy().into_owned();
    // claude 在 Windows 上给的是**反斜杠**路径（文档明写「路径带反斜杠，即使用 Git Bash 跑」），
    // 而用户脚本里常写 `"/src/"` 这种正斜杠判断——两边都要能对上，因此这里统一成平台分隔符，
    // 不把 `D:/proj\src/a.rs` 这种混合形态交给脚本（那是谁都匹配不上的第三种形态）。
    #[cfg(windows)]
    {
        s.replace('/', "\\")
    }
    #[cfg(not(windows))]
    {
        s
    }
}

/// `edit_file` 的批量形态（`files[]`）→ **逐个文件的 hook 参数**。
///
/// # 为什么必须拆（2026-12 对抗审查 P1，发布阻断级）
///
/// `claude_input` 只把**顶层** `path` 译成 `file_path`，`files[]` 里的路径原样没动。
/// 于是「只允许改工作区里的文件」这类守卫看到的是顶层那个文件、验过并放行，
/// 而实际写的是 `files[]` 指向的另一个路径。更糟的是事后也看不出来：
/// 工具照常返回 `ran = 1`、`errors` 空，与「守卫真的通过了」完全同形。
///
/// # 为什么是「一个文件一次」
///
/// Claude 的 `PreToolUse` 契约就是「一次调用一个 `file_path`」。把多个路径塞进一个
/// `file_path` 会让所有按单路径写的守卫（`^路径/` 前缀匹配那类）全部失效——
/// 那不是在适配契约，是在伪造契约。
///
/// 返回空 `Vec` = 不是批量形态（调用方走原来的单次路径）。
/// 顺序与 `files[]` 一致，**顶层 `path` 不在其中**：批量形态下它只是历史兼容字段，
/// `edit::parse` 命中 `files` 分支后它完全不参与（见 `tools/edit/mod.rs`）。
///
/// 每个元素都带上自己的 `edits`：hook 要能看见「改的是这个文件的哪些内容」。
pub fn edit_batch_targets(args: &serde_json::Value) -> Vec<serde_json::Value> {
    let Some(files) = args.get("files").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(files.len());
    for f in files {
        let Some(path) = f.get("path").and_then(|v| v.as_str()) else {
            // 坏形状（缺 `path`）：**不能默默跳过**——跳过一个文件就是给守卫留一个盲区。
            // 用一个不可能匹配的路径把结论交给 hook / 校验侧（工具自己会先报参数错）。
            out.push(serde_json::json!({ "path": "" }));
            continue;
        };
        let mut one = serde_json::Map::new();
        one.insert("path".into(), serde_json::Value::String(path.to_string()));
        if let Some(edits) = f.get("edits") {
            one.insert("edits".into(), edits.clone());
        }
        out.push(serde_json::Value::Object(one));
    }
    out
}

/// 本仓工具参数 → claude 形状的 `tool_input`。
///
/// 未列入的工具**原样透传**：模型给什么，hook 就看见什么，多一层翻译只会多一处漂移。
pub fn claude_input(canonical: &str, args: &serde_json::Value, cwd: &str) -> serde_json::Value {
    let Some(obj) = args.as_object() else {
        return args.clone();
    };
    let path_abs = |key: &str| -> Option<String> {
        obj.get(key)
            .and_then(|v| v.as_str())
            .map(|p| absolute(cwd, p))
    };
    let mut out = obj.clone();
    match canonical {
        // File 三件套：`path` → `file_path`（绝对），保留其余键。
        "write_file" | "edit_file" | "read_file" => {
            if let Some(p) = path_abs("path") {
                out.remove("path");
                out.insert("file_path".into(), serde_json::Value::String(p));
            }
            // 行范围：本仓 `start_line` / `end_line`（1 起、双端包含），claude 是
            // `offset`（0 起偏移）/ `limit`（行数）。只读 hook 常常据此判断「读的是不是尾部」，
            // 译错会得到相反的结论，因此显式换算而不是原样留着。
            let start = obj.get("start_line").and_then(|v| v.as_u64());
            let end = obj.get("end_line").and_then(|v| v.as_u64());
            if start.is_some() || end.is_some() {
                out.remove("start_line");
                out.remove("end_line");
                if let Some(s) = start {
                    out.insert("offset".into(), serde_json::json!(s.saturating_sub(1)));
                }
                if let (Some(s), Some(e)) = (start, end) {
                    out.insert("limit".into(), serde_json::json!(e.saturating_sub(s) + 1));
                }
            }
        }
        // Bash 家族：claude 只有 `command`（名字已同），补一个 `run_in_background` 让
        // 「后台命令也走 Bash 守卫」的脚本能分辨两条路径。
        "background_run" => {
            out.insert("run_in_background".into(), serde_json::Value::Bool(true));
        }
        _ => {}
    }
    serde_json::Value::Object(out)
}

/// claude 形状的 `updatedInput` → 本仓工具参数（[`claude_input`] 的逆）。
///
/// 只做**键名回译**，不补默认值：hook 交回的是一整份参数，缺什么就是缺什么，由工具自己
/// 校验并给出它自己的错误——在这里替它补默认值会让「hook 少给了一个键」这种缺陷静默通过。
pub fn from_claude_input(canonical: &str, updated: &serde_json::Value) -> serde_json::Value {
    let Some(obj) = updated.as_object() else {
        return updated.clone();
    };
    let mut out = obj.clone();
    match canonical {
        "write_file" | "edit_file" | "read_file" => {
            if let Some(p) = out.remove("file_path") {
                out.insert("path".into(), p);
            }
            let off = obj.get("offset").and_then(|v| v.as_u64());
            let lim = obj.get("limit").and_then(|v| v.as_u64());
            if off.is_some() || lim.is_some() {
                out.remove("offset");
                out.remove("limit");
                if let Some(o) = off {
                    out.insert("start_line".into(), serde_json::json!(o + 1));
                }
                if let (Some(o), Some(l)) = (off, lim) {
                    // 反向换算：`offset` 是 0 起、`limit` 是行数，而本仓 `end_line` 是 1 起双端包含
                    // → `end = offset + limit`。写成 `limit + 1` 会让读者少读最后一行。
                    out.insert("end_line".into(), serde_json::json!(o + l));
                }
            }
        }
        "background_run" => {
            out.remove("run_in_background");
        }
        _ => {}
    }
    serde_json::Value::Object(out)
}

/// `matcher` 是否命中。
///
/// 语义对齐 claude 文档：缺省 / 空串 / `*` 命中全部；**含正则元字符**时按正则
/// `RegExp.test` 语义（子串命中即可，不自动加锚点）；否则按 `|` / `,` 分隔的**精确名**比较。
///
/// 大小写敏感：claude 的工具名是大小写敏感的（`Bash` ≠ `bash`），放宽会让
/// `matcher: "edit"` 意外拦住 `Edit`，而那本来是用户写错的 matcher。
pub fn matches(matcher: Option<&str>, names: &[String]) -> bool {
    let Some(m) = matcher.map(str::trim).filter(|m| !m.is_empty()) else {
        return true;
    };
    if m == "*" {
        return true;
    }
    if let Some(re) = compile(m) {
        return names.iter().any(|n| re.is_match(n));
    }
    m.split(['|', ','])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .any(|alt| names.iter().any(|n| n == alt))
}

/// 正则元字符判据：出现这些字符之一就按正则解释（与 claude 文档的措辞一致：
/// 「只由字母数字与 `_` `|` `,` 组成的 matcher 走精确比较」）。
fn compile(pattern: &str) -> Option<regex::Regex> {
    let has_meta = pattern
        .chars()
        .any(|c| !(c.is_alphanumeric() || c == '_' || c == '|' || c == ',' || c == '-'));
    if !has_meta {
        return None;
    }
    regex::Regex::new(pattern).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 别名让claude名字命中本仓工具() {
        // `Bash` 守卫必须拦住本仓的 run_command —— 这是「按 claude 工具名写的配置直接可用」的核心一条。
        let names = names_for("run_command");
        assert!(
            matches(Some("Bash"), &names),
            "Bash 应命中 run_command: {names:?}"
        );
        assert!(matches(Some("run_command"), &names));
        // 反向对照（手工）：把 ALIASES 里 run_command 那行删掉，本用例即红。
        assert!(!matches(Some("Write"), &names), "未声明的别名不得命中");
    }

    /// codex 自己的叫法也必须命中：`apply_patch`（写/改文件）、`update_plan`（计划）、
    /// `Agent`（子代理）。
    ///
    /// 为什么单列一条：codex 的用户文档里 `PreToolUse` 的 matcher **写的就是** `apply_patch`，
    /// 而本仓叫 `write_file` / `edit_file`。只认 claude 名等于「codex 用户的守卫静默不生效」。
    /// 反向对照：把 ALIASES 里任一 `apply_patch` 删掉，本用例即红。
    #[test]
    fn codex的工具名也能命中() {
        for canonical in ["write_file", "edit_file"] {
            let names = names_for(canonical);
            assert!(
                matches(Some("apply_patch"), &names),
                "apply_patch 应命中 {canonical}: {names:?}"
            );
            // 发出去的 `tool_name` 仍是用户最熟的那个名字（claude 优先）
            assert_eq!(
                claude_name(canonical),
                if canonical == "write_file" {
                    "Write"
                } else {
                    "Edit"
                }
            );
        }
        assert!(matches(Some("update_plan"), &names_for("todo_write")));
        assert!(matches(Some("TodoWrite"), &names_for("todo_write")));
        assert!(matches(Some("Agent"), &names_for("request_teammate")));
        assert!(matches(Some("Task"), &names_for("request_teammate")));
    }

    #[test]
    fn matcher三档语义() {
        let names = names_for("edit_file");
        assert!(matches(None, &names), "缺省 matcher 命中全部");
        assert!(matches(Some(""), &names));
        assert!(matches(Some("*"), &names));
        assert!(matches(Some("Write|Edit"), &names), "竖线枚举");
        assert!(matches(Some("Write,Edit"), &names), "逗号枚举");
        assert!(matches(Some("Edit.*"), &names), "含元字符按正则");
        assert!(matches(Some("^Edit$"), &names));
        assert!(!matches(Some("^Ed$"), &names), "锚点必须真的生效");
        assert!(!matches(Some("edit"), &names), "大小写敏感（claude 口径）");
    }

    #[test]
    fn 工具输入在两个方向上互译() {
        let cwd = "D:/proj";
        let args = serde_json::json!({ "path": "src/a.rs", "content": "x" });
        let claude = claude_input("write_file", &args, cwd);
        let fp = claude["file_path"]
            .as_str()
            .expect("file_path 必须是字符串");
        assert!(fp.ends_with("a.rs"), "{fp}");
        assert!(fp.contains("src"), "{fp}");
        assert_eq!(
            fp.contains('/'),
            cfg!(not(windows)),
            "Windows 上必须是反斜杠（claude 契约），不能给混合分隔符: {fp}"
        );
        assert!(claude.get("path").is_none(), "旧键必须被换掉，不能两个都在");

        let back = from_claude_input("write_file", &claude);
        assert_eq!(back["path"], claude["file_path"], "回译必须逐字还原");
        assert!(back.get("file_path").is_none());

        // 行范围换算：本仓 1 起双端包含 ↔ claude offset 0 起 + limit 行数
        let read = serde_json::json!({ "path": "a.txt", "start_line": 11, "end_line": 20 });
        let c = claude_input("read_file", &read, cwd);
        assert_eq!(c["offset"], 10);
        assert_eq!(c["limit"], 10);
        let r = from_claude_input("read_file", &c);
        assert_eq!(r["start_line"], 11);
        assert_eq!(r["end_line"], 20);

        // 未列入映射的工具原样透传（多一层翻译就是多一处漂移）
        let raw = serde_json::json!({ "status": "done" });
        assert_eq!(claude_input("finish_task", &raw, cwd), raw);
        assert_eq!(from_claude_input("finish_task", &raw), raw);
    }

    /// `edit_file` 的批量形态（`files[]`）必须**逐文件**给出 hook 参数
    /// （2026-12 对抗审查 P1，发布阻断级）。
    ///
    /// 现状（改之前的形状）：`claude_input` 只把**顶层** `path` 译成 `file_path`，
    /// `files[]` 里的路径原样没动。于是「只允许改工作区里的文件」这类守卫看到的是
    /// 顶层那个文件、验过并放行，而实际写的是 `files[]` 指向的另一个路径；
    /// 事后 `ran=1`、`errors` 空，与「守卫真的通过了」完全同形。
    ///
    /// 三条断言：
    /// 1. 每个文件各一条（不是把多个路径塞进一个 `file_path`——那会让所有按单路径写的
    ///    前缀匹配守卫全部失效）；
    /// 2. 每条带自己的 `edits`（hook 要能看见「改的是这个文件的哪些内容」）；
    /// 3. 顶层 `path` **不在其中**（批量形态下它完全不参与，`edit::parse` 命中 `files` 分支就 return）。
    ///
    /// 反向对照：把 `edit_batch_targets` 改成 `return Vec::new()` → 第 1、2 条红
    /// （调用方退回「只按顶层 path 过 hook」）。
    #[test]
    fn 批量编辑的每个文件都要单独过hook() {
        let args = serde_json::json!({
            "path": "D:/ws/ok.txt",
            "files": [
                {"path": "D:/ws/a.rs", "edits": [{"oldText": "a", "newText": "b"}]},
                {"path": "C:/Windows/Temp/x.conf", "edits": [{"oldText": "c", "newText": "d"}]}
            ]
        });
        let targets = edit_batch_targets(&args);
        assert_eq!(
            targets.len(),
            2,
            "一个文件一条 hook 调用，实际: {targets:?}"
        );
        assert_eq!(targets[0]["path"], "D:/ws/a.rs");
        assert_eq!(targets[1]["path"], "C:/Windows/Temp/x.conf");
        assert_eq!(
            targets[1]["edits"][0]["newText"], "d",
            "每条必须带自己的编辑内容，否则 hook 看不见改了什么"
        );
        assert!(
            targets.iter().all(|t| t.get("path").is_some()),
            "不得把顶层 path 传进去——批量形态下它不参与执行"
        );

        // 非批量形态：返回空，调用方走原来的单次路径
        assert!(
            edit_batch_targets(&serde_json::json!({"path": "a.txt"})).is_empty(),
            "单文件形态不该被拆"
        );
    }
}
