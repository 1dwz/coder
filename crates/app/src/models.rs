//! 角色预设（「模型」）：`<数据目录>/Models/<名字>/system.md` + `skills/`。
//!
//! # 为什么要有它
//!
//! 内置身份 [`crate::prompt_builtin::DEFAULT_ROLE`] 只是**一句话**（「你是谁」）。具体的行为要求\n//! （任务连续性、反惰性、完成判定）回答的是「给我一个明确目标，怎么把它做到底」，回答不了\n//! 「这件事还没有目标，我们先把问题聊清楚」。那种场景里它们是噪声：模型被要求\n//! 必须完成、必须交付、不得回问，于是把开放讨论也压成了施工。\n//!\n//! （2026-11-20 起，那套行为契约不再内置——`<instructions>` 连同 `DEFAULT_INSTRUCTIONS`\n//! 已整段删除，行为要求只能住 `AGENTS.md` / `.coder/rules/`。上段的取舍仍解释了\n//! 「为什么要有多份角色」。）\n//!\n//! 所以身份不再只有「内置那一份」，而是磁盘上一组**可切换的预设**，每个预设是一整个角色：
//!
//! ```text
//! <数据目录>/Models/            ← 预设根（[`root`]）
//!   default/                    ← 预设 id = 目录名
//!     system.md                 ← 这个预设的角色正文（进 system 模板的 `role` 变量）
//!     skills/<名字>/SKILL.md    ← 只在这个预设生效的技能（叠加层，见下）
//!   通用对话/
//!     system.md
//!     skills/
//! ```
//!
//! # 三条口径（都是可判定的）
//!
//! 1. **`system.md` 只替换 `role`**，与 `.coder/system.md` 同一条契约：规则 / 记忆 / 环境
//!    照常注入。写一份预设不会顺手废掉规则层那整套约束。
//!    内置那套指令本身已不存在（2026-11-20 整段删除）；需要执行契约就在预设或规则里自己写。
//! 2. **技能是叠加层，不是替换**：`Models/<id>/skills/` 与工作区、全局技能一样参与扫描，
//!    优先级最高（见 [`crate::skills::resolve_scope`]）。技能是资产，同名才覆盖。
//! 3. **选择是全局单选、可回退**：键 `model_preset`，空/不存在 = 内置默认。
//!    预设在磁盘上被删掉时按「回退到默认」处理并告警，**不是**报错中断——用户删目录是
//!    一个合法的日常动作，不该让服务起不来。
//!
//! # 与 `.coder/system.md` 的关系（两者都写时谁赢）
//!
//! **工作区的 `.coder/system.md` 优先**。理由与 [`crate::identity`] 里那条一致：项目级
//! 文件是「这个仓库里我就该怎么干活」，比全局选中的一个预设更具体。预设在那种工作区里
//! 只贡献它的技能层。这条由 [`crate::identity::load`] 一处实现。

use std::path::{Path, PathBuf};

use crate::db::Db;

/// 预设根目录：`<数据目录>/Models`。
///
/// 名字带大写 `M` 是既成事实（用户已经按这个路径建过目录），**不要**改成 `models`：
/// Windows 上两者等价、其它平台不等价，改一次就会让一半用户的预设凭空消失。
pub fn root() -> PathBuf {
    crate::paths::data_dir().join("Models")
}

/// 以 `Models/` 为根的技能目录（`skills::resolve_scope` 的第 ④ 层）。
///
/// 与 [`root`] 分开只是为了让调用点读起来像「技能目录」，不另给一份拼装逻辑。
pub fn skills_dir_of(preset: &str) -> PathBuf {
    preset_dir(preset).join("skills")
}

/// 某个预设的目录。`id` 为空时返回 [`root`] 本身（不用于读文件，只用于展示）。
pub fn preset_dir(id: &str) -> PathBuf {
    root().join(id)
}

/// 角色正文文件名（固定，不可配置）。
///
/// 与 `.coder/system.md` 同名不是巧合：两者都是「换个角色」的同一种载体，
/// 用同一个文件名，用户不必记两套。
pub const SYSTEM_FILE: &str = "system.md";

/// settings 里记录「当前选中哪个预设」的键。空串 / 缺省 = 内置默认。
const SELECTED_KEY: &str = "model_preset";

/// 落盘副本的目录名。
///
/// **不是** `default`：切换器里那条「默认」指内置常量（`selected == null`）。落盘副本若
/// 同名，下拉里就出现两个「默认」，而它们不是同一件事（一个是代码常量，一个是用户可改的
/// 副本）。理由见 [`seed_default`]。
const SEEDED_DEFAULT_ID: &str = "默认";

