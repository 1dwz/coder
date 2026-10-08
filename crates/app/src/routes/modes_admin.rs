//! 模式定义的**读写端点**：列表 / 详情 / 新建与编辑 / 删除。
//!
//! # 一个端点，一个职责
//!
//! 模式定义的权威是 [`crate::modes`]（内置表 + 工作区 `.coder/modes/*.md`）。本模块只做
//! **文件层的增删改查**：
//!
//! | 端点 | 语义 |
//! |---|---|
//! | `GET /api/modes?cwd=` | 对外提供的模式清单（复用 [`modes_payload`]） |
//! | `GET /api/modes/:name?cwd=` | 单个模式完整定义（含 `prompt` 正文与 `internal`） |
//! | `PUT /api/modes/:name` | 写 `<cwd>/.coder/modes/<name>.md`（frontmatter + 正文） |
//! | `DELETE /api/modes/:name?cwd=` | 删该 `.md`（无文件即 404） |
//!
//! # 为什么写操作只写文件、不写库
//!
//! 模式没有任何库表：它由「内置表 + 工作区文件」在**每轮解析时**现算（见 `crate::modes`
//! 的模块文档）。因此「保存」就是把文件写好——写完下一次 `modes::collect` 自然读到，
//! **下一轮任务即生效**，不需要重启、也不需要 reload 端点。
//!
//! # 三条必须守住的纪律
//!
//! 1. **不存在的 cwd 一律 400，绝不凭空造目录**：对不存在的目录写只会在磁盘上留下一个
//!    `.coder/modes/` 骨架，而那个工作区根本不存在（与旧工具开关端点同一条教训）。
//! 2. **名字先校验**：模式名会变成文件名 —— `../evil` 这类值必须在写之前被拒
//!    （[`crate::modes::valid_name`]，与解析侧同一口径）。
//! 3. **先写 tmp 再 rename**：半截文件会让那个模式在下一次解析时变成「坏文件」而被跳过
//!    （用户看到的现象是「我刚保存的模式不见了」）。tmp 的文件名以 `.md.tmp` 结尾，
//!    而 `modes::scan_dir` 只收扩展名恰为 `md` 的文件，因此残留的 tmp 不会变成幽灵模式。
//!
//! # `tools` 的三态（最容易做错的一处）
//!
//! `缺失` / `null` = **不裁剪**（不写 `tools:` 行）；`[]` = **白名单为空**（全拒）；
//! 数组 = 白名单。三者语义互不相同（见 `crate::modes::Mode::tools`），
//! 必须端到端区分——前端草稿、本模块的渲染、以及读回路径三处都要保留这个区分。

use std::path::{Path, PathBuf};

use axum::extract::{Path as AxumPath, Query as AxumQuery};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;

use super::respond::{bad_request, error_response};

/// 模式定义文件的扩展名 / 临时文件后缀（见模块文档第 3 条）。
const MODE_EXT: &str = "md";
const TMP_SUFFIX: &str = ".md.tmp";

/// 查询参数（`GET` 与 `DELETE` 共用）。
#[derive(Deserialize)]
pub(super) struct ModeQuery {
    pub(super) cwd: Option<String>,
}

/// 归一并校验 `cwd`：空 / 目录不存在 → 文案（由调用方转 400）。
///
/// 只返回文案不返回 `Response`：构造响应是 handler 的事，且 `Result<_, Response>` 的
/// Err 分支太大（clippy `result_large_err`），校验函数会被每个 handler 复制一份响应体。
fn require_cwd(raw: Option<&str>) -> Result<String, String> {
    let cwd = raw.unwrap_or_default().trim().to_string();
    if cwd.is_empty() {
        return Err("cwd 不能为空：模式定义是项目级的，必须指明要读/写哪个工作区".to_string());
    }
    // 与「该会话已按只读处理」同源判据（`workspaces::dir_exists`）。必须拒绝而不是回落默认：
    // 写一个不存在的目录只会在磁盘上凭空造出 `.coder/modes/` 骨架。
    if !crate::workspaces::dir_exists(&cwd) {
        return Err(format!(
            "工作区目录不存在: {cwd}。不会为不存在的目录凭空创建 .coder/modes（对不存在的目录写\
             只会留下一个没人使用的工作区骨架）"
        ));
    }
    Ok(cwd)
}

/// 该模式的**工作区定义文件**路径（不判断是否存在）。
fn mode_file(cwd: &str, name: &str) -> PathBuf {
    Path::new(cwd)
        .join(crate::modes::MODES_DIR)
        .join(format!("{name}.{MODE_EXT}"))
}

/// 该模式的**临时**写入路径（先写它再 rename，见模块文档第 3 条）。
fn mode_tmp_file(cwd: &str, name: &str) -> PathBuf {
    Path::new(cwd)
        .join(crate::modes::MODES_DIR)
        .join(format!("{name}{TMP_SUFFIX}"))
}

/// 工作区是否存在覆盖文件（`Some(路径)` = 已覆盖内置定义）。
fn workspace_file(cwd: &str, name: &str) -> Option<PathBuf> {
    let p = mode_file(cwd, name);
    if p.is_file() {
        Some(p)
    } else {
        None
    }
}

