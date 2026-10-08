# 四个 AI 编程 agent 的「模式 / Profile」系统调研

> **本文件是外部项目调研存档，不是本仓现状说明**（见 `docs/README.md`「命名约定」）。
> 与本仓代码不一致时一律以本仓代码为准。调研日期：2026-10-08。
>
> 每个仓库回答五个问题：定义载体 / 可控维度 / 会话级锁定还是每轮可切 / 有无「配置存在即禁用模式选择」的互斥逻辑 / prompt 片段是替换还是追加。
>
> **证据等级标注**（全文使用，不达标的不写结论）：
> - `[读源码]` — 我完整读了该文件的当前内容
> - `[片段]` — 只拿到 GitHub code search 返回的命中片段（±1 行上下文），结论限于片段里逐字出现的内容
> - `[文档]` — 官方文档或仓库内 README，未读到对应实现源码
> - `[未找到]` — 按要求显式记录，不替换成通用建议

调研时锁定的分支/commit：

| 仓库 | commit | 说明 |
| --- | --- | --- |
| openai/codex | `e974aad3b1a8f144273e882c614aefe69eaef615` | 默认分支 |
| google-gemini/gemini-cli | `44d764ee579610bf73c43107f5e0422cd92588b9` | 默认分支 |
| earendil-works/pi | `1cedd32724abfcb0915f76cc61b6827e2c16dbad` | 默认分支，仓库存在 |
| anthropics/claude-code | `79babc372d64101f981bd2b52c3dbe588596dc56` | 默认分支，**无 agent 核心源码** |

---

## 1. openai/codex

### 1.1 定义载体：三件不同的东西，分层而非并列

codex 把「模式」拆成三层，各有独立载体。**不要把它当成一个 profile 系统**——这是本次调研对本仓最有价值的一条结构性观察。

**(a) `SandboxMode` 枚举 + `ApprovalPreset` 内置表（代码内置，非配置文件）** `[读源码]`

`codex-rs/utils/approval-presets/src/lib.rs` 全文 3416 字节，是唯一的内置模式表：

```rust
pub struct ApprovalPreset {
    pub id: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub approval: AskForApproval,
    pub active_permission_profile: ActivePermissionProfile,
    pub permission_profile: PermissionProfile,
}

pub fn builtin_approval_presets() -> Vec<ApprovalPreset> {
    vec![
        ApprovalPreset { id: "read-only",  approval: AskForApproval::OnRequest,
            active_permission_profile: ActivePermissionProfile::new(BUILT_IN_PERMISSION_PROFILE_READ_ONLY),
            permission_profile: PermissionProfile::read_only(), .. },
        ApprovalPreset { id: "auto",       approval: AskForApproval::OnRequest,
            active_permission_profile: ActivePermissionProfile::new(BUILT_IN_PERMISSION_PROFILE_WORKSPACE),
            permission_profile: PermissionProfile::workspace_write(), .. },
        ApprovalPreset { id: "full-access", approval: AskForApproval::Never,
            active_permission_profile: ActivePermissionProfile::new(BUILT_IN_PERMISSION_PROFILE_DANGER_FULL_ACCESS),
            permission_profile: PermissionProfile::Disabled, .. },
    ]
}
```

关键设计：**一个 preset = (approval_policy, permission_profile) 的配对**，不是单个 sandbox 开关。注释写明「Keep this UI-agnostic so it can be reused by both TUI and MCP server」——模式表与 UI 解耦，TUI 与 app-server 共用同一份。

`codex-rs/tui/src/chatwidget/permissions_menu.rs` `[读源码]` 在 `open_permission_profiles_popup` 里**硬编码依赖这三个 id**：找不到 `"read-only"` / `"auto"` / `"full-access"` 就 `add_error_message("Internal error: missing the 'auto' approval preset.")` 直接返回。也就是说 preset 表是**契约**，UI 会因表内容变化而报错。

同一个函数里还展示了「内置模式 + 用户具名 profile 混合列表」的做法：内置项走 `builtin_permission_mode_selection_item`（`:workspace` / `:read-only` / `:danger-full-access` 三个冒号前缀 id），具名 profile 走 `discovery.profiles.iter().filter(|p| !p.id.starts_with(':'))`。**冒号前缀 = 内置命名空间**，用户名字段被显式排除。

**(b) `~/.codex/config.toml` 的 `[profiles.<name>]`：仍在读，但**已禁止写**`[读源码]` + `[片段]`

`codex-rs/config/src/config_toml.rs` `[片段]`：

```rust
/// Named profiles to facilitate switching between different configurations.
#[serde(default)]
pub profiles: HashMap<String, ConfigProfile>,
```

`codex-rs/app-server/src/config_manager_service.rs` `[片段]` 的写路径：

```rust
[segment, ..] if segment == "profiles" => {
    return Err(ConfigManagerError::write(
        ConfigWriteErrorCode::ConfigValidationError,
        "`profiles` contains legacy config profile tables and can no longer be written; \
         use `--profile <name>` with `<name>.config.toml` instead",
    ));
}
```

**这是 v1→v2 的迁移现场**：内联 `[profiles.x]` 表只读不写，新写法是**每个 profile 一个文件** `<codex_home>/<name>.config.toml`，由 `--profile <name>`（CLI 短名 `-p`）选择。`codex-rs/core/src/config/mod.rs` `[片段]`：

```rust
pub const CONFIG_TOML_FILE: &str = "config.toml";
const CONFIG_PROFILE_V2_SUFFIX: &str = ".config.toml";
// AbsolutePathBuf::resolve_path_against_base(format!("{profile_name}{CONFIG_PROFILE_V2_SUFFIX}"), codex_home)
```

`codex-rs/utils/cli/src/shared_options.rs` `[片段]`：`#[arg(long = "profile", short = 'p')] pub config_profile_v2: Option<ProfileV2Name>`。

**(c) 配置分层栈 + `requirements.toml` 约束层（真正的「谁能否决谁」）** `[读源码]`

`codex-rs/config/src/loader/README.md` `[读源码]` 给出完整优先级（top overrides bottom）：

```
1. LegacyManagedConfigTomlFromMdm      2. LegacyManagedConfigTomlFromFile
3. SessionFlags (CLI overrides, 以 dotted-path 写入 TOML)
4. Project (.codex/config.toml)        5. User profile config（存在时）
6. User config.toml                    7. EnterpriseManaged cloud bundle
8. System (/etc/codex/config.toml)
```

同一文件还写明：`Layers with a disabled_reason are still surfaced for UI, but are ignored when computing the effective config`，以及 `Executor-local reads ... do not include cloud config, selected profiles, or session flags` —— **执行器侧读配置时故意不含 profile 与 session 覆盖**，即 profile 是「会话侧」概念。

`codex-rs/config/src/loader/mod.rs` `[片段]` 注释：`tree ... (loaded but disabled when untrusted)` / `repo ... (loaded but disabled when untrusted)` —— 项目层配置**会加载但被标记禁用**，而不是不加载。

### 1.2 一个 profile 能控制哪些维度

`codex-rs/config/src/profile_toml.rs` `[读源码]`，`ConfigProfile` 带 `#[schemars(deny_unknown_fields)]`，字段全集：

| 维度 | 字段 |
| --- | --- |
| 模型与推理 | `model` / `service_tier` / `model_provider` / `oss_provider` / `model_reasoning_effort` / **`plan_mode_reasoning_effort`** / `model_reasoning_summary` / `model_verbosity` / `model_catalog_json` / `model_instructions_file` |
| 审批与沙箱 | `approval_policy` / `approvals_reviewer` / `sandbox_mode` / `windows`（`WindowsToml`） |
| **prompt 片段开关** | `include_permissions_instructions` / `include_apps_instructions` / `include_collaboration_mode_instructions` / `include_environment_context` / `experimental_compact_prompt_file` |
| 工具 | `tools: Option<ToolsToml>` / `experimental_use_unified_exec_tool` / `web_search` |
| 人格 | `personality`（标注 Deprecated：`friendly`/`pragmatic` 不再选择风格） |
| 其他 | `chatgpt_base_url` / `analytics` / `features: Option<FeaturesToml>`（**未知键被 schema 拒绝**）/ `tui.session_picker_view` |
| 已废弃 | `js_repl_node_path` / `js_repl_node_module_dirs`（`#[schemars(skip)]` + `Deprecated: ignored`，保留字段只为兼容旧文件） |

三点值得注意：

1. **profile 不能整段替换 system prompt**，只能**开关某个内置片段**（四个 `include_*`）和指定 `model_instructions_file` / `experimental_compact_prompt_file` 路径。见 `codex-rs/core/src/config/mod.rs` `[片段]`：`let include_permissions_instructions = cfg.include_permissions_instructions.unwrap_or(true);`，默认全开。
2. **`plan_mode_reasoning_effort` 与 `model_reasoning_effort` 是两个独立字段** —— 「规划态」有专属思考等级，不共用会话思考等级。
3. **废弃字段保留不删**，且显式标 `Deprecated: ignored`。

### 1.3 会话级锁定还是每轮可切：**每轮可切，且切完要显式带进 turn context**

`codex-rs/tui/src/app/config_persistence.rs` `[读源码]` 完整读了这个文件，它把切换流程写得很直白：

`apply_permission_profile_selection(selection)` 的顺序（同文件内，非测试路径）：

1. `reject_pending_permission_change()` —— 上一轮的 profile 变更还在 `pending_server_profiles` 里时**拒绝本次切换**，报错 `Wait for permissions to update before changing permissions.`（并发保护）
2. `rebuild_config_for_permission_profile(profile_id)` —— 用 `default_permissions = Some(profile_id)` 重建一份全新 `Config`（**profile 的生效方式是重新折叠配置层，不是改内存字段**）
3. `try_set_approval_policy_on_config` → 失败即 return，不动后续状态
4. `config.permissions.set_permission_profile_from_session_snapshot(PermissionProfileSnapshot::from_session_snapshot(...))`
5. 写 `self.config` / `chat_widget` / `runtime_approval_policy_override` / `runtime_approvals_reviewer_override` / `runtime_permission_profile_override` —— **五个内存副本要同步**（app 的 config、chat widget 的 config、三个 runtime override）
6. `sync_active_thread_permission_settings_to_cached_session()`
7. `AppCommand::override_turn_context(cwd=None, approval_policy, approvals_reviewer, Some(permission_profile), active_permission_profile, model=None, effort=None, ...)`
8. 往 transcript 插一条 `Permissions updated to {display_label}`

第 7 步是关键：**改了 config 不等于当前会话生效**，必须再发一次 `override_turn_context`。同一文件里 `update_feature_flags` 的注释把这层意思说透了：

```rust
// This uses `OverrideTurnContext` intentionally: toggling the
// experiment should update the active thread's effective approval
// settings immediately, just like a `/permissions` selection. Without
// this runtime patch, the config edit would only affect future
// sessions or turns recreated from disk.
```

同一函数还写明 `Persist first so the live session does not diverge from disk if the config edit fails.` —— **先落盘再改内存**，写失败就整体不改（与「改代码忘改配置」这类漂移对称的顺序约束）。

**持久化落在哪**：不在内存。同一文件的测试 `refresh_in_memory_config_from_disk_uses_active_chat_widget_cwd` `[读源码]` 构造了 `ThreadSessionState`，其字段包含：

```rust
approval_policy: AskForApproval::Never,
approvals_reviewer: ApprovalsReviewer::User,
permission_profile: PermissionProfile::read_only(),
active_permission_profile: None,
```

即 **profile 记在 thread（会话）状态里**，resume 时按 thread 恢复。`codex-rs/tui/src/resume_permissions.rs` `[读源码]` 专门建模了「本次是启动参数显式指定的，还是 thread 里存的」：

```rust
//! Tracks direct launch permission choices separately from configuration defaults.
//! Omitted choices let app-server restore the destination task's saved settings.
pub struct ResumePermissions { approval_policy: bool, approvals_reviewer: bool, profile: bool, workspace_roots: bool }
```

`profile` 一位为 true 的条件是 `overrides.sandbox_mode.is_some() || overrides.permission_profile.is_some() || overrides.default_permissions.is_some() || ... || has("sandbox_mode") || has("permissions") || has("network")` —— 既看 `ConfigOverrides` 也看 **SessionFlags 层里是否逐字出现过这些键**（`has()` 沿 `layers_high_to_low()` 只在 `ConfigLayerSource::SessionFlags` 层做 dotted-path 查找）。

配合 `resume_model_settings_for_overrides` `[读源码]` 的枚举 `ResumeModelSettings::{OverrideFromCurrentConfig, RestoreFromThread}`：**同一份恢复逻辑，对「模型」和「权限」走两套判断**。`sandbox_mode` 作为 SessionFlags 出现时仍返回 `RestoreFromThread`（测试逐条断言了 `[("model", Override), ("model_provider", Override), ("model_reasoning_effort", Override), ("sandbox_mode", RestoreFromThread)]`），而 `ResumePermissions` 会因 `has("sandbox_mode")` 把 `profile` 置 true。**模型覆盖与权限覆盖是两个独立轴**。

