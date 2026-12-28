//! claude Code 插件（plugin）里的 hook：**发现 → 判定启用 → 解成 [`Source`]**。
//!
//! # 为什么单独一层
//!
//! 用户自己的 hook 配置是「文件存在就生效」，插件不是：装了但被 `enabledPlugins` 关掉的插件
//! **一条 hook 都不该跑**。因此发现（磁盘上有谁）、判定（谁被启用）、解析（启用者的 hook 长什么样）
//! 是三件不同的事，混在 [`crate::integrations::hooks::config::candidates`] 里会让「为什么这个 hook 没生效」
//! 无从归因。
//!
//! # 磁盘布局（官方文档 + 本机实测 2026-12-07）
//!
//! ```text
//! <插件根>/.claude-plugin/plugin.json     manifest（可选；name 是唯一必需字段）
//! <插件根>/hooks/hooks.json               有 `hooks` 包裹（顶层还可有 description）
//! <插件根>/<manifest.hooks 指向的 .json>  同样有包裹
//! <插件根>/...                            ${CLAUDE_PLUGIN_ROOT} 指向这里
//!
//! <plugins root>/installed_plugins.json   每个已安装插件：scope / installPath / version
//! <plugins root>/data/<id 规范化>/        ${CLAUDE_PLUGIN_DATA}
//! ```
//!
//! `<plugins root>` 缺省 `~/.claude/plugins`，可用 `CLAUDE_CODE_PLUGIN_CACHE_DIR` 覆盖。
//!
//! # 启用的判据
//!
//! `enabledPlugins` 住 settings，三层（低 → 高）：`~/.claude/settings.json` <
//! `<cwd>/.claude/settings.json` < `<cwd>/.claude/settings.local.json`，**按插件 id 逐键合并**
//! （高层没提这个 id 就不覆盖低层）。三条缺省：
//!
//! - 已安装（`installed_plugins.json` 里有）且三层都没提 → **启用**。安装动作本身就表达了意图，
//!   按「没提即停用」会让 `claude plugin install` 装完却不生效，而两边都不报错。
//! - `@skills-dir` 插件（`<用户目录>/.claude/skills/<名>/` 或 `<cwd>/.claude/skills/<名>/`
//!   下带 `.claude-plugin/plugin.json` 的目录）→ 看 manifest 的 `defaultEnabled`（缺省 `true`）。
//! - 显式 `false` 一律停用，**并在 [`Plugin::reason`] 里写清是哪一层关的**。
//!
//! # 插件无权开关全局 hook
//!
//! 插件来源的 `disableAllHooks` 一律置 `None`：否则一个插件写 `true` 会把用户自己的守卫一起关掉，
//! 写 `false` 又会把用户层明确的 `true` 顶回去（两层都很隐蔽）。全局开关只认用户与项目的配置。
//!
//! # 已知不做的部分
//!
//! 插件的 skills / commands / agents / `.mcp.json` / LSP 服务器**不装载**——本文件只管 hooks。
//! manifest 里那些字段不进 [`Source::unsupported`]（它们不是 hook 配置，混进来会把真正
//! 未生效的 hook 淹掉）。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::config::{self, Source};

/// 一个已发现的插件（含它解出来的 hook 来源）。
#[derive(Debug, Clone)]
pub struct Plugin {
    /// 插件标识 `<name>@<origin>`。origin ∈ marketplace 名 / `inline` / `skills-dir` / `synced`。
    pub id: String,
    pub name: String,
    /// 插件根：`${CLAUDE_PLUGIN_ROOT}` 指向它。
    pub root: PathBuf,
    pub enabled: bool,
    /// 启用 / 停用的判定依据（人读，进 `GET /api/hooks`：为什么这个插件没生效）。
    pub reason: String,
    /// 已解出的 hook 来源。停用的插件这里恒空（不解析 = 不会被误装配）。
    pub sources: Vec<Source>,
}

/// `<plugins root>`：`CLAUDE_CODE_PLUGIN_CACHE_DIR` 优先，否则 `~/.claude/plugins`。
pub fn plugins_root() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("CLAUDE_CODE_PLUGIN_CACHE_DIR").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    config::user_home().map(|h| h.join(".claude").join("plugins"))
}

