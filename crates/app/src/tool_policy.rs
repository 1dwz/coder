//! 项目级工具开关：`<工作区根>/.coder/tools.json`。
//!
//! 用途：按**项目**粒度决定哪些内置工具下发给模型、哪些允许执行。典型形态是
//! 「只让 AI 读写文件」——命令执行、子代理、技能加载这些能力要在该项目里显式打开。
//!
//! # 四条设计约束（改动前必读）
//!
//! 1. **只有项目级一层，且是白名单**。配置文件里的 `tools` 数组就是该项目启用的内置
//!    工具全集；没写这个文件的工作区用 [`DEFAULT_ENABLED`]（读文件 / 写文件 / 列目录）。
//!    不做黑名单：实测（2026-09-15）黑名单挡不住「能力替代」——只禁 `run_command`，
//!    模型会改用 `run_background` + `wait_task` 跑同一条命令。白名单下模型找不到可执行
//!    路径，会如实报告能力缺失。
//!
//! 2. **全局层不存策略**。全局（数据目录）只提供**聚合调度**：列出已知工作区、读它们
//!    各自的配置、把改动写回对应项目文件（见 [`overview`] 与 `routes` 的 `/api/tools/*`）。
//!    工具是否可用**只**由该工作区自己的 `.coder/tools.json` 决定——否则「在设置页改了
//!    A 项目，B 项目跟着变」这类隐式串联无法排查。
//!
//! 3. **不下发 ≠ 不能执行**。执行分发（`agent::execute_tool_round`）只看工具名能否被某个
//!    分支匹配，完全不查询本轮下发了什么。因此下发侧（[`tool_catalog::apply_tool_policy`]）
//!    与执行侧（[`ToolPolicy::deny_reason`]）**必须成对拦截**，只写一边会留下
//!    「模型幻觉出未启用工具名照样执行」的旁路。
//!
//! 4. **这是行为护栏，不是权限沙箱**。它只阻止「按名调用」这条路：`write_file` 一旦放行，
//!    模型仍可改任何文件；MCP / 插件工具的副作用也不受本清单约束（宿主无从判断某个远端
//!    工具是否只读，它们的开关在 `.coder/mcp.json` 与 `plugins.json`）。文案不得暗示它是
//!    安全隔离机制。
//!
//! # 为什么不套用 mcp.json 的「项目覆盖全局」合并规则
//!
//! 若项目只写 `{"tools":["read_file"]}`，替换语义会得到一个只剩一个工具的空集；合并语义
//! 又会让「关掉一个工具」变成一件要写全清单的事。白名单 + 单层配置把这两条都避开了：
//! 一份文件即完整答案，改动即所见。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// 项目级工具配置文件名（位于 `<工作区根>/.coder/` 下）。
pub const CONFIG_FILE: &str = "tools.json";

/// 没有配置文件时的启用清单：**读文件 / 写文件 / 列目录**。
///
/// 故意取最小集：工具能力要在该项目里被显式打开，而不是默认全开后靠用户去关
/// （实测提醒：默认全开时用户以为「没勾就是禁了」，实际是反的）。
pub const DEFAULT_ENABLED: &[&str] = &["read_file", "write_file", "list_dir"];

/// 配置文件里的数组字段名。
const TOOLS_KEY: &str = "tools";

/// 「恒开、不可配置」的协议工具：它们不表达对外部世界的能力，只表达本轮的协议动作。
///
/// - `finish_task`：模型显式声明本轮可以收尾。关掉它任务不会更安全，只会让每次运行都
///   多一轮追问后仍以正文结束（见 `agent::run_exec` 的 `finish_nudge_retried` 分支）。
/// - `update_plan`：结构化任务计划，只写库不写盘。
///
/// 判据用**工具定义本身**而不是字面量，改名不会让这里失配。
pub fn protocol_names() -> Vec<String> {
    vec![
        crate::plan::tool_def_def().name,
        crate::finish::tool_def_def().name,
    ]
}

/// 受本开关管辖的内置工具名（fs/shell 工具集 + 条件性内置）。
///
/// 同样从工具定义取，不写死清单：新增一个内置工具会自动进入开关面，设置页与门禁都会
/// 认得它——避免「新工具因为没登记而默认不可用」这种只有跑真任务才暴露的缺口。
pub fn gated_names() -> Vec<String> {
    let mut names = crate::tools::BuiltinTools::builtin_tool_names();
    names.push(crate::skills::tool_def_def().name);
    names.push(crate::subagent::tool_def_def().name);
    names.push(crate::agent::mcp_reconnect_tool_def_def().name);
    names.sort();
    names.dedup();
    names
}