反过来，「锁定」只出现在一个地方：`reject_remote_resume_permission_override` `[读源码]` —— 远程 task 的 resume 不接受本地权限覆盖，报 `Permission overrides are not supported when resuming a remote task.`

**中途切换的 UI 入口**：`codex-rs/tui/src/app_event.rs` `[片段]` 有 `OpenFullAccessConfirmation { preset: ApprovalPreset, return_to_permissions: bool, profile_selection: Option<PermissionProfileSelection> }`，即切到 full-access 需要二次确认弹窗。

### 1.4 互斥/禁用逻辑：**有，一共 8 组（a–h + d′），核心都是「已有人显式决定过 → 预设不得覆盖」**

这是 codex 相对另外三个项目最成熟的部分。

**(a) 约束对象 `Constrained<T>` + `RequirementSource`** `[读源码]`

`codex-rs/config/src/config_requirements.rs` 全文。核心：`ConfigRequirements` 里 `approval_policy`、`permission_profile`、`approvals_reviewer`、`windows_sandbox_mode`、`web_search_mode` 都是 `ConstrainedWithSource<T>`，由 `allowed_*` TOML 列表构造：

```rust
let constrained = Constrained::new(initial_value, move |candidate| {
    if policies.contains(candidate) { Ok(()) }
    else { Err(ConstraintError::InvalidValue {
        field_name: "approval_policy", candidate: format!("{candidate:?}"),
        allowed: format!("{policies:?}"), requirement_source: requirement_source_for_error.clone(),
    }) }
})?;
```

每个错误都带 **`requirement_source`（哪一层、哪个文件、哪个 MDM 键造成的禁止）**。`RequirementSource` 枚举含 `MdmManagedPreferences{domain,key}` / `SystemRequirementsToml{file}` / `EnterpriseManaged{id,name}` / `Composite{sources}`，且 `composite()` 会**展平并去重**多个来源。`Display` 输出如 `MDM com.openai.codex:allowed_approval_policies`。

**(b) 「allowed_sandbox_modes 必须含 read-only」** `[读源码]` —— 这是最硬的一条互斥，且反直觉：

```rust
if !modes.contains(&SandboxModeRequirement::ReadOnly) {
    return Err(ConstraintError::InvalidValue {
        field_name: "allowed_sandbox_modes",
        allowed: "must include 'read-only' to allow any PermissionProfile".to_string(),
        ...
    });
};
```

理由可从 `Constrained::new(default_permission_profile, ...)` 读出：约束对象的**初值必须是 read-only**（`PermissionProfile::read_only()`），所以任何不含 read-only 的白名单根本无法构造初值 → 直接判为非法配置，而不是「什么都不许」。测试 `constraint_error_includes_requirement_source` 覆盖了 `allowed_sandbox_modes = ["read-only"]` 下 `can_set(&PermissionProfile::Disabled)` 的完整错误值。

**(c) 模式映射函数把「任意自定义 profile」折叠回三档** `[读源码]`

```rust
pub fn sandbox_mode_requirement_for_permission_profile(p: &PermissionProfile) -> SandboxModeRequirement {
    match p {
        PermissionProfile::Disabled => DangerFullAccess,
        PermissionProfile::External{..} => ExternalSandbox,
        PermissionProfile::Managed{..} => {
            if fs.has_full_disk_write_access() { DangerFullAccess }
            else if fs.entries.iter().any(|e| e.access.can_write()) { WorkspaceWrite }
            else { ReadOnly }
        }
    }
}
```

**管理员按粗粒度档位授权，用户仍可用细粒度自定义 profile**：只要某个自定义 profile 落进允许档位，就被放行。`codex-rs/config/src/config_toml.rs` `[读源码]` 的注释正好是这条的护栏提示：

```rust
/// Call this before resolving workspace-write settings so unused writable roots
/// do not affect the read-only fallback. Named permission profiles are resolved
/// separately and must not be downgraded through this helper.
```

—— **具名 profile 不得被这个「降级到 read-only」的 helper 降级**。这是一条明确的「不要顺手统一处理」注释。

**(d) 模式目录：内置三档 + 具名 profile，`allowed` 是三条 AND** `[读源码]`

`codex-rs/core/src/config/permission_profile_catalog.rs`（全文已读）把「有哪些模式可选」算成一个目录：

```rust
pub struct PermissionProfileCatalogEntry { pub id: String, pub description: Option<String>, pub allowed: bool }

let entries = [BUILT_IN_READ_ONLY_PROFILE, BUILT_IN_WORKSPACE_PROFILE, BUILT_IN_DANGER_FULL_ACCESS_PROFILE]
    .into_iter().map(|id| (id, None))
    .chain(permissions.map(|p| p.entries.iter().map(|(id, prof)| (id.as_str(), prof.description.clone()))));
```

每一项的 `allowed` 是**三个独立条件相与**，任何一个不过就不可选：

```rust
let allowed = compile_permission_profile(permissions, id, context, None, &mut Vec::new())
    .is_ok_and(|compiled| permission_profile_is_allowed(config_layer_stack, id, &compiled.permission_profile));

pub(super) fn permission_profile_is_allowed(stack, profile_id, permission_profile) -> bool {
    let allowed_by_id = stack.requirements_toml().allowed_permission_profiles.as_ref()
        .is_none_or(|allowed| is_permission_allowed(allowed, profile_id));          // ① 按 **名字** 授权
    let allowed_by_sandbox_mode = stack.requirements().permission_profile.can_set(permission_profile).is_ok(); // ② 按 **档位** 授权
    let allowed_by_filesystem = stack.requirements().filesystem.as_ref().is_none_or(   // ③ 与托管 deny_read **不矛盾**
        |Sourced { value, source }| {
            value.deny_read.is_empty()
                || validate_permission_profile_for_deny_read(permission_profile, source).is_ok()
        });
    allowed_by_id && allowed_by_sandbox_mode && allowed_by_filesystem
}
```

→ 对本仓最直接的可拄点：**“这个预设可用吗”必须是一个可计算的布尔位，而且它同时反映“名字白名单 ∧ 能力档位 ∧ 与其他约束无冲突”三个轴**；另外 `compile_permission_profile(...).is_ok_and(...)` 把「**定义本身编译不过**」也算作不可用（而不是当缺省放行）。同一文件还调用 `validate_user_permission_profile_names(permissions)` 与 `validate_required_permission_profile_catalog(requirements_toml, permissions)` —— **具名 profile 有保留名校验 + “被要求的 profile 必须存在于目录”校验**（两个函数来同 `super::permissions` / `super`，本次未读到实现，不断言具体规则）。

UI 层消费处 `[读源码]` `permissions_menu.rs`：`disabled_reason: discovery.disabled_reason(id, Some(approval_policy), Some(approvals_reviewer.into()))`，且 `is_current` 同时要求 `active_profile_id == id` **且** `current_approval == approval_policy` **且** `current_reviewer == approvals_reviewer` —— **“当前模式”是三元组，不是单个 id**；不可用项仍列出，带禁用原因。

**(d′) 「已有显式选择」则不套用自动默认：`projectless.rs` 是一整屏的互斥条件** `[读源码]`

`codex-rs/tui/src/projectless.rs`（全文已读）。文件头注释先把职责写清：

> `Select desktop-like execution defaults for positively discovered local projectless folders.`
> `Saved trust, explicit choices, managed policy, and remote execution retain their own defaults.`

`apply_defaults()` 的主干是**一个 `if` 里 17 个顶层 `||` 操作数**，命中任何一个就直接 `return false`：

```rust
if response.layers.as_ref().is_none_or(|layers| layers.iter().any(|layer| layer["name"]["type"] == "project"))   // ① layers 缺失 **也拦**
   || app_server.uses_remote_workspace()                                    // ② 远程工作区
   || defaults.sandbox_mode.is_some() || defaults.sandbox_workspace_write.is_some()  // ③ 生效配里有沙箱设置
   || ["default_permissions", "permissions", "network"].iter().any(|key|     // ④ 同上（additional 子表）
        defaults.additional.get(*key).is_some_and(|v| !v.is_null()))
   || ["project_root_markers", "projects"].iter().any(|key|                  // ⑤ 本地发现与服务端标记不一致
        serde_json::to_value(effective.get(*key)).ok().as_ref()
            != Some(defaults.additional.get(*key).unwrap_or(&Value::Null)))
   || !config.config_layer_stack.is_projectless()                           // ⑥ 不是 projectless
   || config.active_project.trust_level.is_some()                           // ⑦ **已存过信任决策**
   || config.workspace_roots.len() != 1 || config.workspace_roots.first() != Some(&config.cwd)  // ⑧ 工作区形状不标准
   || !has_only_local_environments(environments)                            // ⑨ 含远程环境
   || overrides.sandbox_mode.is_some() || overrides.permission_profile.is_some()
   || overrides.default_permissions.is_some()                                // ⑩ **启动参数已显式指定**
   || ["sandbox_mode","default_permissions","permissions","sandbox_workspace_write","network"]
        .iter().any(|key| effective.get(*key).is_some())                     // ⑪ 任一源已设权限
   || config.config_layer_stack.requirements_toml().default_permissions.is_some()  // ⑫ **托管策略已指定**
   || !config.is_permission_profile_allowed(BUILT_IN_PERMISSION_PROFILE_WORKSPACE,
        &PermissionProfile::workspace_write())                                // ⑬ 目标预设本身不被允许
```

→ 这就是问题里「工作区/项目级配置存在时禁用模式选择」的**完整形状**（上面把 17 个顶层 `||` 归并为 ①–⑬ 叙述）。它不是“项目配了就不给选模式”，而是**“任何一层已经对权限作出了显式决定（项目层 / 启动参数 / 托管策略 / 已存信任），自动预设就必须闭嘴”**，并且最后一条（⑬）是**先问“我想套的这个预设允许吗”再套**。

**返回值语义得单独说一句**（否则极易读错）：函数文档写的是 `Returns whether eligible implicit permissions require Windows sandbox setup.` —— 返回的 `bool` **不是“是否应用了预设”**：早退一律 `return false`，而唯一 `return true` 的路径是 `#[cfg(target_os = "windows")] if config.effective_local_windows_sandbox_type() == SandboxType::None { return true; }`（在已经确认要应用预设之后）。两个可直接搬到本仓的细节：
- ① 的 `is_none_or(...)` 使得 **`response.layers` 为 `None` 时条件为真**、直接取消预设 —— “拿不到信源”归为保守，而不是归为可默认。注意本仓在健康读数上采的是**相反且有意的方向**：`health/tests.rs::常驻任务读数为真实值且空时不降级` 断言 `residents.total == 0` 是**真读数**、`status == "ok"`，注释写「没有常驻任务不是降级理由」——区别在于 codex 的 `None` 是“本应有但没查到”（信源缺位），而本仓的空注册表是“确实一个也没注册”（事实如此）。两者都是“不得把未知当安全”，但先要区分“未知”与“空”。本仓不得因为照抄 codex 就把空注册表改成降级（那会把 `resident_stalled` 判据弄成误报）。
- ④ 用的是 `is_some_and(|v| !v.is_null())` —— **“写了但值是 null”归为未设置**，而不是归为“已设置”。本仓配置层合并时同样需要区分「键不存在 / 键存在但为 null」，否则会误判“用户显式关掉了”。
- ⑥⑦⑧⑨ 全是**运行环境形状**的前置条件（不是 projectless / 不信任 / 工作区不是单一当前目录 / 含远程环境），预设只在“环境完全匹配预期形状”时生效 —— **预设是窄条件而非默认行为**。

另一条可直接拄的：projectless 的默认审批策略是 `AskForApproval::Granular(GranularApprovalConfig { sandbox_approval: false, rules: false, skill_approval: false, request_permissions: true, mcp_elicitations: true })` —— **分字段开关，而不是一个总闸**。`false` 的含义由 codex 自己的文案逐字给出（`permissions_instructions.rs` 的 `GRANULAR_INTRO`）：`Approval policy is \`granular\`. Categories set to \`false\` are automatically rejected instead of prompting the user.` —— 即 `sandbox_approval: false` = **沙箱提权直接自动拒绝、不弹框**，对应 §1.5 里「被自动拒绝的类别必须显式告诉模型」的 `GRANULAR_REJECTED_CATEGORIES` 渲染分支。

**(e) CLI 参数互斥** `[片段]` `shared_options.rs`：`conflicts_with_all = ["sandbox_mode", "dangerously_bypass_approvals_and_sandbox"]`（`--yolo`-类快捷旗标与显式 sandbox 模式冲突）。`--profile` 存在时走不同启动分支：`daemon_startup.rs` `[片段]` `else if cli.config_profile_v2.is_some() { Some("--profile") }`。

**(f) `SandboxModeRequirement::ExternalSandbox` 只能程序化设置** `[读源码]`