/// 一个可用于展示与切换的预设。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preset {
    /// 预设 id = 目录名，同时是 `GET/POST` 的键。
    pub id: String,
    /// 展示名：`system.md` 首行标题（`# 名字`）剥掉井号，否则退回 id。
    ///
    /// 为什么取自正文首行而不是另加一个配置文件：目录里少一个文件要记、少一处会漂移。
    pub name: String,
    /// 一句话说明（`system.md` 里 `<!-- desc: … -->`，缺省为空串）。
    pub description: String,
    /// 该预设自带的技能数量（`skills/` 下含 `SKILL.md` 的子目录数）。
    ///
    /// 存在的意义是「切换前能看出这个预设带了什么」：技能是叠加层，用户看不到它
    /// 就只能靠猜。扫不到目录时是 0，与「确实没有技能」同形——这里可接受，
    /// 因为它是**只读展示**，不参与任何判定。
    pub skill_count: usize,
}

/// [`strip_meta`] 摘出来的元信息。
///
/// 返回结构体而不是四元组：四个位置参数里三个是 `String`，调用处再取错一个
/// 编译器也不会报——而「把 desc 当下发正文」这种错会静默上线。
pub struct Meta {
    /// 摘掉元标记后的正文（就是真正会进 system 的那份）。
    pub body: String,
    /// 首行 `# 标题` 得到的展示名；没有标题行为空串（由调用方回退到 id）。
    pub name: String,
    /// `<!-- desc: … -->` 的内容；未配置为空串。
    pub desc: String,
}

/// 从 `system.md` 正文里摘出元信息。
///
/// 只认**行首**的 `<!-- desc: … -->`。
/// 摘掉它是为了「标记不被下发」：模型读到一行 HTML 注释不会更听话，只会更困惑。
///
/// 公开是因为 `GET /api/models/:id/body` 也要用它——设置页展示的必须是
/// **模型会收到的正文**，不是带标记的磁盘原文（否则「看正文」与实际下发不一致）。
pub fn strip_meta(text: &str) -> Meta {
    let mut desc = String::new();
    let mut kept: Vec<&str> = Vec::new();
    for line in text.lines() {
        let t = line.trim();
        // 旧档位标记：档位轴已删，但磁盘上的老预设里还写着这一行。
        // 留着不管它会**直接下发**（模型读到一行 HTML 注释只会更困惑）。
        if t.eq_ignore_ascii_case("<!-- tier: lean -->")
            || t.eq_ignore_ascii_case("<!-- tier: full -->")
        {
            continue;
        }
        if let Some(rest) = t.strip_prefix("<!-- desc:") {
            if let Some(body) = rest.strip_suffix("-->") {
                desc = body.trim().to_string();
                continue;
            }
        }
        kept.push(line);
    }
    let body = kept.join("\n");
    let body = body.trim();
    // 展示名取首行的标题：`# 通用对话` → `通用对话`。没有标题行时退回空串，
    // 由调用方回退到 id——不在这一层编一个名字出来。
    let name = body
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .and_then(|l| l.strip_prefix("# "))
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    Meta {
        body: body.to_string(),
        name,
        desc,
    }
}

/// 计一个预设自带的技能数（只数目录，不解析 frontmatter）。
fn count_skills(dir: &Path) -> usize {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return 0;
    };
    rd.flatten()
        .filter(|e| e.path().is_dir() && e.path().join("SKILL.md").is_file())
        .count()
}

/// 读一个预设的元信息；目录不存在或没有可用 `system.md` 时返回 `None`。
///
/// 「有目录、没有 `system.md`」**不算预设**：一个没有角色的预设等于「选中它以后什么都
/// 不变」，那只会让用户以为切换失败了。宁可不列出来。
pub fn read_preset(dir: &Path) -> Option<Preset> {
    let id = dir.file_name()?.to_string_lossy().into_owned();
    let raw = std::fs::read(dir.join(SYSTEM_FILE)).ok()?;
    if crate::text::looks_binary(&raw) {
        tracing::warn!(path = %dir.join(SYSTEM_FILE).display(), "预设 system.md 疑似二进制，已跳过");
        return None;
    }
    let text = crate::encoding::decode_file_bytes(&raw).text;
    let Meta {
        body,
        name,
        desc: description,
    } = strip_meta(&text);
    if body.is_empty() {
        // 空正文 = 一个什么都不做的预设。与「没有 system.md」同等对待并告警：
        // 用户看到一个空文件多半是想占位，而不是想把自己的角色清空。
        tracing::warn!(path = %dir.join(SYSTEM_FILE).display(), "预设 system.md 正文为空，已跳过");
        return None;
    }
    Some(Preset {
        name: if name.is_empty() { id.clone() } else { name },
        id,
        description,
        skill_count: count_skills(&dir.join("skills")),
    })
}