/// 工具所属类别（设置页分组展示用）。
pub fn group_of(name: &str) -> &'static str {
    match name {
        "read_file" | "write_file" | "edit_file" | "list_dir" => "文件",
        "run_command" | "run_background" | "wait_task" | "get_task_output" | "kill_task" => "命令",
        _ => "扩展能力",
    }
}

/// 配置来源：项目文件，或「无文件 → 内置最小默认」。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// `<工作区根>/.coder/tools.json` 生效中。
    Project(PathBuf),
    /// 该工作区没有配置文件（或文件不可用），使用 [`DEFAULT_ENABLED`]。
    Default,
}

/// 一份已解析的工具策略（纯数据，便于单测与跨层传递）。
#[derive(Debug, Clone)]
pub struct ToolPolicy {
    /// 启用的**内置**工具名（白名单）。外部工具与协议工具不在此表内判定。
    enabled: BTreeSet<String>,
    source: Source,
}

#[derive(Serialize, Deserialize)]
struct ConfigFile {
    /// `None` = 文件里没写这个字段 → 按 [`DEFAULT_ENABLED`] 处理，而不是按空集处理。
    /// 这样「写了文件但只改了别的字段」不会把工具一次性全关掉。
    #[serde(default)]
    tools: Option<Vec<String>>,
}

impl ToolPolicy {
    /// 内置最小默认（无配置文件时的取值）。
    pub fn default_minimal() -> Self {
        Self {
            enabled: DEFAULT_ENABLED.iter().map(|s| s.to_string()).collect(),
            source: Source::Default,
        }
    }

    /// 全部内置工具都启用的策略：**仅测试用**的「未裁剪」基准。
    ///
    /// 生产路径不需要它（未裁剪由 [`ToolPolicy::is_restrictive`] 判定），造出来只为了让
    /// 「全量启用时提示词一个字都不加」和「每个受管辖工具都放行」这两条可断言。
    #[cfg(test)]
    pub fn unrestricted() -> Self {
        Self {
            enabled: gated_names().into_iter().collect(),
            source: Source::Default,
        }
    }

    pub fn source(&self) -> &Source {
        &self.source
    }

    /// 配置文件路径（若来源是项目文件）。
    pub fn config_path(&self) -> Option<&Path> {
        match &self.source {
            Source::Project(p) => Some(p.as_path()),
            Source::Default => None,
        }
    }

    /// 当前启用的内置工具名（排序，确定性输出）。
    pub fn enabled(&self) -> Vec<String> {
        self.enabled.iter().cloned().collect()
    }

    /// 是否对内置工具做了裁剪（即没有全部启用）。
    ///
    /// 用于决定要不要往系统提示词里写那段说明：全量启用时一个字都不加，
    /// 描述一个不存在的限制只会让模型分神（与 [`crate::run_mode::RunMode::notice`] 同口径）。
    pub fn is_restrictive(&self) -> bool {
        gated_names()
            .into_iter()
            .any(|n| !self.enabled.contains(&n))
    }

    /// 某工具是否放行。
    ///
    /// 三类工具判据不同，必须按前缀与协议名单分流：
    /// - 外部工具（`mcp__*` / `ex__*`）→ 一律放行，开关在 mcp.json / plugins.json；
    /// - 协议工具（`finish_task` / `update_plan`）→ 一律放行；
    /// - 其余按白名单查表。未登记过的名字（未来新增而不在此表）按**不放行**处理——
    ///   白名单模式下「不确定即拒绝」比「不确定即放行」更可预期。
    pub fn is_allowed(&self, name: &str) -> bool {
        if Self::is_external(name) || protocol_names().iter().any(|p| p == name) {
            return true;
        }
        self.enabled.contains(name)
    }

    /// 外部工具（带命名空间前缀）：不受本清单约束。
    fn is_external(name: &str) -> bool {
        name.starts_with(crate::mcp::TOOL_PREFIX) || name.starts_with(crate::plugins::TOOL_PREFIX)
    }

