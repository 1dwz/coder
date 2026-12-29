//! system 提示词与首轮上下文的**装配入口**（agent 侧的唯一实现）。
//!
//! 从 `agent/mod.rs` 切出（2026-11-15），切分只改位置与可见性、**语义一行未改**。
//! 装配的规则本身住在 [`crate::prompt::render`] / [`crate::prompt::builtin`] /
//! [`crate::prompt::rules`] / [`crate::prompt::memory`]——本模块只负责「按当前会话把它们的产物拼起来」，
//! 并决定首轮是否发 context 段。
//!
//! 为什么值得单独成文件：它被 `routes::prompt`（预览）与 `run_loop`（真实运行）**共用**，
//! 两处必须同源（预览与线上不一致是「预览看着没问题、跑起来两样」的成因）。

use super::*;

/// 从进程启动时实测的 shell 事实生成环境段口径。
///
/// `<env shell="…">` 属性与两行正文必须同出这一份，不得在提示词侧写死。
pub(crate) fn shell_facts(state: &AppState) -> crate::prompt::render::ShellFacts {
    let info = state.tools.shell_info();
    crate::prompt::render::ShellFacts {
        key: info.key(),
        flag: info.flag,
        is_powershell: info.is_powershell,
    }
}

/// 组装系统提示词与首轮上下文，返回 `(system, context, sections)`。
///
/// - `sections`：各段体积读数（`/api/prompt` 用）。它是**同一次渲染**的副产物，
///   不是在 system 字符串上重新切标签得来的——两边各算一次迟早会对不上。
///
/// - `system`：主 agent 的 system 全文。各变量由 [`render_system`] 装配；
///   角色取自会话绑定 / 全局默认的 `Agents/<id>.md`（**只换角色**，其余变量照常注入），
///   技能 / lazy MCP / 命令清单进 `<capabilities>` 段。项目级只剩 `.coder/append_system.md`
///   追加段；`.coder/system.md` / `.pi/system.md` 两个身份覆盖通道已删除。
/// - `context`：**首轮 user 消息**。搬进 `<capabilities>` 之后它只剩「工作区不存在」这类
///   一次性通知，正常会话里为空串（= 不发该消息）。
///
/// `model_identity` 是本轮**实际解析出的那份模型配置**的自述事实，进 `<env>` 段。
/// `touched` 是本会话「上下文里的文件」（见 [`touched_paths`]），只影响规则 `globs` 档位。
pub async fn build_system_prompt(
    cwd: &str,
    state: &AppState,
    session: Option<&str>,
    model_identity: Option<&crate::config::settings::ModelIdentity>,
    touched: &[String],
) -> (String, String, Vec<crate::prompt::render::SectionStat>) {
    // 一次性定位子会话（`locate_code` 的后端）：**最小 system**。
    //
    // 它跑在便宜的小模型上、只干「找位置」一件事；主会话那 70 K 字符的六段模板
    // （基础规则 / AGENTS.md / 规则 / 记忆 / 能力段）对小模型没有帮助，只会拖慢并带偏。
    // 这里只给最小指令 + env 段（工作目录等事实还得有，不然它不知道相对路径的基准）。
    if let Some(sid) = session {
        if crate::engine::locate::is_locate_session(&state.db, sid) {
            let (system, stats) = minimal_system(cwd, model_identity, state);
            return (system, String::new(), stats);
        }
    }
    let ov = crate::prompt::identity::load(&state.db, cwd, session);
    let role_source = crate::prompt::identity::role_source(&state.db, session);
    let role = ov
        .role
        .as_deref()
        .unwrap_or(crate::prompt::builtin::DEFAULT_ROLE);
    let (system, sections) = render_system(
        cwd,
        RoleInput {
            body: role,
            source: &role_source.label(),
        },
        ov.append.as_deref(),
        model_identity,
        touched,
        state,
        session,
    )
    .await;
    let context = build_initial_context(cwd).await;
    (system, context, sections)
}