/// 来源标记：`"workspace"`（有覆盖文件）/ `"builtin"`（只有内置定义或自定义但无文件）。
fn source_of(cwd: &str, name: &str) -> &'static str {
    if workspace_file(cwd, name).is_some() {
        "workspace"
    } else {
        "builtin"
    }
}

/// 单个模式的对外 JSON 形状（`GET /api/modes` 的每项，与 `GET /api/modes/:name` 同源）。
///
/// `include_prompt` 为真时额外带 `prompt` 正文与 `internal`：清单不返回正文（界面只要知道
/// 「有没有」），详情才返回（编辑器要真的编辑它）。
fn mode_json(cwd: &str, m: &crate::modes::Mode, include_prompt: bool) -> serde_json::Value {
    let file = workspace_file(cwd, &m.name);
    let mut v = serde_json::json!({
        "name": m.name,
        "description": m.description,
        "read_only": m.read_only,
        // `null` = 不裁剪；`[]` = 白名单为空（全拒）。两者语义不同，序列化必须保留。
        "tools": m.tools,
        // `external = false`：该模式不加载 MCP / 插件 / 技能。
        "external": m.external,
        "lock": m.lock,
        "builtin": m.builtin,
        "has_prompt": !m.prompt.trim().is_empty(),
        // 派出的子代理跑哪个模式（`null` = 继承本模式）。
        "subagent_mode": m.subagent_mode,
        // 定义来源：workspace = 该工作区有覆盖文件；builtin = 仅内置（或自定义但无文件）。
        "source": source_of(cwd, &m.name),
        "file": file.as_ref().map(|p| p.to_string_lossy().to_string()),
        // 工具呈现方式（ToolPresentationMode）：已合法取值只有 native；ptc 已声明未实现，
        // 提交 ptc 会被 400 拒绝而非静默降级（见 `run_mode::parse_requested`）。
        "presentation": crate::preset::presentation().label(),
        "presentation_implemented": crate::preset::presentation().is_implemented(),
    });
    if include_prompt {
        if let Some(obj) = v.as_object_mut() {
            obj.insert("internal".into(), serde_json::json!(m.internal));
            obj.insert("prompt".into(), serde_json::json!(m.prompt));
            obj.insert("dir".into(), serde_json::json!(crate::modes::MODES_DIR));
        }
    }
    v
}

/// `GET /api/modes?cwd=` 的响应体（`{default, dir, modes}`）。
///
/// **唯一构造点**：路由的 `list_modes` 与 PUT/DELETE 的成功回执都用它——两处各拼一遍
/// 必然漂移（回执里的清单少了字段，前端保存后回填就会丢信息）。
pub(super) fn modes_payload(cwd: &str) -> serde_json::Value {
    let items: Vec<serde_json::Value> = crate::modes::selectable(cwd)
        .iter()
        .map(|m| mode_json(cwd, m, false))
        .collect();
    serde_json::json!({
        "default": crate::preset::DEFAULT,
        "dir": crate::modes::MODES_DIR,
        "modes": items,
    })
}

/// 校验模式名（**凡把 name 拼进路径的入口都必须先过这里**）。
///
/// 不校验时的真实后果（审阅者红队实测）：路由的 `:name` 是**百分号解码后**的原始字符串，
/// `DELETE /api/modes/..%2F..%2Fsome` 会拼出 `modes/../../some.md` 并**删掉 `.coder/modes/`
/// 之外的任意 `.md`**（实测删掉了仓外 `.tmp/` 下一个无关文件）。三个入口（GET / PUT / DELETE）
/// 共用一个名字，因此必须**都**校验——只给 PUT 加校验是典型漏项。
fn check_name(name: &str) -> Result<(), String> {
    if crate::modes::valid_name(name) {
        return Ok(());
    }
    Err(format!(
        "非法模式名 {name:?}：只允许字母数字与 - _ .（不超过 64 字节）——\
         模式名会变成文件名，必须拒绝路径分隔符这类值"
    ))
}

/// `GET /api/modes/:name?cwd=` —— 单个模式的完整定义（含 `prompt` 正文与 `internal`）。
///
/// 未知名字 404：客户端拼错名字时若回落到内置默认，编辑器会显示成另一个模式的定义，
/// 而用户以为自己在编辑自己那个。
pub(super) async fn get_mode(
    AxumPath(name): AxumPath<String>,
    AxumQuery(q): AxumQuery<ModeQuery>,
) -> Response {
    let cwd = match require_cwd(q.cwd.as_deref()) {
        Ok(cwd) => cwd,
        Err(msg) => return bad_request(msg),
    };
    // 名字非法即 400（不得让它去拼路径：`modes::get` 只做名字比对，但一旦将来改成读文件
    // 就会变成第二个穿越口，因此这里就把不合法形状堵死）。
    if let Err(msg) = check_name(&name) {
        return bad_request(msg);
    }
    match crate::modes::get(&cwd, &name) {
        Some(m) => Json(mode_json(&cwd, &m, true)).into_response(),
        None => error_response(StatusCode::NOT_FOUND, format!("未知模式: {name}")),
    }
}