    /// 执行期的拒绝理由（`None` = 放行）。
    ///
    /// 文案要给模型「下一步怎么办」：列出当前可用的内置工具，否则它只看到一句「未启用」，
    /// 会在同一轮里继续换着花样试。
    ///
    /// 只会对**受管辖的内置工具**产生：外部工具与协议工具在 [`Self::is_allowed`] 里恒放行，
    /// 所以这里不需要（也不该有）「外部工具」分支——写了就是永远走不到的死码。
    pub fn deny_reason(&self, name: &str) -> Option<String> {
        if self.is_allowed(name) {
            return None;
        }
        let enabled = if self.enabled.is_empty() {
            "（无）".to_string()
        } else {
            self.enabled.iter().cloned().collect::<Vec<_>>().join(", ")
        };
        Some(format!(
            "工具 {name} 在本工作区未启用（白名单见 `.coder/{CONFIG_FILE}`）。当前启用的内置工具：{enabled}。\
             请改用已启用的工具完成工作；确实需要更多能力时，如实告知用户由其在设置页的「工具」分区开启，\
             或让用户直接执行该操作。"
        ))
    }

    /// 系统提示词里的能力声明（未裁剪时返回 `None`，一个字都不加）。
    pub fn notice(&self) -> Option<String> {
        if !self.is_restrictive() {
            return None;
        }
        Some(format!(
            "本工作区的内置工具受 `.coder/{CONFIG_FILE}` **白名单**约束，当前启用：{}。\
             未列出的内置工具不会下发给你，调用也会被宿主拒绝——不要靠试错去猜边界。\
             外部 MCP 与插件工具不受该清单约束，其副作用由各自提供方决定。",
            if self.enabled.is_empty() {
                "（无内置工具）".to_string()
            } else {
                self.enabled.iter().cloned().collect::<Vec<_>>().join(", ")
            }
        ))
    }
}

/// 某工作区的配置文件路径（不论是否存在）。
pub fn config_path(cwd: &str) -> PathBuf {
    Path::new(cwd)
        .join(crate::paths::PROJECT_CONFIG_DIR)
        .join(CONFIG_FILE)
}

/// 读取并解析某工作区的策略。**任何异常都回落到最小默认**，绝不回落到「全开」：
/// 配置文件损坏时静默放开命令执行，比少给几个工具危险得多。
pub fn resolve(cwd: &str) -> ToolPolicy {
    let path = config_path(cwd);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(path = %path.display(), "读取项目工具配置失败，按最小默认处理: {e:#}");
            }
            return ToolPolicy::default_minimal();
        }
    };
    // 与 mcp.json / plugins.json 同一解码入口：记事本存出的 UTF-8 BOM / UTF-16 文件
    // 用 `read_to_string` 会当成解析失败，症状是「明明写了 run_command 却用不了」
    // （数据目录的 mcp.json 就因 BOM 整份被静默丢弃过，见 hard_facts 的编码条目）。
    let raw = crate::tools::encoding::decode_file_bytes(&bytes).text;
    let parsed: ConfigFile = match serde_json::from_str(&raw) {
        Ok(parsed) => parsed,
        Err(e) => {
            tracing::warn!(path = %path.display(), "项目工具配置不是合法 JSON，按最小默认处理: {e}");
            return ToolPolicy::default_minimal();
        }
    };
    let tools = match parsed.tools {
        Some(tools) => tools,
        None => {
            // 写了文件但没写 `tools` 字段：等价于「没做裁剪声明」，用最小默认，
            // 并把来源记成该文件——设置页要能显示「这份文件正在生效」。
            tracing::warn!(
                path = %path.display(),
                "项目工具配置缺少 `{TOOLS_KEY}` 字段，按最小默认处理"
            );
            return ToolPolicy {
                enabled: DEFAULT_ENABLED.iter().map(|s| s.to_string()).collect(),
                source: Source::Project(path),
            };
        }
    };
    let enabled: BTreeSet<String> = tools
        .into_iter()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .collect();
    ToolPolicy {
        enabled,
        source: Source::Project(path),
    }
}

