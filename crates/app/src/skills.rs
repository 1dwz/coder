//! Skills：自动加载技能目录（工作区两级 + 全局，见下）。
//! 每个技能 = 一个子目录，内含 SKILL.md（YAML frontmatter: name/description + 正文）。
//! 技能清单注入 system prompt；LLM 通过内置 `use_skill` 工具按需加载正文。
//!
//! 技能**只来自磁盘**：不内置任何技能。coder 自身的工程事实由内置技能
//! （`crate::builtin_skills` 的 `coder-update-config`）承载，机制事实由内嵌文档
//! （`crates/common/build-in-docs/`）承载——它们都不占用技能机制：技能是「用户可增删的
//! 工作流程」，程序自身用法属于程序，两者职责不同。
//!
//! # 来源（四层，越靠前越具体即越优先，同名时先出现者胜出）
//!
//! ```text
//! <数据目录>/Models/<id>/skills/  角色预设（当前选中预设自带；见 `crate::models`）
//! <工作区>/.coder/skills/         项目级（本项目自己的技能；随工作区切换，无需设置）
//! <工作区>/.pi/skills/            兼容层（`pi` 时代的工作区约定，与 `.coder/system.md` 同理）
//! <数据目录>/skills/              全局（这台机器所有工作区共用；`settings.skills_dir` 非空时整目录替换它）
//! ```
//!
//! 四层的**顺序即优先级**，由 [`resolve_scope`] 一处决定；`list_in_dirs` 只消费它。
//! 最具体的预设层让一个角色预设自带一整套技能：换预设就换一整套能力面。
//!
//! **判据唯一**：[`resolve_scope`] 是「本轮有哪些技能」的唯一实现，四处消费者
//! （工具装配 / 上下文段注入 / `use_skill` 执行 / `/技能名` 注入）必须共用它——各判一次
//! 必然漂移，症状是「清单里列着但调用被拒」或反之，且都不报错。
//!
//! # 文件触发：`globs` 字段（自动补一条 `use_skill` 调用）
//!
//! `SKILL.md` 的 frontmatter 可以写 `globs: **/*.ahk,scripts/**/*.ahk`（与规则同一套语法、
//! 同一个拆分实现 [`crate::rules::parse_globs`]）。命中判据也是同一件事：**本会话内工具
//! 读写过的文件**（[`crate::db::Db::tool_touched_paths`]）。
//!
//! 一旦命中，宿主替模型补一条**真实的 `use_skill` 调用对**：一条 `assistant(tool_calls)`
//! 加一条 `tool` 结果（正文由 [`execute_use_skill`] 产出，与模型自己调用时逐字相同），
//! 随后落库、进历史、前端渲染成普通工具卡。实现在 `crate::agent::skill_inject`。
//!
//! 为什么不把正文塞进 system：那会让 `use_skill` 这套「按需加载」的语义出现第二个分支
//! （同一份正文，一处常驻 system、一处按需拉取），而且模型看到的加载动作与历史上记录的
//! 加载动作对不上。补一条工具对则是**同一件事的两种触发**：模型自己想到，或宿主替它想到。
//!
//! 判重按「这条调用对是否还在会话里」：整条在 → 跳过（不重复塞正文）；被压缩/裁剪掉 →
//! 下次碰到同类文件再补一次。触发只由**已安装的技能自己声明**决定（没有「.ahk → 某技能」
//! 的硬编码表）：换语言、换领域都只是改一份 SKILL.md。

use std::path::{Path, PathBuf};

use common::ExecuteResponse;
use serde::Serialize;

use crate::db::Db;

const DEFAULT_BODY_LIMIT: usize = 30 * 1024;

/// 项目级技能目录（相对工作区根）。**最高优先**——本项目自己的技能，随工作区切换。
pub const PROJECT_SKILLS_DIR: &str = ".coder/skills";

/// 兼容的项目级技能目录（相对工作区根）。
///
/// `.pi/` 是历史遗留的工作区约定（与 `identity::PI_SYSTEM_FILE` 同源）。两者同时存在时
/// **两份都参与扫描**（不同于身份文件「只读前者」）：技能是**可叠加**的资产，同名才覆盖；
/// 用户把技能放在 `.pi/skills` 里，没有理由因为 `.coder/skills` 也存在就整层消失。
pub const PI_SKILLS_DIR: &str = ".pi/skills";

