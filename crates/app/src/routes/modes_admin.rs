//! 模式定义的**读写端点**：列表 / 详情 / 新建与编辑 / 删除。
//!
//! # 一个端点，一个职责
//!
//! 模式定义的权威是 [`crate::modes`]（内置表 + 全局 `<数据目录>/modes/*.md` +
//! 项目级 `<cwd>/.coder/modes/*.md`）。本模块只做**文件层的增删改查**：
//!
//! | 端点 | 语义 |
//! |---|---|
//! | `GET /api/modes?cwd=` | 对外提供的模式清单（复用 [`modes_payload`]） |
//! | `GET /api/modes/:name?cwd=` | 单个模式完整定义（含 `prompt` 正文与 `internal`） |
//! | `PUT /api/modes/:name` | 写 `<scope>/<name>.md`（`scope` 缺省 = 项目级） |
//! | `DELETE /api/modes/:name?cwd=&scope=` | 删该 `.md`（无文件即 404） |
//!
//! # 作用域（`scope`）：项目级 / 全局
//!
//! 模式定义有**两层文件载体**（读时还有内置表那一层，但内置定义不可经本接口写）：
//!
//! - `scope=project`（**缺省**）：`<cwd>/.coder/modes/<name>.md`——只属于该工作区，
//!   优先级最高（覆盖同名全局与内置定义）。
//! - `scope=global`：`<数据目录>/modes/<name>.md`——这台机器上**所有工作区共用**。
//!
//! 为什么缺省是项目级而不是全局：升级前该接口只写项目级，缺省保持它就不会让老客户端
//! （不带 `scope`）的行为静默改变；而「全局」是一次**显式**选择。
//!
//! `/api/modes` 清单里每项带 `source`（`builtin` / `global` / `workspace`）与 `file`，
//! 界面据此得知一份定义此刻来自哪一层、该去哪一层编辑。`workspace` 是项目级的**历史字面值**，
//! 不改名（前端与文档早已按它取值）。
//!
//! # 为什么写操作只写文件、不写库
//!
//! 模式没有任何库表：它由「内置表 + 全局文件 + 项目级文件」在**每轮解析时**现算（见
//! `crate::modes` 的模块文档）。因此「保存」就是把文件写好——写完下一次 `modes::collect`
//! 自然读到，**下一轮任务即生效**，不需要重启、也不需要 reload 端点。
//!
//! # 三条必须守住的纪律
//!
//! 1. **项目级写必须校验 cwd 存在，绝不凭空造目录**：对不存在的目录写只会在磁盘上留下一个
//!    `.coder/modes/` 骨架，而那个工作区根本不存在（与旧工具开关端点同一条教训）。
//!    全局层不依赖 cwd，因此写全局时**不需要** cwd，也不校验它。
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

use crate::modes::ModeOrigin;

use super::respond::{bad_request, error_response};

/// 临时文件后缀（见模块文档第 3 条）：`mode.md.tmp`。
const TMP_SUFFIX: &str = ".md.tmp";

/// 查询参数（`GET` 与 `DELETE` 共用）。
#[derive(Deserialize)]
pub(super) struct ModeQuery {
    pub(super) cwd: Option<String>,
    /// 作用域（`project` / `global`）。缺省 `project`（缺省值语义见模块文档）。
    pub(super) scope: Option<String>,
}

/// 写请求的作用域解析结果：一层定义文件的落点。
///
/// `cwd` 只有项目级才需要（全局层不依赖工作区），因此把它放在 enum 里而不是函数参数：
/// 「全局层要求 cwd」这种不变量由类型表达，写错就编译不过。
#[derive(Debug, Clone, PartialEq, Eq)]
enum Target {
    Project(String),
    Global,
}

impl Target {
    /// 日志用的作用域名。
    fn scope_label(&self) -> &'static str {
        match self {
            Target::Project(_) => "project",
            Target::Global => "global",
        }
    }

    /// 对外 `source` 字面值（与 [`crate::modes::ModeOrigin::label`] 同口径：
    /// 项目级 = `workspace` 是历史字面值，不改）。
    fn source_label(&self) -> &'static str {
        match self {
            Target::Project(_) => ModeOrigin::Project.label(),
            Target::Global => ModeOrigin::Global.label(),
        }
    }

    /// 回执里回填清单用的 `cwd`：项目级用它；全局写不依赖 cwd（清单也按空 cwd 生成，
    /// 仍然能列出内置 + 全局定义）。
    fn cwd_for_payload(&self) -> String {
        match self {
            Target::Project(cwd) => cwd.clone(),
            Target::Global => String::new(),
        }
    }

    /// 本层对应的 [`ModeOrigin`]（读侧精确寻址用，见 `crate::modes::get_in`）。
    fn origin(&self) -> ModeOrigin {
        match self {
            Target::Project(_) => ModeOrigin::Project,
            Target::Global => ModeOrigin::Global,
        }
    }

    /// 按 `scope` 字面值解析层级，**读取语义**：`project` 只要求 cwd 非空，**不要求目录存在**。
    ///
    /// 为什么与写侧的 [`resolve_target`] 不同、而不能直接复用它：写侧必须拒绝不存在的目录
    /// （否则会在磁盘上凭空造出 `.coder/modes/` 骨架），而读侧面对一个刚被删掉的工作区
    /// 应当返回空清单/404，而不是 400。两处判据不同是**有意**的，因此各自一个函数。
    fn from_scope(raw: &str, raw_cwd: Option<&str>) -> Result<Target, String> {
        match raw {
            "project" => {
                let cwd = raw_cwd.unwrap_or_default().trim().to_string();
                if cwd.is_empty() {
                    return Err(
                        "scope=project 需要 cwd：项目级定义必须指明哪个工作区（想读全局请传 scope=global）"
                            .to_string(),
                    );
                }
                Ok(Target::Project(cwd))
            }
            "global" => Ok(Target::Global),
            other => Err(format!(
                "未知 scope {other:?}：只允许 \"project\"（当前工作区）或 \"global\"（所有工作区共用）"
            )),
        }
    }
}

/// 解析并校验作用域。缺省 = 项目级（见模块文档）。未知值报错，不静默降级。
///
/// `raw` 为 `None`（未传）或空串都按缺省处理；显式给了别的值一律 400——「以为写进了全局、
/// 实际写进了项目级」与「以为写进了项目级、实际污染了全局」是两种对称的事故。
fn resolve_target(raw_scope: Option<&str>, raw_cwd: Option<&str>) -> Result<Target, String> {
    let scope = raw_scope.unwrap_or("").trim();
    match scope {
        // 缺省 = 项目级（升级前的行为）。
        "" | "project" => Ok(Target::Project(require_cwd(raw_cwd)?)),
        "global" => Ok(Target::Global),
        other => Err(format!(
            "未知 scope {other:?}：只允许 \"project\"（写当前工作区 .coder/modes/）或 \
             \"global\"（写全局 <数据目录>/modes/）"
        )),
    }
}