/// 一次性定位子会话的最小 system（`build_system_prompt` 与 `build_system_text` **共用同一份**）。
///
/// 两个入口必须同判据：`build_system_text` 是「规则 globs 命中集合变化」时重渲染 system 用的
/// （`run_loop` 轮边界），也是模型热切换的整份重渲染兑底。如果它漏了最小分支，就会把
/// 定位子会话的最小 system 换回 70 K 字符的六段模板（之前就是这样的）。
fn minimal_system(
    cwd: &str,
    model_identity: Option<&crate::config::settings::ModelIdentity>,
    state: &AppState,
) -> (String, Vec<crate::prompt::render::SectionStat>) {
    let env = crate::prompt::render::env_text(cwd, model_identity, &shell_facts(state));
    let body = crate::engine::locate::MINIMAL_SYSTEM;
    let system = format!("{body}\n\n{env}");
    // 与 `render_system` 的 append 段同一账法：段间那两个 `\n\n` 也要记进某一段，
    // 否则「各段之和 = system 字符数」这条等式在定位子会话上静默差 2（`/api/prompt` 的
    // 体积读数与 `system` 对不上，而读数照样是几个合理的数字）。
    let stats = vec![
        crate::prompt::render::SectionStat {
            name: "role",
            chars: body.chars().count(),
        },
        crate::prompt::render::SectionStat {
            name: "env",
            chars: 2 + env.chars().count(),
        },
    ];
    (system, stats)
}

/// 把各变量渲染成 system 全文；`append` 渲染后追加在**最后**。
///
/// 规则与记忆只读一次，base 与 append 共用同一份渲染结果（两次读盘会得到两份可能漂移的快照）。
///
/// `state` / `session` 是 `<capabilities>` 段的来源：技能清单与 lazy MCP 清单要按会话解析
/// （`skills::resolve_scope` / `mcp.loadable_servers` 都带 cwd 与会话），
/// 而 `instruction`（= 未渲染的角色正文 + `.coder/append_system.md` 追加段）是
/// 「要不要列命令清单」的判据——**判据用指令模板，不用渲染后的 system**，否则规则里提
/// 一句 `use_command` 就会误点亮。
/// 角色的两件事：正文与它来自哪里。合成一个参数是为了让 `render_system` 不再多一个位置参数
/// （八个参数会触发 `too_many_arguments`，而它们本来就是同一件事）。
pub(super) struct RoleInput<'a> {
    pub(super) body: &'a str,
    pub(super) source: &'a str,
}