/// 技能清单进上下文段的条数上限（防技能目录膨胀挤占预算；超出会在段内声明省略数）。
pub const MAX_SKILLS_IN_PROMPT: usize = 40;
/// 技能清单中单条描述的字符上限（超出截断补省略号）。
///
/// 2026-11 从 200 收到 100：这段文本**每轮都在 system 里**（`<capabilities>`），
/// 而它只需要回答「该不该加载它」。实测 17 个技能 × 200 字符 = 3459 字符/轮，
/// 其中大半是技能文档的正文摘要——那些应该是 `use_skill` 加载后看的东西。
/// 100 足够装下触发条件（通常是第一句）。
pub const MAX_SKILL_DESC_CHARS: usize = 100;
/// 单轮**注入**（`globs` 命中）的技能条数上限。
///
/// 为什么要上限：`globs: **/*` 这类宽模式会让十来个技能的正文（每个上限
/// [`DEFAULT_BODY_LIMIT`]）一次性进上下文，那一轮请求直接翻几倍且**不会报错**。
/// 超出的那些仍列在「可用技能」段里，模型照常能 `use_skill` 取——降级是「晚一步」，
/// 不是「拿不到」。
///
/// 上限在**注入器**里生效（`agent::skill_inject`）：它先按「这条调用是否已经在会话里」
/// 过滤，再截断——反过来先把命中砍到 3 个再看去重，会让「4 个命中、前 3 个都已加载」
/// 这种情况永远漏掉第 4 个。
pub const MAX_INJECTED_SKILLS: usize = 3;

/// 技能来源层。声明顺序即优先级（越靠前越具体；同名时先出现者胜出）。
///
/// **序列化名必须等于 [`SkillLayer::label`]**：同一个响应里的 `dirs[].layer` 走 `label()`、
/// `skills[].layer` 走 `Serialize`，两处一旦不一致，前端就得为同一概念写两个分支
/// （而写错不会报错，只会让徽标显示原始枚举名）。`rename_all` 就是那条唯一映射，
/// 由 `skills::tests::层标签与序列化名一致` 钉住。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SkillLayer {
    /// 角色预设：`<数据目录>/Models/<id>/skills/`（当前选中预设自带的技能）。
    ///
    /// 放最前（最高优先级）见 `resolve_scope` 的说明：它是用户刚刚显式选中的那套能力。
    Preset,
    /// 工作区：`<工作区>/.coder/skills/`。
    Workspace,
    /// 兼容层：`<工作区>/.pi/skills/`。
    Pi,
    /// 全局：`settings.skills_dir`，未设置则 `<数据目录>/skills/`。
    Global,
}