```rust
/// Currently, `external-sandbox` is not supported in config.toml, but it is
/// supported through programmatic use.
```

—— 有一档模式**故意不给配置文件写入口**。

**(g) 远程主机维度的模式白名单** `[读源码]`

`RemoteSandboxConfigToml { hostname_patterns, allowed_sandbox_modes }` + `apply_remote_sandbox_config(hostname)`：**按主机名通配（大小写不敏感、去尾点）替换顶层 `allowed_sandbox_modes`**，第一条匹配生效（测试 `remote_sandbox_config_first_match_overrides_top_level`），不匹配则保留顶层，且**较低优先级层的 remote 规则不能推翻较高优先级的顶层设置**（`remote_sandbox_config_does_not_override_higher_precedence_sandbox_modes`）。这是「同一 profile 在不同执行环境下可用性不同」的建模。

**(h) `allow_managed_hooks_only` 只在 `requirements.toml` 有效** `[读源码]` `codex-rs/docs/config.md`（全文已读）：原文要求管理员在 `requirements.toml` 里设 `allow_managed_hooks_only = true` 才能忽略 user/project/session 的 hook 配置，并写明 `This setting is only supported in requirements.toml; putting it in config.toml does not enable managed-hooks-only mode.` —— **同名键在不同文件里语义不同**。

### 1.5 模式的 prompt 片段：追加独立 developer 消息，不碰身份段

`codex-rs/prompts/src/permissions_instructions.rs` `[读源码]` 给出完整机制：

- 每个 sandbox 档有一句模板，`codex-rs/prompts/templates/permissions/sandbox_mode/workspace_write.md` `[读源码]` 全文一句话：
  > `Filesystem sandboxing defines which files can be read or written. \`sandbox_mode\` is \`workspace-write\`: The sandbox permits reading files, and editing files in \`cwd\` and \`writable_roots\`. Editing files in other directories requires approval. Network access is {{ network_access }}.`
- 模板带槽位（`{{ network_access }}`），`LazyLock<Template>` 解析失败即 panic（`sandbox template must render`），说明**模板与槽位是编译期校验的**。
- `PermissionsInstructions` 实现 `ContextualUserFragment`：`fn role(&self) -> &'static str { "developer" }`、`type_markers() -> ("<permissions instructions>", "</permissions instructions>")`、`content_kind() = ContentItemKind("permissions.instructions")`。
  → **模式片段是「一条独立的 developer 消息 + 定界标签」，不是写进 system/身份段**。
- 组装顺序（`from_resolved`）：sandbox 文本 → approval 文本 → writable roots → denied reads → 溢出提示，每段 `append_section` 空行分隔。
- **文本长度预算**：`const MAX_PERMISSION_PATH_BYTES: usize = 32 * 1024;`，超预算时**按整条 entry 边界丢弃**（`filter` 里先 `checked_sub(path.len() + 10)`，预留 10 字节给标签/引号/分隔符），并在末尾追加一句：
  > `Additional permission paths/globs are omitted. All restrictions still apply; do not use escalation or additional permissions to bypass omitted read denials.`

  —— **「渲染被截断 ≠ 策略被放宽」这句必须进 prompt**，因为它防的是模型看到路径没列出就以为能读。这是本次调研最漂亮的一条细节。
- 注入点受配置开关控制：`codex-rs/core/src/session/world_state.rs` `[片段]` `if turn_context.config.include_permissions_instructions { ... }` —— **每轮判定**，所以 profile 关掉片段后下一轮就不注入。（`world_state.rs` 本体未整读，此结论来自 code search 命中的逐字片段；开关字段本身在 `core/src/config/mod.rs` 与 `config/src/config_toml.rs` 已读到。）
- 片段文本可被**远端模型目录（catalog）替换**：`codex-rs/prompts/src/model_messages/permissions.rs` `[读源码]`
  ```rust
  Self::danger_full_access = ResolvedMessage::new(messages.and_then(|m| m.danger_full_access.as_deref()), DANGER_FULL_ACCESS_TEMPLATE)
  ```
  `ResolvedMessage::{Catalog(text), Bundled(text)}` 两态；`Catalog` 分支只做字面 `text.replace("{{ network_access }}", ...)`，`Bundled` 分支走模板引擎。注释写明「Preserves explicit empty strings and source identity」——**空字符串是合法覆盖（即「这段别注入」），不能被当缺省**。
  → 模式的 prompt 文案**由服务端按 model 下发、本地模板兜底**，并且保留来源身份以便渲染层区分。测试 `approvals.rs` `[片段]` 有 `approving_execpolicy_amendment_does_not_reinject_permissions_instructions`，说明片段带「是否需要重新注入」的幂等判定；`sandbox_tags.rs` `[片段]` 把 `metadata.sandbox_mode = Some(self.policy.to_string())` 打进 OTel 元数据（**模式进遥测，标签取自 policy 字符串**）。
- 审批策略文本也是片段：`approval_policy/never.md`、`unless_trusted.md`、`on_request.md` 三份模板 + `on_request_auto_review` 变体 + `AUTO_REVIEW_SUFFIX`（`approvals_reviewer` is `auto_review`: Sandbox escalations ... will be reviewed...）常量拼接。`AskForApproval::Granular(config)` 时改为逐类列出 prompted/rejected 类别（`sandbox_approval` / `rules` / `skill_approval` / `request_permissions` / `mcp_elicitations`），**被自动拒绝的类别要显式告诉模型**，模型才不会反复试。

`[未找到]`：codex 没有「profile 携带自定`[读源码]`（`codex-rs/tui/src/app/config_persistence.rs` 全文已读）`Feature::CollaborationModes` 开启后，该文件的测试用 `KeyEvent::from(KeyCode::BackTab)`（即 Shift+Tab）循环，并在两个测试中断言循环前后 `current_reasoning_effort()` 与 `config.model_reasoning_effort` / `config.plan_mode_reasoning_effort` 的取舍：`（即 Shift+Tab）循环，并在两个测试中断言循环前后 `current_reasoning_effort()` 与 `config.model_reasoning_effort` / `config.plan_mode_reasoning_effort` 的取舍：

- `conversation_reasoning_updates_active_plan_without_changing_plan_default`：把默认 effort 设成 Ultra 后连按三次 BackTab，`current_reasoning_effort()` 保持 Ultra，而 `config` 的两个字段保持 `(Low, High)` 不变 —— **Ultra 是 ephemeral，不回写配置默认值**。
- `leaving_conversation_ultra_in_plan_clears_the_ephemeral_default_effort` / `..._in_default_...`：离开携带 Ultra 的那一侧时**清掉另一侧的 ephemeral 值**，实现是 `on_update_reasoning_effort` 里的 `clear_ephemeral_plan_effort` 条件（`effort != Ultra && chatwidget.plan_mode_reasoning_effort == Ultra && config.plan_mode_reasoning_effort != Ultra`）。

配套字段 `AppCommand::override_turn_context(..., collaboration_mode)` —— 模式也在 turn override 轴上。同一文件还有一条 TODO 值得抄成教训：

```rust
// TODO(aibrahim): Remove this and don't use config as a state object.
```

—— **把 config 当可变状态对象用**是他们自己承认的技术债（本仓同样有 `self.chat_widget.config_ref()` 与 `self.config` 两份，见上文五份内存副本问题）。

### 1.7 `--profile` 与 `[profiles]` 的关系，一句话总结

`[读源码]`+`[片段]`：`[profiles.x]`（v1，内联表，`ConfigProfile` 结构，只读兼容）；`--profile x`（v2，读 `~/.codex/x.config.toml` 整个文件作为 **User 层带 profile 标记**的一层，见 loader README 第 5 项 `User profile config, when present`）。`state.rs` `[片段]` 佐证：`ConfigLayerSource::User { file, profile } if file == config_toml => profile.as_deref()` —— **同一个 `User` 变体，用 `profile: Option<..>` 区分是否来自 profile 文件**。

`codex-rs/config/src/profile_toml.rs` 的 doc-comment 自称：`Collection of common configuration options that a user can define as a unit in config.toml.` —— 定位是「一组常用配置的打包」，不是「人格/行为预设」。

`[未找到]`：codex 没有 `profile` 的 per-turn 热切换（`--profile` 只在 startup / loader overrides 里生效；运行期切的是 permission profile，走 `default_permissions` 重建，两者不是同一件事）。

---

## 2. anthropics/claude-code

**先说清事实基础**：`anthropics/claude-code` 仓库**不含 agent 核心源码**。`[读源码]` 根目录只有：`.claude-plugin/`、`.claude/`、`.devcontainer/`、`.github/`、`.vscode/`、`CHANGELOG.md`(953 KB)、`CLAUDE.md`、`LICENSE.md`、`README.md`、`SECURITY.md`、`Script/`、`demo.gif`、`feed.xml`(302 KB，release notes)、`mods/`、`plugins/`、`scripts/`。因此本节结论分两档：**官方文档**（`code.claude.com/docs/...`，我完整抽取了页面正文）与**仓库内实际文件**（`mods/README.md`、`plugins/README.md`）。

### 2.1 permission mode 的定义载体：代码内置枚举，文档可见，源码不可见

`[文档]` `https://code.claude.com/docs/en/permission-modes`：六个模式，配置值与 UI 名不同名：

| 配置值 | UI 名 | 免审批范围 |
| --- | --- | --- |
| `default` | Manual | 只读 |
| `acceptEdits` | Edit automatically | 读 + 文件编辑 + `mkdir/touch/rm/rmdir/mv/cp/sed` 等常见文件系统命令 |
| `plan` | Plan | 读 + （auto 可用时）分类器放行的命令 |
| `auto` | Auto | 几乎全部，由**另一个模型（分类器）**逐个审 |
| `dontAsk` | don't ask | 读 + 预授权工具，其余**自动拒绝** |
| `bypassPermissions` | Bypass permissions | 全部 |
| `manual` | — | `default` 的别名，仅在输入处接受 |

`[文档]` 一个关键点：模式只决定「是否要问」，**沙箱与隔离边界决定「动作能做多大」**，两条轴独立且可组合（`The Bash sandbox and auto mode work independently and combine`）。

### 2.2 一个 mode 能控制什么 / 什么不受它控制

`[文档]` 不受模式控制的例外清单（「Actions no mode auto-approves」，含 `bypassPermissions`）：显式 `ask` 规则命中的工具；组织设为 `ask` 的 connector 工具；需要用户交互的工具（`AskUserQuestion`、标了 `requiresUserInteraction` 的 MCP 工具、connector 工具）；命中 critical path 的 `rm`/`rmdir`；跨会话消息防护；开启 `permissions.blockReadsOutsideWorkingDirectories` 后对工作目录外的读取（**连 auto 和 bypassPermissions 都会提示**）。

`[文档]` deny 规则在所有模式生效，**包括 `bypassPermissions`**；allow 规则在 `bypassPermissions` 无效。即：**模式是「基线」，规则是「叠加层」，而 deny 是凌驾两者的**。文档原话：`Modes set the baseline. Layer permission rules on top ... Deny rules block in every mode, including bypassPermissions. Allow rules have no effect in bypassPermissions.`

`[文档]` 进入 `auto` 时会**临时丢弃宽 allow 规则**并在离开时恢复：

```
On entering auto mode, broad allow rules that grant arbitrary code execution are dropped:
  Blanket Bash(*) or PowerShell(*) / Wildcarded interpreters like Bash(python*) /
  Package-manager run commands / Agent allow rules / Monitor allow rules
Narrow rules like Bash(npm test) stay in effect. Claude Code restores the dropped rules when you leave auto mode.
```

—— **模式切换会临时改写另一子系统的有效配置，并负责还原**。这是「模式作为叠加态」的强例证，也是最容易漏实现的一环（本仓 `run-input-and-queue.md` / 只读门禁里同类的「恢复」义务）。

`[文档]` 另有 `plan` 的两个专属开关：`useAutoModeDuringPlan`（规划期是否让分类器代审命令，默认开）与 `plansDirectory`；以及 `showClearContextOnPlanAccept`（批准计划时多一个「批准并清空规划上下文」选项）。**批准计划这一步同时是模式切换**：`Approving a plan exits plan mode and switches the session to the permission mode each approve option describes`。

`[文档]` 反复出现的「模式不能决定但受模式影响」的细节：`bypassPermissions` 下 plan mode 的拦截**不生效**（仅交互式终端且 bypass 在周期内时），但 `Claude is still instructed to plan without editing` —— 非交互（`-p`、Agent SDK、VS Code chat panel）则**保留拦截**。即同一模式在不同 surface 上的强度不同。

### 2.3 会话级 vs 每轮：每轮可切，但**入池条件写在启动方式里**

`[文档]` `Shift+Tab` 循环，顺序被明确定义：`From auto, the first press switches to default, and the cycle then runs default → acceptEdits → plan. Optional modes slot in after plan. ... with bypassPermissions first and auto last.`