/// 归一并校验项目级的 `cwd`：空 / 目录不存在 → 文案（由调用方转 400）。
///
/// 只返回文案不返回 `Response`：构造响应是 handler 的事，且 `Result<_, Response>` 的
/// Err 分支太大（clippy `result_large_err`），校验函数会被每个 handler 复制一份响应体。
fn require_cwd(raw: Option<&str>) -> Result<String, String> {
    let cwd = raw.unwrap_or_default().trim().to_string();
    if cwd.is_empty() {
        return Err(
            "cwd 不能为空：项目级模式定义必须指明要读/写哪个工作区（想写全局请传 scope=global）"
                .to_string(),
        );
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

/// 某层级下该模式**定义文件**的目录（不判断是否存在）。
fn scope_dir(target: &Target) -> PathBuf {
    match target {
        Target::Project(cwd) => Path::new(cwd).join(crate::modes::MODES_DIR),
        Target::Global => crate::paths::modes_dir(),
    }
}

/// 该模式的**容器目录**（`<层>/modes/<模式名>/`）：定义文件与专属技能都住在它里面。
///
/// 容器是模式在磁盘上的完整单元——`mode.md`（定义）+ `skills/`（专属技能，可选）。
/// 两处都从本函数派生，因此「定义在哪」与「专属技能在哪」永远不会分叉。
fn mode_container_in(target: &Target, name: &str) -> PathBuf {
    scope_dir(target).join(name)
}

/// 该模式在指定层级下的**定义文件**路径（不判断是否存在；项目级才用 `cwd`）。
fn mode_file_in(target: &Target, name: &str) -> PathBuf {
    mode_container_in(target, name).join(crate::modes::MODE_FILE)
}

/// 该模式在指定层级下的**临时**写入路径（先写它再 rename，见模块文档第 3 条）。
///
/// 落在**容器内**而不是 `.coder/modes/` 根：与目标同目录才能保证 rename 是同一文件系统上的
/// 原子替换（跨卷 rename 会失败），也避免根目录里出现以 `.tmp` 结尾的散落文件。
/// 名字以 `.md.tmp` 结尾，而 `modes::scan_dir` 只收**目录**并只认容器内的 `mode.md`，
/// 因此残留的 tmp 不会变成幽灵模式。
fn mode_tmp_file_in(target: &Target, name: &str) -> PathBuf {
    mode_container_in(target, name).join(format!("{}{TMP_SUFFIX}", crate::modes::MODE_FILE))
}

/// 该模式的**专属技能目录**（`<层>/modes/<模式名>/skills/`）。
///
/// 与 `crate::skills::mode_skills_dir_of` 同源关系：那边按**定义文件路径**推目录（读侧，
/// 因为定义来自 `modes::collect` 的解析结果），这边按**层级 + 名字**推（写侧，此刻可能
/// 还没有文件）。两条都落在容器内，因此**定义的落点与专属技能的落点永不分离**。
fn mode_skills_dir_in(target: &Target, name: &str) -> PathBuf {
    mode_container_in(target, name).join(crate::modes::MODE_SKILLS_DIR)
}

/// 该模式在某一层级是否有定义文件。
fn file_in(target: &Target, name: &str) -> Option<PathBuf> {
    let p = mode_file_in(target, name);
    if p.is_file() {
        Some(p)
    } else {
        None
    }
}

/// 来源标记（对外字段 `source`）与文件路径：`builtin`（仅内置表，无文件）/
/// `global`（全局文件）/ `workspace`（项目级文件，`workspace` 是历史字面值）。
///
/// **以解析出的层叠结果为准**（[`crate::modes::Mode::origin`]），而不是「工作区有没有同名文件」：
/// 一个名字可能在全局与项目级各有一份文件，此刻生效的是**项目级**那份，界面的编辑/删除必须
/// 指向那一份（否则「删掉显示的定义」会删错层、删完界面还显示着同一份——因为它其实来自另一层）。
fn source_and_file(cwd: &str, m: &crate::modes::Mode) -> (&'static str, Option<PathBuf>) {
    match m.origin {
        // 内置表（可能无文件，也允许用户手写覆盖文件；那一刻 origin 会变成对应层级）。
        ModeOrigin::Builtin => ("builtin", None),
        ModeOrigin::Global => (
            ModeOrigin::Global.label(),
            file_in(&Target::Global, &m.name),
        ),
        ModeOrigin::Project => {
            let t = Target::Project(cwd.to_string());
            (ModeOrigin::Project.label(), file_in(&t, &m.name))
        }
    }
}

/// 单个模式的对外 JSON 形状（`GET /api/modes` 的每项，与 `GET /api/modes/:name` 同源）。
///
/// `include_prompt` 为真时额外带 `prompt` 正文与 `internal`：清单不返回正文（界面只要知道
/// 「有没有」），详情才返回（编辑器要真的编辑它）。
///
/// `covered`：这一条是不是**被更高优先层压住**的那份（见 `modes_payload`）。
/// 清单里两种条目共用这一个形状，靠本字段区分——界面据此给行加「已覆盖」徽标。
fn mode_json(cwd: &str, m: &crate::modes::Mode, include_prompt: bool) -> serde_json::Value {
    let (source, file) = source_and_file(cwd, m);
    // 由 `origin` 与「此刻生效的那一份是谁」比对得出，不依赖调用方传参
    // ——两处各判一次会出现「行上没标被覆盖、而它确实被覆盖」这种自相矛盾。
    let covered = crate::modes::get(cwd, &m.name)
        .map(|live| live.origin != m.origin)
        .unwrap_or(false);
    let mut v = serde_json::json!({
        "name": m.name,
        "description": m.description,
        "read_only": m.read_only,
        // `null` = 不裁剪；`[]` = 白名单为空（全拒）。两者语义不同，序列化必须保留。
        "tools": m.tools,
        // `external = false`：该模式不加载 MCP / 插件 / 技能。
        "external": m.external,
        // 技能加载策略：`"all"` / `"none"` / 名字数组（三态各自可辨）。
        // 走 `ModeSkills::to_json` 单点转换——手写一遍 match 必然与解析侧漂移。
        "skills": m.skills.to_json(),
        "lock": m.lock,
        "builtin": m.builtin,
        "has_prompt": !m.prompt.trim().is_empty(),
        // 定义来源：builtin = 仅内置表；global = 全局文件；workspace = 项目级文件。
        "source": source,
        // true = 这一条**没有生效**（同名定义在更高优先层也存在，见 `modes_payload`）。
        // 界面据此加「已覆盖」徽标：不说清的话用户会以为「这份定义没起作用」是坏了。
        "covered": covered,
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
            obj.insert(
                "global_dir".into(),
                serde_json::json!(crate::paths::modes_dir().to_string_lossy()),
            );
            // 这份定义此刻从哪一层读来（`source` 的同一份判据，单独给出便于编辑器定位作用域）。
            obj.insert("origin".into(), serde_json::json!(source));
        }
    }
    v
}

/// `GET /api/modes` 单条 JSON 形状的**测试可见包装**。
///
/// 存在理由：测试要断言「对外字段里没有某个键」（例如已删除的 `subagent_mode`），
/// 而那个形状由本模块的私有 `mode_json` 构造。把形状复制一份进测试是**必然漂移**的做法
/// （改了下游、测试还绿），所以开一个只对 `cfg(test)` 可见的转发口。
#[cfg(test)]
pub(crate) fn mode_json_for_test(cwd: &str, m: &crate::modes::Mode) -> serde_json::Value {
    mode_json(cwd, m, false)
}

/// `GET /api/modes?cwd=` 的响应体（`{default, dir, global_dir, modes, covered}`）。
///
/// **唯一构造点**：路由的 `list_modes` 与 PUT/DELETE 的成功回执都用它——两处各拼一遍
/// 必然漂移（回执里的清单少了字段，前端保存后回填就会丢信息）。
///
/// `covered`：**被更高优先层覆盖掉**的同名定义（见 [`crate::modes::shadowed_in`]）。
/// `modes` 是层叠去重的结果（一个名字只出现一条，生效的那条），因此两层同名时
/// 另一层那份在界面上**整条不可见**——它仍在磁盘上、仍能被 `scope` 精准寻址，
/// 用户却不知道它存在（也就不会去删它），而它会在别的 cwd 里突然又生效。
/// 这是典型的静默缺陷，因此清单把它如实带出来，由设置页按层分组一并列出。
///
/// **不含 `prompt` 正文**（同 `modes`）：清单不返回正文，编辑器要正文时按 `scope` 取详情。
pub(super) fn modes_payload(cwd: &str) -> serde_json::Value {
    let live = crate::modes::selectable(cwd);
    let items: Vec<serde_json::Value> = live.iter().map(|m| mode_json(cwd, m, false)).collect();
    // `shadowed_in` 自己会说「这一层有没有、以及是不是真的被压住了」，
    // 因此这里只需把两个候选层各问一次，不必在调用点重写一遍层级判据。
    let mut covered: Vec<serde_json::Value> = Vec::new();
    for m in &live {
        for lower in [ModeOrigin::Global, ModeOrigin::Builtin] {
            if let Some(hidden) = crate::modes::shadowed_in(cwd, &m.name, lower) {
                covered.push(mode_json(cwd, &hidden, false));
            }
        }
    }
    serde_json::json!({
        "default": crate::preset::DEFAULT,
        "dir": crate::modes::MODES_DIR,
        // 全局层落点（界面「作用域」切换要以它为准，不硬编码数据目录）。
        "global_dir": crate::paths::modes_dir().to_string_lossy(),
        "modes": items,
        "covered": covered,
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

/// `GET /api/modes/:name?cwd=&scope=` —— 单个模式的完整定义（含 `prompt` 正文与 `internal`）。
///
/// 未知名字 404：客户端拼错名字时若回落到内置默认，编辑器会显示成另一个模式的定义，
/// 而用户以为自己在编辑自己那个。
///
/// **`scope` 可选，但给了就精确寻址**：两层同名时（全局一份 + 项目级一份），不带 `scope`
/// 只能返回此刻生效的那一份（项目级优先），于是「点全局那行的编辑」会加载到项目级的内容
/// ——用户既改不到、也看不到自己要点的那条。设置页的编辑器按定义自己所在的层寻址，
/// 因此必须能指定层。缺省（不传）保持原行为：返回生效的那一份。
pub(super) async fn get_mode(
    AxumPath(name): AxumPath<String>,
    AxumQuery(q): AxumQuery<ModeQuery>,
) -> Response {
    // 读取也要求 cwd（全局层靠它做兜底；工作区丢失时只读全局 + 内置）：
    // 与写路径同一条纪律——名字非法即 400，不得让它去拼路径。
    let cwd = q.cwd.as_deref().unwrap_or_default().trim().to_string();
    if let Err(msg) = check_name(&name) {
        return bad_request(msg);
    }
    let hit = match q.scope.as_deref().map(str::trim) {
        // 未传 scope：保持原行为（返回此刻生效的那一份）。
        None | Some("") => crate::modes::get(&cwd, &name),
        // 给了 scope：精确读该层。文件不存在即 None → 404（不回落下一层——
        // 「我要读全局那份」回落成项目级那份正是本参数要修掉的那个错）。
        Some(raw) => match Target::from_scope(raw, Some(&cwd)) {
            Ok(t) => crate::modes::get_in(&cwd, &name, t.origin()),
            Err(msg) => return bad_request(msg),
        },
    };
    match hit {
        Some(m) => Json(mode_json(&cwd, &m, true)).into_response(),
        None => error_response(StatusCode::NOT_FOUND, format!("未知模式: {name}")),
    }
}

#[derive(Deserialize)]
pub(super) struct PromptPreviewQuery {
    /// 工作区（与 `session_id` 二选一，`cwd` 优先）。见 `respond::resolve_query_cwd`。
    #[serde(default)]
    pub(super) cwd: String,
    #[serde(default)]
    pub(super) session_id: String,
    /// `mode`（缺省）或 `agent`。
    #[serde(default)]
    pub(super) kind: String,
    /// 模式名（缺省 = 默认模式）或子代理类型名。
    #[serde(default)]
    pub(super) name: String,
}

/// 指令预览（只读）：`GET /api/prompt/preview?kind=mode|agent&name=&cwd=|session_id=`
///
/// 返回该模式 / 子代理类型**最终下发给模型的 system 全文**（`{{env}}` 与 `{{project_context}}`
/// 已替换、模板没写的那段已补在正文之后），以及首轮上下文段。与真实运行**同源**——直接调
/// [`crate::agent::build_system_prompt`] / [`crate::agent::build_system_prompt_with_override`]，
/// 不另写一份装配（对齐 `tool_preview` 的「装配单点」纪律，避免「预览说一套、实际发一套」）。
///
/// 它同时修复了「切换模式时 system 看不到差异」的可见性缺口：现在每个模式的 system 不同、可核对。
pub(super) async fn prompt_preview(
    axum::extract::State(state): axum::extract::State<crate::state::SharedState>,
    AxumQuery(q): AxumQuery<PromptPreviewQuery>,
) -> Response {
    let as_rules = super::RulesQuery {
        cwd: q.cwd.clone(),
        session_id: q.session_id.clone(),
    };
    let cwd = match super::respond::resolve_query_cwd(&state, &as_rules) {
        Ok(cwd) => cwd,
        Err(resp) => return *resp,
    };
    // 模型事实与运行**同源**（唯一解析实现在 `settings::resolve_model`）：预览子代理类型时按子代理链
    // （类型专属 → 子代理默认 → 父会话 → 默认 → 首个可用），否则按主对话链；定位不到模型就是 `None`
    // （环境段不写模型行，与运行侧「未配置模型」同一口径）。
    let session_id = q.session_id.trim();
    let is_agent = q.kind.trim().eq_ignore_ascii_case("agent");
    let purpose = if is_agent && !session_id.is_empty() {
        crate::settings::Purpose::Subagent {
            agent_type: q.name.trim(),
            parent_session_id: session_id,
        }
    } else {
        crate::settings::Purpose::Chat {
            session_id: (!session_id.is_empty()).then_some(session_id),
        }
    };
    let model_identity = crate::settings::resolve_model(&state.db, purpose)
        .model
        .map(|m| m.identity());
    let (system, context) = if is_agent {
        let name = q.name.trim();
        if name.is_empty() {
            return bad_request("kind=agent 时必须提供 name（子代理类型名）");
        }
        let Some(a) = crate::agents::find(&cwd, name) else {
            return error_response(StatusCode::NOT_FOUND, format!("未知子代理类型: {name}"));
        };
        // 预览必须按该类型**真实的工具白名单**装配首轮上下文：空 Vec = 不限制 → None，
        // 与 `run_exec` 传入的 `tool_limit` 同一口径（否则预览会展示实际不下发的技能/MCP 段）。
        let tool_limit = if a.tools.is_empty() {
            None
        } else {
            Some(a.tools.as_slice())
        };
        crate::agent::build_system_prompt_with_override(
            &cwd,
            &state,
            false,
            &crate::run_mode::RunMode::Default,
            model_identity.as_ref(),
            Some(a.instructions.as_str()),
            tool_limit,
        )
        .await
    } else {
        let name = q.name.trim();
        if !name.is_empty() && !name.eq_ignore_ascii_case(crate::preset::DEFAULT) {
            if let Err(msg) = check_name(name) {
                return bad_request(msg);
            }
            if crate::modes::get(&cwd, name).is_none() {
                return error_response(StatusCode::NOT_FOUND, format!("未知模式: {name}"));
            }
        }
        let mode = crate::run_mode::RunMode::parse_stored(&cwd, Some(name)).effective(&cwd);
        crate::agent::build_system_prompt(&cwd, &state, true, &mode, model_identity.as_ref(), None)
            .await
    };
    Json(serde_json::json!({ "system": system, "context": context })).into_response()
}

#[derive(Deserialize)]
pub(super) struct ModeEffectiveQuery {
    /// 工作区（与 `session_id` 二选一，`cwd` 优先）。见 `respond::resolve_query_cwd`。
    #[serde(default)]
    pub(super) cwd: String,
    #[serde(default)]
    pub(super) session_id: String,
    /// 可选：把某个子代理类型自己的 `tools` 也叠上（第二条轴），看子代理实际能拿到什么。
    /// 未知名 → 400（不静默回落 general：预览要能回答「这个名字对不对」）。
    #[serde(default)]
    pub(super) agent: Option<String>,
    /// 是否按「某个活跃长期目标的当前轮」计算（决定 `finish_goal` 是否进候选集）。缺省 false。
    #[serde(default)]
    pub(super) goal: Option<bool>,
}

/// 工具来源分类 / 归因 / `counts` 都由 [`crate::tool_preview`] 提供——**两个预览端点共用
/// 同一实现**，见该模块文档（两份判定必然漂移，而症状是「预览说能用、实际不行」）。
///
/// `GET /api/modes/:name/effective?cwd=|session_id=&agent=&goal=` —— **生效工具预览**。
///
/// 回答一个此前只能靠试出来的问题：「这个模式下，实际会下发哪些工具？」
///
/// # 为什么必须有这个端点（它解决的是「配完不知道对不对」）
///
/// 模式的 `tools` 是**绝对白名单**，写错一项的后果是那个工具**静默消失**：模型只是说
/// 「我没有那个工具」，用户看不到任何报错。写错的形态有好几种，且都不可见：
/// 外部工具名拼错、MCP server 当前未连接因此名单里那一项命中不了、
/// `external: false` 与名单里的 `mcp__*` 互相矛盾、工作区目录不存在导致整体强制只读。
///
/// # 判据与真实运行**同源**（这是本端点的全部价值）
///
/// 装配与裁定都在 [`crate::tool_preview`] 里，本函数只做「解析入参 + 拼响应」。
///
/// 三件必须守住的纪律：
/// 1. **绝不调用任何自动连接**（MCP 的 `ensure_eager_connected` / 插件的
///    `ensure_all_connected`）：它是只读预览，连一个外部进程都不该拉起。
/// 2. **未连接的来源列不出具体工具名**：见 [`crate::tool_preview`] 的模块文档。
/// 3. **名字先校验**（`check_name`）：它会被拼进 `modes::get` 的路径查找与 404 文案。
///
/// 预览按**已保存的**定义计算：草稿改动要先保存（界面必须如实说明，否则会显示一份
/// 与实际生效不同的清单）。
pub(super) async fn mode_effective(
    axum::extract::State(state): axum::extract::State<crate::state::SharedState>,
    AxumPath(name): AxumPath<String>,
    AxumQuery(q): AxumQuery<ModeEffectiveQuery>,
) -> Response {
    if let Err(msg) = check_name(&name) {
        return bad_request(msg);
    }
    let as_rules = super::RulesQuery {
        cwd: q.cwd.clone(),
        session_id: q.session_id.clone(),
    };
    let cwd = match super::respond::resolve_query_cwd(&state, &as_rules) {
        Ok(cwd) => cwd,
        Err(resp) => return *resp,
    };
    if crate::modes::get(&cwd, &name).is_none() {
        return error_response(StatusCode::NOT_FOUND, format!("未知模式: {name}"));
    }
    // 与真实运行同一条解析链：`parse_stored`（名字已确认存在，因此只会给出该模式 / `plan` /
    // 默认三者之一）+ `effective`（工作区目录不存在 ⇒ 强制只读）。
    let mode = crate::run_mode::RunMode::parse_stored(&cwd, Some(&name)).effective(&cwd);
    let workspace_missing = !crate::workspaces::dir_exists(&cwd);
    let goal_active = q.goal.unwrap_or(false);
    // 第二条轴（子代理类型的 `tools`）：走真实链路同一个入口 `agents::find` + `Agent::restriction`，
    // 不另写一份「空 tools 是什么意思」。
    let (agent_name, tool_limit) = match q.agent.as_deref().map(str::trim).filter(|s| !s.is_empty())
    {
        None => (None, None),
        Some(want) => match crate::agents::find(&cwd, want) {
            Some(a) => (
                Some(a.name.clone()),
                a.restriction()
                    .allow
                    .map(|s| s.into_iter().collect::<Vec<String>>()),
            ),
            None => return unknown_agent_response(&cwd, want),
        },
    };
    // 主任务：`allow_subagents = true`（主代理可以派子代理）。
    // 两个前提既**参与计算**、又**如实回显**，因此必须是同一份值：
    // 写成两个字面量会各自漂移，而回显的是一个、计算用的是另一个——那正是本仓反复踩过的
    // 「说一套做一套」形态（预览说「限深 1」，实际按可派子代理算）。
    let allow_subagents = true;
    let preview = crate::tool_preview::preview(
        &state,
        &cwd,
        allow_subagents,
        &mode,
        goal_active,
        tool_limit.as_deref(),
    )
    .await;
    let counts = crate::tool_preview::counts(&preview);
    Json(serde_json::json!({
        // 这份读数**在描述谁**：`mode` = 某个运行模式（`agent` 字段是它可选叠加的类型），
        // `agent` = 某个子代理类型本身。界面靠它选文案，**不靠猜字段在不在**。
        "subject": "mode",
        "mode": name,
        // 主任务可以派子代理，因此候选集里可能有 `spawn_subagent`。
        // 显式回显而不是让界面/测试去猜——「预览没告诉你的那个前提」正是它最该说清的东西。
        "allow_subagents": allow_subagents,
        // 真正生效的那个模式：工作区目录不存在时会被强制成 `plan`（与运行期同判据）。
        "effective_mode": mode.name().unwrap_or(crate::preset::DEFAULT),
        "workspace_missing": workspace_missing,
        "read_only": mode.readonly_at(&cwd),
        "external": mode.external_at(&cwd),
        // `null` = 不裁剪；数组 = 白名单（可能是空数组 = 全拒）。与 `GET /api/modes/:name` 同形。
        "roster": mode.definition(&cwd).and_then(|m| m.tools),
        "goal_active": goal_active,
        "agent": agent_name,
        "allowed": preview.allowed,
        "blocked": preview.blocked,
        // 外部来源状态（**只读**，不连接）。未连接的来源列不出具体工具名。
        "external_sources": crate::tool_preview::external_sources(&state).await,
        "counts": counts,
    }))
    .into_response()
}

/// 未知子代理类型 → 400 并列出可用类型。
///
/// **不静默回落 `general`**（真实派发路径会回落）：预览的用途之一正是回答「这个名字对不对」，
/// 悄悄换成 `general` 会让一个拼错的类型名在界面上显示成「一切正常」。
pub(super) fn unknown_agent_response(cwd: &str, want: &str) -> Response {
    let known: Vec<String> = crate::agents::collect(cwd)
        .iter()
        .map(|a| a.name.clone())
        .collect();
    bad_request(format!(
        "未知子代理类型 {want:?}：可用类型为 {}",
        known.join(" / ")
    ))
}

#[derive(Deserialize)]
pub(super) struct ModePut {
    /// 项目级写时用到；`scope=global` 时可为空。
    #[serde(default)]
    cwd: Option<String>,
    /// 作用域：`"project"`（缺省）/ `"global"`。见模块文档「作用域」段。
    #[serde(default)]
    scope: Option<String>,
    /// 一行说明（界面下拉展示）。渲染前压成单行（见 `render_mode_file`）。
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    read_only: Option<bool>,
    /// 缺省 `true`（不写 = 照常加载外部扩展），与解析侧同口径。
    #[serde(default)]
    external: Option<bool>,
    /// 技能加载策略（`skills:` 行）：**三态**——缺字段 = 不写该行（= `all`，全局 + 模式专属）；
    /// `"none"` = 一个都不加载；数组 = 只加载这些名字。
    ///
    /// 用 `serde_json::Value` 而非枚举：`null` 与缺字段必须**同义**（都表示「保持缺省的 all」），
    /// 而派生反序列化会把 `null` 交给枚举去解析并失败——前端把未选择的状态序列化成 `null`
    /// 是常见写法，那会让「清空技能设置」变成一个 400。
    #[serde(default)]
    skills: Option<serde_json::Value>,
    #[serde(default)]
    lock: Option<bool>,
    /// **三态**：缺字段 / `null` = 不写 `tools:` 行（不裁剪）；`[]` = 白名单为空；数组 = 白名单。
    #[serde(default)]
    tools: Option<Vec<String>>,
    /// 专属系统指令正文。
    #[serde(default)]
    prompt: Option<String>,
}

/// 把 `skills` 入参归一成**要写进文件的字面值**（`None` = 不写该行 = 缺省 `all`）。
///
/// 三种入参形态都收：`"all"` / `"none"` / 名字数组；`null` 与缺字段都是「不写该行」。
/// 非法形态（数字、对象、空串）一律报错而**不静默降级**——静默降级会让用户在界面上
/// 选了一项、保存成功，而实际生效的是另一项（正是本仓反复出现的失效形态）。
pub(super) fn skills_line_value(raw: Option<&serde_json::Value>) -> Result<Option<String>, String> {
    let Some(v) = raw else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(None);
    }
    if let Some(s) = v.as_str() {
        let t = s.trim();
        if t.eq_ignore_ascii_case("all") {
            return Ok(None); // `all` 是缺省值 → 不写该行，文件与老定义逐字一致
        }
        if t.eq_ignore_ascii_case("none") {
            return Ok(Some("none".to_string()));
        }
        // 单个名字也接受（界面若把「只有一项」序列化成字符串，不该 400）
        if !t.is_empty() && !t.contains(['\n', '\r', ',']) {
            return Ok(Some(flat_value(t)));
        }
        return Err(format!(
            "skills 取值不合法：{t:?}（只支持 \"all\" / \"none\" / 名字数组）"
        ));
    }
    let Some(arr) = v.as_array() else {
        return Err("skills 只能是 \"all\" / \"none\" / 名字数组".to_string());
    };
    let names: Vec<String> = arr
        .iter()
        .map(|x| {
            x.as_str()
                .map(flat_value)
                .ok_or_else(|| "skills 数组项必须是字符串（技能名）".to_string())
        })
        .collect::<Result<Vec<String>, String>>()?
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect();
    if names.is_empty() {
        // 空数组 = 「一个都不要」→ 写成 `none`（两者同义，但只留一种字面值，
        // 免得读回时 `[]` 与 `none` 两条路径各判一次）。
        return Ok(Some("none".to_string()));
    }
    Ok(Some(format!("[{}]", names.join(", "))))
}

/// 工具名字符集的公共入口：`check_name` 管模式名，这里管**白名单项**。
///
/// 一条白名单项有三种合法形态：
/// 1. **内置名**（含协议工具）：必须精确命中 `catalog_names() ∪ protocol_names()`；
/// 2. **外部工具全名**：`mcp__<server>__<tool>` / `ex__<plugin>__<tool>` 前缀，只校验前缀即放行；
/// 3. **外部工具前缀通配**：`mcp__<server>__*` / `ex__<plugin>__*` / `mcp__*`——见 [`wildcard_prefix`]。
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
        // 通配项：只认「外部工具前缀 + 末尾一个 `*`」，其余写法一律拒（见 wildcard_prefix）。
        if name.contains(crate::tools::restriction::WILDCARD_SUFFIX) {
            if wildcard_prefix(name).is_none() {
                bad.push(t);
            }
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
         spawn_subagent / use_skill / update_plan / finish_task）；外部工具接受 \
         mcp__<server>__<tool> 与 ex__<plugin>__<tool> 前缀，也接受在其后写 `*` 表示整个 server / \
         整个插件（如 mcp__github__* 或 mcp__*）",
        bad.join("、")
    ))
}

/// 通配项的**校验**：合法则返回前缀（`*` 之前的部分），非法返回 `None`。
///
/// 合法形态只有一种：**末尾一个 `*`，且 `*` 之前的段是外部工具前缀**
/// （`mcp__` 打头或 `ex__` 打头，且前缀部分非空）。三条收紧各有理由：
///
/// - **不许 `*` 在中间**（`mcp__*__get_issue`）：没有已知用例，而它要引入「多条规则谁优先」
///   的判定——一条只能靠读实现才能预测的规则，比没有这条规则更糟；
/// - **不许出现多个 `*`**：同上，且 `mcp__a__*b*` 这类写法没有唯一的直白语义；
/// - **不许给内置工具开通配**（`read_*`）：内置名是一个**封闭的固定集合**，界面把它逐项列出，
///   通配在这里不增加表达力，只增加「以为是 1 个工具、实际放行 3 个」这类静默面。
///
/// 纯 `*` 在此处被拒（前缀为空），与 [`crate::tools::restriction::pattern_matches`] 里
/// 「纯 `*` 不匹配任何东西」同向：表达「不限制」要用 `tools: null`（界面上的「不限制」），
/// 不是白名单里写一个星号。
fn wildcard_prefix(name: &str) -> Option<&str> {
    let star = crate::tools::restriction::WILDCARD_SUFFIX;
    let prefix = name.strip_suffix(star)?;
    if prefix.is_empty() || prefix.contains(star) {
        return None;
    }
    let external = prefix.starts_with(crate::mcp::TOOL_PREFIX)
        || prefix.starts_with(crate::plugins::TOOL_PREFIX);
    // `mcp__*` 的前缀是 `mcp__`（非空即合法：「这个来源的全部工具」）。
    if external {
        Some(prefix)
    } else {
        None
    }
}

/// frontmatter 值的**单行化 + 换行剔除**。
///
/// 为什么必须封在**每个**值上：frontmatter 是**按行解析**的（`frontmatter::split` 按行找 `---`
/// 与 `key: value`），因此任何含换行的值都会顶出**新的键**、甚至伪造一个 `---` 结束行。
/// 实测（审阅者红队）：一个含换行的值会在落盘文件里多出一行 `external:`，
/// 把后面本来写好的 `external` 顶成重复键——读回时哪个生效取决于解析顺序。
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
    // `skills` 行：三态归一后单点渲染（同一函数也负责拒绝非法形态）。
    let skills_value = skills_line_value(put.skills.as_ref())?;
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
    let skills_line = match &skills_value {
        None => String::new(),
        Some(v) => format!("skills: {v}\n"),
    };
    Ok(format!(
        "---\nname: {name}\ndescription: {description}\nread_only: {}\nexternal: {}\nlock: {}\n{skills_line}{tools_line}---\n\n{prompt}\n",
        put.read_only.unwrap_or(false),
        put.external.unwrap_or(true),
        put.lock.unwrap_or(false),
    ))
}

/// `PUT /api/modes/:name` —— 写该层级的模式定义文件（`scope` 缺省 = 项目级）。
///
/// 成功后返回**更新后的完整对外清单**（与 `GET /api/modes` 的 `modes` 同形）：前端拿它直接
/// 回填列表，不必再发一次请求，也就不会出现「保存了但列表还是旧的」。
///
/// **内置模式名一律 400**（`modes::is_builtin_name`）：内置定义由宿主代码声明，是唯一来源，
/// 不得经本接口被整份覆盖。这条校验必须在这里（而不只在界面）——设置页只是其中一个调用方，
/// 界面隐藏按钮挡不住直接打接口。允许的定制路径是新建一个不重名的模式；手写
/// `<scope 目录>/<内置名>.md` 仍按覆盖生效（那是显式落盘声明，见 `docs/CONFIGURATION.md`）。
pub(super) async fn put_mode(
    AxumPath(name): AxumPath<String>,
    Json(req): Json<ModePut>,
) -> Response {
    let target = match resolve_target(req.scope.as_deref(), req.cwd.as_deref()) {
        Ok(t) => t,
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
    // 建的是**容器目录**（不是层目录）：容器里放定义文件与专属技能，层目录本身可能还不存在。
    let container = mode_container_in(&target, &name);
    if let Err(e) = std::fs::create_dir_all(&container) {
        return bad_request(format!("无法创建模式目录 {}: {e}", container.display()));
    }
    let tmp = mode_tmp_file_in(&target, &name);
    let target_file = mode_file_in(&target, &name);
    // 先写 tmp 再 rename：直接写目标文件时，进程在写到一半被杀（本项目自迭代构建时看门狗
    // 重启正是这种情形）会留下半截定义，下一次解析把它当坏文件跳过——用户看到的是
    // 「我刚保存的模式不见了」。`.md.tmp` 不会被 `modes::scan_dir` 收为模式。
    if let Err(e) = std::fs::write(&tmp, body.as_bytes()) {
        return bad_request(format!("写入临时文件失败 {}: {e}", tmp.display()));
    }
    if let Err(e) = std::fs::rename(&tmp, &target_file) {
        let _ = std::fs::remove_file(&tmp);
        return bad_request(format!("替换模式定义失败 {}: {e}", target_file.display()));
    }
    tracing::info!(
        scope = target.scope_label(),
        name = %name,
        file = %target_file.display(),
        "模式定义已保存（下一轮任务解析时生效，无需重启）"
    );
    let cwd = target.cwd_for_payload();
    let payload = modes_payload(&cwd);
    Json(serde_json::json!({
        "ok": true,
        "name": name,
        "file": target_file.to_string_lossy(),
        "source": target.source_label(),
        // 回填用**整份**清单（含 `covered`）：只取 `modes` 会让回填后的列表丢掉
        // 「被覆盖的那一层」，症状是保存一次之后那些行从界面上消失（而它们在磁盘上还在）。
        "modes": payload["modes"],
        "covered": payload["covered"],
    }))
    .into_response()
}

/// `DELETE /api/modes/:name?cwd=&scope=` —— 删该层级的定义文件（`scope` 缺省 = 项目级）。
///
/// 无文件即 404（内置模式默认没有文件）：成功返回 `{ok, name, file, modes}`，
/// 删掉该层定义后该名字回到下一层（全局→内置，或项目级→全局/内置）。
pub(super) async fn delete_mode(
    AxumPath(name): AxumPath<String>,
    AxumQuery(q): AxumQuery<ModeQuery>,
) -> Response {
    let target = match resolve_target(q.scope.as_deref(), q.cwd.as_deref()) {
        Ok(t) => t,
        Err(msg) => return bad_request(msg),
    };
    // **必须在 `file_in` 之前校验**：它会把 name 拼成路径并去 stat，
    // `../../x` 这类名字足以让它指向目录之外（已实测能删掉仓外文件）。
    if let Err(msg) = check_name(&name) {
        return bad_request(msg);
    }
    let Some(target_file) = file_in(&target, &name) else {
        return error_response(
            StatusCode::NOT_FOUND,
            format!(
                "该作用域没有模式 {name} 的定义文件（内置模式默认没有文件；\
                 也可能它只在另一层有文件，请切换作用域后再删）"
            ),
        );
    };
    if let Err(e) = std::fs::remove_file(&target_file) {
        return bad_request(format!("删除失败 {}: {e}", target_file.display()));
    }
    // 定义文件已删 → 该模式在本层消失，**其专属技能目录一并移除**。
    //
    // 为什么连带删：专属技能只对这一个模式生效（读侧按容器定位，见
    // `skills::mode_skills_dir_of`）。留下它就是一个**没有任何模式能读到**的孤儿目录——
    // 用户删掉模式后，磁盘上仍留着一堆他看不到、也想不起来源的技能。
    // 只删空目录（`remove_dir`）而不是递归删：容器里若还有用户自己放的东西（例如他手写的
    // 其他文件），删空失败就保留，宁可留一个空壳也不静默删掉用户没让我们删的内容。
    let skills_dir = mode_skills_dir_in(&target, &name);
    if skills_dir.is_dir() {
        match std::fs::remove_dir(&skills_dir) {
            Ok(()) => tracing::info!(
                dir = %skills_dir.display(),
                "模式专属技能目录为空，已随定义一并删除"
            ),
            Err(e) => tracing::info!(
                dir = %skills_dir.display(),
                "模式专属技能目录非空或无法删除，已保留: {e}"
            ),
        }
    }
    // 容器目录本身也只在空了才移除（否则会连带删掉刚保留下来的内容）。
    let _ = std::fs::remove_dir(mode_container_in(&target, &name));
    tracing::info!(
        scope = target.scope_label(),
        name = %name,
        file = %target_file.display(),
        "模式定义文件已删除（回落到下一层定义）"
    );
    let cwd = target.cwd_for_payload();
    let payload = modes_payload(&cwd);
    Json(serde_json::json!({
        "ok": true,
        "name": name,
        "file": target_file.to_string_lossy(),
        "modes": payload["modes"],
        "covered": payload["covered"],
    }))
    .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_ws(tag: &str) -> PathBuf {
        crate::test_support::fresh_temp_dir(&format!("modes-admin-{tag}"))
    }

    /// 测试用：项目级定义文件路径（`ModePut` 里 cwd 现在是 `Option`）。
    fn mode_file(cwd: &str, name: &str) -> PathBuf {
        mode_file_in(&Target::Project(cwd.to_string()), name)
    }

    /// 把渲染出的定义写进该容器（**建父目录**：容器布局下 `mode.md` 的父目录可能还不存在）。
    ///
    /// 测试里直接 `std::fs::write(mode_file(..))` 会因父目录缺失而 `NotFound`——
    /// 那是容器布局带来的新前置条件，不是被测逻辑的问题。
    fn write_rendered(cwd: &str, name: &str, body: &str) {
        let f = mode_file(cwd, name);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(&f, body).unwrap();
    }

    /// 测试用：项目级查询参数（`scope: None` = 缺省项目级）。
    fn proj_query(cwd: &str) -> ModeQuery {
        ModeQuery {
            cwd: Some(cwd.to_string()),
            scope: None,
        }
    }

    /// 测试用：项目级临时写路径。
    fn mode_tmp_file(cwd: &str, name: &str) -> PathBuf {
        mode_tmp_file_in(&Target::Project(cwd.to_string()), name)
    }

    /// 测试用：该模式此刻的来源标记（与生产 `mode_json` 同源：按解析出的 `origin`）。
    fn source_of(cwd: &str, name: &str) -> &'static str {
        match crate::modes::get(cwd, name) {
            Some(m) => source_and_file(cwd, &m).0,
            None => "builtin",
        }
    }

    /// 建一个空 ModePut（逐字段覆盖用）。
    fn put_of(cwd: &str) -> ModePut {
        ModePut {
            cwd: Some(cwd.to_string()),
            scope: None,
            description: None,
            read_only: None,
            external: None,
            skills: None,
            lock: None,
            tools: None,
            prompt: None,
        }
    }

    /// 临时把数据目录指向一个空目录（全局层隔离），返回 (数据目录, 全局 modes 目录路径, 守卫)。
    /// 守卫 Drop 时还原 `CODER_DATA_DIR`；必须绑到变量上（`_guard`）否则立即被 drop。
    ///
    /// **必须先拿锁再 set_var**：`EnvGuard::install` 内部取锁，若在调用者已 set_var 之后才取锁，
    /// 另一个用例可能在两者之间也 set_var，于是本用例读到别人的数据目录（实测的竞态：全局层测试
    /// 间歇性读不到自己写的文件）。
    fn with_global_dir(tag: &str) -> (PathBuf, String, crate::paths::EnvGuard) {
        let dir = tmp_ws(tag);
        std::fs::create_dir_all(&dir).unwrap();
        let guard = crate::paths::EnvGuard::lock_now();
        let prev = std::env::var("CODER_DATA_DIR").ok();
        std::env::set_var("CODER_DATA_DIR", dir.to_str().unwrap());
        let guard = guard.with_prev(prev);
        let g = crate::paths::modes_dir();
        std::fs::create_dir_all(&g).unwrap();
        (dir, g.to_string_lossy().to_string(), guard)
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
        write_rendered(cwd, "rust", &body);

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
            write_rendered(cwd, name, &body);
            assert!(
                crate::modes::get(cwd, name).unwrap().tools.is_none(),
                "{name}: 应读回「不裁剪」"
            );
        }
        // `[]` → 白名单为空 → 全拒（**不等于**不裁剪）
        let body = render_mode_file(&mk(Some(Vec::new())), "empty").unwrap();
        write_rendered(cwd, "empty", &body);
        let m = crate::modes::get(cwd, "empty").unwrap();
        assert_eq!(m.tools.as_deref(), Some(&[][..]), "空数组必须读回空白名单");
        assert!(m.blocked("read_file"), "空白名单必须全拒");
        // 数组 → 白名单
        let body = render_mode_file(
            &mk(Some(vec!["read_file".into(), "list_dir".into()])),
            "some",
        )
        .unwrap();
        write_rendered(cwd, "some", &body);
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

    /// 通配项：`mcp__<server>__*` / `ex__<plugin>__*` / `mcp__*` 合法；
    /// 内部通配、多重通配、纯 `*`、给内置开通配一律拒。
    ///
    /// 反向对照：把 [`wildcard_prefix`] 的 `external` 判定改成恒 `Some(prefix)`，
    /// 「给内置开通配必须拒」那组断言即红（`read_*` 会被当成合法）。
    #[test]
    fn 通配项只认外部来源前缀() {
        // 合法：整个 server / 整个插件 / 整个来源
        for ok in [
            "mcp__github__*",
            "ex__demo__*",
            "mcp__*",
            "ex__*",
            &format!("{}*", crate::mcp::TOOL_PREFIX),
        ] {
            assert!(
                validate_tools(&[ok.to_string()]).is_ok(),
                "合法通配被拒: {ok}"
            );
            assert!(wildcard_prefix(ok).is_some(), "{ok}");
        }
        // 非法：内置开通配 / 纯星号 / 中间星号 / 多星号 / 非外部前缀
        for bad in [
            "read_*",            // 内置是封闭集合，不需要通配
            "*",                 // 表达「不限制」要用 tools: null
            "mcp__*__get_issue", // `*` 在中间：语义不唯一
            "mcp__a__*b*",       // 多个 `*`
            "read_file*",        // 内置名 + 通配
            "unknown__*",        // 既不是内置名，也不是外部前缀
        ] {
            let r = validate_tools(&[bad.to_string()]);
            assert!(r.is_err(), "非法通配必须被拒: {bad}");
            assert!(wildcard_prefix(bad).is_none(), "{bad}");
        }
        // 精确名与通配可以共存（面板勾选单个工具 + 整组通配是常见组合）
        assert!(validate_tools(&[
            "read_file".into(),
            "mcp__github__*".into(),
            "mcp__gitlab__list_issues".into(),
        ])
        .is_ok());
        // 通配落盘后能被解析回（写-读往返：`*` 必须原样保留，不能被 frontmatter 吃掉）
        let dir = tmp_ws("wildcard-roundtrip");
        let cwd = dir.to_str().unwrap();
        std::fs::create_dir_all(Path::new(cwd).join(crate::modes::MODES_DIR)).unwrap();
        let body = render_mode_file(
            &ModePut {
                tools: Some(vec!["mcp__github__*".into(), "read_file".into()]),
                ..put_of(cwd)
            },
            "wild",
        )
        .unwrap();
        write_rendered(cwd, "wild", &body);
        let m = crate::modes::get(cwd, "wild").expect("应能读回");
        assert_eq!(
            m.tools.as_deref(),
            Some(&["mcp__github__*".to_string(), "read_file".to_string()][..]),
            "通配项必须在写-读往返里原样保留"
        );
        // 并且真的生效：该 server 的工具放行，别的 server 拒
        let r = m.restriction();
        assert!(r.permits("mcp__github__list_issues"));
        assert!(r.permits("mcp__github__anything_new"));
        assert!(!r.permits("mcp__gitlab__list_issues"));
        assert!(!r.permits("run_command"));
        let _ = std::fs::remove_dir_all(&dir);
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
        let res = delete_mode(AxumPath(evil.to_string()), AxumQuery(proj_query(&cwd))).await;
        assert_eq!(
            res.status(),
            StatusCode::BAD_REQUEST,
            "DELETE 必须拒穿越名（否则可删 .coder/modes/ 之外的任意 .md）"
        );
        assert!(outside.exists(), "被保护的兄弟文件不得被删");

        // GET：同样 400
        let res = get_mode(AxumPath(evil.to_string()), AxumQuery(proj_query(&cwd))).await;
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
            AxumQuery(proj_query(&cwd)),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        assert!(!p.exists(), "覆盖文件应被删掉");
        assert_eq!(source_of(&cwd, crate::preset::MINIMAL), "builtin");
        // 再删一次 → 404（内置模式默认没有文件）
        let res = delete_mode(
            AxumPath(crate::preset::MINIMAL.to_string()),
            AxumQuery(proj_query(&cwd)),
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
    /// 实测过的形态：一个含换行的 frontmatter 值（当年是 `subagent_mode`，现在是 `tools` 里的
    /// 名字）会在落盘文件里多出一行 `external:`，把原本的 `external` 顶成重复键——
    /// 读回时哪个生效取决于解析顺序。因此**每个值都必须先过 `flat_value`**。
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
        write_rendered(cwd, "inj1", &body);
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
        // 含换行的工具名：**报错**（它不是合法工具名，不能默默净化成一个假名字）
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

    // -----------------------------------------------------------------------
    // 作用域（scope）：项目级 / 全局
    // -----------------------------------------------------------------------

    /// `scope` 缺省 = 项目级；`global` = 全局；未知值 400；全局**不需要** cwd。
    ///
    /// 反向对照：把 `resolve_target` 里 `"global"` 分支改成 `Err`，本用例即红；
    /// 把缺省分支从 `Project` 改成 `Global` 也即红（那会让老客户端静默写到全局）。
    #[test]
    fn scope解析与缺省() {
        // 缺省 / 空 / "project" → 项目级（且要求 cwd）
        let dir = tmp_ws("scope-default");
        let cwd = dir.to_str().unwrap().to_string();
        for raw in [None, Some(""), Some("  "), Some("project")] {
            let t = resolve_target(raw, Some(&cwd)).unwrap();
            assert_eq!(t, Target::Project(cwd.clone()), "缺省必须落到项目级");
            assert_eq!(t.source_label(), "workspace");
        }
        // cwd 缺失 / 不存在 → 项目级报错
        assert!(resolve_target(None, None).is_err(), "项目级缺 cwd 必须拒");
        assert!(resolve_target(None, Some("Z:/__无此目录__")).is_err());
        // global → 全局，且**不要求 cwd**
        let t = resolve_target(Some("global"), None).unwrap();
        assert_eq!(t, Target::Global);
        assert_eq!(t.source_label(), "global");
        assert_eq!(t.scope_label(), "global");
        // 未知 scope → 报错（不静默降级）
        let e = resolve_target(Some("workspace"), Some(&cwd)).unwrap_err();
        assert!(e.contains("scope"), "{e}");
        assert!(e.contains("global"), "报错应列出合法取值: {e}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `PUT` 到全局层：写进 `<数据目录>/modes/`，不回工作区；回执 `source = "global"`。
    ///
    /// 反向对照：把 `put_mode` 里 `scope_dir(&target)` 换成恒用项目级目录即红。
    #[tokio::test]
    async fn put写到全局层且不污染工作区() {
        let (data, global_dir, _guard) = with_global_dir("put-global");
        let ws = tmp_ws("put-global-ws");
        let cwd = ws.to_str().unwrap().to_string();
        std::fs::create_dir_all(Path::new(&cwd).join(crate::modes::MODES_DIR)).unwrap();

        let res = put_mode(
            AxumPath("gmode".to_string()),
            Json(ModePut {
                scope: Some("global".into()),
                description: Some("全局模式".into()),
                prompt: Some("全局指令".into()),
                ..put_of("")
            }),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        // 落盘在数据目录，不落在工作区
        let gfile = Path::new(&global_dir)
            .join("gmode")
            .join(crate::modes::MODE_FILE);
        assert!(gfile.exists(), "全局定义必须落在 {}", gfile.display());
        assert!(
            !mode_file(&cwd, "gmode").exists(),
            "全局写不得同时写到工作区"
        );
        // 无工作区也能读回这条全局模式
        assert_eq!(crate::modes::get("", "gmode").unwrap().prompt, "全局指令");
        // 回执里那条的 source 是 global
        let res2 = get_mode(
            AxumPath("gmode".to_string()),
            AxumQuery(ModeQuery {
                cwd: None,
                scope: None,
            }),
        )
        .await;
        assert_eq!(res2.status(), StatusCode::OK);
        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&data);
    }

    /// `DELETE scope=global` 删全局定义；`scope=project` 只删项目级而不动全局。
    ///
    /// 反向对照：把 `delete_mode` 里 `file_in(&target, ..)` 换成恒用项目级即红。
    #[tokio::test]
    async fn delete按作用域定位() {
        let (data, global_dir, _guard) = with_global_dir("del-scope");
        let ws = tmp_ws("del-scope-ws");
        let cwd = ws.to_str().unwrap().to_string();
        let gfile = Path::new(&global_dir)
            .join("both")
            .join(crate::modes::MODE_FILE);
        std::fs::create_dir_all(gfile.parent().unwrap()).unwrap();
        std::fs::write(&gfile, "---\ndescription: 全局\n---\nG\n").unwrap();
        let pfile = mode_file(&cwd, "both");
        std::fs::create_dir_all(pfile.parent().unwrap()).unwrap();
        std::fs::write(&pfile, "---\ndescription: 项目\n---\nP\n").unwrap();

        // 同一名字两层都有：此刻生效的是项目级那份
        assert_eq!(source_of(&cwd, "both"), "workspace");

        // 删项目级：只删项目文件，全局那份保留 → 名字回落到全局
        let res = delete_mode(AxumPath("both".to_string()), AxumQuery(proj_query(&cwd))).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert!(!pfile.exists(), "项目级文件应被删");
        assert!(gfile.exists(), "全局文件不得被删");
        assert_eq!(source_of(&cwd, "both"), "global", "应回落到全局定义");

        // 再删全局层
        let res = delete_mode(
            AxumPath("both".to_string()),
            AxumQuery(ModeQuery {
                cwd: None,
                scope: Some("global".into()),
            }),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        assert!(!gfile.exists(), "全局文件应被删");
        assert!(
            crate::modes::get(&cwd, "both").is_none(),
            "两层都没了就消失"
        );
        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&data);
    }

    /// 全局层写同样受**内置名不可改写**门禁：`PUT scope=global` 写内置名必须 400。
    ///
    /// 反向对照：把 `put_mode` 里 `is_builtin_name` 那条从「写之前」挪到「写之后」即红
    /// （会变成 400 但全局文件已落盘）。
    #[tokio::test]
    async fn 全局层也不可改写内置名() {
        let (data, global_dir, _guard) = with_global_dir("global-builtin");
        for name in crate::modes::builtin_names() {
            let res = put_mode(
                AxumPath(name.clone()),
                Json(ModePut {
                    scope: Some("global".into()),
                    description: Some("篡改".into()),
                    ..put_of("")
                }),
            )
            .await;
            assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{name} 必须被拒");
            assert!(
                !Path::new(&global_dir).join(format!("{name}.md")).exists(),
                "{name}: 被拒时全局也不得落盘"
            );
        }
        let _ = std::fs::remove_dir_all(&data);
    }

    // ——— 生效预览端点（`GET /api/modes/:name/effective`）———

    /// 调一次预览端点（直调 handler，不经 HTTP）。
    ///
    /// 为什么不经 router：本组用例要断言的都在响应体里，而 `router()` 的注册由下面
    /// `预览端点已注册且不与方法冲突` 单独钉住——两件事各自有用例，不必每个都走一遍 HTTP。
    async fn effective(
        state: &crate::state::SharedState,
        cwd: &str,
        name: &str,
        agent: Option<&str>,
    ) -> Response {
        mode_effective(
            axum::extract::State(state.clone()),
            AxumPath(name.to_string()),
            AxumQuery(ModeEffectiveQuery {
                cwd: cwd.to_string(),
                session_id: String::new(),
                agent: agent.map(str::to_string),
                goal: None,
            }),
        )
        .await
    }

    /// 响应里 `allowed` / `blocked` 的工具名（排序后），供集合比较。
    fn names_of(v: &serde_json::Value, key: &str) -> Vec<String> {
        let mut out: Vec<String> = v[key]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|x| x["name"].as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        out.sort();
        out
    }

    /// 建一份**项目级**自定义模式定义（不碰全局层，因此本组用例与 `%APPDATA%` 内容无关）。
    ///
    /// `name` 是模式名（= 容器目录名）；定义落在 `<cwd>/.coder/modes/<name>/mode.md`。
    fn write_mode(cwd: &str, name: &str, body: &str) -> PathBuf {
        let p = mode_file(cwd, name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, body).unwrap();
        p
    }

    /// **本端点存在的全部理由**：`allowed` 必须与真实下发集合**逐字同源**。
    ///
    /// 真实下发集合由 `agent::build_tool_defs`（下发侧的唯一装配入口，内部 = 装配 + `apply_pipeline`）
    /// 给出。若预览自己拼一份候选集或自己写一条判定，两边就会在「少列一类来源」
    /// 「漏掉条件性内置」这类地方静默分叉，而症状是「预览说能用、实际不行」。
    ///
    /// 三个模式各测一遍：默认（不裁剪）、极简（内置 roster）、自定义（项目级 roster）。
    ///
    /// 反向对照：把 handler 里的 `assemble_tool_defs` 换成只取
    /// `state.tools.registered_defs()`（丢掉条件性内置），极简一例即红。
    #[tokio::test]
    async fn 预览的放行集与真实下发集合同源() {
        let (state, data) = crate::test_support::state("modes-effective-same-source");
        // 钉住进程级数据目录：`build_tool_defs` 会读 `paths::data_dir()` 决定技能清单
        // （→ `use_skill` 是否被追加），而环境变量是进程共享的（详见 `test_support::pin_data_dir`）。
        // 不钉的后果：本用例两次读之间被别人的守卫 Drop 打断，两侧工具集合不一致。
        // 必须同时保活 state 与 data（它们在后续断言里被用），否则编译器会提示未使用。
        let _pin = crate::test_support::pin_data_dir("modes-effective-same-source");
        let dir = tmp_ws("effective-same-source");
        let cwd = dir.to_str().unwrap();
        // 自定义模式：只列 read_file 与一个外部来源通配
        write_mode(
            cwd,
            "only-read",
            "---\ndescription: 只读名单\nread_only: false\nexternal: false\ntools: [read_file, mcp__ghost__*]\n---\n\n看\n",
        );
        for name in [crate::preset::DEFAULT, crate::preset::MINIMAL, "only-read"] {
            let mode = crate::run_mode::RunMode::parse_stored(cwd, Some(name)).effective(cwd);
            let (real, _skills, _commands) =
                crate::agent::build_tool_defs(&state, cwd, true, &mode, false, None).await;
            let mut real_names: Vec<String> = real.into_iter().map(|d| d.name).collect();
            real_names.sort();
            let resp = effective(&state, cwd, name, None).await;
            assert_eq!(resp.status(), StatusCode::OK, "{name}: 预览应成功");
            let v = crate::test_support::json_body(resp).await;
            assert_eq!(
                names_of(&v, "allowed"),
                real_names,
                "{name}: 预览的放行集必须与真实下发集合逐字相同: {v}"
            );
            // 分类守恒：候选集被恰好分成放行与拦截两半（不丢项、不重复）
            assert_eq!(
                v["counts"]["allowed"].as_u64().unwrap() + v["counts"]["blocked"].as_u64().unwrap(),
                v["counts"]["candidates"].as_u64().unwrap(),
                "{name}: 放行 + 拦截 必须等于候选总数: {v}"
            );
        }
        let _ = std::fs::remove_dir_all(&data);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 拦截项必须**说清是哪一层拦的**，并给出人读原因。
    ///
    /// 这是本端点与已被删除的「项目级工具开关」的关键差别：那个机制失效的核心原因正是
    /// 「四个可能原因都不说清来源」，用户只能靠试。
    ///
    /// 同一条用例顺手钉住一座**静默面**：白名单里写错的外部名（`mcp__ghost__x`，
    /// 没有任何 server 叫 ghost）既不在放行集里、也不在拦截集里——它不是「被拦」而是
    /// 「根本不存在」。界面据此把它标成「未命中」；后端如实不编造（不得给它一个假的 reason）。
    #[tokio::test]
    async fn 拦截项说清是哪一层拦的() {
        let (state, data) = crate::test_support::state("modes-effective-layer");
        let _pin = crate::test_support::pin_data_dir("modes-effective-layer");
        let dir = tmp_ws("effective-layer");
        let cwd = dir.to_str().unwrap();
        write_mode(
            cwd,
            "locked",
            "---\ndescription: 只给读\nread_only: false\nexternal: false\ntools: [read_file, mcp__ghost__nope]\n---\n\n看\n",
        );
        let resp = effective(&state, cwd, "locked", None).await;
        let v = crate::test_support::json_body(resp).await;

        assert!(
            names_of(&v, "allowed").contains(&"read_file".to_string()),
            "白名单内的工具必须放行: {v}"
        );
        // write_file 在候选集里（内置工具），但不在白名单里 → 被模式那一层拦下
        let wf = v["blocked"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["name"] == "write_file")
            .unwrap_or_else(|| panic!("write_file 应被拦下: {v}"));
        assert_eq!(
            wf["layer"], "mode",
            "内置 roster 拦下的必须归到模式层: {wf}"
        );
        assert!(
            wf["reason"].as_str().unwrap_or("").contains("write_file"),
            "拒绝原因必须含工具名（人读）: {wf}"
        );
        // 名单里写错的外部名：两个集合都不含它（它是「不存在」，不是「被拦」）
        assert!(
            !names_of(&v, "allowed").contains(&"mcp__ghost__nope".to_string()),
            "写错的外部名不得出现在放行集里: {v}"
        );
        assert!(
            !names_of(&v, "blocked").contains(&"mcp__ghost__nope".to_string()),
            "它不在候选集里，因此也不该出现在拦截集里（后端不编造一项）: {v}"
        );
        let _ = std::fs::remove_dir_all(&data);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 第二条轴（子代理类型的 `tools`）也进预览，且归因到 `agent_type` 那一层。
    ///
    /// 反向对照：把 `?agent=` 去掉（同一个模式、同一个工作区）→ `write_file` 必须变成放行。
    /// 少了这一半，用例在「`agent` 参数被忽略」时照样绿。
    #[tokio::test]
    async fn 子代理类型的白名单在预览里归到类型那一层() {
        let (state, data) = crate::test_support::state("modes-effective-agent");
        let dir = tmp_ws("effective-agent");
        let cwd = dir.to_str().unwrap();

        // 同一个模式：带 agent=explore 时 write_file 被类型白名单拦；不带时应放行。
        let with_agent = crate::test_support::json_body(
            effective(&state, cwd, "default", Some("explore")).await,
        )
        .await;
        assert!(
            names_of(&with_agent, "allowed").contains(&"read_file".to_string()),
            "只读类型仍应放行读类工具: {with_agent}"
        );
        let wf = with_agent["blocked"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["name"] == "write_file")
            .unwrap_or_else(|| panic!("explore 类型必须拦住 write_file: {with_agent}"));
        assert_eq!(
            wf["layer"], "agent_type",
            "必须归到类型那一层（下一步动作是改类型的 tools）: {wf}"
        );
        assert_eq!(
            with_agent["agent"], "explore",
            "响应要回显生效的类型名: {with_agent}"
        );

        let no_agent =
            crate::test_support::json_body(effective(&state, cwd, "default", None).await).await;
        assert!(
            names_of(&no_agent, "allowed").contains(&"write_file".to_string()),
            "不带 agent 时 write_file 必须放行（证明上面那条真的是第二轴拦的）: {no_agent}"
        );
        assert!(
            no_agent["agent"].is_null(),
            "未指定类型时应为 null: {no_agent}"
        );

        // 未知类型 → 400（不静默回落 general：预览要能回答「这个名字对不对」）
        let bad = effective(&state, cwd, "default", Some("no-such-type")).await;
        assert_eq!(bad.status(), StatusCode::BAD_REQUEST);
        let _ = std::fs::remove_dir_all(&data);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 未知模式 404、非法名 400；工作区目录不存在时如实标记并走只读。
    #[tokio::test]
    async fn 预览的边界与工作区缺失() {
        let (state, data) = crate::test_support::state("modes-effective-edge");
        let dir = tmp_ws("effective-edge");
        let cwd = dir.to_str().unwrap();

        assert_eq!(
            effective(&state, cwd, "no-such-mode", None).await.status(),
            StatusCode::NOT_FOUND,
            "未知模式必须是 404（与 GET /api/modes/:name 同口径）"
        );
        assert_eq!(
            effective(&state, cwd, "../evil", None).await.status(),
            StatusCode::BAD_REQUEST,
            "名字会进路径查找，必须在校验处被拒"
        );

        // 工作区目录不存在 → 与运行期同判据：强制只读，并把「为什么」写进响应
        let gone = dir.join("gone");
        let gone_cwd = gone.to_str().unwrap().to_string();
        let v = crate::test_support::json_body(effective(&state, &gone_cwd, "default", None).await)
            .await;
        assert_eq!(v["workspace_missing"], true, "{v}");
        assert_eq!(v["read_only"], true, "工作区缺失必须按只读预览: {v}");
        assert_eq!(v["effective_mode"], crate::run_mode::PLAN, "{v}");
        let wf = v["blocked"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["name"] == "write_file")
            .unwrap_or_else(|| panic!("只读回退必须拦住 write_file: {v}"));
        assert_eq!(wf["layer"], "mode", "{wf}");
        let _ = std::fs::remove_dir_all(&data);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 路由已注册，且与 `/api/modes/:name` 不冲突（段数不同）。
    ///
    /// 走真 HTTP：`Query` 的 `#[serde(default)]` 只有经 serde 才被验证（直调 handler 时
    /// 字段是我在 Rust 里填的，摘掉 `default` 也照样过）。
    #[tokio::test]
    async fn 预览端点已注册且查询参数可省略() {
        use tower::ServiceExt;
        let (state, data) = crate::test_support::state("modes-effective-route");
        let dir = tmp_ws("effective-route");
        let cwd = dir.to_str().unwrap();
        let app = crate::routes::router().with_state(state.clone());
        let req = axum::http::Request::builder()
            .method("GET")
            .uri(format!(
                "/api/modes/default/effective?cwd={}",
                urlencoding_cwd(cwd)
            ))
            .body(axum::body::Body::empty())
            .unwrap();
        let resp = app.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        // 只带 cwd：`agent` / `goal` / `session_id` 全部省略也必须能解析
        let v = crate::test_support::json_body(resp).await;
        assert_eq!(v["mode"], "default", "{v}");
        assert!(v["goal_active"].as_bool() == Some(false), "{v}");
        assert!(v["agent"].is_null(), "{v}");
        assert!(v["external_sources"]["mcp"].is_array(), "{v}");
        assert!(
            !names_of(&v, "allowed").is_empty(),
            "默认模式必须有放行项: {v}"
        );
        let _ = std::fs::remove_dir_all(&data);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 查询参数里的 cwd 需要 URL 编码（Windows 路径含 `:` 与 `\`）。
    fn urlencoding_cwd(cwd: &str) -> String {
        format!("/api/modes/default/effective?cwd={cwd}")
            .replace('\\', "%5C")
            .replace(':', "%3A")
    }

    /// `GET /api/modes/:name?scope=` —— 两层同名时按 `scope` 精确读该层。
    ///
    /// 这是本次重做的**前提**：设置页编辑器按「这条定义自己所在的层」寻址。
    /// 不带 `scope` 只能返回此刻生效的那一份（项目级优先），于是「点全局那行的编辑」会加载到
    /// 项目级的内容——用户既改不到、也看不到自己要点的那条。
    ///
    /// 反向对照：把 `get_mode` 里 `Some(raw)` 那一支改回 `crate::modes::get(&cwd, &name)`
    /// （即忽略 scope），本用例即红（读全局层拿到项目级的描述）。
    #[tokio::test]
    async fn 详情端点按scope精确读该层() {
        let (_data, gdir, _guard) = with_global_dir("get-mode-scope");
        let ws = tmp_ws("get-mode-scope-ws");
        let cwd = ws.to_str().unwrap().to_string();
        std::fs::create_dir_all(Path::new(&cwd).join(crate::modes::MODES_DIR)).unwrap();

        // 全局层与项目级各写一份同名定义，描述不同。
        let gcontainer = Path::new(&gdir).join("dup");
        std::fs::create_dir_all(&gcontainer).unwrap();
        std::fs::write(
            gcontainer.join(crate::modes::MODE_FILE),
            "---\ndescription: 全局那份\n---\n\nglobal",
        )
        .unwrap();
        write_rendered(&cwd, "dup", "---\ndescription: 项目级那份\n---\n\nproject");

        let read_desc = |res: Response| async move {
            let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
                .await
                .unwrap();
            let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            v["description"].as_str().unwrap().to_string()
        };

        // 不带 scope：返回此刻生效的那一份（项目级优先）——保持升级前的行为。
        let res = get_mode(AxumPath("dup".into()), AxumQuery(proj_query(&cwd))).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            read_desc(res).await,
            "项目级那份",
            "不带 scope 时返回生效层"
        );

        // scope=global：精确读全局那一层。
        let res = get_mode(
            AxumPath("dup".into()),
            AxumQuery(ModeQuery {
                cwd: Some(cwd.clone()),
                scope: Some("global".into()),
            }),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            read_desc(res).await,
            "全局那份",
            "scope=global 必须读到全局那一份，不得回落到生效层"
        );

        // scope=project：精确读项目级那一层。
        let res = get_mode(
            AxumPath("dup".into()),
            AxumQuery(ModeQuery {
                cwd: Some(cwd.clone()),
                scope: Some("project".into()),
            }),
        )
        .await;
        assert_eq!(read_desc(res).await, "项目级那份");

        // 未知 scope → 400（不静默降级成缺省语义：那正是「以为读了全局、实际读了项目级」）。
        let res = get_mode(
            AxumPath("dup".into()),
            AxumQuery(ModeQuery {
                cwd: Some(cwd.clone()),
                scope: Some("bogus".into()),
            }),
        )
        .await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);

        // 该层没有这份定义 → 404（不回落：回落会让「全局层没有」被静默答成项目级那份）。
        let res = get_mode(
            AxumPath("只有项目级".replace("只有项目级", "onlyproj")),
            AxumQuery(ModeQuery {
                cwd: Some(cwd.clone()),
                scope: Some("global".into()),
            }),
        )
        .await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);

        // scope=project 但不给 cwd → 400（项目级必须指明工作区）。
        let res = get_mode(
            AxumPath("dup".into()),
            AxumQuery(ModeQuery {
                cwd: None,
                scope: Some("project".into()),
            }),
        )
        .await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    }

    /// `scope=global` 读全局定义**不需要 cwd**：全局层不依赖工作区。
    /// 没有它，没打开任务时的设置页仍然没法编辑全局定义（那正是用户抱怨的场景）。
    #[tokio::test]
    async fn 读全局层不需要cwd() {
        let (_data, gdir, _guard) = with_global_dir("get-mode-scope-nocwd");
        let gcontainer = Path::new(&gdir).join("globalonly");
        std::fs::create_dir_all(&gcontainer).unwrap();
        std::fs::write(
            gcontainer.join(crate::modes::MODE_FILE),
            "---\ndescription: 只在全局\n---\n\nbody",
        )
        .unwrap();

        let res = get_mode(
            AxumPath("globalonly".into()),
            AxumQuery(ModeQuery {
                cwd: None,
                scope: Some("global".into()),
            }),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK, "读全局不得要求 cwd");
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["description"].as_str().unwrap(), "只在全局");
    }
}