/// 列出全部可用预设，按 **id** 排序（逐字节稳定：这个顺序会进 `GET /api/models`，
/// 顺序抖动会让前端列表在两次轮询间跳来跳去）。
///
/// 读 `Models/` 失败（目录不存在）返回空表——那是「一个预设都没建」，不是故障。
pub fn list() -> Vec<Preset> {
    let dir = root();
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut out: Vec<Preset> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .filter_map(|p| read_preset(&p))
        .collect();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// 当前选中的预设 id（`None` = 内置默认）。
///
/// 与 [`selected`] 的分工：本函数**不校验存在性**，只回答「设置里存的是什么」。
/// 需要「确实能用的那个」用 [`selected`]。
pub fn stored(db: &Db) -> Option<String> {
    match db.get_setting(SELECTED_KEY) {
        Ok(Some(v)) => {
            let v = v.trim().to_string();
            if v.is_empty() {
                None
            } else {
                Some(v)
            }
        }
        // 设置项不存在 = 从没选过（与空串同一语义）。
        Ok(None) => None,
        // 与 `session_models::load_checked` 的取舍不同——那里写回会抹掉别人的设置，
        // 这里只影响某一次 system 装配。
        Err(e) => {
            tracing::warn!("读取预设选择失败，按内置默认处理: {e}");
            None
        }
    }
}

/// 当前**实际可用**的预设 id：存着且目录里真的有它，否则 `None`（回退内置默认）。
///
/// 目录被删掉时这里会返回 `None` 并告警，而不是让 system 装配失败——删目录是合法动作。
pub fn selected(db: &Db) -> Option<String> {
    let id = stored(db)?;
    if preset_dir(&id).join(SYSTEM_FILE).is_file() {
        Some(id)
    } else {
        tracing::warn!(preset = %id, "选中的预设目录已不存在，回退内置默认");
        None
    }
}

/// 读取指定预设的角色正文（`None` = 目录已删或正文为空）。
///
/// 原来叫 `active_role(db)`：它自己决定「哪个预设是当前的」。**那个决定权已经搬到
/// 会话级**（见 [`crate::session_presets`]），这里只回答「这个 id 的正文是什么」，
/// 让「哪个 id」成为调用方的输入而不是隐藏在本函数里的第二次读库。
///
/// 这也是本模块**不得反向依赖 `session_presets`** 的原因：那是它的上层，
/// 反向引用会成环（`archAcyclic` 实测报 `[session_presets, models]`）。
pub fn role_body(id: &str) -> Option<String> {
    let path = preset_dir(id).join(SYSTEM_FILE);
    let raw = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) => {
            tracing::warn!(path = %path.display(), "读取预设正文失败，回退内置默认: {e}");
            return None;
        }
    };
    let text = crate::encoding::decode_file_bytes(&raw).text;
    let Meta { body, .. } = strip_meta(&text);
    if body.is_empty() {
        return None;
    }
    Some(body)
}

/// 切换预设。`id` 为空 = 回到内置默认（清除设置，不写空串进去）。
///
/// **必须校验存在性**：接受一个不存在的 id 会让界面显示「已切到 X」而实际跑的是默认。
/// 本仓纪律是不交付一个与所选不符的能力（同 `routes/chat.rs` 里那条 `mode` 400）。
pub fn select(db: &Db, id: &str) -> anyhow::Result<Option<String>> {
    let id = id.trim();
    if id.is_empty() {
        db.set_setting(SELECTED_KEY, "")?;
        return Ok(None);
    }
    if !preset_dir(id).join(SYSTEM_FILE).is_file() {
        anyhow::bail!(
            "预设 {id} 不存在（缺 {SYSTEM_FILE}）：{}",
            preset_dir(id).display()
        );
    }
    db.set_setting(SELECTED_KEY, id)?;
    Ok(Some(id.to_string()))
}