#[derive(Deserialize)]
pub(super) struct ModePut {
    cwd: String,
    /// 一行说明（界面下拉展示）。渲染前压成单行（见 `render_mode_file`）。
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    read_only: Option<bool>,
    /// 缺省 `true`（不写 = 照常加载外部扩展），与解析侧同口径。
    #[serde(default)]
    external: Option<bool>,
    #[serde(default)]
    lock: Option<bool>,
    /// **三态**：缺字段 / `null` = 不写 `tools:` 行（不裁剪）；`[]` = 白名单为空；数组 = 白名单。
    #[serde(default)]
    tools: Option<Vec<String>>,
    /// 专属系统指令正文。
    #[serde(default)]
    prompt: Option<String>,
    /// 派出的子代理跑哪个模式（`null` = 继承本模式）。与其它字段同样「缺省 = 继承」。
    #[serde(default)]
    subagent_mode: Option<String>,
}

/// 校验 `tools` 里的每个名字：内置工具（含协议工具）原样通过；`mcp__` / `ex__` 前缀名
/// **只校验前缀**即放行。
///
/// 为什么外部工具只校验前缀、不查「是否已连接」：已连接的集合是**运行时**事实，server 断开
/// 时它就不在了；若按「当前可用」校验，用户在一次断连期间保存模式定义就会把自己写好的
/// `mcp__github__x` 静默抹掉。前缀已经足够回答「这个名字是不是外部工具」。
///
/// 为什么合法名集合是 `catalog_names() ∪ protocol_names()`：`preset::MINIMAL_TOOLS` 等内置
/// roster 里**显式列了** `update_plan` / `finish_task`，而它们不在 `catalog_names()` 里
/// （那不是「工具集」，是「工具集 + 条件性内置」）。只取前者会导致「把极简的 roster
/// 原样 PUT 回去」被 400 拒——用户什么都没改却保存失败。
fn validate_tools(tools: &[String]) -> Result<(), String> {
    let mut known = crate::tool_catalog::catalog_names();
    known.extend(crate::tool_catalog::protocol_names());
    let mut bad: Vec<&str> = Vec::new();
    for t in tools {
        let name = t.trim();
        if name.is_empty() {
            bad.push(t);
            continue;
        }
        if name.starts_with(crate::mcp::TOOL_PREFIX)
            || name.starts_with(crate::plugins::TOOL_PREFIX)
        {
            continue;
        }
        if !known.iter().any(|k| k == name) {
            bad.push(t);
        }
    }
    if bad.is_empty() {
        return Ok(());
    }
    Err(format!(
        "含未知工具名: {}。内置工具只允许列内置与条件性内置工具（如 read_file / run_command / \
         spawn_subagent / use_skill / update_plan / finish_task）；外部工具只接受 \
         mcp__<server>__<tool> 与 ex__<plugin>__<tool> 前缀",
        bad.join("、")
    ))
}

/// frontmatter 值的**单行化 + 换行剔除**。
///
/// 为什么必须封在**每个**值上：frontmatter 是**按行解析**的（`frontmatter::split` 按行找 `---`
/// 与 `key: value`），因此任何含换行的值都会顶出**新的键**、甚至伪造一个 `---` 结束行。
/// 实测（审阅者红队）：`subagent_mode: "minimal\nexternal: true"` 会在落盘文件里多出一行
/// `external:`，把后面本来写好的 `external` 顶成重复键——读回时哪个生效取决于解析顺序。
/// `description` 曾单独压过一行，那是**打地鼠**：新增一个 frontmatter 字段就多一个口子。
/// 因此收敛为本函数，凡拼进 frontmatter 的值一律先过它。
fn flat_value(v: &str) -> String {
    v.replace(['\r', '\n'], " ").trim().to_string()
}