impl SkillLayer {
    /// 对外字段值（`GET /api/skills` 的 `dirs[].layer`，与 `skills[].layer` 的序列化值同源）。
    pub fn label(self) -> &'static str {
        match self {
            SkillLayer::Preset => "preset",
            SkillLayer::Workspace => "workspace",
            SkillLayer::Pi => "pi",
            SkillLayer::Global => "global",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Skill {
    pub name: String,
    pub description: String,
    /// frontmatter `globs`（逗号分隔已拆好；空 = 未配置）。
    ///
    /// 非空表示「本会话读写过的文件命中这些模式时，宿主会补一条 `use_skill` 调用把这
    /// 份正文加载进来」（见 [`triggered`]）。空 = 只能按需 `use_skill` 加载。
    pub globs: Vec<String>,
    /// 技能目录（含 SKILL.md 的路径供调试）
    pub path: String,
    /// 这个技能来自哪一层（同名覆盖后仍如实报出「最终生效的那份」在哪）。
    pub layer: SkillLayer,
}

/// **全局**技能目录：settings.skills_dir 优先，默认 `<数据目录>/skills`（`%APPDATA%\coder\skills`）。
///
/// 只回答全局那一层——工作区两级由 [`resolve_scope`] 拼装（它需要 `cwd`）。
/// 设置页的「技能目录」字段对应的正是本函数，改动它不影响工作区内的 `.coder/skills`。
pub fn resolve_dir(db: &Db) -> PathBuf {
    if let Ok(Some(custom)) = db.get_setting("skills_dir") {
        if !custom.trim().is_empty() {
            return PathBuf::from(custom.trim());
        }
    }
    crate::paths::skills_dir()
}

// ---------------------------------------------------------------------------
// 技能作用域：本轮到底加载哪些技能（唯一判据）
// ---------------------------------------------------------------------------

/// 本轮生效的技能作用域。
///
/// `dirs` = 参与扫描的目录（每项带层标记，顺序即优先级）；`only` = 需要按名白名单过滤时的
/// 名单（`None` = 不过滤）。两者都由 [`resolve_scope`] 算出，不手工拼装——手工拼装正是
/// 四处消费者会漂移的地方。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    /// 本轮参与扫描的技能目录（顺序即优先级：同名以**先出现者**为准）。
    pub dirs: Vec<(PathBuf, SkillLayer)>,
    /// 名字白名单；`None` = 不按名字过滤（单系统之后恒为 `None`，字段保留给「按类型收窄」）。
    pub only: Option<Vec<String>>,
}

/// 算出本轮生效的技能作用域。**唯一实现**（工具装配 / 上下文段 / `use_skill` 执行共用）。
///
/// 顺序 = 优先级，四层（见模块文档）：
/// ① 当前角色预设的 `skills/`（`<数据目录>/Models/<id>/skills`，最高）
/// ② `<工作区>/.coder/skills`（项目级）
/// ③ `<工作区>/.pi/skills`（兼容层）
/// ④ 全局 [`resolve_dir`]
///
/// 预设在最前而不是最后：选了一个角色就是「这是我此刻要用的那套能力」，工作区里
/// 恰好有同名技能时，用户刚显式选中的那个更可能是他要的。不同名则全部保留——
/// 技能是**叠加层**，不是替换（选中预设不该让工作区技能凭空消失）。
///
/// `cwd` 为空 = 没有工作区（设置页在没打开会话时的形态）：只留预设与全局两层。
/// **目录不做存在性校验**——不存在的目录由 [`scan_dir`] 返回空，那正是「这一层没技能」。
///
/// `session` 是会话级角色绑定：预设层跟着它走（`None` = 全局默认）。
fn preset_id(db: &Db, session: Option<&str>) -> Option<String> {
    // 与 system 装配**同一个实现**（`identity::effective_preset`）：角色与它的技能层
    // 必须是同一个预设，两处各写一份三分支判断必然分叉。
    crate::identity::effective_preset(db, session)
}

pub fn resolve_scope(db: &Db, cwd: &str, session: Option<&str>) -> Scope {
    let cwd = cwd.trim();
    let mut dirs = Vec::with_capacity(4);
    for dir in crate::models::skill_dirs_of(preset_id(db, session).as_deref()) {
        dirs.push((dir, SkillLayer::Preset));
    }
    if !cwd.is_empty() {
        let root = Path::new(cwd);
        dirs.push((root.join(PROJECT_SKILLS_DIR), SkillLayer::Workspace));
        dirs.push((root.join(PI_SKILLS_DIR), SkillLayer::Pi));
    }
    dirs.push((resolve_dir(db), SkillLayer::Global));
    Scope { dirs, only: None }
}

/// 从 SKILL.md 提取 frontmatter 的 name/description/globs。
///
/// 与规则、记忆、命令共用 [`crate::frontmatter`] —— 多份解析器此前对「frontmatter
/// 在哪结束」的判定不一致（行内 `---`、CRLF 行尾），此处收敛为唯一实现。
/// `globs` 的拆分也共用 [`crate::rules::parse_globs`]（同一字段名不许两种口径）。
fn parse_frontmatter(text: &str) -> SkillHead {
    let fm = crate::frontmatter::split(text);
    SkillHead {
        name: crate::frontmatter::value(fm.head, "name").unwrap_or_default(),
        description: crate::frontmatter::value(fm.head, "description").unwrap_or_default(),
        globs: crate::rules::parse_globs(fm.head),
    }
}

/// `SKILL.md` frontmatter 里我们认识的三个字段（其余键静默忽略：与记忆同口径）。
struct SkillHead {
    name: String,
    description: String,
    globs: Vec<String>,
}

/// 扫描单个技能目录，返回该层的全部技能（目录名缺失时回退 SKILL.md frontmatter 的 name）。
///
/// 只做「这一层有什么」，**不去重、不排序优先级**——那是 [`list_in_dirs`] 的职责。
pub fn scan_dir(dir: &Path, layer: SkillLayer) -> Vec<Skill> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut skills = Vec::new();
    for entry in rd.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let md = path.join("SKILL.md");
        // 同 rules/identity/agents 的解码口径：GBK 编码的 SKILL.md 若走
        // read_to_string 会被整体静默丢弃（技能凭空消失）。
        let Ok(bytes) = std::fs::read(&md) else {
            continue;
        };
        let text = crate::encoding::decode_file_bytes(&bytes).text;
        let head = parse_frontmatter(&text);
        let name = if head.name.is_empty() {
            path.file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default()
        } else {
            head.name
        };
        skills.push(Skill {
            name,
            description: head.description,
            globs: head.globs,
            path: md.to_string_lossy().into_owned(),
            layer,
        });
    }
    skills.sort_by(|a, b| a.name.cmp(&b.name));
    skills
}