/// `${CLAUDE_PLUGIN_DATA}`：`<plugins root>/data/<id 规范化>/`。
///
/// id 规范化的口径来自官方文档：把**非** `[A-Za-z0-9_-]` 的字符逐个换成 `-`。
/// 例：`security-guidance@claude-plugins-official` → `security-guidance-claude-plugins-official`。
pub fn plugin_data_dir(id: &str) -> Option<PathBuf> {
    let root = plugins_root()?;
    Some(root.join("data").join(normalize_id(id)))
}

/// 插件 id → 目录名（非 `[A-Za-z0-9_-]` 换成 `-`）。
pub fn normalize_id(id: &str) -> String {
    id.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect()
}

/// 一次发现得到的插件身份 + 收尾：`discover` 两条发现路径（`installed_plugins.json` 与
/// `@skills-dir`）除「缺省启用」的语义外完全一致，这一段只写一份。
///
/// `default_enabled` / `default_reason` 只在「三层 settings 都没提及」时生效：
/// 已安装插件缺省启用（安装动作本身表达了意图），`@skills-dir` 插件看 manifest 的
/// `defaultEnabled`。
fn plugin_from(
    id: String,
    root: PathBuf,
    enabled_map: &BTreeMap<String, (bool, &'static str)>,
    settings_broken: bool,
    default_enabled: bool,
    default_reason: impl FnOnce() -> String,
    notes: &mut Vec<String>,
) -> Plugin {
    let manifest = read_manifest(&root, notes);
    let name = manifest
        .as_ref()
        .and_then(|m| m.get("name"))
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .unwrap_or_else(|| id.split('@').next().unwrap_or(&id).to_string());
    let (enabled, reason) = match enabled_map.get(&id) {
        Some((v, layer)) => (
            *v,
            if *v {
                format!("settings 的 enabledPlugins 在 {layer} 层启用")
            } else {
                format!("settings 的 enabledPlugins 在 {layer} 层停用")
            },
        ),
        None if settings_broken => (
            false,
            "settings 读取/解析失败，按禁用处理（修复后重载生效）".to_string(),
        ),
        None => (default_enabled, default_reason()),
    };
    let sources = if enabled {
        hooks_of(&root, &id, manifest.as_ref(), notes)
    } else {
        Vec::new()
    };
    Plugin {
        id,
        name,
        root,
        enabled,
        reason,
        sources,
    }
}

/// 发现并解析全部插件（已安装的 + `@skills-dir` 的），按 id 排序。
///
/// 停用的插件**也会出现在结果里**（`enabled=false` + `reason`）：它们正是「装了为什么没生效」
/// 那个问题的答案，从读数里消失只会让人以为没装上。
pub fn discover(cwd: &str) -> Vec<Plugin> {
    // 没有 `<plugins root>` 就没有 `installed_plugins.json` 也没有 `data/`：
    // 两条插件发现路径都依赖它，整体返回空比编一堆路径好。
    if plugins_root().is_none() {
        return Vec::new();
    }
    let (enabled_map, mut notes, settings_broken) = enabled_map(cwd);
    let mut found: Vec<Plugin> = Vec::new();
    let mut seen_roots: std::collections::BTreeSet<PathBuf> = std::collections::BTreeSet::new();

    for (id, root) in installed(&mut notes) {
        if !seen_roots.insert(root.clone()) {
            continue;
        }
        found.push(plugin_from(
            id,
            root,
            &enabled_map,
            settings_broken,
            true,
            || "已安装且 settings 未提及 → 缺省启用（安装动作本身表达了意图）".to_string(),
            &mut notes,
        ));
    }

    for (id, root, default_enabled) in skills_dir(cwd, &mut notes) {
        if !seen_roots.insert(root.clone()) {
            continue;
        }
        found.push(plugin_from(
            id,
            root,
            &enabled_map,
            settings_broken,
            default_enabled,
            || {
                format!(
                    "skills 目录插件，manifest 的 defaultEnabled = {default_enabled}（未提及时缺省 true）"
                )
            },
            &mut notes,
        ));
    }

    found.sort_by(|a, b| a.id.cmp(&b.id));
    if !notes.is_empty() {
        // 读不出的插件配置要被看见：否则「插件装了、hooks 却是空的」只能靠猜。
        for n in &notes {
            tracing::warn!("{n}");
        }
    }
    found
}

/// `installed_plugins.json` → `(id, installPath)`。
///
/// 形状（实测 v2）：`{"version":2,"plugins":{"<id>":[{"scope","installPath","version"}]}}`。
/// 也容忍 `plugins.<id>` 直接是对象（旧格式 / 单 scope 的简写）。
fn installed(notes: &mut Vec<String>) -> Vec<(String, PathBuf)> {
    let Some(root) = plugins_root() else {
        return Vec::new();
    };
    let path = root.join("installed_plugins.json");
    // 读不出 / 解析坏必须留痕：静默当成「没装过插件」会让人以为发现路径整体失效。
    let json = match read_json_diag(&path) {
        Ok(Some(v)) => v,
        Ok(None) => return Vec::new(),
        Err(msg) => {
            notes.push(format!("{msg}；已安装插件列表读不出"));
            return Vec::new();
        }
    };
    let Some(map) = json.get("plugins").and_then(|v| v.as_object()) else {
        return Vec::new();
    };
    let mut out: Vec<(String, PathBuf)> = Vec::new();
    for (id, value) in map {
        let entries: Vec<&serde_json::Value> = match value {
            serde_json::Value::Array(a) => a.iter().collect(),
            serde_json::Value::Object(_) => vec![value],
            _ => continue,
        };
        for e in entries {
            let Some(p) = e.get("installPath").and_then(|v| v.as_str()) else {
                continue;
            };
            let root_path = PathBuf::from(p);
            if root_path.is_dir() {
                out.push((id.clone(), root_path));
            }
        }
    }
    out
}

/// `enabledPlugins` 三层合并：`id → (是否启用, 哪一层说的)`。
///
/// 逐键合并（高层没提某个 id 就不覆盖低层）——这一点与「整份文件覆盖」不同，
/// 所以不能用「最后一份非空的文件说了算」来实现。
///
/// 末位布尔 = 某一层 settings 读/解析失败或形状不合法（无法确定它是否显式停用了插件）：
/// 调用方据此对「未提及」的插件 fail-closed 为禁用——配置文件损坏时悄悄启用旧设置里
/// 明确关掉的插件是安全侧不可接受的。
fn enabled_map(cwd: &str) -> (BTreeMap<String, (bool, &'static str)>, Vec<String>, bool) {
    let mut layers: Vec<(PathBuf, &'static str)> = Vec::new();
    if let Some(home) = config::user_home() {
        layers.push((home.join(".claude").join("settings.json"), "user"));
    }
    let root = Path::new(cwd);
    layers.push((root.join(".claude").join("settings.json"), "project"));
    layers.push((root.join(".claude").join("settings.local.json"), "local"));
    enabled_map_from(layers)
}

/// [`enabled_map`] 的可测入口：层文件名与顺序由调用方给出。
///
/// 生产路径永远经 [`enabled_map`]；测试必须能指定文件，否则它会读到开发机真实的
/// `~/.claude/settings.json`——装配结果取决于这台机器装了什么插件。
fn enabled_map_from(
    layers: Vec<(PathBuf, &'static str)>,
) -> (BTreeMap<String, (bool, &'static str)>, Vec<String>, bool) {
    let mut map: BTreeMap<String, (bool, &'static str)> = BTreeMap::new();
    let mut notes: Vec<String> = Vec::new();
    let mut broken = false;
    for (path, layer) in layers {
        let json = match read_json_diag(&path) {
            Ok(Some(v)) => v,
            Ok(None) => continue,
            Err(msg) => {
                notes.push(format!(
                    "{msg}；该层 enabledPlugins 无法确定，未提及的插件按禁用处理"
                ));
                broken = true;
                continue;
            }
        };
        let Some(v) = json.get("enabledPlugins") else {
            continue;
        };
        match v {
            serde_json::Value::Object(o) => {
                for (id, val) in o {
                    if let Some(b) = val.as_bool() {
                        map.insert(id.clone(), (b, layer));
                    }
                }
            }
            // 旧格式：只列启用的 id。
            serde_json::Value::Array(a) => {
                for id in a.iter().filter_map(|v| v.as_str()) {
                    map.insert(id.to_string(), (true, layer));
                }
            }
            _ => {
                notes.push(format!(
                    "{}: `enabledPlugins` 既不是对象也不是数组，已忽略（未提及的插件按禁用处理）",
                    path.display()
                ));
                broken = true;
            }
        }
    }
    (map, notes, broken)
}

/// `@skills-dir` 插件：`<用户目录>/.claude/skills/*/` 与 `<cwd>/.claude/skills/*/`
/// 下带 `.claude-plugin/plugin.json` 的目录。
fn skills_dir(cwd: &str, notes: &mut Vec<String>) -> Vec<(String, PathBuf, bool)> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(home) = config::user_home() {
        roots.push(home.join(".claude").join("skills"));
    }
    roots.push(Path::new(cwd).join(".claude").join("skills"));
    let mut out: Vec<(String, PathBuf, bool)> = Vec::new();
    for dir in roots {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let root = entry.path();
            if !root.is_dir() {
                continue;
            }
            let manifest_path = root.join(".claude-plugin").join("plugin.json");
            if !manifest_path.is_file() {
                continue;
            }
            let manifest = match read_json_diag(&manifest_path) {
                Ok(v) => v,
                Err(msg) => {
                    notes.push(format!(
                        "{msg}；该 skills 插件的 manifest 读不出，按无 manifest 处理"
                    ));
                    None
                }
            };
            let dir_name = root
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let name = manifest
                .as_ref()
                .and_then(|m| m.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or(&dir_name)
                .to_string();
            let default_enabled = manifest
                .as_ref()
                .and_then(|m| m.get("defaultEnabled"))
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            out.push((format!("{name}@skills-dir"), root, default_enabled));
        }
    }
    out
}

/// 一个插件的 hook 来源：`hooks/hooks.json` + manifest 的 `hooks` 字段（`.json` 路径 / inline / 数组）。
fn hooks_of(
    root: &Path,
    id: &str,
    manifest: Option<&serde_json::Value>,
    notes: &mut Vec<String>,
) -> Vec<Source> {
    let layer = format!("plugin:{id}");
    // 两个路径变量在这里算定（执行期只负责往里填）：root 是插件根，data 是
    // `<plugins root>/data/<id 规范化>`——官方口径下两者都可能被脚本写入。
    let pref = super::config::PluginRef {
        root: root.to_path_buf(),
        data: plugin_data_dir(id).unwrap_or_else(|| root.join("data").join(normalize_id(id))),
    };
    let mut out: Vec<Source> = Vec::new();
    // 默认文件：官方文档说「默认文件先加载，manifest 再合并进去」。
    let default_file = root.join("hooks").join("hooks.json");
    if let Some(mut src) = config::load_file(&default_file, &layer) {
        src.disable_all = None; // 插件无权开关全局 hook，见模块文档
        config::attach_plugin(&mut src, &pref);
        out.push(src);
    }
    let Some(hooks) = manifest.and_then(|m| m.get("hooks")) else {
        return out;
    };
    let items: Vec<&serde_json::Value> = match hooks {
        serde_json::Value::Array(a) => a.iter().collect(),
        other => vec![other],
    };
    for (i, item) in items.iter().enumerate() {
        match item {
            serde_json::Value::String(rel) => match resolve_component(root, rel) {
                Ok(p) => {
                    let Some(mut src) = config::load_file(&p, &layer) else {
                        notes.push(format!(
                            "{id}: manifest 的 hooks[{i}] 指向 {rel}，文件不存在"
                        ));
                        continue;
                    };
                    src.disable_all = None;
                    config::attach_plugin(&mut src, &pref);
                    out.push(src);
                }
                Err(e) => notes.push(format!("{id}: manifest 的 hooks[{i}] {e}")),
            },
            serde_json::Value::Object(o) => {
                // inline：**没有** `hooks` 包裹，它就是事件表本身。
                let label = root.join(".claude-plugin").join("plugin.json");
                out.push(config::load_events(o, label, &layer, Some(&pref)));
            }
            _ => notes.push(format!(
                "{id}: manifest 的 hooks[{i}] 既不是字符串也不是对象，已跳过"
            )),
        }
    }
    out
}

/// 插件内组件路径的解析：必须 `./` 开头、必须落在插件根内。
///
/// 官方口径：`..` 一律判 path traversal。自己算一遍而不是「拼上去试试」——拼出来的路径
/// 若越界，读的是用户机器上另一个文件，那是静默的越权读。
fn resolve_component(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let trimmed = rel.trim();
    let after = trimmed
        .strip_prefix("./")
        .or_else(|| trimmed.strip_prefix(".\\"))
        .ok_or_else(|| format!("路径 {rel} 必须以 `./` 开头（相对插件根）"))?;
    if after.split(['/', '\\']).any(|seg| seg == "..") {
        return Err(format!("路径 {rel} 含 `..`，已拒绝（不得越出插件根）"));
    }
    // `./` 前缀挡不住绝对路径：`./ /etc/x`（`.//etc`）去掉前缀后仍是根路径，
    // `./C:/x` 在 Windows 带盘符前缀，`root.join` 会直接逃出插件根。
    let after_path = Path::new(after);
    if after_path.is_absolute()
        || after_path.has_root()
        || matches!(
            after_path.components().next(),
            Some(std::path::Component::Prefix(_))
        )
    {
        return Err(format!("路径 {rel} 是绝对路径，已拒绝（必须相对插件根）"));
    }
    Ok(root.join(after))
}

fn read_manifest(root: &Path, notes: &mut Vec<String>) -> Option<serde_json::Value> {
    match read_json_diag(&root.join(".claude-plugin").join("plugin.json")) {
        Ok(v) => v,
        Err(msg) => {
            notes.push(format!("{msg}；该插件 manifest 读不出，按无 manifest 处理"));
            None
        }
    }
}

/// 区分「文件不存在」(Ok(None)) 与「读/解析失败」(Err)：后者必须可见，不能当成没配。
fn read_json_diag(path: &Path) -> Result<Option<serde_json::Value>, String> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{} 读取失败: {e}", path.display())),
    };
    let text = crate::platform::encoding::decode_file_bytes(&bytes).text;
    serde_json::from_str(&text)
        .map(Some)
        .map_err(|e| format!("{} 解析失败: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "coder-plugins-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn id规范化只保留字母数字与下划线连字符() {
        assert_eq!(
            normalize_id("security-guidance@claude-plugins-official"),
            "security-guidance-claude-plugins-official"
        );
        assert_eq!(normalize_id("a/b.c d"), "a-b-c-d");
    }

    #[test]
    fn manifest的hooks支持路径与inline两种形状() {
        let root = tmp("manifest");
        // 默认文件（有 wrapper）
        std::fs::create_dir_all(root.join("hooks")).unwrap();
        std::fs::write(
            root.join("hooks").join("hooks.json"),
            r#"{"description":"x","hooks":{"PreToolUse":[{"matcher":"Bash",
                "hooks":[{"type":"command","command":"default-file"}]}]}}"#,
        )
        .unwrap();
        // manifest：一个 .json 路径 + 一个 inline 事件表（无 wrapper）
        std::fs::create_dir_all(root.join(".claude-plugin")).unwrap();
        std::fs::create_dir_all(root.join("extra")).unwrap();
        std::fs::write(
            root.join("extra").join("more.json"),
            r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"from-path"}]}]}}"#,
        )
        .unwrap();
        std::fs::write(
            root.join(".claude-plugin").join("plugin.json"),
            r#"{"name":"demo","hooks":["./extra/more.json",
                {"UserPromptSubmit":[{"hooks":[{"type":"command","command":"inline"}]}]}]}"#,
        )
        .unwrap();

        let mut notes = Vec::new();
        let manifest = read_manifest(&root, &mut notes);
        let sources = hooks_of(&root, "demo@inline", manifest.as_ref(), &mut notes);
        let _ = std::fs::remove_dir_all(&root);

        assert!(notes.is_empty(), "不该有告警: {notes:?}");
        let cmds: Vec<String> = sources
            .iter()
            .flat_map(|s| s.groups.values().flatten())
            .flat_map(|g| g.handlers.iter())
            .map(|h| h.command.clone())
            .collect();
        assert!(cmds.contains(&"default-file".to_string()), "{cmds:?}");
        assert!(cmds.contains(&"from-path".to_string()), "{cmds:?}");
        assert!(cmds.contains(&"inline".to_string()), "{cmds:?}");
        // 插件来源的 handler 必须带上插件路径（执行期要靠它填两个变量）
        assert!(
            sources
                .iter()
                .flat_map(|s| s.groups.values().flatten())
                .flat_map(|g| g.handlers.iter())
                .all(|h| h.plugin.is_some()),
            "插件 handler 必须带 plugin"
        );
    }

    /// `..` 必须被拒绝：拼上去能读到插件根之外的文件，等于静默越权读。
    /// `./` 前缀也挡不住绝对路径（`.//etc/x`、`./C:/x`），必须一并拒绝。
    /// 反向对照：把 `resolve_component` 里的 `..` / 绝对路径检查删掉 → 本用例红。
    #[test]
    fn manifest路径不得越出插件根() {
        let root = Path::new("C:/plugins/demo");
        assert!(resolve_component(root, "./hooks.json").is_ok());
        assert!(resolve_component(root, "../secret.json").is_err());
        assert!(resolve_component(root, "./a/../../secret.json").is_err());
        assert!(
            resolve_component(root, ".//etc/evil.json").is_err(),
            "`.//etc` 去掉 ./ 后是根路径，必须拒绝"
        );
        if cfg!(windows) {
            assert!(
                resolve_component(root, "./C:/evil.json").is_err(),
                "盘符前缀绝对路径必须拒绝"
            );
        }
        // 不以 ./ 开头的一律拒绝（官方口径），而不是「猜它相对插件根」
        assert!(resolve_component(root, "hooks.json").is_err());
    }

    /// 插件无权开关全局 hook：写了 `disableAllHooks` 也必须是 `None`。
    #[test]
    fn 插件的disableAllHooks不被采纳() {
        let root = tmp("disable");
        std::fs::create_dir_all(root.join("hooks")).unwrap();
        std::fs::write(
            root.join("hooks").join("hooks.json"),
            r#"{"disableAllHooks":true,"hooks":{"Stop":[{"hooks":[
                {"type":"command","command":"x"}]}]}}"#,
        )
        .unwrap();
        let mut notes = Vec::new();
        let sources = hooks_of(&root, "p@inline", None, &mut notes);
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].disable_all, None, "插件不能关掉全局 hook");
    }

    /// manifest 坏掉时不能被当成「没配 manifest」：读取/解析失败要留一条可读的 note
    /// （`read_json_diag` 区分 Ok(None) 与 Err，`read_json` 曾把它整个丢掉）。
    ///
    /// 反向对照：把 `read_manifest` 改回 `read_json_diag(..).ok().flatten()`（丢弃 Err）→
    /// notes 为空，第二条断言红。
    #[test]
    fn 坏manifest会留下可读诊断而不是静默当没配() {
        let root = tmp("bad-manifest");
        std::fs::create_dir_all(root.join(".claude-plugin")).unwrap();
        std::fs::write(
            root.join(".claude-plugin").join("plugin.json"),
            "{ 坏掉的 manifest",
        )
        .unwrap();
        let mut notes = Vec::new();
        let manifest = read_manifest(&root, &mut notes);
        let _ = std::fs::remove_dir_all(&root);
        assert!(manifest.is_none(), "坏 manifest 应当读不到");
        assert!(
            notes.iter().any(|n| n.contains("解析失败")),
            "必须留下可读原因: {notes:?}"
        );
    }

    /// `enabledPlugins` 是**逐键合并**，不是「最后一份文件说了算」：
    /// 高层的 `local` 只提了 A，不得把 user 层的 B 顶掉。
    /// 反向对照：把 `enabled_map_from` 改成「每层清理一次 map」→ 本用例红。
    #[test]
    fn enabledPlugins逐键合并而非整份覆盖() {
        let dir = tmp("enabled");
        let user = dir.join("user.json");
        let local = dir.join("local.json");
        std::fs::write(&user, r#"{"enabledPlugins":{"a@m":true,"b@m":false}}"#).unwrap();
        std::fs::write(&local, r#"{"enabledPlugins":{"a@m":false}}"#).unwrap();
        let (map, notes, broken) = enabled_map_from(vec![(user, "user"), (local, "local")]);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!broken, "合法 settings 不应标 broken");
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(map.get("a@m"), Some(&(false, "local")), "高层覆盖低层");
        assert_eq!(
            map.get("b@m"),
            Some(&(false, "user")),
            "高层没提不能顶掉低层"
        );
    }

    /// settings 文件损坏时必须可见并 fail-closed（不能把旧设置里的 false 当成默认启用）。
    ///
    /// 反向对照：把 `enabled_map_from` 的 `Err` 分支改回 `continue`（不置 broken）→
    /// 第二条断言 `broken == true` 红。
    #[test]
    fn enabledPlugins文件损坏按禁用处理且留痕() {
        let dir = tmp("enabled-broken");
        let bad = dir.join("settings.json");
        std::fs::write(&bad, "{这不是 JSON").unwrap();
        let (map, notes, broken) = enabled_map_from(vec![(bad, "user")]);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(broken, "解析失败必须标 broken，未提及插件才能 fail-closed");
        assert!(
            notes.iter().any(|n| n.contains("解析失败")),
            "必须留下可读原因: {notes:?}"
        );
        assert!(map.is_empty());
    }
}