不在默认循环里的模式：
- `dontAsk`：**永不出现在循环里**，只能 `--permission-mode dontAsk`
- `bypassPermissions`：只有**启动时**用 `--permission-mode bypassPermissions` / `--dangerously-skip-permissions` / `--allow-dangerously-skip-permissions` / user/`--settings`/managed 的 `defaultMode` 启用后才入池（`--allow-` 变体是「入池但不激活」）
- `auto`：可用时才入池

且 `You can't enter bypassPermissions from a session you started without it enabled.` —— **「会话内不能升级到 bypassPermissions」是刻意的单向棘轮**。

启动模式解析顺序 `[文档]`：1) `--permission-mode` 或 `--dangerously-skip-permissions`；2) `permissions.defaultMode`（某个 settings 文件）；3) 内置默认（v2.1.283+ 交互式终端/VS Code 默认 `auto`）。**「会话启动在哪个模式」被文档化成表**，包括「auto 不可用时启动在 Manual」、HIPAA 组织下 auto 不作默认。

会话内切换的**竞态处理** `[文档]`：`A mode switch during a check: if you switch permission modes while a classifier check is pending, Claude Code discards a verdict the new mode wouldn't have requested. You're prompted for approval instead` —— **在飞的检查结论按新模式重判，不沿用旧结论**。

`[文档]` 会话记录里存模式：`sessions#permission-mode-on-resume` 专章、`claude --remote-control` 会把权限模式变化上报给 claude.ai（且历史上出过漂移：`Before v2.1.202, sessions connected with /remote-control ... didn't report their permission mode at all, so claude.ai and the mobile app could show a permission mode the session wasn't in. The mismatch affected only the label.`）。

`[文档]` 边界（boundaries）不进规则表：`The classifier treats boundaries you state in the conversation as a block signal ... Boundaries are not stored as rules. The classifier re-reads them from the transcript on each check, so a boundary can be lost if context compaction removes the message that stated it. For a hard guarantee, add a deny rule instead.` —— **对话里说的约束是脆弱的、依赖 transcript 的；要硬保证得落成 deny 规则**。这条对本仓「上下文压缩与只读门禁」直接适用。

### 2.4 互斥逻辑：**问题里问的那一类，Claude Code 有且做得更狠**

`[文档]` 四条，全部是「某来源的存在使某模式不可用/被降级」：

1. **项目级设置无法授予宽模式，且会截断回退链**：
   > `If you set "auto" in .claude/settings.json or .claude/settings.local.json, the value doesn't take effect, and Claude Code then uses the built-in default rather than a defaultMode from ~/.claude/settings.json. If you set "bypassPermissions" in those two files, it doesn't take effect either, and the session starts in Manual mode.`

   注意后半句是**两个不同行为**：`auto` 被项目层设了 → 落到内置默认（**不是回退到用户层的值**）；`bypassPermissions` 被项目层设了 → 直接 Manual。即「项目层试图申请宽模式」的后果不只是「该键失效」，而是**把整条回退链短路**。`settings.md` 的故障排查段复述了这点：`A security key keeps its strict value` / `The file can't set that value`。

2. **管理员能直接把模式从循环里删掉**：`permissions.disableAutoMode = "disable"` → `This removes auto from the Shift+Tab cycle, and a session started with --permission-mode auto starts in Manual instead. A session already running in auto mode leaves it when the setting reaches that session from an admin-deployed source, and shows "auto mode disabled by settings".` —— **运行中也会被强制退出该模式**（v2.1.251 起；此前保持到会话结束）。同理 `permissions.disableBypassPermissionsMode = "disable"`。

3. **子代理的 `permissionMode` 在两种情况下被忽略**：`[文档]` `permissionMode ... Ignored for plugin subagents`（来自插件 `agents/` 的定义**不能带模式**，因为它优先级最低、来自第三方），以及 auto 模式下审子代理时 `Any permissionMode in the subagent's frontmatter is ignored`（父会话的决策顺序覆盖子代理声明）。同类：`mcpServers` / `hooks` / `initialPrompt` 也标注 `Ignored for plugin subagents`。

4. **`--restricted` 旗标**：`Claude Code refuses bypassPermissions in a session you started with --restricted`，且 `In a session started with --restricted ..., the classifier can't approve protected-path writes`。

反向例外也成表 `[文档]` `Exceptions to managed settings precedence`：对若干「收紧型」键，**低优先级的更严格值反而赢**——`disableClaudeAiConnectors`（任意 scope 的 `true`）、`enableArtifact` 的 `false`、`permissions.blockReadsOutsideWorkingDirectories` 的 `true`、`useAutoModeDuringPlan` 的 `false`（但 `.claude/settings.json` 里的 `false` 被忽略）、`crossSessionInbound` 按 `accept`<`hold`<`refuse` 阶梯取更严者、`maxEffortLevel` 取最低上限。**「谁能覆盖谁」不是单纯优先级，而是「更安全的一侧赢」**。本仓 `LAN 鉴权` / `只读门禁` 遇到同类问题时可以直接引用这个「ladder + 取严」的形式化写法。

### 2.5 subagent（自定义 agent）的定义载体：Markdown + YAML frontmatter

`[文档]` `https://code.claude.com/docs/en/sub-agents`。载体与优先级：

| 位置 | 作用域 | 优先级 |
| --- | --- | --- |
| Managed settings | 全组织 | 1（最高）|
| `--agents` CLI 旗标（JSON） | 当前会话 | 2 |
| `.claude/agents/` | 当前项目 | 3 |
| `~/.claude/agents/` | 所有项目 | 4 |
| 插件的 `agents/` | 装了就生效 | 5（最低）|

frontmatter 字段全集（文档表格逐字）：`name`(必填) `description`(必填) `tools` `disallowedTools` `model`(`sonnet|opus|haiku|fable|完整 id|inherit`) **`permissionMode`**(`default|acceptEdits|auto|dontAsk|bypassPermissions|plan`，`manual` 为 `default` 别名) `maxTurns` `skills`(启动即整段注入的 skill) `mcpServers` `hooks`(PreToolUse/PostToolUse/Stop→SubagentStop) `memory`(`user|project|local`) `background` **`omitClaudeMd`** `effort`(`low|medium|high|xhigh|max`) `isolation`(`worktree`) `color` `initialPrompt` `experimental.cacheTtl`(`5m|1h`)。

三个细节：
- **`effort` 是 agent 级思考等级，覆盖会话级**：`Effort level when this subagent is active. Overrides the session effort level.` → 模式/agent 定义能压过会话设置。
- **`omitClaudeMd: true`**：`launch this subagent without the user, project, and local CLAUDE.md files; managed policy files still load` —— **可以剥掉指令层，但组织的策略文件剥不掉**。这是「身份/指令段可控但安全底线不可控」的直接实现。而且它 `Ignored when the agent runs as the main session agent via --agent or the agent setting`。
- **工具白/黑名单语义**：`tools` 省略 = 继承全部子代理可用工具；列表里有未解析项 → 通常启动失败并报出条目名（`agent would be launched with zero tools`）；`disallowedTools` 里带限定符的条目如 `Bash(git push *)` **仍然整条移除 Bash**（文档明确点出这个反直觉行为）。`Agent(agent_type)` 可以按类型限制能派哪些子代理。
- **`name` 禁用 `:`**（保留给插件作用域标识 `my-plugin:reviewer`），文件名含 `:` 的**不加载并写错误日志**，v2.1.218 前会被接受 —— 命名空间冲突有硬校验。

**子代理是否锁定模式**：`isolation: worktree` 给子代理一份独立 worktree（默认从 default branch 而非父会话 HEAD 分叉），无变更时自动清理。`[文档]` 另有一个「fork 模式」表把 fork 与非 fork 子代理并列：fork 共享完整会话历史、同一 system prompt 与工具、同一模型、共享 prompt cache；非 fork 用新上下文 + 定义文件的模型 + 独立 cache。**「模式相同与否」在他们这里等价于「cache 前缀是否可复用」**——与本仓 KV cache 关切同源。

### 2.6 marketplace / preset：`[未找到]` 官方 preset 概念

`[读源码]` `plugins/README.md` 与 `mods/README.md` 全文。结论：

- **仓库里没有 `preset` 这个词作为一等概念**（`[未找到]`）。`.claude-plugin/marketplace.json` 是插件市场清单；插件的标准结构是 `.claude-plugin/plugin.json` + `commands/` + `agents/` + `skills/` + `hooks/` + `.mcp.json`。插件**不提供模式**。
- 曾经的一等概念「output style」已被弃用并由插件复刻：`plugins/explanatory-output-style` 的 README 说 `Adds educational insights ... (mimics the deprecated Explanatory output style)`，`learning-output-style` 说 `(mimics the unshipped Learning output style)`，实现方式是 **`SessionStart` hook 注入文本**。→ **人格/风格从「官方模式」退化为「插件靠 hook 追加」**，这与本仓把身份段做成可外部覆盖是同一方向。
- 更值得注意的是 `ralph-wiggum` 插件：`Commands: /ralph-loop, /cancel-ralph` + **`Hook: Stop` — Intercepts exit attempts to continue iteration`** —— 用 hook **拦截退出**把会话变成循环。即「自治循环模式」完全可以用 hook 造出来，不需要内核支持。（与本仓 `finish_task` 的收尾语义直接相关：这类插件会劫持「结束」这件事。）
- `mods/` 是仓库里**唯一接近官方内置「行为预设」**的东西，且明确写了自己不是预设：`They are not listed in this repository's marketplace; the copies that matter are the ones already in your Claude Code.` 四个内置 mod：
  - `sec-default`：`Keeps an organization's classic hooks, prompt content, managed settings, tool policy and deny rules out of reach of the plugins a person installs; adds no policy of its own.`（**保护官方指令层不被第三方插件覆盖**，且「自己不加策略」）
  - `agents-md`：用**一个枚举选项**控制指令来源：`claude-md-or-agents-md`(默认，二者择一) / `claude-md-and-agents-md`(并存) / **`managed-only`**（丢弃项目与个人指令文件、只保留组织的）/ `claude-md`。这是「指令段替换 vs 追加 vs 只留托管」的显式模式化，**与本仓 `.coder/system.md` vs `.pi/system.md` 择一的逻辑同构**。
  - `diff`、`telemetry`（`refuses installed plugins; sends nothing wherever Claude Code's analytics are off`）
  - mod 的机制：一个 `register(on, options)` 入口挂在**引擎事件折叠（fold）的特定层**，README 用「Seated」列说明每个 mod 挂在哪个位置（`Outermost, on a machine with managed settings...` / `Built in`）。测试框架有 `tier('builtin')` 与 `mock.*` 逐名词模拟下层。**「层级位置」在 Claude Code 里是可声明、可测试的属性**，而优先级由位置决定。
  - 明确标注不稳定：`Early access: hooks modules load only where function hooks are enabled, and the API these mods are written against may change between releases without notice.`

**关于 system prompt 本体**：`[文档]` `settings.md` 直接声明：`Claude Code's system prompt isn't published. To give Claude standing instructions, use CLAUDE.md files or the --append-system-prompt flag.`

→ 对本仓的准确表述是：**Claude Code 对外的官方姿态是「身份段不可见、只能追加」**。子代理侧另有 `--append-subagent-system-prompt` / `--append-subagent-system-prompt-file`。`--system-prompt` 只出现在 `--agent <name>` 相关语境（文档把它和 `CLAUDE.md` / `omitClaudeMd` 并列为 main-session agent 的相关项，未说明是整段替换还是追加）。**「替换身份段」在 Claude Code 里不是公开能力**。

### 2.7 `[未找到]` 清单

- `[未找到]` permission mode 的定义源码（仓库不含 agent 实现，只有 CHANGELOG/feed.xml/文档）。
- `[未找到]` `~/.claude/settings.json` 的 JSON schema 文件本体（文档引用 `https://json.schemastore.org/claude-code-settings.json`，我没有读该远程 schema）。
- `[未找到]` 「profile」概念（Claude Code 用词是 permission mode / output style（已弃用）/ subagent / plugin / mod）。
- `[未找到]` 会话记录里 permission mode 的具体存储字段名（文档只说明 resume 会恢复它）。
- `[片段]` 从 `feed.xml`（release notes）里能读到零碎实现事实，如 `Fixed subagent definitions with permissionMode: auto entering auto mode when auto mode is unavailable (disabled by settings, circuit breaker, or a model that doesn't support it)` —— **auto 模式有三个不可用原因**（设置禁用、熔断器、模型不支持）；`Fixed a skill's or slash command's allowed-tools rule coming back in a later turn when you leave auto mode or plan mode partway through that turn` —— **中途退出模式时「临时丢弃的 allow 规则」曾在下一轮复活，是修过的 bug**（正好印证 §2.2 那条恢复义务有多容易写错）。

---

## 3. google-gemini/gemini-cli

### 3.1 定义载体：**四件互不相干的东西**，其中只有一件是「模式」