/// 把「内置默认」落成一个真实预设目录 `<Models>/默认/`。
///
/// # 为什么做这件事（而不是让内置默认继续只存在于代码里）
///
/// 内置默认是**代码常量**，用户改不了；但它同时是「最该被学着改的那一份」——想给默认
/// 角色加一句或减一句的人，第一步都是「先看看它写了什么」。落盘一份与它逐字相等的
/// 副本，用户就有了可编辑的起点；而未被编辑时行为**一字不变**（副本与常量相同）。
///
/// # 为什么目录名不是 `default`（2026-11-18 操作者报「下拉里有两个『默认』」）
///
/// 切换器固定有一项「默认」（`<option value="">`，指内置默认）。内置默认的正文现在就是
/// [`crate::prompt_builtin::DEFAULT_ROLE`] 那一句身份（2026-11-20 起 `<instructions>`
/// 与 `DEFAULT_INSTRUCTIONS` 已整段删除，不再有第二段需要随副本落盘）。
///
/// 两处一起改过：目录名避开用户词（不再与内置「默认」撞名），正文写完整的身份。
///
/// **身份段里的 `【…】` 段头引用会让本函数造出死指针**（`see 【X】` 而 `X` 不在同一份
/// 文件里）。`models::tests` 的 `落盘默认预设的正文自足不留悬空引用` 守着这类回退。
///
/// # 三条边界
///
/// - **不覆盖**：文件已存在就一个字节都不动。用户改过的默认预设是他的资产，
///   升级时被回滚掉是数据丢失级的缺陷。
/// - **失败不阻塞启动**：目录不可写时只告警（与日志落盘同一原则）。
/// - 只在**缺失时写入**，因此本函数可反复调用（`init` 每进程一次即可）。
pub fn seed_default(builtin_role: &str) -> anyhow::Result<()> {
    seed_preset(SEEDED_DEFAULT_ID, "默认", builtin_role.trim())
}

/// 同 [`seed_default`]，可指定 id 与展示名（测试与将来的多内置预设共用一条实现）。
pub fn seed_preset(id: &str, title: &str, body: &str) -> anyhow::Result<()> {
    let dir = preset_dir(id);
    let file = dir.join(SYSTEM_FILE);
    if file.exists() {
        return Ok(());
    }
    std::fs::create_dir_all(dir.join("skills"))?;
    // 首行标题 + 空行 + 正文：标题只影响 `GET /api/models` 的展示名，不改变身份正文的
    // 语义（它本来就会随角色一起进 system，与 `.coder/system.md` 的写法一致）。
    let text = format!("# {title}\n\n{}\n", body.trim());
    // 必须走 `write_atomic`：崩匱/被杀时留下半截 `system.md`，下次启动会把它当成
    // 用户写了一份坏角色（静默用上半个身份），而这正好是那道门禁要防的形态。
    crate::text::write_atomic(&file, &text)?;
    tracing::info!(path = %file.display(), "已落盘内置默认预设");
    Ok(())
}

/// 把一个**可能是绑定值**的 id 校验成「真的存在的预设」；不存在/为空就回落当前默认。
///
/// `bound` 由调用方从会话绑定里取（`session_presets` 是**本模块的上层**，本模块不得
/// 引用它——反过来引用成环，`archAcyclic` 实测报 `[session_presets, models]`）。
/// 于是本函数只接受**一个值**，不查任何会话：我把「读哪条绑定」留给上层，
/// 「这个 id 还能不能用」留在这一层（它才是管 `Models/` 目录的人）。
///
/// 目录被删是合法动作（用户在资源管理器里删了 `Models/甲`）：那时不该让 system 装配
/// 失败，也不该拿一个不存在的 id 去读正文——回落并告警。
pub fn existing_or_default(db: &Db, bound: Option<&str>) -> Option<String> {
    let id = bound.map(str::trim).filter(|s| !s.is_empty());
    match id {
        Some(id) if preset_dir(id).join(SYSTEM_FILE).is_file() => Some(id.to_string()),
        Some(id) => {
            tracing::warn!(preset = %id, "会话绑定的预设目录已不存在，回落到当前默认");
            selected(db)
        }
        // 没有绑定行：跟全局默认走。
        None => selected(db),
    }
}

/// 「预设 id → 技能目录」的单点解析。
///
/// `id` 由调用方解析好传进来（会话级绑定在 `session_presets`，那是本模块的
/// **上层**）：本模块不得反向引用它，否则 `session_presets ↔ models` 成环。
pub fn skill_dirs_of(id: Option<&str>) -> Vec<PathBuf> {
    id.map(skills_dir_of).into_iter().collect()
}

/// 供端点序列化：`id` 与展示信息一起下发，前端不必自己猜目录名。
pub fn list_as_json(db: &Db) -> serde_json::Value {
    let current = selected(db);
    let items: Vec<serde_json::Value> = list()
        .iter()
        .map(|p| {
            serde_json::json!({
                "id": p.id,
                "name": p.name,
                "description": p.description,
                "skill_count": p.skill_count,
            })
        })
        .collect();
    serde_json::json!({
        "root": root().to_string_lossy(),
        "selected": current,
        "presets": items,
    })
}

#[cfg(test)]
mod tests;