pub(super) async fn render_system(
    cwd: &str,
    role_input: RoleInput<'_>,
    append: Option<&str>,
    model_identity: Option<&crate::config::settings::ModelIdentity>,
    touched: &[String],
    state: &AppState,
    session: Option<&str>,
) -> (String, Vec<crate::prompt::render::SectionStat>) {
    let role_src = role_input.body;
    let facts = crate::prompt::render::env_facts(cwd, model_identity, &shell_facts(state));
    let env = crate::prompt::render::env_text(cwd, model_identity, &shell_facts(state));
    // system env 段里的 token 清单（虚拟标识 + 使用说明）。真实 token 不进提示词：
    // 这一段的内容由 `crate::security::tokens::prompt_section` 生成，它只读前缀 / 展示名 / 摘要。
    let tokens = crate::security::tokens::prompt_section();
    let rules =
        crate::prompt::rules::render_for_prompt(&crate::prompt::rules::collect(cwd), touched);
    // 记忆索引与它的根目录**同源**（同一个 `items` 算两遍）：与 `<env>` 属性同一口径，
    // 否则会出现「属性说 A、正文说 B」。
    let memory_items = crate::prompt::memory::collect(cwd);
    let memory = crate::prompt::rules::render_memory(&memory_items);
    let memory_root = crate::prompt::memory::root_dir(&memory_items);
    // 命令清单段的注入判据挂在**指令模板**上（`prompt::commands::wanted_in_context`）：
    // 角色正文与 `.coder/append_system.md` 追加段都算「指令文本」——项目把 `use_command`
    // 的流程写在追加段里，与写在角色里同样要能点亮它（只传角色正文时它永远拿不到清单，
    // 模型不知道命令存在，机制静默失效）。两段都用**未渲染**的原文：渲染后的 system 含
    // AGENTS.md 与工作区规则，任何一句提到 `use_command` 都会误点亮。
    let instruction = match append {
        Some(extra) if !extra.trim().is_empty() => format!("{role_src}\n{extra}"),
        _ => role_src.to_string(),
    };
    let capabilities = capabilities_text(cwd, state, session, &instruction).await;
    // 角色正文是用户写的角色文件，可能带模板片段（角色文件里的 `{{ env }}`）；
    // 内置 Default 是常量、不含模板语法，
    // 走同一个入口不会改变结果。
    let mut scope =
        crate::prompt::render::SystemVars::with_builtins(role_src, &rules, &memory, &env);
    // 角色 / 追加段是模板片段，它们写 `{{ tokens }}` 时也拿得到同一份清单（与 `{{ env }}` 同契约）。
    scope.tokens = &tokens;
    // 环境事实也一并填好：角色片段写 `{{ cwd }}` / `{{ model_name }}` 时必须拿到与主模板
    // **同一份**值。留空的表现是「渲染成功、值是空串」——提示词里留下一句「工作目录：」，
    // 而没有任何报错（`{{ env }}` 能用的假象会让人以为单变量也能用）。
    //
    // `base` 与 `mechanism` 仍是空（`with_builtins` 的默认）：它们住在别的段里，
    // 角色片段再渲一遍等于让同一条纪律在 system 里出现两次。
    scope.cwd = &facts.cwd;
    scope.os = &facts.os;
    scope.arch = &facts.arch;
    scope.shell = &facts.shell;
    scope.model_name = &facts.model_name;
    scope.vision = facts.vision_attr();
    scope.role_source = role_input.source;
    // 片段变量与主模板**同源同值**：除 `base` / `mechanism`（住在别的段里，故意留空）外，
    // 角色片段写到的每个模板变量都必须拿到与整份模板渲染时相同的那份值。漏填的表现与
    // `{{ cwd }}` 那次同形：渲染成功、值是空串，没有任何报错。
    scope.memory_root = &memory_root;
    scope.capabilities = &capabilities;
    let role = crate::prompt::render::render_fragment(role_src, &scope);
    let vars = crate::prompt::render::SystemVars {
        // 基础规则是唯一**先于角色**下发的段：任何角色文件都替换不到它。
        base: crate::prompt::rules::builtin::BASE_SYSTEM_RULES,
        role: &role,
        role_source: role_input.source,
        rules: &rules,
        mechanism: crate::prompt::builtin::MECHANISM,
        memory: &memory,
        memory_root: &memory_root,
        capabilities: &capabilities,
        env: &env,
        tokens: &tokens,
        cwd: &facts.cwd,
        os: &facts.os,
        arch: &facts.arch,
        shell: &facts.shell,
        model_name: &facts.model_name,
        vision: facts.vision_attr(),
    };
    let (mut out, mut sections) = crate::prompt::render::render_with_sections(&vars);
    if let Some(extra) = append {
        // 追加段同样是模板片段：与角色文件同一契约。
        //
        // **`base` 与 `mechanism` 必须留空**：`vars` 里这两个是填满的（它们是给整份模板
        // 渲染用的），直接交给片段会让 `.coder/append_system.md` 里的 `{{ base }}` 把整份
        // 基础规则再注入一遍——「同一条纪律在 system 里出现两次」。角色片段走的是
        // `with_builtins` 的空默认，两条路径必须一致（原实现追加段用的是 `&vars`，已修）。
        let fragment_vars = crate::prompt::render::SystemVars {
            base: "",
            mechanism: "",
            ..vars
        };
        let extra = crate::prompt::render::render_fragment(extra, &fragment_vars);
        if !extra.is_empty() {
            // 追加段是**独立一段**，连它与 system 之间那两个换行一起记账，
            // 否则「各段之和 = system 长度」这条等式会在有追加段时静默差 2。
            sections.push(crate::prompt::render::SectionStat {
                name: "append",
                chars: 2 + extra.chars().count(),
            });
            out = if out.is_empty() {
                extra
            } else {
                format!("{out}\n\n{extra}")
            };
        }
    }
    (out, sections)
}