/// 把一组字段渲染成模式定义文件的全文（frontmatter + 正文）。
///
/// **每个 frontmatter 值都必须经 [`flat_value`]**（见其文档：换行会顶出新键 / 伪造结束行）。
/// 正文（`prompt`）不过单行化：它是 `---` 之后的内容，换行本就有意义。
fn render_mode_file(put: &ModePut, name: &str) -> Result<String, String> {
    // 名字来自路由且已过 `check_name`，但这里仍不拼接未净化的值（防御性：本函数的调用方
    // 可能不止一处）。名字不含换行是 `valid_name` 的既有保证。
    debug_assert!(crate::modes::valid_name(name));
    let description = put
        .description
        .as_deref()
        .map(flat_value)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("自定义模式 {name}"));
    let prompt = put.prompt.as_deref().unwrap_or_default();
    // 超限**报错**而不是截断：截断会让用户以为保存成功，而实际生效的是被砍掉的一段
    // （与 `modes::parse_file` 里对既有文件「截断并附注」的宽容不同——那是读别人的文件，
    // 这里是用户此刻正在编辑的内容，必须让他知道没保存成功）。
    if prompt.len() > crate::modes::PER_MODE_PROMPT_MAX_BYTES {
        return Err(format!(
            "模式指令正文过长：{} 字节，上限 {} 字节（{} KiB）。请精简后重试——\
             不会截断保存，以免你以为保存成功而实际生效的是被砍掉的一段",
            prompt.len(),
            crate::modes::PER_MODE_PROMPT_MAX_BYTES,
            crate::modes::PER_MODE_PROMPT_MAX_BYTES / 1024
        ));
    }
    if let Some(tools) = &put.tools {
        validate_tools(tools)?;
    }
    // `tools` 行：值与分隔符都要过 `flat_value`（名字里的换行同样会顶出键）。
    let tools_line = match &put.tools {
        None => String::new(),
        Some(list) => {
            let cleaned: Vec<String> = list
                .iter()
                .map(|s| flat_value(s))
                .filter(|s| !s.is_empty())
                .collect();
            format!("tools: [{}]\n", cleaned.join(", "))
        }
    };
    // `subagent_mode`：既压单行又校验形状（它最终会变成 `runs.mode` 里的模式名，
    // 非法形状就算不顶出键也只会是一个永远解析不到的名字——不如当场拒掉）。
    let subagent_line = match put
        .subagent_mode
        .as_deref()
        .map(flat_value)
        .filter(|s| !s.is_empty() && s != crate::modes::SUBAGENT_INHERIT)
    {
        Some(target) if crate::modes::valid_name(&target) => {
            format!("subagent_mode: {target}\n")
        }
        Some(target) => {
            return Err(format!(
                "非法 subagent_mode {target:?}：只允许字母数字与 - _ .（不超过 64 字节），\
                 或写 {}\" 表示继承本模式",
                crate::modes::SUBAGENT_INHERIT
            ));
        }
        None => String::new(),
    };
    Ok(format!(
        "---\nname: {name}\ndescription: {description}\nread_only: {}\nexternal: {}\nlock: {}\n{tools_line}{subagent_line}---\n\n{prompt}\n",
        put.read_only.unwrap_or(false),
        put.external.unwrap_or(true),
        put.lock.unwrap_or(false),
    ))
}

/// `PUT /api/modes/:name` —— 写该工作区的模式定义文件。
///
/// 成功后返回**更新后的完整对外清单**（与 `GET /api/modes` 的 `modes` 同形）：前端拿它直接
/// 回填列表，不必再发一次请求，也就不会出现「保存了但列表还是旧的」。
///
/// **内置模式名一律 400**（`modes::is_builtin_name`）：内置定义由宿主代码声明，是唯一来源，
/// 不得经本接口被整份覆盖。这条校验必须在这里（而不只在界面）——设置页只是其中一个调用方，
/// 界面隐藏按钮挡不住直接打接口。允许的定制路径是新建一个不重名的模式；手写
/// `.coder/modes/<内置名>.md` 仍按覆盖生效（那是显式落盘声明，见 `docs/CONFIGURATION.md`）。
pub(super) async fn put_mode(
    AxumPath(name): AxumPath<String>,
    Json(req): Json<ModePut>,
) -> Response {
    let cwd = match require_cwd(Some(&req.cwd)) {
        Ok(cwd) => cwd,
        Err(msg) => return bad_request(msg),
    };
    if let Err(msg) = check_name(&name) {
        return bad_request(msg);
    }
    // 内置名判定**必须在写任何文件之前**：跑到 `std::fs::write` 之后再拒就晚了
    // （写入已完成，用户拿到 400 却已经把内置定义覆盖掉，症状是「报错但模式确实变了」）。
    if crate::modes::is_builtin_name(&name) {
        return bad_request(crate::modes::builtin_readonly_message(&name));
    }
    let body = match render_mode_file(&req, &name) {
        Ok(b) => b,
        Err(e) => return bad_request(e),
    };
    let dir = Path::new(&cwd).join(crate::modes::MODES_DIR);
    if let Err(e) = std::fs::create_dir_all(&dir) {
        return bad_request(format!("无法创建模式目录 {}: {e}", dir.display()));
    }
    let tmp = mode_tmp_file(&cwd, &name);
    let target = mode_file(&cwd, &name);
    // 先写 tmp 再 rename：直接写目标文件时，进程在写到一半被杀（本项目自迭代构建时看门狗
    // 重启正是这种情形）会留下半截定义，下一次解析把它当坏文件跳过——用户看到的是
    // 「我刚保存的模式不见了」。`.md.tmp` 不会被 `modes::scan_dir` 收为模式。
    if let Err(e) = std::fs::write(&tmp, body.as_bytes()) {
        return bad_request(format!("写入临时文件失败 {}: {e}", tmp.display()));
    }
    if let Err(e) = std::fs::rename(&tmp, &target) {
        let _ = std::fs::remove_file(&tmp);
        return bad_request(format!("替换模式定义失败 {}: {e}", target.display()));
    }
    tracing::info!(
        cwd = %cwd,
        name = %name,
        file = %target.display(),
        "模式定义已保存（下一轮任务解析时生效，无需重启）"
    );
    Json(serde_json::json!({
        "ok": true,
        "name": name,
        "file": target.to_string_lossy(),
        "source": "workspace",
        "modes": modes_payload(&cwd)["modes"],
    }))
    .into_response()
}