/// 校验并写入某工作区的 `.coder/tools.json`（白名单）。
///
/// 只接受受管辖的内置工具名：写进一个不认识的名字在白名单语义下毫无作用，
/// 却会让用户以为「我开启了它」。这里直接报错，让错误停在保存那一刻。
/// 外部工具名同理拒绝（它们的开关不在这里）。
pub fn save(cwd: &str, tools: &[String]) -> Result<PathBuf, String> {
    let path = config_path(cwd);
    let gated = gated_names();
    let mut normalized: Vec<String> = Vec::with_capacity(tools.len());
    for name in tools {
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        if ToolPolicy::is_external(name) {
            return Err(format!(
                "{name} 是外部工具，不受本清单约束；请在 mcp.json / plugins.json 里启停它"
            ));
        }
        if !gated.iter().any(|g| g == name) {
            return Err(format!(
                "未知工具名 {name}。可开启的内置工具：{}",
                gated.join(", ")
            ));
        }
        normalized.push(name.to_string());
    }
    normalized.sort();
    normalized.dedup();

    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("创建 {} 失败: {e}", dir.display()))?;
    }
    let body = serde_json::to_string_pretty(&ConfigFile {
        tools: Some(normalized),
    })
    .map_err(|e| e.to_string())?;
    // 写临时文件再 rename：本仓的看门狗可能在任意时刻重启进程，半截 JSON 会让下次
    // `resolve` 直接落到最小默认（用户视角是「我勾的全没了」）。
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, body.as_bytes())
        .map_err(|e| format!("写入 {} 失败: {e}", tmp.display()))?;
    std::fs::rename(&tmp, &path).map_err(|e| format!("替换 {} 失败: {e}", path.display()))?;
    Ok(path)
}

/// 一个工作区的策略概览（全局聚合视图的一行）。
#[derive(Debug, Clone, Serialize)]
pub struct Overview {
    pub cwd: String,
    /// 侧栏显示名（别名，缺省为空串）。
    pub name: String,
    pub config_path: String,
    /// 该项目是否有配置文件（false = 走最小默认）。
    pub has_config: bool,
    /// 当前启用的内置工具名。
    pub enabled: Vec<String>,
    /// 受管辖但未启用的内置工具名。
    pub disabled: Vec<String>,
}