这是 gemini-cli 最需要注意的一点——它的仓库里同时存在四种叫 profile/mode 的东西，**语义完全不同，不要混**：

| 名称 | 是什么 | 载体 | 证据 |
| --- | --- | --- | --- |
| **ApprovalMode** | 真正的运行模式（4 档） | TS `enum`（代码内置） | `[读源码]` `packages/core/src/policy/types.ts` |
| **模式策略 TOML** | 每档模式对应的工具规则集 | `packages/core/src/policy/policies/*.toml`（**内置 .toml 资源文件**） | `[读源码]` `plan.toml` / `sandbox-default.toml` |
| **ContextProfile** | 上下文管理流水线预设（**不是运行模式**） | TS 对象（代码内置表） | `[读源码]` `packages/core/src/context/config/profiles.ts` |
| **`.gemini/agents/*.md`** | 子代理定义 | Markdown + YAML frontmatter | `[片段]`+`[文档]` `docs/core/subagents.md`、`docs/core/remote-agents.md` |
| **approval mode 的默认值** | 启动进哪一档 | `~/.gemini/settings.json` / `.gemini/settings.json` | `[读源码]` `docs/cli/settings.md` |

**(a) `ApprovalMode` 枚举** `[读源码]` `packages/core/src/policy/types.ts`：

```ts
export enum ApprovalMode { DEFAULT = 'default', AUTO_EDIT = 'autoEdit', YOLO = 'yolo', PLAN = 'plan' }

/** The order of permissiveness for approval modes.
 * Tools allowed in a less permissive mode should also be allowed in more permissive modes. */
export const MODES_BY_PERMISSIVENESS = [ApprovalMode.PLAN, ApprovalMode.DEFAULT, ApprovalMode.AUTO_EDIT, ApprovalMode.YOLO];
```

→ **有一条显式的「宽松度全序」**，并把它写成不变式（宽松档必须覆盖严格档允许的工具）。同一文件还固化了优先级常量与分层规则：`PRIORITY_SUBAGENT_TOOL = 1.03`（注释说明它恰好等效 Tier1 priority 30，因此会被 Plan Mode 的 40 挡住）、`PRIORITY_YOLO_ALLOW_ALL = 998`（注释：`Matches the raw priority used in yolo.toml`）、`ALWAYS_ALLOW_PRIORITY_FRACTION = 950`。**跨文件（TS 常量 ↔ TOML 规则）的数值耦合用注释钉住**——这是漂移高发点，他们选择注释而不是单一来源，值得警惕。

**(b) 每档模式的**行为**写在内置 .toml 里** `[读源码]` `packages/core/src/policy/policies/plan.toml`（完整读了）。这是本次调研里**最接近「模式即声明式数据」的实现**：

```toml
# Priority bands (tiers):
# - Default policies (TOML): 1 + priority/1000
# - Extension policies (TOML): 2 + priority/1000
# - Workspace policies (TOML): 3 + priority/1000
# - User policies (TOML): 4 + priority/1000
# - Admin policies (TOML): 5 + priority/1000
```

规则条目本身（逐字摘录，注意 `modes = ["plan"]` 是**规则级匹配条件**）：

```toml
[[rule]] toolName = "enter_plan_mode" decision = "deny" priority = 70 modes = ["plan"]
         denyMessage = "You are already in Plan Mode."

[[rule]] toolName = "*" decision = "deny" priority = 40 modes = ["plan"]
         denyMessage = "You are in Plan Mode with access to read-only tools. Execution of scripts (including those from skills) is blocked."

[[rule]] toolName = "*" mcpName = "*" toolAnnotations = { readOnlyHint = true } decision = "ask_user"
         priority = 50 modes = ["plan"] interactive = true

[[rule]] toolName = "invoke_agent" argsPattern = "\"agent_name\":\\s*\"(codebase_investigator|cli_help)\""
         decision = "allow" priority = 50 modes = ["plan"]

[[rule]] toolName = ["write_file", "replace"] decision = "deny" priority = 65 modes = ["plan"]
         denyMessage = "You are in Plan Mode and cannot modify source code. You may ONLY use write_file or replace to save plans to the designated plans directory as .md files."
```

三条可直接借鉴的实现事实：

1. **模式本身可以是一个工具**：`enter_plan_mode` / `exit_plan_mode` 是注册工具，且它们自己也在策略管辖内（`enter_plan_mode` 在 plan 下 deny、在非交互下 allow、交互下 ask_user）。→ 模式切换有「模型自助切换」路径，而不止用户按快捷键。
2. **read-only 判定靠工具注解**（`toolAnnotations = { readOnlyHint = true }`）而非硬编码工具名白名单。
3. **plan 模式下的写例外用 10 条正则穷举路径形式**（绝对/相对/带 sessionId/不带/`./`前缀/plans 子目录/裸文件名），并在注释里说明设计意图：`This rule employs split, traversal-safe, and ReDoS-safe patterns to provide defense-in-depth`。每条前缀 `\x00"file_path":"...` ——**用 NUL 界定 JSON 边界**防跨字段伪造。第 7 条 `Clean relative filename (no directories, e.g. plan.md)` 允许裸 `plan.md`，这实际上比「限定 plans 目录」弱很多，是有意的取舍。

`[读源码]` `packages/core/src/policy/policies/sandbox-default.toml` 全文只有 15 行，是**另一种「模式」的形状**（沙箱能力矩阵）：

```toml
[modes.plan]
network = false
readonly = true
approvedTools = []
allowOverrides = true

[modes.default]
network = false
readonly = false
approvedTools = ['cat','ls','grep','head','tail','less','Get-Content','dir','type','findstr','Get-ChildItem','echo']
allowOverrides = true

[modes.accepting_edits]
network = false
readonly = false
approvedTools = ['sed','grep','awk','perl','cat','echo','Add-Content','Set-Content']
allowOverrides = true
```

注意：**这里的 mode 名 (`accepting_edits`) 与 `ApprovalMode` 枚举 (`autoEdit`) 不同名，且 plan 模式在枚举里有、在这里也在，但 `yolo` 不在这个文件里**（yolo 有独立的 `yolo.toml`）。→ 两份「模式」表不同步，靠代码里的映射函数桥接（我看到 `approvalModeUtils.ts` 有 `checkExhaustive(mode)` 兜底，说明枚举是穷举检查的）。`[片段]` `sandboxPolicyManager.ts` 存在但我未读，不能断言它如何合并这两份。

`PolicyRule` 接口 `[读源码]` 是模式可控维度的权威定义：`toolName`(`'*'` 通配) `subagent` `mcpName` `argsPattern: RegExp` `toolAnnotations` `decision` `priority` **`modes?: ApprovalMode[]`** `interactive?: boolean` `allowRedirection` `source?: string`（注释：`e.g. "my-policies.toml", "Settings (MCP Trusted)"` —— **规则自带来源标签**）`denyMessage?`。后两个字段 `denyMessage` 会**回给模型**，注释写明 `This message will be returned to the model/user`。

### 3.2 一个 mode 能控制的维度（含模型选择）

`[读源码]` `docs/cli/settings.md`（完整）：

| 维度 | 设置项 | 备注 |
| --- | --- | --- |
| 审批基线 | `general.defaultApprovalMode` | `'default'`/`'auto_edit'`/`'plan'`；**`yolo` 只能命令行** |
| plan 开关 | `general.plan.enabled` | 默认 true |
| plan 产物目录 | `general.plan.directory` | `A custom directory requires a policy to allow write access in Plan Mode.`（**目录与策略互锁**） |
| **plan 换模型** | `general.plan.modelRouting` | 默认 true：`Uses Pro for the planning phase and Flash for the implementation phase.` |
| 关闭 yolo | `security.disableYoloMode` | `Disable YOLO mode, even if enabled by a flag.` |
| 关闭 always-allow | `security.disableAlwaysAllow` | |
| 工具级沙箱 | `security.toolSandboxing` | 注释强调：`Isolates individual tools instead of the entire CLI process.` |
| 会话内切换 | `[读源码]` `packages/cli/src/ui/hooks/useApprovalModeIndicator.ts` `[片段]` | `case ApprovalMode.YOLO: nextApprovalMode = ApprovalMode.AUTO_EDIT;`（循环序在 hook 里） |
| 工具集 | `tools.core` / `tools.exclude` / `tools.allowed` / `tools.confirmationRequired`（`[读源码]` `PolicySettings`） | 注意 `tools.exclude` 与 `--exclude-tools` 是 **4.4 优先级的临时封锁**（`Command line flag --exclude-tools (explicit temporary blocks)`） |
| LLM 动态策略 | `security.enableConseca` | `uses an LLM to dynamically generate and enforce security policies for tool use based on your prompt` + `conseca.toml` 声明 checker |

`[片段]` 模式还反向影响**子代理的工具描述**与**模型路由**：
- `packages/core/src/agents/generalist-agent.ts`：`if (context.config.getApprovalMode() === ApprovalMode.PLAN) { return \`${baseDescription}large-scale investigation and batch planning across multiple files.\` }` → **模式改变子代理描述文本**（模型能看到的工具说明随模式变）。
- `packages/core/src/routing/strategies/approvalModeStrategy.ts`：`A strategy that routes based on the current ApprovalMode and plan status.` → 模式参与模型路由决策。

**`[未找到]`**：ApprovalMode 不能改 system prompt 文本本体，只能**切换注入哪一段**（见 §3.5）。

### 3.3 会话级 vs 每轮：**运行期全局可变，且会「自动升档」**

`[读源码]` `packages/core/src/tools/enter-plan-mode.ts` 的 `execute()`：

```ts
this.config.setApprovalMode(ApprovalMode.PLAN);
// 保证 plans 目录存在（沙箱环境下必须先于 host 侧存在才能 bind）
const plansDir = this.config.storage.getPlansDir();
if (!fs.existsSync(plansDir)) { try { fs.mkdirSync(plansDir, { recursive: true }); } catch (e) { debugLogger.error(...) } }
```

→ 模式存在 **`Config` 对象的内存字段**里（`config.setApprovalMode` / `config.getApprovalMode`），不是写进会话记录。`[片段]` `packages/core/src/scheduler/policy.ts` 有一条**自动升档**：

```ts
if (isAutoEditTransition(tool, outcome)) {
  context.config.setApprovalMode(ApprovalMode.AUTO_EDIT);
}
```

—— 用户在某次确认里做的选择会**改的是全局模式**，而不是仅本次工具调用。这是「模式作为内存全局态」的典型代价。

`[片段]` `packages/cli/src/ui/commands/planCommand.ts` 里有 `const previousApprovalMode = config.getApprovalMode(); config.setApprovalMode(ApprovalMode.PLAN);` —— **切之前先存旧值**（`/plan` 命令需要知道从哪来）。

`[片段]` **每个工具调用会记录当时的模式**（这是会话级的唯一痕迹）：`packages/core/src/utils/tool-visibility.ts`：

```ts
/** The approval mode active when the tool was called. */
approvalMode?: ApprovalMode;
```

`packages/core/src/scheduler/types.ts`：`approvalMode?: ApprovalMode`（同一注释语义）；`state-manager.ts` 在把 call 转成展示数据时带上 `approvalMode: call.approvalMode`；`historyUtils.ts` / `toolMapping.ts` 一路透传。→ **渲染层需要知道某个工具卡是在哪档模式下执行的**（不同档的展示不同），所以模式是**逐调用快照**，而非只读会话级全局。

`[读源码]` `packages/core/src/utils/approvalModeUtils.ts` 全文（`getApprovalModeDescription` 用 `checkExhaustive` 兜底 + `getPlanModeExitMessage(newMode, isManual)`）：

```ts
const prefix = isManual ? 'User has manually exited Plan Mode.' : 'Plan approved.';
return `${prefix} Switching to ${description}.`;
```

→ **退出 plan 模式有两条来源（用户手动 / 计划被批准），并且必须把来源写进给模型的消息**。模式变化要在 transcript 里留下「为什么变」的语句。

`[片段]` 需要重启的才叫锁定：`docs/reference/configuration.md` 对 `experimental.generalistProfile` 明确标 `Requires restart: Yes`（`settings.md` 自动表里也有 `Requires restart` 列，`advanced.autoConfigureMemory` 同样标 Yes）。

### 3.4 互斥/禁用逻辑：有，四条

`[读源码]`（`docs/cli/settings.md` 全文）+ `[片段]`：