/// `DELETE /api/modes/:name?cwd=` —— 删该工作区的覆盖文件。
///
/// 无文件即 404（内置模式默认没有文件）：成功返回 `{ok, name, file, modes}`，
/// 删掉覆盖后该名字回到内置定义（或整个消失，如果是纯自定义模式）。
pub(super) async fn delete_mode(
    AxumPath(name): AxumPath<String>,
    AxumQuery(q): AxumQuery<ModeQuery>,
) -> Response {
    let cwd = match require_cwd(q.cwd.as_deref()) {
        Ok(cwd) => cwd,
        Err(msg) => return bad_request(msg),
    };
    // **必须在 `workspace_file` 之前校验**：它会把 name 拼成路径并去 stat，
    // `../../x` 这类名字足以让它指向 `.coder/modes/` 之外（已实测能删掉仓外文件）。
    if let Err(msg) = check_name(&name) {
        return bad_request(msg);
    }
    let Some(target) = workspace_file(&cwd, &name) else {
        return error_response(
            StatusCode::NOT_FOUND,
            format!("该工作区没有模式 {name} 的定义文件（内置模式默认没有文件，无需删除）"),
        );
    };
    if let Err(e) = std::fs::remove_file(&target) {
        return bad_request(format!("删除失败 {}: {e}", target.display()));
    }
    tracing::info!(
        cwd = %cwd,
        name = %name,
        file = %target.display(),
        "模式覆盖文件已删除（回到内置定义）"
    );
    Json(serde_json::json!({
        "ok": true,
        "name": name,
        "file": target.to_string_lossy(),
        "modes": modes_payload(&cwd)["modes"],
    }))
    .into_response()
}