/// 组装 `<capabilities>` 段（技能 / lazy MCP / 命令三份清单）。
///
/// **它与工具下发共用同一个 [`Pipeline`]**：凡是段文命令模型去调的工具（`use_skill` /
/// `mcp_reconnect` / `use_command`），必须先确认它真的会下发——否则就是「提示词叫他调、
/// 下发的 tools 里却没有」的自相矛盾。
///
/// `instruction` 是本轮的**指令模板**（角色正文 + `.coder/append_system.md` 追加段，
/// **均未渲染**）：命令清单按「指令是否引用了命令机制」决定要不要列。
/// **判据不能用渲染后的 system**——渲染结果里含 AGENTS.md 与工作区规则，
/// 工作区里任何一句提到 `use_command` 都会点亮这道门。
///
/// # 为什么搬进 system 而不再住首轮 user 消息
///
/// 这三份清单决定「这段话该不该先加载某个能力」，是**每轮都在起作用**的前置条件；
/// 只发一次意味着第 5 轮时模型得回头翻历史才知道有什么可用。搬进 `<capabilities>` 后
/// 首轮 user 消息只剩「工作区不存在」这类真正一次性的通知。
pub(crate) async fn capabilities_text(
    cwd: &str,
    state: &AppState,
    session: Option<&str>,
    instruction: &str,
) -> String {
    let pipeline = crate::tools::pipeline::Pipeline::new(cwd);
    // 角色能力组与工具下发共用同一份 `ToolPolicy`：段文里叫模型去调的工具，必须真的
    // 会下发。只问 `pipeline` 会让「只读 / 无工作区工具」的模式在上下文里看到
    // `use_skill` / `mcp_reconnect` 的指引，而 tools 里根本没有它们。
    let policy = session
        .and_then(|sid| crate::config::session_roles::effective_role(&state.db, Some(sid)))
        .map(|r| crate::prompt::roles::ToolPolicy::for_role(&r))
        .unwrap_or_else(crate::prompt::roles::ToolPolicy::unrestricted);
    let mut sections: Vec<crate::prompt::system::Section> = Vec::new();

    // 技能段：门过了才列。技能清单与工具装配同一作用域（`skills::resolve_scope`）。
    if pipeline.check("use_skill", "use_skill").allowed() && policy.allows("use_skill") {
        let skills = crate::prompt::skills::list_in_dirs(&crate::prompt::skills::resolve_scope(
            &state.db, cwd, session,
        ));
        // 直接按值交给构造器：它内部 `into()` 就是转移，这里再 `.iter()` + `clone()` 一遍
        // 等于把整份清单白复制一次（技能多时是每轮一次）。
        sections.extend(crate::prompt::system::skills_section(
            skills.into_iter().map(|s| (s.name, s.description)),
        ));
    }

    // 可按需加载的 MCP server 清单：`lazy` 的工具不预先下发，模型必须知道有这些 server
    // 存在、各自适合什么场景，才能主动 `mcp_reconnect` 取用。
    // `loadable_servers` 本就返回 `Vec<(String, String, String)>`，按值传入即可。
    if pipeline.check("mcp_reconnect", "mcp_reconnect").allowed() && policy.allows("mcp_reconnect")
    {
        let loadable: Vec<(String, String, String)> = state
            .mcp
            .loadable_servers(cwd)
            .await
            .into_iter()
            // MCP server 白名单只影响 MCP 能力：清单里也不能出现
            // 模式不允许的 server，否则模型会先调 `mcp_reconnect` 再拿到一轮拒绝。
            .filter(|(name, _, _)| policy.allows_mcp_server(name))
            .collect();
        sections.extend(crate::prompt::system::mcp_servers_section(loadable));
    }

    // 可派发的角色清单：与 `request_teammate` **同一判据**（`can_dispatch` + 工具下发门 +
    // `roles::dispatchable`）。
    // 队友会话不付这份钱——它不能再带队（与 `append_subagent_defs` 同一判据），
    // 列了只会让模型以为自己能再拆一层。
    //
    // 只列 `roles::dispatchable()`（而不是 `roles::list()`）：清单里出现的东西必须能直接
    // 拿去用。`list()` 含入口角色 `orchestrator`，而它被派下来就没有队友工具可用——
    // 列了它等于指着模型去白跑一轮。这条过滤与 `subagent::request` 的拒绝共用同一个来源。
    // 无会话上下文（预览端点 `?cwd=` 形态 / 工具清单）按主会话处理：`None` 不是
    // 「不能派」，只是「还没有会话」。这与 `tool_assembly` 同一取向——那里同样用
    // `session == None ⇒ 队友工具照常下发`。旧实现只在 `Some(sid)` 时才列这份清单，
    // 于是预览比真实运行少了一段（`/api/prompt` 的「与运行同源」就不成立）。
    let can_dispatch = session
        .map(|sid| crate::engine::subagent::can_dispatch(&state.db, sid))
        .unwrap_or(true);
    if can_dispatch
        && pipeline
            .check(
                crate::engine::subagent::REQUEST_TOOL,
                crate::engine::subagent::REQUEST_TOOL,
            )
            .allowed()
    {
        let roles = crate::prompt::roles::dispatchable();
        sections.extend(crate::prompt::system::roles_section(
            roles.into_iter().map(|r| (r.id, r.name, r.description)),
        ));
    }

    // 命令清单段：**指令引用了命令机制**且 `use_command` 真会下发时才注入。
    if crate::prompt::commands::wanted_in_context(instruction)
        && pipeline
            .check(
                crate::prompt::commands::TOOL_NAME,
                crate::prompt::commands::TOOL_NAME,
            )
            .allowed()
        && policy.allows(crate::prompt::commands::TOOL_NAME)
    {
        let list = crate::prompt::commands::available(cwd);
        sections.push(crate::prompt::system::Section::new(
            crate::prompt::commands::CONTEXT_TITLE,
            &crate::prompt::commands::catalog_text(&list),
        ));
    }

    crate::prompt::system::render_sections(&sections)
}