/// 聚合调度视图：把所有**已知工作区**的工具配置读成一张表。
///
/// 工作区来源取三者的并集（按 `paths::normalize_workspace_path` 去重，保留首次出现的原样路径）：
/// 置顶（[`crate::pins`]）、工作区别名（[`crate::workspaces`]）、历史会话的 cwd。
/// 三者口径必须一致，否则同一个项目在面板上会出现两行。
///
/// 本函数只做「读 + 汇总」，不写任何文件：全局层不持有策略。
pub fn overview(db: &crate::db::Db) -> anyhow::Result<Vec<Overview>> {
    let mut cwds: Vec<String> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut push = |cwd: &str| {
        let key = crate::paths::normalize_workspace_path(cwd);
        if !key.is_empty() && seen.insert(key) {
            cwds.push(cwd.to_string());
        }
    };
    for cwd in crate::pins::load(db) {
        push(&cwd);
    }
    let aliases = crate::workspaces::load(db);
    for alias in &aliases {
        push(&alias.cwd);
    }
    for cwd in db.distinct_session_cwds()? {
        push(&cwd);
    }

    let mut rows: Vec<Overview> = Vec::with_capacity(cwds.len());
    for cwd in cwds {
        let policy = resolve(&cwd);
        let gated = gated_names();
        rows.push(Overview {
            enabled: policy.enabled(),
            disabled: gated
                .into_iter()
                .filter(|n| !policy.enabled.contains(n))
                .collect(),
            config_path: config_path(&cwd).to_string_lossy().into_owned(),
            has_config: policy.config_path().is_some(),
            name: aliases
                .iter()
                .find(|a| {
                    crate::paths::normalize_workspace_path(&a.cwd)
                        == crate::paths::normalize_workspace_path(&cwd)
                })
                .map(|a| a.name.clone())
                .unwrap_or_default(),
            cwd,
        });
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("coder-toolpolicy-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// 默认取值是这个改动的**主要交付物**：没写配置的工作区只有三个工具。
    #[test]
    fn 无配置文件时只启用读文件写文件列目录() {
        let dir = temp_dir("default");
        let policy = resolve(dir.to_str().unwrap());
        assert_eq!(
            policy.enabled(),
            vec!["list_dir", "read_file", "write_file"]
        );
        assert_eq!(policy.source(), &Source::Default);
        assert!(policy.config_path().is_none());
        assert!(policy.is_allowed("read_file"));
        assert!(policy.is_allowed("write_file"));
        assert!(policy.is_allowed("list_dir"));
        for gated in ["edit_file", "run_command", "use_skill", "spawn_subagent"] {
            assert!(!policy.is_allowed(gated), "{gated} 默认不得启用");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn 默认清单就是三个工具() {
        assert_eq!(DEFAULT_ENABLED, &["read_file", "write_file", "list_dir"]);
    }

    #[test]
    fn 协议工具恒开() {
        let dir = temp_dir("protocol");
        save(dir.to_str().unwrap(), &[]).unwrap();
        let policy = resolve(dir.to_str().unwrap());
        assert!(policy.enabled().is_empty());
        for name in protocol_names() {
            assert!(policy.is_allowed(&name), "协议工具 {name} 必须恒开");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 外部工具不受白名单约束（它们的开关在 mcp.json / plugins.json）。
    /// 若这里变成「拒绝」，所有 MCP 用户会在不改任何配置的情况下突然失去远端工具。
    #[test]
    fn 外部工具不受本清单约束() {
        let policy = ToolPolicy::default_minimal();
        assert!(policy.is_allowed("mcp__github__list_issues"));
        assert!(policy.is_allowed("ex__myplugin__do_thing"));
    }

    #[test]
    fn 写了清单就按清单来() {
        let dir = temp_dir("written");
        save(
            dir.to_str().unwrap(),
            &["read_file".into(), "run_command".into()],
        )
        .unwrap();
        let policy = resolve(dir.to_str().unwrap());
        assert_eq!(policy.enabled(), vec!["read_file", "run_command"]);
        assert!(policy.is_allowed("run_command"));
        assert!(!policy.is_allowed("write_file"));
        assert_eq!(
            policy.source(),
            &Source::Project(config_path(dir.to_str().unwrap()))
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 落盘格式是这个功能的对外契约，用户会手改，钉住一次防漂移。
    #[test]
    fn 落盘是含tools数组的json() {
        let dir = temp_dir("format");
        let path = save(dir.to_str().unwrap(), &["list_dir".into()]).unwrap();
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(raw.contains("\"tools\""));
        assert!(raw.contains("list_dir"));
        assert_eq!(path, config_path(dir.to_str().unwrap()));
        assert_eq!(path.file_name().unwrap(), CONFIG_FILE);
        assert_eq!(path.parent().unwrap().file_name().unwrap(), ".coder");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn 文件里缺tools字段按最小默认但记为项目来源() {
        let dir = temp_dir("missingkey");
        std::fs::create_dir_all(dir.join(".coder")).unwrap();
        std::fs::write(dir.join(".coder").join(CONFIG_FILE), r#"{"other":1}"#).unwrap();
        let policy = resolve(dir.to_str().unwrap());
        assert_eq!(
            policy.enabled(),
            vec!["list_dir", "read_file", "write_file"]
        );
        assert!(policy.config_path().is_some());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 损坏配置必须**收紧**而不是放开：回落到全开等于「配置坏掉就能跑命令」。
    #[test]
    fn 损坏的json回落到最小默认而不是全开() {
        let dir = temp_dir("broken");
        std::fs::create_dir_all(dir.join(".coder")).unwrap();
        std::fs::write(dir.join(".coder").join(CONFIG_FILE), "{ not json").unwrap();
        let policy = resolve(dir.to_str().unwrap());
        assert_eq!(
            policy.enabled(),
            vec!["list_dir", "read_file", "write_file"]
        );
        assert!(!policy.is_allowed("run_command"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 手改配置是最常见的写入口，记事本默认可能加 BOM、甚至存成 UTF-16。
    /// 这类文件必须照常生效——否则症状是「写了 run_command 却用不了」，
    /// 而数据目录的 `mcp.json` 正因为同样的问题被整份静默丢弃过。
    #[test]
    fn 带bom与utf16的配置照常解析() {
        let dir = temp_dir("bom");
        std::fs::create_dir_all(dir.join(".coder")).unwrap();
        let file = dir.join(".coder").join(CONFIG_FILE);
        let json = r#"{"tools":["read_file","run_command"]}"#;

        let mut utf8bom = vec![0xEF, 0xBB, 0xBF];
        utf8bom.extend(json.as_bytes());
        std::fs::write(&file, &utf8bom).unwrap();
        let policy = resolve(dir.to_str().unwrap());
        assert_eq!(
            policy.enabled(),
            vec!["read_file", "run_command"],
            "UTF-8 BOM 不得让配置退回最小默认"
        );

        let mut utf16: Vec<u8> = vec![0xFF, 0xFE];
        for unit in json.encode_utf16() {
            utf16.extend(unit.to_le_bytes());
        }
        std::fs::write(&file, &utf16).unwrap();
        let policy = resolve(dir.to_str().unwrap());
        assert_eq!(
            policy.enabled(),
            vec!["read_file", "run_command"],
            "UTF-16LE 不得让配置退回最小默认"
        );
        assert!(policy.config_path().is_some());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn 保存拒绝未知工具名与外部工具名() {
        let dir = temp_dir("reject");
        assert!(save(dir.to_str().unwrap(), &["no_such_tool".into()]).is_err());
        assert!(save(dir.to_str().unwrap(), &["mcp__github__x".into()]).is_err());
        // 被拒时不得留下半截文件
        assert!(!config_path(dir.to_str().unwrap()).exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn 保存对输入去空白去重并排序() {
        let dir = temp_dir("norm");
        save(
            dir.to_str().unwrap(),
            &[
                " run_command ".into(),
                "read_file".into(),
                "run_command".into(),
            ],
        )
        .unwrap();
        assert_eq!(
            resolve(dir.to_str().unwrap()).enabled(),
            vec!["read_file", "run_command"]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn 裁剪状态决定提示词与拒绝文案() {
        let minimal = ToolPolicy::default_minimal();
        assert!(minimal.is_restrictive());
        let n = minimal.notice().unwrap();
        assert!(n.contains(".coder/tools.json"));
        assert!(n.contains("read_file"));
        assert!(n.contains("MCP"));
        let all = ToolPolicy::unrestricted();
        assert!(!all.is_restrictive());
        assert!(all.notice().is_none(), "全量启用时不得描述一个不存在的限制");

        let deny = minimal.deny_reason("run_command").unwrap();
        assert!(deny.contains("run_command"));
        assert!(deny.contains("read_file"), "拒绝理由要列出可用工具");
        assert!(minimal.deny_reason("read_file").is_none());
        // 文案要能读：模型会把它当说明看，出现「。。」或空占位就说明拼接写错了
        for bad in ["。。", "）。。", "：。"] {
            assert!(!deny.contains(bad), "拒绝文案含拼接残留 {bad:?}: {deny}");
        }
        let empty = ToolPolicy {
            enabled: BTreeSet::new(),
            source: Source::Default,
        };
        let deny_empty = empty.deny_reason("read_file").unwrap();
        assert!(
            deny_empty.contains("（无）"),
            "无可用工具时要如实说明: {deny_empty}"
        );
        for bad in ["。。", "：。"] {
            assert!(
                !deny_empty.contains(bad),
                "拒绝文案含拼接残留 {bad:?}: {deny_empty}"
            );
        }
    }

    /// 反向护栏：`unrestricted()` 必须真的放开每一个受管辖工具，否则「全开」是个假状态，
    /// `is_restrictive` 会永远为真、提示词会永远占上下文。
    #[test]
    fn 受管辖工具在全部启用时全放行() {
        let all = ToolPolicy::unrestricted();
        for name in gated_names() {
            assert!(all.is_allowed(&name), "{name} 应被放行");
            assert!(all.deny_reason(&name).is_none());
        }
    }

    /// 受管辖清单必须覆盖每一个内置工具名，且与协议工具互斥。
    /// 新增内置工具而忘了归类，这里就是第一道报警。
    #[test]
    fn 内置工具都被登记且与协议工具不重叠() {
        let gated = gated_names();
        for name in crate::tools::BuiltinTools::builtin_tool_names() {
            assert!(gated.contains(&name), "内置工具 {name} 未登记进开关面");
        }
        for name in protocol_names() {
            assert!(!gated.contains(&name), "协议工具 {name} 不该受开关管辖");
            assert!(!name.is_empty());
        }
        assert!(gated.contains(&"use_skill".to_string()));
        assert!(gated.contains(&"mcp_reconnect".to_string()));
        assert!(gated.contains(&crate::subagent::TOOL_NAME.to_string()));
    }

    #[test]
    fn 分组覆盖全部受管辖工具() {
        for name in gated_names() {
            assert!(!group_of(&name).is_empty(), "{name} 没有分组");
        }
        assert_eq!(group_of("read_file"), "文件");
        assert_eq!(group_of("run_command"), "命令");
        assert_eq!(group_of("use_skill"), "扩展能力");
    }

    /// 本仓库自己的 `.coder/tools.json` 必须全开。
    ///
    /// 默认只放行三个工具，而自迭代任务要跑 `cargo test` / `build.ps1` / `edit_file`。
    /// 将来新增一个内置工具却忘了登记到这里，本项目会在下一次自迭代时**静默用不上它**，
    /// 症状是「AI 说它不能执行命令」——那种问题最难从测试里回溯，所以在这里钉死。
    #[test]
    fn 本仓配置启用全部受管辖工具() {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        let repo_root = manifest
            .parent()
            .and_then(|p| p.parent())
            .expect("crates/app 的上两级是仓库根");
        let file = repo_root.join(".coder").join(CONFIG_FILE);
        assert!(file.exists(), "本仓库必须有工具配置：{}", file.display());
        let policy = resolve(repo_root.to_str().unwrap());
        assert!(
            !policy.is_restrictive(),
            "本仓配置必须全开，缺: {:?}",
            gated_names()
                .into_iter()
                .filter(|n| !policy.is_allowed(n))
                .collect::<Vec<_>>()
        );
        assert!(matches!(policy.source(), Source::Project(_)));
    }

    #[test]
    fn 聚合视图覆盖三个来源且每项只出现一次() {
        let dir = temp_dir("overview");
        let db = crate::test_support::open_db(&dir);
        let this = dir.to_str().unwrap();
        let other = dir.join("other");
        std::fs::create_dir_all(&other).unwrap();
        let other = other.to_str().unwrap();

        // 三个来源各塞一次：置顶 / 别名（写成带尾斜杠的同一项目，检验归一口径）/ 会话 cwd
        crate::pins::save(&db, &[this.into()]).unwrap();
        crate::workspaces::set_name(&db, &format!("{this}\\"), "本项目").unwrap();
        db.create_session(other).unwrap();

        // 每次重新取表再查：闭包若捕获第一批 `overview` 结果，写入配置后再查会读到旧快照
        // （测试会「假绿」，因为它根本看不见刚写进去的那份文件）
        let find = |rows: &[Overview], p: &str| {
            rows.iter()
                .find(|r| {
                    crate::paths::normalize_workspace_path(&r.cwd)
                        == crate::paths::normalize_workspace_path(p)
                })
                .cloned()
        };
        let rows = overview(&db).unwrap();
        let row = find(&rows, this).expect("聚合视图应包含该项目");
        // 视图里的清单按名字排序（BTreeSet），不受 DEFAULT_ENABLED 的声明顺序影响
        assert_eq!(row.enabled, vec!["list_dir", "read_file", "write_file"]);
        assert!(!row.has_config, "没写配置文件时不得谎报来源");
        assert_eq!(row.name, "本项目");
        assert!(row.disabled.contains(&"run_command".to_string()));

        // 只在其中一个来源出现过的另一个项目，也必须被聚合到（会话 cwd 一路）
        assert!(find(&rows, other).is_some());
        // 未写配置时按最小默认，写了就按清单，且同一项目不因来源重复而行重复
        save(other, &["read_file".into()]).unwrap();
        let rows = overview(&db).unwrap();
        let again = find(&rows, other).expect("配置写入后仍在视图里");
        assert_eq!(again.enabled, vec!["read_file".to_string()]);
        assert!(again.has_config);
        assert_eq!(
            rows.iter()
                .filter(|r| crate::paths::normalize_workspace_path(&r.cwd)
                    == crate::paths::normalize_workspace_path(other))
                .count(),
            1,
            "同一项目不得出现多行"
        );
        // 清理：临时目录里挂着测试库（SQLite 句柄未关时会锁文件），忽略删除失败即可
        let _ = std::fs::remove_dir_all(&dir);
    }
}