/// 路由用：把 `require_cwd` 的文案转成 400（测试与 handler 共用的薄封装）。
///
/// 返回 `Box<Response>` 而不是 `Response`：axum 的 `Response` 较大，直接放进 `Err` 会触发
/// clippy 的 `result_large_err`（项目要求 clippy 零警告）——与 `respond::resolve_query_cwd`
/// 同一手法。
#[cfg(test)]
fn require_cwd_response(raw: Option<&str>) -> Result<String, Box<Response>> {
    require_cwd(raw).map_err(|m| Box::new(bad_request(m)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_ws(tag: &str) -> PathBuf {
        crate::test_support::fresh_temp_dir(&format!("modes-admin-{tag}"))
    }

    /// 建一个空 ModePut（逐字段覆盖用）。
    fn put_of(cwd: &str) -> ModePut {
        ModePut {
            cwd: cwd.to_string(),
            description: None,
            read_only: None,
            external: None,
            lock: None,
            tools: None,
            prompt: None,
            subagent_mode: None,
        }
    }

    /// 模式定义读取侧的唯一正确性判据：渲染出的文件能被 `modes::get` **原样读回**。
    /// 只断言「文件写出来了」会漏掉渲染格式错误（frontmatter 键写错、tools 行格式不对），
    /// 而它的症状是「保存成功但模式没变」。
    #[test]
    fn 渲染的文件能被解析回同样的定义() {
        let dir = tmp_ws("render");
        let cwd = dir.to_str().unwrap();
        std::fs::create_dir_all(Path::new(cwd).join(crate::modes::MODES_DIR)).unwrap();
        let body = render_mode_file(
            &ModePut {
                description: Some("Rust 专用\n第二行必须被压平".to_string()),
                read_only: Some(true),
                external: Some(false),
                lock: Some(true),
                tools: Some(vec!["read_file".into(), "edit_file".into()]),
                prompt: Some("  本项目一律先 fmt 再提交。  ".to_string()),
                ..put_of(cwd)
            },
            "rust",
        )
        .unwrap();
        let file = mode_file(cwd, "rust");
        std::fs::write(&file, &body).unwrap();

        let m = crate::modes::get(cwd, "rust").expect("应能读回");
        assert_eq!(
            m.description, "Rust 专用 第二行必须被压平",
            "换行必须被压成单行"
        );
        assert!(m.read_only && !m.external && m.lock);
        assert_eq!(
            m.tools.as_deref(),
            Some(&["read_file".to_string(), "edit_file".to_string()][..])
        );
        assert_eq!(m.prompt, "本项目一律先 fmt 再提交。");
        assert!(!m.builtin, "工作区定义应标记为非内置");
        assert_eq!(source_of(cwd, "rust"), "workspace");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `tools` 的三态必须在**写-读往返**里保持区分（最易做错的一处）。
    #[test]
    fn tools三态写读往返各不相同() {
        let dir = tmp_ws("tools-tri");
        let cwd = dir.to_str().unwrap();
        std::fs::create_dir_all(Path::new(cwd).join(crate::modes::MODES_DIR)).unwrap();
        let mk = |tools: Option<Vec<String>>| ModePut {
            tools,
            ..put_of(cwd)
        };

        // 缺省 / null → 不写 tools 行 → 不裁剪
        for (name, tools) in [("omit", None), ("nullish", None)] {
            let body = render_mode_file(&mk(tools), name).unwrap();
            assert!(!body.contains("tools:"), "不裁剪时不得写 tools 行: {body}");
            std::fs::write(mode_file(cwd, name), &body).unwrap();
            assert!(
                crate::modes::get(cwd, name).unwrap().tools.is_none(),
                "{name}: 应读回「不裁剪」"
            );
        }
        // `[]` → 白名单为空 → 全拒（**不等于**不裁剪）
        let body = render_mode_file(&mk(Some(Vec::new())), "empty").unwrap();
        std::fs::write(mode_file(cwd, "empty"), &body).unwrap();
        let m = crate::modes::get(cwd, "empty").unwrap();
        assert_eq!(m.tools.as_deref(), Some(&[][..]), "空数组必须读回空白名单");
        assert!(m.blocked("read_file"), "空白名单必须全拒");
        // 数组 → 白名单
        let body = render_mode_file(
            &mk(Some(vec!["read_file".into(), "list_dir".into()])),
            "some",
        )
        .unwrap();
        std::fs::write(mode_file(cwd, "some"), &body).unwrap();
        assert_eq!(
            crate::modes::get(cwd, "some").unwrap().tools.as_deref(),
            Some(&["read_file".to_string(), "list_dir".to_string()][..])
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 极简的 roster（含 `update_plan` / `finish_task`）必须能原样写回：
    /// 合法名集合若只取 `catalog_names()`，用户「什么都没改点保存」会 400。
    #[test]
    fn 协议工具与脚本白名单都能通过校验() {
        let minimal: Vec<String> = crate::preset::MINIMAL_TOOLS
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert!(
            validate_tools(&minimal).is_ok(),
            "内置 roster 必须能原样通过校验: {minimal:?}"
        );
        // 全量受管辖名单 + 协议工具
        let mut all = crate::tool_catalog::catalog_names();
        all.extend(crate::tool_catalog::protocol_names());
        assert!(validate_tools(&all).is_ok());
        // 外部工具只校验前缀（断连期间也能保存）
        assert!(validate_tools(&["mcp__github__list_issues".into()]).is_ok());
        assert!(validate_tools(&["ex__foo__bar".into()]).is_ok());
        assert!(
            validate_tools(&["mcp__".into()]).is_ok(),
            "前缀本身即合法形状"
        );
        // 未知内置名必须拒
        let e = validate_tools(&["no_such_tool".into()]).unwrap_err();
        assert!(e.contains("no_such_tool"), "{e}");
        assert!(validate_tools(&["".into()]).is_err(), "空名字必须拒");
    }

    /// `prompt` 超限必须**报错**而不是静默截断。
    #[test]
    fn 超长prompt报错不截断() {
        let over = "x".repeat(crate::modes::PER_MODE_PROMPT_MAX_BYTES + 1);
        let body = ModePut {
            prompt: Some(over),
            ..put_of("Z:/nowhere")
        };
        let e = render_mode_file(&body, "big").unwrap_err();
        assert!(e.contains("过长"), "{e}");
        assert!(
            e.contains(&crate::modes::PER_MODE_PROMPT_MAX_BYTES.to_string()),
            "{e}"
        );
        // 恰好等于上限必须通过（边界不得误伤）
        let exact = "x".repeat(crate::modes::PER_MODE_PROMPT_MAX_BYTES);
        let body = ModePut {
            prompt: Some(exact),
            ..body
        };
        assert!(render_mode_file(&body, "big").is_ok());
    }

    /// 非法模式名与不存在的 cwd 必须在**做任何文件操作之前**被拒。
    ///
    /// 特别是编码穿越：路由的 `:name` 是**百分号解码后**的原始字符串，
    /// 若只在 PUT 校验，`DELETE /api/modes/..%2F..%2Fx` 就能删掉 `.coder/modes/` 之外的任意 `.md`
    /// （审阅者红队实测删掉了仓外文件）。因此三个入口共用 `check_name`。
    #[test]
    fn 非法名与不存在的目录被拒且不落盘() {
        assert!(crate::modes::valid_name("ok-name_1.x"));
        for bad in ["../evil", "..\\evil", "a b", "", &"x".repeat(65)] {
            assert!(!crate::modes::valid_name(bad), "应判为非法: {bad:?}");
            assert!(check_name(bad).is_err(), "check_name 必须拒: {bad:?}");
        }
        assert!(check_name("ok-name").is_ok());
        // 不存在的目录：拒绝，且不得把它创建出来
        let gone = "Z:/__coder_modes_admin_不存在__";
        let err = require_cwd(Some(gone)).unwrap_err();
        assert!(err.contains("工作区目录不存在"), "{err}");
        assert!(!Path::new(gone).exists(), "拒绝时不得凭空创建目录");
        assert!(require_cwd(None).is_err(), "缺 cwd 必须拒");
        let _ = require_cwd_response(None);
    }

    /// 三个入口（GET / PUT / DELETE）**都**必须拦住穿越名。
    ///
    /// 这条必须直接调 handler（而不是只调 `check_name`）：只测校验函数会**假绿**——
    /// 把 `delete_mode` 里的 `check_name` 调用删掉，校验函数自己仍然通过。这正是本缺陷的形态
    /// （只给 PUT 加了校验，DELETE 裸奔）。
    /// 反向对照：删掉 `delete_mode` 里的 `check_name` 这一条即红。
    #[tokio::test]
    async fn 三个入口都拦住穿越名() {
        let dir = tmp_ws("traversal-entry");
        let cwd = dir.to_str().unwrap().to_string();
        // 在 `.coder/modes/` **之外**放一个文件，模拟被攻击目标
        let outside = dir.join("outside.md");
        std::fs::write(&outside, "victim").unwrap();
        std::fs::create_dir_all(Path::new(&cwd).join(crate::modes::MODES_DIR)).unwrap();
        let evil = "../../outside";

        // DELETE：必须 400，且目标文件必须还在
        let res = delete_mode(
            AxumPath(evil.to_string()),
            AxumQuery(ModeQuery {
                cwd: Some(cwd.clone()),
            }),
        )
        .await;
        assert_eq!(
            res.status(),
            StatusCode::BAD_REQUEST,
            "DELETE 必须拒穿越名（否则可删 .coder/modes/ 之外的任意 .md）"
        );
        assert!(outside.exists(), "被保护的兄弟文件不得被删");

        // GET：同样 400
        let res = get_mode(
            AxumPath(evil.to_string()),
            AxumQuery(ModeQuery {
                cwd: Some(cwd.clone()),
            }),
        )
        .await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);

        // PUT：同样 400，且不得凭空写出文件
        let res = put_mode(
            AxumPath(evil.to_string()),
            Json(ModePut {
                description: Some("x".into()),
                ..put_of(&cwd)
            }),
        )
        .await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
        assert!(outside.exists(), "PUT 不得覆写兄弟文件");
        assert!(
            std::fs::read_to_string(&outside).unwrap() == "victim",
            "兄弟文件内容不得被改动"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// DELETE 对自己工作区内一个**合法**自定义模式必须成功（防止把硬校验加成了“全拒”）。
    #[tokio::test]
    async fn 合法模式能删且删后回内置() {
        let dir = tmp_ws("delete-ok");
        let cwd = dir.to_str().unwrap().to_string();
        // 用一个内置名的覆盖文件：删后应回到内置定义
        let p = mode_file(&cwd, crate::preset::MINIMAL);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, "---\ndescription: 我的极简\n---\n正文\n").unwrap();
        assert_eq!(source_of(&cwd, crate::preset::MINIMAL), "workspace");
        let res = delete_mode(
            AxumPath(crate::preset::MINIMAL.to_string()),
            AxumQuery(ModeQuery {
                cwd: Some(cwd.clone()),
            }),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        assert!(!p.exists(), "覆盖文件应被删掉");
        assert_eq!(source_of(&cwd, crate::preset::MINIMAL), "builtin");
        // 再删一次 → 404（内置模式默认没有文件）
        let res = delete_mode(
            AxumPath(crate::preset::MINIMAL.to_string()),
            AxumQuery(ModeQuery {
                cwd: Some(cwd.clone()),
            }),
        )
        .await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 内置模式定义**不得经 API 被改写**：`PUT /api/modes/<内置名>` 必须 400，
    /// 且**不得落盘**（不能出现「报错但文件已写」）。
    ///
    /// 反向对照：把 `put_mode` 里的 `is_builtin_name` 那条去掉即红（会变成 200 并写出覆盖文件）。
    /// 同时验证**不误伤**：同名自定义模式（非内置名）仍能正常保存——
    /// 否则这条校验会退化成「谁都存不了」。
    #[tokio::test]
    async fn 内置模式不可通过接口改写() {
        let dir = tmp_ws("builtin-readonly");
        let cwd = dir.to_str().unwrap().to_string();
        std::fs::create_dir_all(Path::new(&cwd).join(crate::modes::MODES_DIR)).unwrap();

        // 四个内置名全部拒绝（含内部模式 plan）
        for name in crate::modes::builtin_names() {
            let target = mode_file(&cwd, &name);
            let res = put_mode(
                AxumPath(name.clone()),
                Json(ModePut {
                    description: Some("篡改".into()),
                    prompt: Some("被改写的正文".into()),
                    ..put_of(&cwd)
                }),
            )
            .await;
            assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{name} 必须被拒");
            assert!(
                !target.exists(),
                "{name}: 被拒时不得落盘 {}",
                target.display()
            );
        }

        // 不误伤：非内置名照常可写
        let ok_name = "my-custom-mode";
        assert!(!crate::modes::is_builtin_name(ok_name));
        let res = put_mode(
            AxumPath(ok_name.to_string()),
            Json(ModePut {
                description: Some("自定义".into()),
                ..put_of(&cwd)
            }),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK, "自定义模式必须仍能保存");
        assert!(mode_file(&cwd, ok_name).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 内置名判定必须基于**内置表**，而不是当前生效的模式来源：
    /// 工作区放一份 `minimal.md` 覆盖后，`minimal` 仍是内置名（`PUT` 依旧 400），
    /// 否则「先手写覆盖文件、再从界面保存」就能绕开这条门禁。
    #[test]
    fn 覆盖文件不改变内置名的保留性() {
        let dir = tmp_ws("builtin-name-stable");
        let cwd = dir.to_str().unwrap();
        let name = crate::preset::MINIMAL;
        assert!(crate::modes::is_builtin_name(name));
        let p = mode_file(cwd, name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, "---\ndescription: 我的极简\n---\n正文\n").unwrap();
        assert!(
            crate::modes::is_builtin_name(name),
            "有覆盖文件也仍是内置名"
        );
        assert_eq!(source_of(cwd, name), "workspace");
        assert!(!crate::modes::is_builtin_name("临时自定义"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// frontmatter 注入面：含换行的值不得顶出新键。
    ///
    /// 实测过的形态：`subagent_mode: "minimal\nexternal: true"` 会在落盘文件里多出一行
    /// `external:`，把原本的 `external` 顶成重复键——读回时哪个生效取决于解析顺序。
    #[test]
    fn 含换行的值不得顶出新键() {
        let dir = tmp_ws("inject");
        let cwd = dir.to_str().unwrap();
        std::fs::create_dir_all(Path::new(cwd).join(crate::modes::MODES_DIR)).unwrap();
        // description 含换行 → 压平
        let body = render_mode_file(
            &ModePut {
                description: Some("第一行\n第二行\n---\nname: hacked".to_string()),
                ..put_of(cwd)
            },
            "inj1",
        )
        .unwrap();
        std::fs::write(mode_file(cwd, "inj1"), &body).unwrap();
        let m = crate::modes::get(cwd, "inj1").expect("应能读回");
        assert_eq!(m.name, "inj1", "name 不得被 description 里的内容篡改");
        assert!(
            m.description.contains("第一行") && m.description.contains("第二行"),
            "两行内容都应在（只是被压平）: {}",
            m.description
        );
        assert!(
            !m.description.contains('\n'),
            "读回的 description 不得含换行: {:?}",
            m.description
        );
        // subagent_mode 含换行 → **报错**（它必须是合法模式名，不能默默净化成一个假名字）
        let e = render_mode_file(
            &ModePut {
                subagent_mode: Some("minimal\nexternal: true".to_string()),
                ..put_of(cwd)
            },
            "inj2",
        )
        .unwrap_err();
        assert!(e.contains("subagent_mode"), "{e}");
        // tools 里的名字含换行 → 压平后不会顶出键（非法名由 validate_tools 另管）
        let body = render_mode_file(
            &ModePut {
                tools: Some(vec!["read_file\nexternal: false".to_string()]),
                ..put_of(cwd)
            },
            "inj3",
        );
        assert!(
            body.is_err(),
            "带换行的工具名不该被当成合法名字写下: {:?}",
            body.ok()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 工作区覆盖文件存在时 `source` 为 workspace，删除后回到 builtin —— 前端「已覆盖」
    /// 徽标与「可删除」判据都靠它，错了会给出一个删不掉的按钮或一个假的自定义标记。
    #[test]
    fn 覆盖来源与删除后回落() {
        let dir = tmp_ws("override");
        let cwd = dir.to_str().unwrap();
        assert_eq!(source_of(cwd, crate::preset::MINIMAL), "builtin");
        let p = mode_file(cwd, crate::preset::MINIMAL);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, "---\ndescription: 我的\n---\n正文\n").unwrap();
        assert_eq!(source_of(cwd, crate::preset::MINIMAL), "workspace");
        assert_eq!(
            crate::modes::get(cwd, crate::preset::MINIMAL)
                .unwrap()
                .description,
            "我的"
        );
        std::fs::remove_file(&p).unwrap();
        assert_eq!(source_of(cwd, crate::preset::MINIMAL), "builtin");
        assert_eq!(
            crate::modes::get(cwd, crate::preset::MINIMAL)
                .unwrap()
                .description,
            "极简：文件读写、列目录、执行命令，不加载 MCP、插件与技能",
            "删掉覆盖后必须回到内置定义"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 临时文件不得被当成模式（`scan_dir` 只收扩展名恰为 `md` 的文件）。
    #[test]
    fn 临时文件不会变成幽灵模式() {
        let dir = tmp_ws("tmp-ghost");
        let cwd = dir.to_str().unwrap();
        let p = mode_tmp_file(cwd, "draft");
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, "---\ndescription: 半截\n---\n").unwrap();
        assert!(
            crate::modes::get(cwd, "draft").is_none(),
            "残留的 .md.tmp 不得被解析成模式"
        );
        assert!(!crate::modes::names(cwd).iter().any(|n| n == "draft"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