/// 按 [`Scope`] 扫描多个目录，得到本轮真正可用的技能清单。
///
/// 三个不可省的语义：
/// 1. **先出现者获胜**：同名技能以**更具体那一层**为准（工作区 `.coder/skills` > `.pi/skills` > 全局）
///    ——用户在本项目里放一份同名技能，意图就是「这个项目用我这份」。后出现的同名项整条丢弃，
///    否则清单里会出现两个同名项而 `use_skill` 只命中前者，列表与可加载集合当场不一致。
/// 2. **`only` 名单之外的技能不出现**。
/// 3. 结果按名字排序（确定输出，便于测试与缓存键稳定）。
///
/// 目录顺序由 [`resolve_scope`] 保证，本函数只消费它——**不要在调用方重排**：
/// 那会让「谁覆盖谁」散落到多处。
pub fn list_in_dirs(scope: &Scope) -> Vec<Skill> {
    let only = scope.only.as_ref();
    let mut out: Vec<Skill> = Vec::new();
    for (dir, layer) in &scope.dirs {
        for s in scan_dir(dir, *layer) {
            if let Some(allow) = only {
                if !allow.iter().any(|n| n == &s.name) {
                    continue;
                }
            }
            if out.iter().any(|e| e.name == s.name) {
                continue; // 先出现者获胜（越具体越优先）
            }
            out.push(s);
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// 命中 `globs` 的技能（**文件触发注入**的唯一判据）。
///
/// `touched` 是「本会话内工具读写过的文件」（相对工作区、正斜杠），与规则 `globs` 档
/// **完全同一份输入**（[`crate::rules::rel_path`] 归一 + [`crate::glob::matches`] 比对）——
/// 两个载体写同一个字段名就得按同一口径命中，否则「规则命中了、技能没命中」会变成一个
/// 谁都说不清的问题。
///
/// 两个刻意的语义：
/// 1. **顺序确定**：消费 [`list_in_dirs`] 的排序（按名字升序），不重排；
/// 2. **未写 `globs` 的技能永不触发**（按需加载保持原样）。
///
/// **这里不做截断**：上限在注入器里、且必须在「会话里是否已有这条调用」过滤之后再算
/// （见 [`MAX_INJECTED_SKILLS`]）。
pub fn triggered(scope: &Scope, touched: &[String]) -> Vec<Skill> {
    if touched.is_empty() {
        return Vec::new();
    }
    list_in_dirs(scope)
        .into_iter()
        .filter(|s| {
            !s.globs.is_empty()
                && s.globs
                    .iter()
                    .any(|g| touched.iter().any(|p| crate::glob::matches(g, p)))
        })
        .collect()
}

/// 去掉 frontmatter 返回正文，超限截断。
///
/// **切分只走 [`crate::frontmatter::split`]**（与规则、记忆、命令同一份实现）。
/// 此前这里是自写的 `text.find("\n---")` + 固定偏移 4，与权威判据分叉两次：
///
/// - 行内 `---`（`description: x---中`）被当成结束分隔行 → 正文从「中」开始，
///   头里其余键与正文开头一起静默消失（2026-11-21 实测）；
/// - 找不到结束分隔行时返回**整份原文**，而权威解析认为「没有正文」——
///   同一个文件在两处得到两个答案。
///
/// `frontmatter.rs` 的文件头记过这类偏移更严重的形态：落在多字节字符内部直接 panic。
/// 判据由 `skills::tests::正文切分与frontmatter权威解析同源` 把守。
fn body(text: &str) -> String {
    let body = crate::frontmatter::split(text).body;
    let body = body.trim_start_matches('\n');
    crate::text::truncate_bytes_with_note(
        body,
        DEFAULT_BODY_LIMIT,
        "…（技能正文过长，已截断；完整文件: 可用 read_file 读取）",
    )
}

/// 内置 `use_skill` 工具的 `ToolDef` 形态（供工具集合统一装配与策略过滤）。
///
/// 与 [`tool_def`] 同源：只在 `tool_def` 之上做一次结构转换，不复制字面量。
pub fn tool_def_def() -> common::ToolDef {
    // 注意：`tool_def()` 直接返回含 name/description/parameters 的对象，
    // 并未像 `ToolSchema` 那样包一层 `function`。
    common::ToolDef::from_json(&tool_def())
}

/// 内置 use_skill 工具定义（注册给 LLM）。
pub fn tool_def() -> serde_json::Value {
    serde_json::json!({
        "name": "use_skill",
        "description": "加载指定技能（Skill）的完整说明文档。技能清单见系统提示；当任务命中某技能的适用场景时，先调用本工具获取详细工作流程再执行。",
        "parameters": {
            "type": "object",
            "properties": {
                "name": {"type": "string", "description": "技能名称，见系统提示中的技能清单"}
            },
            "required": ["name"]
        }
    })
}

/// 按本轮 [`Scope`] 加载技能正文：名字必须落在 [`list_in_dirs`] 的结果里。
///
/// **必须经 `list_in_dirs` 过滤**，不能直接扫目录找同名文件：不在清单里的技能
/// 必须连正文都取不到（否则模型可以用 `use_skill` 读到清单里没列的技能，
/// “不在清单”就只是一句提示词）。
pub fn load_body_in_scope(scope: &Scope, name: &str) -> Option<String> {
    let skill = list_in_dirs(scope).into_iter().find(|s| s.name == name)?;
    read_body_file(&skill.path).map(|t| body(&t))
}

/// 读取技能正文文件：走 `decode_file_bytes`（同一口径），使 GBK/BOM 的 SKILL.md
/// 也能正确读出——`list` 已用该解码器，若此处用 `read_to_string` 会在 GBK 文件上失败，
/// 造成「列表里有、加载正文却报错/缺失」的不一致（旧实现即如此）。
fn read_body_file(path: &str) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    Some(crate::encoding::decode_file_bytes(&bytes).text)
}

/// use_skill 执行：按名称查找并返回技能正文。
///
/// `scope` 是本轮生效的技能作用域（[`resolve_scope`] 的产物）。**必须传入**：否则模型
/// 能读到 `skills` 白名单之外的技能正文，而清单里没有它——「限制」就只剩提示词。
///
/// **不收 `db` 参数**：作用域已把「查哪个目录」解析完毕，执行期再去读一次设置就会引入
/// 第二条判据（设置中途被改时，两个来源会给出不同的目录）。作用域是唯一事实源。
pub fn execute_use_skill(scope: &Scope, args: &serde_json::Value) -> ExecuteResponse {
    let Some(name) = args.get("name").and_then(|v| v.as_str()) else {
        return ExecuteResponse::err("缺少 name 参数");
    };
    let skills = list_in_dirs(scope);
    let Some(skill) = skills.iter().find(|s| s.name == name) else {
        let names: Vec<&str> = skills.iter().map(|s| s.name.as_str()).collect();
        return ExecuteResponse::err(format!(
            "技能 {name} 不存在。可用技能: {}",
            if names.is_empty() {
                "(无)".into()
            } else {
                names.join(", ")
            }
        ));
    };
    match read_body_file(&skill.path) {
        Some(text) => {
            let b = body(&text);
            ExecuteResponse::ok(format!(
                "# 技能: {}\n{}\n\n（技能目录: {}）",
                skill.name, b, skill.path
            ))
        }
        None => ExecuteResponse::err(format!("读取技能失败: {}", skill.path)),
    }
}

/// 仅按全局目录执行的兼容包装（**测试专用**）。
///
/// 生产路径（`agent` 的工具轮）必须用 [`execute_use_skill`] 并传入本轮作用域。
/// 标 `#[cfg(test)]` 的理由同 [`load_body_in_scope`]：不给「绕开作用域」留一个顺手可用的入口。
#[cfg(test)]
#[cfg(test)]
mod tests;