/// 组装首轮 user 消息的上下文（空串 = 本轮不发该消息）。
///
/// 搬进 `<capabilities>` 之后这里只剩**一次性通知**：工作区目录不存在。
/// 能力清单不在这里——它们每轮都要参与判断，见 [`capabilities_text`]。
///
/// 因此 `state` / `session` / `instruction` 都不再需要：留三个 `Option`/引用参数只为
/// 「将来可能要用」是纯负担（本仓纪律：不写「以后可能用得上」的抽象）。
pub(crate) async fn build_initial_context(cwd: &str) -> String {
    if crate::workspace::workspaces::dir_exists(cwd) {
        return String::new();
    }
    let shown = cwd.trim().replace('\\', "/");
    let section = crate::prompt::system::Section::new(
        "工作区",
        &format!(
            "本会话的工作目录 `{shown}` **不存在**（被删除、改名，或所在盘未挂载）。\
             它既是相对路径的基准，也是执行命令的起始目录，因此文件读写与命令执行都不会成功；\
             本次任务的写类工具与命令执行已被宿主强制禁用（只读回退）。\n\
             不要试图创建这个目录、也不要改用其它绝对路径绕过——那样只是把内容写到无人预期的地方。\
             请直接告诉用户「工作区目录已不存在」，并说明需要在电脑上重新指定工作区\
             （新建任务时选择目录，或恢复该目录后重开会话）。"
        ),
    );
    crate::prompt::system::render_sections(&[section])
}