1. **YOLO 只能命令行**：`YOLO mode (auto-approve all actions) can only be enabled via command line (--yolo or --approval-mode=yolo).` → 最宽的那一档**故意不给配置文件入口**。
2. **管理员旗标能压过命令行**：`security.disableYoloMode` = `Disable YOLO mode, even if enabled by a flag.`
3. **某个设置存在会让另一层设置被忽略**：`advanced.autoConfigureMemory` = `Note: Because memory is allocated during the initial process boot, this setting is only read from the global user settings file and ignores workspace-level overrides.` → **工作区级覆盖对这项无效**（理由是实现限制，不是安全策略，但效果正是问题里问的那种互斥）。
4. **目录与策略互锁**：`general.plan.directory` = `A custom directory requires a policy to allow write access in Plan Mode.`
5. **文件夹信任**：`security.folderTrust.enabled`（默认 true）`[文档]`；配合 `PolicyEngineConfig.isTrustedFolder?: () => boolean`（`[读源码]` types.ts）与 `PolicyRule` 匹配时的信任判定。`[文档]` `settings.md` 里 `--add-dir` / `hasTrustDialogAccepted`（存 `~/.claude.json`… 不，那是 claude；gemini 侧我只在 `[文档]` sub-agents 语境看到 trust），保守表述：**项目级 agents 目录的加载与 folder trust 关联**，这一点我只在 `[片段]` 看到，未逐字确认，列为存疑。

**关于「项目配置存在时禁用模式选择」**：`[未找到]` gemini-cli 有此逻辑。它的互斥都是**单键级别**（上面 5 条），没有「workspace 配置存在 → 禁止选模式」。工作区覆盖用户设置是默认行为（`docs/cli/settings.md` 顶部 `> [!IMPORTANT] Workspace settings override user settings.`），方向与 claude-code 相反——**gemini 让工作区赢，claude 拒绝让工作区把模式放宽**。这个分歧本身就是对本仓最有信息量的对照。

### 3.5 prompt 片段：按模式**换整个 section 集**，且能整段替换基底

`[读源码]` `packages/core/src/prompts/promptProvider.ts` 全文。`getCoreSystemPrompt()` 关键逻辑：

```ts
const approvalMode = context.config.getApprovalMode?.() ?? ApprovalMode.DEFAULT;
const isPlanMode  = approvalMode === ApprovalMode.PLAN;
const isYoloMode  = approvalMode === ApprovalMode.YOLO;
```

**(i) 基底可被外部文件整体替换**（优先级最高，替换后**跳过整套标准组装**）：

```ts
if (systemMdResolution.value && !systemMdResolution.isDisabled) {
  basePrompt = fs.readFileSync(systemMdPath, 'utf8');   // GEMINI_SYSTEM_MD 指向的文件
  basePrompt = applySubstitutions(basePrompt, context.config, skillsPrompt, isModernModel);
} else { /* Standard Composition：一堆 withSection */ }
```

`[片段]` `resolvePathFromEnv` 返回 `{value, isDisabled, isSwitch}`：`isSwitch`（环境变量给的是开/关而非路径）时用默认路径 `.gemini/system.md`，否则把变量值当路径；文件不存在**直接 throw** `missing system prompt file '<path>'`。另有 `GEMINI_WRITE_SYSTEM_MD` 把组装结果**写回文件**（`maybeWriteSystemMd`），便于人看/改。

**(ii) 标准组装用「分段 + 守卫」，模式就是守卫条件**：

```ts
primaryWorkflows: this.withSection('primaryWorkflows', () => ({...}), /*guard=*/ !isPlanMode),
planningWorkflow: this.withSection('planningWorkflow', () => ({...}), /*guard=*/  isPlanMode),
interactiveYoloMode: this.withSection('interactiveYoloMode', () => true, isYoloMode && interactiveMode),
```

私有方法：`withSection(key, factory, guard = true) { return guard && isSectionEnabled(key) ? factory() : undefined }` —— **双重门**：模式守卫 ∧ `isSectionEnabled(key)`（另一个全局开关，注释未展开，我只在 `[片段]` 看到 `utils.js` 导出它）。

→ **`primaryWorkflows`（含主工作流）在 plan 模式被整段撤下，换成 `planningWorkflow`。这是「按模式换段」，不是「按模式加段」。**

**(iii) plan 模式会把当前工具全集注入 prompt**（让模型知道有哪些工具，尽管大部分会被 deny）：

```ts
if (isPlanMode) {
  const allTools = context.toolRegistry.getAllTools();
  planModeToolsList = allTools.map((t) => t instanceof DiscoveredMCPTool
      ? `  <tool>\`${t.name}\` (${t.serverName})</tool>` : `  <tool>\`${t.name}\`</tool>`).join('\n');
}
```

`planningWorkflow` 段接收 `{interactive, planModeToolsList, plansDir, approvedPlanPath}`。**`approvedPlanPath` 是另一个函数 `getApprovedPlanPath()` 读的**（同时喂给 `primaryWorkflows.approvedPlan` 与 `getCompressionPrompt(approvedPlanPath)`）→ **「已批准的计划路径」是一个跨阶段状态，压缩提示词也用它**。

**(iv) 追加发生在最外层**：`renderFinalShell(basePrompt, userMemory, contextFilenames)` —— GEMINI.md 记忆是在**基底组装完之后**再包一层 shell 追加的；`[片段]` `snippets.ts` 里 `renderFinalShell` 的形态（legacy 版）是 `\n---\n\n<loaded_context>...</loaded_context>`。另有末尾追加 `[Active Topic: ...]`（`withSection` 之外直接字符串拼接），并对换行做 `replace(/\n{3,}/g, '\n\n')` 归一，对 topic 做 `.replace(/\n/g,' ').replace(/\]/g,'')` **净化防 prompt 注入**（注释：`Sanitize path to prevent prompt injection` 也出现在 `trackerDir`）。

**(v) 模式还改变片段渲染版本**：`const isModernModel = supportsModernFeatures(desiredModel); const activeSnippets = isModernModel ? snippets : legacySnippets;` —— **模型代际决定用哪一套 prompt 片段模块**（两份完整文件 `snippets.ts` / `snippets.legacy.ts`）。这是「按维度分文件维护 prompt」的做法，代价是两份都要维护（本仓只有一份 md，值得参考其「双份是负担」）。

### 3.6 ContextProfile：名字叫 profile，实际是**上下文流水线预设**

`[读源码]` `packages/core/src/context/config/profiles.ts` 全文 + `[片段]` `packages/core/src/index.ts`：

```ts
export interface ContextProfile {
  name: string;
  config: ContextManagementConfig;                 // budget / gcStrategy / processorOptions
  buildPipelines: (env, config?) => PipelineDef[];
  buildAsyncPipelines: (env, config?) => AsyncPipelineDef[];
  sentinels?: { continuation?: string; lostToolResponse?: string };
}
export const generalistProfile: ContextProfile = { name: 'Generalist (Default)', config: {budget:{retainedTokens:65000,maxTokens:150000,coalescingThresholdTokens:5000}}, ... }
export const stressTestProfile: ContextProfile = { name: 'Stress Test', config: {budget:{retainedTokens:1500,maxTokens:5000}, processorOptions:{...}}, buildPipelines: generalistProfile.buildPipelines, ... }
export const powerUserProfile: ContextProfile = { name: 'Power User (Experimental)', config:{..., gcStrategy:'incremental'}, /* 四段流水线 retained→normalized→archived→backstop */ }
```

三条设计观察：
- **preset = 数据 + 构造函数**，不是纯数据：`buildPipelines` 是函数，接收 `env` 才能生成；`stressTestProfile` 靠**复用** `generalistProfile.buildPipelines` + 更小的 `config` 来实现「同一架构、更激进阈值」——`resolveProcessorOptions(config, id, defaultOptions)` 用 sidecar JSON 覆盖每个处理器选项。→ **一份代码 + 多份阈值 = 多个 profile**，这是 profile 系统里最省的实现形态。
- `sentinels.continuation = '[Continuing from previous AI thoughts...]'` / `lostToolResponse = 'The tool execution result was lost due to context management truncation.'` —— **profile 自带「被截断时给模型看的占位语文案」**。与本仓 §1.5 里 codex 的 `Additional permission paths/globs are omitted...` 是同一类设计：截断要显式告知模型。
- `[片段]` `configLoader.ts` 用 `SidecarLoader` 把外部 JSON 经 `SchemaValidator`（按 `type` 判别式 `oneOf`）校验后才喂进 `resolveProcessorOptions`；注释专门解释为什么这里的 `as T` 泛型转换是安全的。**外部可覆盖的 preset 必须带运行时 schema 校验**，否则 `unsafe cast` 就是任意代码入口。
- `[片段]` `packages/cli/src/config/config.ts`：`else if (settings.experimental?.generalistProfile || settings.experimental?.contextManagement) { profileSelector = 'generalistProfile'; }` —— 选择器是**从布尔设置推出来的字符串**，不是用户能填的 profile 名。也就是说 **ContextProfile 不可由用户新增**（内置 TS 表），只有其阈值可通过 sidecar JSON 覆盖。
- `[片段]` `packages/core/src/index.ts` 同时导出 `generalistProfile as legacyGeneralistProfile`（旧的 `context/profiles.ts`，类型是 `ContextManagementConfig`）与新的 `context/config/profiles.ts` —— **同名 profile 有两代实现并存且都导出**。这是个应当引以为戒的命名冲突（本仓 `docs/` 与 `.coder/memory/` 的「同名事实只留一处」规则正是防这个）。

`[未找到]`：gemini-cli 没有「用户自定义 profile 文件」的入口（无 profile 目录/无 `--profile`）。`[未找到]`：没有 persona/agent preset 的 marketplace 概念。

---

## 4. earendil-works/pi

**存在性确认**：`earendil-works/pi` 仓库存在（TS monorepo，`packages/{agent,ai,chord,coding-agent,codemode,durable,env,evals,mcp,protocol,server,telemetry,tui}`）。本仓 `.pi/system.md` / `.pi/system_append.md` 兼容路径所对应的上游就是这个仓库；**注意**上游用的是 `.pi/SYSTEM.md` 与 `.pi/APPEND_SYSTEM.md`（大写，见 §4.1），与本仓 `.pi/system.md`/`system_append.md` **文件名不同**，因此本仓的 `.pi` 兼容层是**自创约定，不是与上游文件互通**。工作区实测：`D:/MyFiles/workspace/rust/coder/.pi/` 目前只有一个 `goal.md`。

### 4.1 定义载体：Markdown 文件 + CLI 旗标 + 扩展 API，**没有 profile 概念**

`[片段]`+`[文档]` `packages/coding-agent/docs/configuration.md`（agent 目录表，逐字）：

```
| <agent-dir>/SYSTEM.md         | Replaces Pi's default system prompt. |
| <agent-dir>/APPEND_SYSTEM.md  | Adds instructions to Pi's system prompt. |
| <agent-dir>/AGENTS.override.md, AGENTS.md, AGENTS.MD, CLAUDE.md, or CLAUDE.MD | User instructions applied across working directories. |
```

`[片段]` `packages/coding-agent/src/core/resource-loader.ts` 的 `discoverSystemPromptFile()`：

```ts
const projectPath = join(this.cwd, CONFIG_DIR_NAME, "SYSTEM.md");
if (this.settingsManager.isProjectTrusted() && existsSync(projectPath)) { ... }
const globalPath = join(this.agentDir, "SYSTEM.md");
if (existsSync(globalPath)) { ... }
```

→ **项目级 SYSTEM.md 需要项目被信任才生效；全局的无条件生效**。这就是「工作区配置存在时的互斥」——但不是「禁用模式选择」，而是**按 trust 门决定要不要采纳工作区里的身份替换**。

`[片段]` `packages/coding-agent/src/core/trust-manager.ts` 把 `SYSTEM.md`、`APPEND_SYSTEM.md` 与 `extensions`/`skills`/`prompts`/`themes` 一起列进受信任门控的资源名数组（`TRUSTED_*` 常量列表的一部分）。`[片段]` `packages/coding-agent/docs/security.md` 也把这些列在受 trust 影响的资源清单里。

`[未找到]` **pi 没有 profile / preset 概念**：我在 `packages/coding-agent/docs/` 与全仓 code search 里搜 `preset`、`profile`（排除 AWS `AWS_PROFILE`、`nix profile`）均无对应实现。

**`packages/coding-agent/src/modes/` 目录里的 "mode" 是另一件事**：`[读源码]` 该目录内容 = `index.ts`(571B) / `print-mode.ts`(5028B) / `json-event.ts` / `interactive/` / `rpc/`。→ **是运行/输出形态（TUI 交互、`-p` 打印、RPC），不是行为预设**。回答「pi 有没有 mode 概念」时的准确表述：**有 `modes` 这个词，但它指的是 I/O 传输形态（interactive / print / rpc），与 approval/sandbox 无关**。

`[未找到]`：pi 没有 approval/sandbox 模式（我在这次调研里没有读到它的权限模式体系；`project-trust.ts` / `trust-manager.ts` 只做「是否信任该项目并据此加载资源」，不构成本问的 approval mode。若要坐实这条，需要单独一轮调研，我如实标注为未查）。

### 4.2 system prompt 的分段组装：`[读源码]`（全文读了 `src/core/system-prompt.ts`）

这是本次调研里对本仓**最可读、也最可对照**的实现，因为它与本仓 `agent/mod.rs::build_system_prompt` 做的是同一件事。

**(a) 输入面（`BuildSystemPromptOptions`）字段与注释逐字**：

```ts
customPrompt?: string;        /** Custom system prompt (replaces the default prefix). */
forceSystemPrompt?: string;   /** Exact full prompt replacement set by a before_agent_start handler. */
selectedTools?: string[];     /** Tools to include in prompt. Default: [read, bash, edit, write]. */
hiddenTools?: string[];       /** Selected tools whose declarations requests leave out ...
                              /**  They are reachable only through another tool, so the tool list and rules leave them out too. */
toolSnippets?: Record<string,string>;    /** Optional one-line tool snippets keyed by tool name. */
toolGuidelines?: Record<string,string[]>;/** Guideline bullets contributed by each tool, keyed by tool name. */
promptGuidelines?: string[];             /** Additional guideline bullets appended to the default system prompt rules. */
appendSystemPrompt?: string;             /** Text appended from user configuration before project context, skills, and cwd. */
sections?: Record<string,string>;        /** Additional XML-wrapped prompt sections keyed by tag name. */
cwd: string;  contextFiles?: {path,content}[];  skills?: Skill[];
```

`normalizeBuildSystemPromptOptions()` 把可选项补成「集合完备」的形状（数组拷贝、Record 浅拷贝、默认工具集）——**扩展拿到的是可安全 mutate 的完整对象**。

**(b) 段序与标签**（`buildSystemPromptSections`）：

```ts
const sections: SystemPromptSections = { preamble: promptSections.preamble };   // preamble 排第一且**无标签**
for (const [name, content] of Object.entries(promptSections)) {
  if (name !== "preamble") sections[name] = `<${name}>\n${content}\n</${name}>`;  // 其余全部按同名标签包裹
}
```

段名固定为：`preamble` → `tools` → `rules` → `docs` → `addendum`（appendSystemPrompt）→ `project_context` → `skills` → `cwd`，之后是 `customSections`。段名校验：

```ts
const SYSTEM_PROMPT_SECTION_NAME = /^[a-z][a-z0-9_-]*$/;
if (!SYSTEM_PROMPT_SECTION_NAME.test(name) || name === "preamble") throw new Error(`Invalid system prompt section name: ${name}`);
```

→ **扩展可以注入任意新段，但不能覆盖 preamble，也不能用非法段名**。同时注意：**其它内置段是**可以**被 customSections 覆盖的**（循环在最后：`for (const [name, content] of Object.entries(customSections)) if (content) promptSections[name] = content;` —— 后写覆盖）。也就是 `rules`/`docs`/`cwd` 这类内置段**可被扩展整段替换**，只有身份段（preamble）享有「不许被 customSection 顶掉」的保护。对本仓的直接对照：**本仓的「核心指令」「工程事实」等价物在 pi 里没有保护**。

**(c) `customPrompt` 的真实语义 —— 本条是 pi 部分最重要的发现**：

```ts
if (customPrompt) {
    promptSections.preamble = customPrompt;
} else {
    promptSections.preamble = "You are an expert coding assistant operating inside pi, a coding agent harness. ...";
    promptSections.tools  = `${tools}\n\nIn addition to the tools above, ...`;
    promptSections.rules  = buildRules(declaredTools, toolGuidelines, promptGuidelines);
    promptSections.docs   = `Pi documentation (read only when the user asks about pi itself, ...)`;
}
```

→ **`customPrompt` 不是「替换身份那一句」，它是「跳过 tools / rules / docs 三段」**。也就是说：用户想换一个人格，会连带**失去工具清单、工具行为准则、文档指引**。注释 `(replaces the default prefix)` 里的 prefix 与代码里的「整个默认分支」其实不一致，注释弱于实现。

对照本仓：本仓把「身份段」与「核心指令 / 工程事实」分成三个可独立来源的段，正是 pi 这个设计**没做到的隔离**。这条应记入本仓记忆（见 §5 建议 1）。

**(d) 工具「启用」与「可见」解耦**：

```ts
const declaredTools = selectedTools.filter((name) => !hiddenTools.includes(name));
const visibleTools = declaredTools.filter((name) => !!toolSnippets[name]);
const tools = visibleTools.length > 0 ? visibleTools.map((name) => `- ${name}: ${toolSnippets[name]}`).join("\n") : "(none)";
```

→ 三层：`selectedTools`（逻辑启用）− `hiddenTools`（可达但不在请求声明里）− 无 snippet（在 prompt 里不可见）。空集时**显式写 `(none)`** 而不是省略。

`hiddenTools` 的注释解释了为什么要分：`They are reachable only through another tool` —— 例如 `read` 被藏起来但 `bash` 能读文件。于是 skills 段的注入逻辑特意区分：

```ts
const readers = ["read", "bash"] as const;
const skillFileReadTool = readers.find((tool) => declaredTools.includes(tool))
    ?? (readers.some((tool) => selectedTools.includes(tool)) ? "indirect" : undefined);
if (skillFileReadTool && skills.length > 0) { ... }
```

配套注释：`A hidden reader is still reachable through another tool, so skills stay but the hint names no tool.` → **能力依赖检查有三态**（有 read / 只有隐藏的 read / 完全没有），第三态整段不注入。这是比本仓「技能清单无条件注入」更细的判定。

**(e) `rules` 段是按实际工具生成的**：

```ts
if ((hasBash || hasPowerShell) && !hasGrep && !hasFind && !hasLs) {
  ... addRule("Use bash or PowerShell for file operations like listing, searching, and finding files") // 三选一按实际组合
}
for (const name of selectedTools) for (const rule of toolGuidelines[name] ?? []) addRule(rule);
for (const rule of promptGuidelines) addRule(rule);
addRule("Be concise in your responses"); addRule("Show file paths clearly when working with files");
```

`addRule` 用 `Set` 去重 + `trim()` 归一。→ **prompt 里的准则是「工具集差集」推出的结论，不是硬编码清单**。

**(f) 两种替换强度**（`buildSystemPromptState`）：

```ts
if (input.forceSystemPrompt !== undefined) return { content: input.forceSystemPrompt };  // **无 sections**
return { content: "", sections: buildSystemPromptSections(input) };                        // **无 content**
```

注释：`A forced prompt is opaque and lives in content with no sections; otherwise content is empty and the structured sections carry the prompt.`

→ **两段互斥，且强替换那条在会话记录里退化为不可寻址的整块文本**。这是「preset 切换粒度」的代价被写进类型的例子。

**(g) 段级 diff，让中途修改变成补丁**：

```ts
export function diffSystemPromptSections(previous: Record<string,string|null>, current: SystemPromptSections) {
  const patch = {};
  for (const [name, text] of Object.entries(current)) if (previous[name] !== text) patch[name] = text;
  for (const name of Object.keys(previous)) if (current[name] === undefined) patch[name] = null;
  return Object.keys(patch).length > 0 ? patch : undefined;
}
```

→ **`null` = 删除该段**；未变段不进 patch。配合 `getSystemMessageText({role:"system", ...state, timestamp: 0})`（`buildSystemPrompt` 用它把 state 渲染成「和 transcript 回放一模一样」的文本，注释：`rendered exactly as the transcript's system message replays it`）。`timestamp: 0` 是为了**渲染文本时不带时间戳**（与本仓「system 段不得含时间词，否则击穿 KV cache 前缀」同一动机，只不过 pi 用 0 哨兵实现）。

### 4.3 会话级 vs 每轮：运行期可切，且有「本轮 override，尚未发给模型」的中间态

`[片段]` `packages/coding-agent/src/core/agent-session.ts`：

```ts
/** Current effective system prompt, including changes not yet sent to the model. */
get systemPrompt(): string { return buildSystemPrompt(this._runSystemPromptOptions ?? this._baseSystemPromptOptions); }
```

→ `_runSystemPromptOptions`（本轮覆盖）`??` `_baseSystemPromptOptions`（会话基线）。**内存态的两级：基线 + 本轮覆盖**，并且 getter 明确承认「包含尚未送达模型的改动」——即**会话记录与内存可以不一致，且这是被当作正常状态建模的**。

同一 getter 的构造点 `[片段]`：`{ cwd, skills: loadedSkills, contextFiles: loadedContextFiles, customPrompt: loaderSystemPrompt, appendSystemPrompt, selectedTools: validToolNames, hiddenTools: [...this._hiddenDeclarations] }` —— **`customPrompt` 的来源就是 resource-loader 的 `SYSTEM.md`**（变量名 `loaderSystemPrompt` 直接对上 §4.1 的 `discoverSystemPromptFile`）。

`[片段]` `packages/coding-agent/src/core/extensions/runner.ts`：

```ts
const currentOptions = normalizeBuildSystemPromptOptions(systemPromptOptions);
const renderCurrentSystemPrompt = (): string => buildSystemPrompt(currentOptions);
```

→ 扩展事件（`before_agent_start`）拿到的是**可变 options + 一个惰性渲染函数**，因此扩展可以改完再渲染看效果，而不是改一个字符串常量。

`[片段]` `test/system-prompt-updates.test.ts` 有一条明确的行为断言：`keeps the preamble untagged and replaces it like any section` + `expect(diffSystemPromptSections(previous, current)).toEqual({ preamble: "You are B." })` —— **preamble 变化也走段级替换，与其他段一视同仁**。

`[片段]` 另一条测试断言扩展链：`runner.emitBeforeAgentStart("hello", undefined, { cwd: tempDir, customPrompt: "base" })`。

`[片段]` `packages/coding-agent/src/experimental/durable/prompt.ts` 复用同一构造器：`import { buildSystemPromptSections } from "../../core/system-prompt.ts"` + 各工具的 `xxxToolSystemPromptContribution`（`bashToolSystemPromptContribution` / `editTool...` / `readTool...`）+ `loadSkills` + `loadProjectContextFiles`。→ **工具自带自己的 prompt 片段贡献（工具与 prompt 的耦合留在工具模块里）**，与本仓「工具专属规则下沉到 `ToolDef.description`」是同一取向，只是 pi 用的是显式 contribution 导出。

### 4.4 互斥逻辑：**有，一条**

`[片段]` `resource-loader.ts` 的 `this.settingsManager.isProjectTrusted() && existsSync(projectPath)` —— **项目未信任时，项目级 `SYSTEM.md` 不采纳**（但全局仍采纳）。

`[片段]` `docs/security.md` 的受控资源清单包含 `.pi/settings.json`、`.pi/mcp.json`、`.pi/extensions|skills|prompts|themes`、`.pi/SYSTEM.md`、`.pi/APPEND_SYSTEM.md`、`.agents/skills`，并写明 `A bare .pi directory does not require project trust.` —— **空目录不触发信任提示**（避免「只有个空 .pi 也要问我一次」）。

`[未找到]`：pi 没有「工作区配置存在 → 禁用某种模式选择」的互斥。

### 4.5 替换还是追加：**两条通道，语义严格区分**

| 通道 | 语义 | 落点 |
| --- | --- | --- |
| `SYSTEM.md` / `customPrompt` | **替换** `preamble`，并连带移除 `tools`/`rules`/`docs` | `<agent-dir>/SYSTEM.md`、`<cwd>/.pi/SYSTEM.md`（需 trust） |
| `APPEND_SYSTEM.md` / `appendSystemPrompt` | **追加**为 `addendum` 段，位置在 `project_context`/`skills`/`cwd` **之前** | 同名文件 + `--append-system-prompt` |
| `forceSystemPrompt` | **整块替换**（不留 sections） | 扩展在 `before_agent_start` 里设置 |
| `sections`（扩展注入） | 追加**或**覆盖同名的非 preamble 段 | 扩展 API |

`[片段]` `examples/sdk/03-custom-prompt.ts` 的注释直接指出一个坑：

```ts
systemPromptOverride: () => `You are a helpful assistant that speaks like a pirate. ...`,
// Needed to avoid DefaultResourceLoader appending APPEND_SYSTEM.md from ~/.pi/agent or <cwd>/.pi.
appendSystemPromptOverride: () => [],
```

→ **要真正拿到「纯净的自定义 prompt」，必须同时把两个来源都覆盖掉**：SDK 侧设 `systemPromptOverride` 不够，还得清掉 `APPEND_SYSTEM.md`。也就是说 pi 的追加通道会**污染**替换通道的效果。这正是本仓 `identity.rs` 三级回退（`.coder/system.md` → `.pi/system.md` → 全局）需要留心的形态：多来源叠加时，「覆盖」必须说明覆盖了谁、还留着谁。

`[片段]` `test/resource-loader.test.ts` 有一条相关断言：`does not expose literal append system prompt text as a source` —— 字面量传入的 append prompt 不算「文件来源」，因此不会出现在 UI 的「已加载资源」列表里。→ **来源可追溯性有明确边界**：SDK 硬塞的文本不进「配置文件」清单。本仓的 `/api/health` 与设置页若要展示「哪些配置生效了」，这条边界值得照抄。