/// 主 agent 的 system 文本（预览端点用；与运行共用 [`render_system`]）。
///
/// `touched` 是本会话「上下文里的文件」（见 [`touched_paths`]），只影响规则 `globs` 档位。
///
/// 必须带 `db`：规则、记忆与技能作用域仍按工作区/会话解析。
/// 必须带 `state` / `session`：`<capabilities>` 段要按会话解析技能与 lazy MCP。
pub async fn build_system_text(
    db: &crate::platform::db::Db,
    state: &AppState,
    cwd: &str,
    session: Option<&str>,
    model_identity: Option<&crate::config::settings::ModelIdentity>,
    touched: &[String],
) -> String {
    // 与 `build_system_prompt` 同判据：定位子会话永远拿最小 system —— 包括这里的「轮边界
    // 重渲染」（规则 globs 命中集合变了）与模型热切换的整份重渲染兑底。
    if let Some(sid) = session {
        if crate::engine::locate::is_locate_session(db, sid) {
            return minimal_system(cwd, model_identity, state).0;
        }
    }
    let ov = crate::prompt::identity::load(db, cwd, session);
    let role_source = crate::prompt::identity::role_source(db, session);
    let role = ov
        .role
        .as_deref()
        .unwrap_or(crate::prompt::builtin::DEFAULT_ROLE);
    render_system(
        cwd,
        RoleInput {
            body: role,
            source: &role_source.label(),
        },
        ov.append.as_deref(),
        model_identity,
        touched,
        state,
        session,
    )
    .await
    .0
}

/// 本会话内「上下文里的文件」（相对工作区、正斜杠），供规则 `globs` 判定。
///
/// 取不到（DB 故障）就返回空：规则段退化为「只列介绍行」，而不是整个 system 装配失败
/// ——规则是附加指引，不该让一轮对话跑不起来。
pub fn touched_paths(state: &AppState, session_id: &str, cwd: &str) -> Vec<String> {
    // **实现已下沉**到 `crate::prompt::touched`（`polish` 也要同一份判据，而 `polish -> agent`
    // 会与既有的 `agent -> title -> polish` 组成环）。这里保留同名转发只是为了
    // `agent` 内部的调用点不必改名。
    crate::prompt::touched::touched_paths(state, session_id, cwd)
}

/// 本轮 system 里「随上下文变化」的正文命中集合：规则 `globs` 档会拿到正文的那些规则名。
///
/// # 为什么要有这个类型（而不是在循环里临时算一次）
///
/// 轮边界只该问一次「变了没」，而判据必须**建立在刚读到的库状态**上。
/// 2026-11 实测缺陷：旧代码用**上一轮的** `touched` 重算命中集合，于是
/// `hit == 上次的 hit` 恒成立（输入没变，输出当然不变）——「模型打开文件后规则才生效」
/// 这条语义在轮内**从未生效过**，只有磁盘上的规则文件被改时才偶然重渲染。
///
/// 技能那一侧不走这里：`SKILL.md` 的 `globs` 命中时补的是一条真实的 `use_skill` 调用对
/// （见 [`crate::engine::agent::inject_triggered_skills`]），与 system 无关。
#[derive(Debug, Clone, Default)]
pub(crate) struct ContextHits {
    /// 排序后的规则名集合（本轮会拿到正文的那些）。
    pub names: Vec<String>,
    /// 算出这份命中时用的「上下文里的文件」（相对工作区、正斜杠）。
    pub touched: Vec<String>,
}

impl ContextHits {
    /// 现取一次库里的「上下文里的文件」，再算命中集合。
    pub fn compute(state: &AppState, cwd: &str, session_id: &str) -> Self {
        let touched = touched_paths(state, session_id, cwd);
        Self::of(cwd, touched)
    }

    /// 用给定的 `touched` 算命中集合（不查库，供测试与已持有 `touched` 的调用方）。
    pub fn of(cwd: &str, touched: Vec<String>) -> Self {
        let names = crate::prompt::rules::body_rule_names(cwd, &touched);
        Self { names, touched }
    }

    /// 轮边界用：**重新取库**再比。
    ///
    /// 返回 `true` = 命中集合变了（调用方据此重渲染 system）；`false` = 稳态，system
    /// 一个字节都不动（上游前缀缓存不被无谓击穿）。
    ///
    /// `touched` **无论变没变都刷新**：它是「这条消息读到了哪些文件」的事实，技能注入
    /// 与规则判定都要用最新那份（只刷新变化时，技能就永远看不到新文件）。
    pub fn refresh(&mut self, state: &AppState, cwd: &str, session_id: &str) -> bool {
        let fresh = Self::compute(state, cwd, session_id);
        let changed = fresh.names != self.names;
        *self = fresh;
        changed
    }
}