`[片段]` `interactive-mode.ts` 展示 UI 侧如何汇总来源：

```ts
const systemPromptSource = this.session.resourceLoader.getSystemPromptSource();
const contextFiles = [ ...(systemPromptSource ? [systemPromptSource] : []),
  ...this.session.resourceLoader.getAppendSystemPromptSources(),
  ...this.session.resourceLoader.getAgentsFiles().agentsFiles ];
```

→ 「身份来源 + 追加来源 + 项目指令来源」三类在 UI 里合并展示为 contextFiles 列表，**身份来源是单个、追加来源是数组**（`getAppendSystemPromptSources()` 复数）。

---

## 5. 对本仓的启示（只列有证据支撑的）

本仓现状依据：`.coder/rules/系统指令构建.md`（四类归属 + 段序）、`crates/app/src/identity.rs`（`.coder/system.md` → `.pi/system.md` → 全局三级回退 + `system_append.md` 追加段）、`docs/DESIGN-tool-registry-and-presets.md`（声明式 preset 含 `minimal`）、`.coder/memory/运行模式与只读门禁.md`、`.coder/memory/模式设置与工具白名单.md`。（调研当时引用的 `.coder/memory/工具开关子系统.md` 已于 2026-10-08 随项目级工具开关一并删除。）以下每条都给出处。

### 建议 1：模式/预设只允许「替换身份段」，并在门禁里断言「行为内核不受影响」

- **证据**：pi 的 `customPrompt` 会连带删掉 `tools`/`rules`/`docs` 三段（`earendil-works/pi:packages/coding-agent/src/core/system-prompt.ts`，`if (customPrompt) {...} else {...}` 分支），而它的注释只说 `replaces the default prefix` —— **注释与实现不一致，实际影响面更大**；pi 的 `sections` 循环允许扩展覆盖 `rules`/`docs`/`cwd`，只有 `preamble` 被 `name === "preamble"` 判定挡住。
- **对本仓**：本仓的「身份可替换 / 核心指令不可替换 / 工程事实不可替换」三分（`.coder/rules/系统指令构建.md` 的四类归属表）在四个仓库里**没有对应物**——codex 靠 `include_*` 布尔开关（粗）、gemini 靠 `withSection` 守卫（按模式换段）、claude-code 干脆宣布 system prompt 不公开只能 append、pi 只保护 preamble 且实现会误伤三段。**本仓的三分法比这四个都强，不要用任何「预设能整段替换 prompt」的设计去稀释它。**
- **可执行动作**：把「任何 preset/profile 都不得改动 `## 核心指令` 与 `## 工程事实` 两段」写成机械断言（现成机制：`core_directives.rs::tests::反拒绝小节逐字锁定` 的 FNV-1a + 字节数指纹已经证明有效），照同一形态给 `hard_facts` 加指纹门禁；新增 preset 时若两段的指纹变了即红。**理由**：pi 的教训是「实现悄悄比注释多做删除」，只有指纹级断言能挡住。

### 建议 2：模式切换必须「先落盘 / 再改内存 / 再显式带进本轮上下文」，并把恢复义务写成断言

- **证据**：codex `openai/codex:codex-rs/tui/src/app/config_persistence.rs` `[读源码]` ——`apply_permission_profile_selection` 的顺序 + 两条注释：`Persist first so the live session does not diverge from disk if the config edit fails.` 和 `This uses OverrideTurnContext intentionally ... Without this runtime patch, the config edit would only affect future sessions or turns recreated from disk.`；并且要同步**五个内存副本**（`self.config`、`chat_widget` 的 config、`runtime_approval_policy_override`、`runtime_approvals_reviewer_override`、`runtime_permission_profile_override`）；同文件自带 TODO `don't use config as a state object`。
- **反面证据**：claude-code 的 release note（`anthropics/claude-code:feed.xml`，`[片段]`）`Fixed a skill's or slash command's allowed-tools rule coming back in a later turn when you leave auto mode or plan mode partway through that turn` —— **「切模式时临时丢弃/恢复另一子系统规则」这件事，Anthropic 自己修过一轮 bug**。
- **可执行动作**：本仓若加「会话中途切 profile/preset」，写清楚三件事并各自有测试：① 落盘与内存的顺序（失败时不得只改一半）；② 切换要作用到「当前在跑的 turn」，光改配置等于下一轮才生效；③ **切换前被压制的规则/门禁必须能在切回时精确恢复**（本仓只读门禁与模式 `tools` 白名单正是这种「压制型」配置，最容易被漏恢复）。第 ③ 条要做**反向对照**（AGENTS.md 的验证纪律）：先手动让恢复逻辑失效，确认检查会变红。

### 建议 3：允许「工具集/只读性」进 profile，但**拒绝让 profile 携带 model 与思考等级**；改用独立的每模式覆盖字段

- **证据**：codex 把 `model_reasoning_effort` 与 **`plan_mode_reasoning_effort`** 分成两个字段，并在 `config_persistence.rs` 的 `on_update_reasoning_effort` 里写了「离开某模式时清除另一侧 ephemeral 值」的条件（`[读源码]`），配套测试连按三次 `BackTab` 断言 `Ultra` 不回写 `config.model_reasoning_effort`；gemini-cli 用独立开关做模式→模型路由（`general.plan.modelRouting`，`Uses Pro for the planning phase and Flash for the implementation phase`，`[读源码]` `docs/cli/settings.md`）；claude-code 的 `effort` 在 subagent frontmatter 里能覆盖会话（`Overrides the session effort level`，`[文档]`）。
- **对本仓**：`.coder/memory/模型配置与用途绑定.md` 已经确立「模型按用途绑定」这一轴。若把 model 塞进 profile，会形成**两个都能指定模型的地方**，正是上面三个项目分别要靠 `plan_mode_*` 独立字段、独立 routing 开关、frontmatter 覆盖规则去收拾的混乱。
- **可执行动作**：profile 只控 `tools`/只读性/审批；模型与思考等级走现有的「用途绑定」轴；若确实要「规划态用更强思考等级」，加一个**专用字段**（照 `plan_mode_reasoning_effort` 的形状），并在文档写明它与会话级设置的优先级关系与 ephemeral 语义。

### 建议 4：把「工作区配置永远不能放宽权限」写成显式规则，并采用「取严」而不是「忽略」

- **证据（三种不同做法，按强度排序）**：
  - codex 把「互斥」写成了可直接抄的两块：`permission_profile_catalog.rs` `[读源码]` 把一个模式的 `allowed` 算成「名字白名单 ∧ 档位约束 ∧ 与 deny_read 无冲突 ∧ 能编译成功」；`projectless.rs` `[读源码]` 把「任何一层已对权限作了显式决定」的 13 类条件（项目层存在 / 启动参数 / 托管策略 / 已存信任 / 环境形状）写成一整屏 `||`，**命中则不套预设**。两者共同指向一个结论：**预设的生效应该是「条件全部成立」的窄例外，而不是带优先级回退的默认值**。
  - claude-code：项目层设 `auto` **既不生效，还会短路回退链**（`uses the built-in default rather than a defaultMode from ~/.claude/settings.json`）；`bypassPermissions` 在项目层则落 Manual；`disableAutoMode` 能把模式**从 `Shift+Tab` 循环里删掉，并强制退出正在运行该模式的会话**；另有 `Exceptions to managed settings precedence` 表 —— 对若干收紧型键，**低优先级的更严格值赢**（`crossSessionInbound` 按 `accept<hold<refuse` 阶梯取更严，`maxEffortLevel` 取最低上限）。`[文档]`
  - codex 还有一条：项目层配置**加载但标 `disabled_reason`（untrusted 时）**，UI 仍显示、计算 effective config 时忽略（`[读源码]` `codex-rs/config/src/loader/README.md` + `loader/mod.rs` 注释）；约束用 `Constrained::can_set` + `ConstraintError::InvalidValue{field_name, candidate, allowed, requirement_source}`，**错误里带「是哪一层/哪个文件禁止的」**；`allowed_sandbox_modes` 必须含 `read-only` 否则整份 requirements 非法。
  - gemini-cli：反向 —— `Workspace settings override user settings`，但用单键例外封堵（YOLO 只能命令行；`security.disableYoloMode` 压过旗标）。
- **对本仓**：本仓已有「项目级优先于全局」（`AGENTS.md` / `.coder/rules/` / `.coder/mcp.json` / `.coder/modes/*.md` 都是项目级）与只读门禁。模式的 `tools` 是**白名单**语义 —— 写了数组就等于收窄，这与「工作区不能放宽」天然一致。（调研当时举的 `.coder/tools.json` 已于 2026-10-08 删除，白名单语义现由模式 `tools` 承担。）
- **可执行动作**：把这条写成规则 + 一条测试：**工作区内的任何配置文件/模式定义都不得把只读门禁切到可写、也不得扩大模式 `tools` 白名单之外的工具集**；冲突时按 claude-code 的「取严」形态判定（而不是「静默忽略」——静默忽略会被用户当成不生效的 bug 来报，claude 为此专门写了一整页故障排查）。同时照 codex 的做法，**拒绝时给出「被哪一层/哪个来源禁止」的可读原因**（本仓当时由 `GET /api/tools/policy` 的 `problems` 字段承担，该端点已于 2026-10-08 删除）。

### 建议 5：模式的 prompt 片段用「定界标签 + 段级 diff 补丁 + 截断必须告知模型」三件套

- **证据**：
  - 定界标签：codex `PermissionsInstructions` 实现 `type_markers() -> ("<permissions instructions>", "</permissions instructions>")`、`role() -> "developer"`、`content_kind() -> "permissions.instructions"`（`[读源码]` `codex-rs/prompts/src/permissions_instructions.rs`）；pi 用 `<tools>/<rules>/<docs>/<addendum>/<project_context>/<skills>/<cwd>` 标签且段名有正则校验（`[读源码]`）。**两个项目都把「可寻址的段」当协议，而不是把文本拼平了发出去**。
  - 段级 diff：pi `diffSystemPromptSections` 返回 `{name: text | null}`（`null` = 删除该段），未变段不进 patch（`[读源码]`）；`test/system-prompt-updates.test.ts` 断言 preamble 与其他段一样走 patch。
  - 截断告知：codex 的 `MAX_PERMISSION_PATH_BYTES = 32 * 1024` 超预算时**按整条 entry 边界**丢弃，并追加一句 `Additional permission paths/globs are omitted. All restrictions still apply; do not use escalation or additional permissions to bypass omitted read denials.`（`[读源码]`）；gemini 的 `ContextProfile.sentinels.lostToolResponse = 'The tool execution result was lost due to context management truncation.'`（`[读源码]`）。
- **对本仓**：`docs/DESIGN-system-instruction.md` 与 `.coder/rules/系统指令构建.md` 已经把 system 段做成「逐字节稳定的前缀 + context 段首轮注入一次」，但**没有「中途改段 → 发补丁」的机制**（改了要重建会话/靠 F5 从 DB 重放）。若将来支持 preset 中途切换，直接照 pi 的三态 patch（新增/替换/删除）实现，并保持 `preamble` 语义（无标签、排最前）。
- **另外**：本仓 `run_events` 的截断与终态回收已经是踩过的坑（`.coder/memory/agent-run-lifecycle.md`：终态只留 `outcome` 摘要，`streamFinalize.js::needsAuthoritativeReload` 为此要回拉 DB）。**codex/gemini 的「截断必须写成一句话进 prompt / 进占位符」这条，同样适用于本仓给模型看的历史压缩产物**：被裁掉的工具结果应在给模型的文本里留下「这里被裁了、约束仍然有效」的字样，而不是静默消失。这一条能直接落地，且当前无对应实现。

### 未采纳 / 明确不适用的（避免后来者误抄）

- **codex 的 11 层配置栈 + MDM/Enterprise 层 + `remote_sandbox_config` 按主机名改白名单**：企业治理需求驱动（`requirement_source` 支持 `MdmManagedPreferences`），单用户 Windows 服务器无对应场景；本仓「项目级优先全局 + 两级配置文件」已够，多出的是纯复杂度。
- **codex 的 `[profiles.x]` 内联表**：**上游自己已经禁止写**（`config_manager_service.rs` 的报错把它标为 legacy，改推 `--profile <name>` + `<name>.config.toml`）。本仓若将来要 preset，直接走「一个预设一份文件」的形状，不要建内联表再废弃。
- **pi 的 `customPrompt` 语义**（换人格连带删掉工具/规则/文档段）：属于实现缺陷，不是设计目标（注释自己都只说替换 prefix）。
- **gemini-cli 把 plan 模式的写例外写成 10 条 argsPattern 正则**：它自己的注释都承认需要 `split, traversal-safe, and ReDoS-safe` 层层设防，且第 7 条 `plan.md` 裸文件名允许写任意目录下的同名文件 —— **用正则表达路径策略是脆弱的**。本仓的只读门禁应继续用结构化路径判定，不要照抄这种形态。
