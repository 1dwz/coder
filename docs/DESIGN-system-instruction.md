# 设计：system-instruction.xml（内置系统指令单一来源）

> 状态：**已实现**。`system-instruction.xml` 是 coder **唯一的内置系统提示词来源**，
> 通过 `include_str!` 编译进可执行文件。只含**两个部分**：`<role>`（角色）与 `<tools>`（内置工具指导）。

## 1. 目标与模型

把 coder 的系统指令固定文案收敛到**一个 XML 文件**，且只保留两块内容：

- **单一来源**：`crates/app/resources/system-instruction.xml` 是内置系统指令的**唯一**出处，
  编译期 `include_str!` 进 exe。原先散落在 `system_prompt.rs` 的硬编码文案整体搬进该文件。
- **只有两部分**：
  1. `<role>`：**角色**（身份与目标，整段正文，保留换行）。
  2. `<tools>`：**内置工具指导**（工具使用与行为补充条款，逐行解析）。
- **纯内置**：不再支持项目级 / 全局级 `system-instruction.xml` 覆盖，也不自动读取外部文件。
  该文件**仅作内部工程资产**存在（用户不可在运行时替换）。
- **职责单一**：`system_instruction.rs` 只负责**解析**（手写极简解析器，不引入第三方 XML 框架）；
  `system_prompt.rs` 只负责**按分段顺序组装**。文案改动集中在 XML。
- **编译期护栏**：`builtin()` 解析失败即 `panic`；单测断言内置 XML 合法。
  改坏 XML → 单测不过，从源头拦截。

## 2. 文件位置

```
crates/app/resources/system-instruction.xml      # 仓库内置（编译进 exe），唯一来源
```

不再有全局（`%APPDATA%\coder\`）或项目级（`.coder/`）同名的运行时覆盖文件。

## 3. 契约

手写解析器，仅覆盖：单层元素 + 文本节点 + 注释 + 属性。`parse(xml) -> Result<_, String>`，
**任一校验失败 = Err**（调用方 `builtin()` 直接 panic）。

- **根元素**：`<system-instruction version="1">`；`version` 必填且必须为 `"1"`。
- **顶层元素**（各最多一次）：`role` / `tools`。
- **未知元素 / 未知属性 / 版本不符 / 重复元素 → `Err`**（不静默忽略，便于发现拼写错误）。

### 3.1 元素表

| 元素 | 次数 | 属性 | 渲染位置 |
| --- | --- | --- | --- |
| `system-instruction` | 1（根） | `version`（必填 `"1"`） | — |
| `role` | ≤1 | — | system「身份与目标」（**保留原始换行**，非条款列表） |
| `tools` | ≤1 | — | system「工具使用」（逐行条款） |

### 3.2 文本解析

- `<tools>` 文本节点逐行；`- ` / `* ` / `+ ` 前缀剥离后为一条；无符号普通行也按一条处理；空行忽略。
- 空节（无条款）→ 该段省略（不产生空段）。
- 注释（`<!-- -->`）与元素外空白忽略。
- `<role>` 正文**保留原始换行**（作为整段身份说明，不作条款拆分）。

## 4. 组装：`SystemPromptBuilder`

`system_prompt.rs::SystemPromptBuilder::new(cwd)` 内部调用
`apply_instruction(crate::system_instruction::builtin())`，按固定顺序落各段。

**system 段**（KV cache 前缀，逐字节稳定）——固定顺序，空段自动跳过：

```
## 身份与目标        ← XML <role>（或 .coder/system.md **替换**）
## 自定义指令         ← .coder/system_append.md（紧跟角色段之后追加）
## 运行环境          ← 内置（cwd / 操作系统，动态但每会话稳定）
## 工具使用          ← XML <tools>
[追加系统段]         ← with_section（内嵌场景）
```

- `.coder/system.md` **替换** `<role>` 整段（角色标题与位置不变）。
- `.coder/system_append.md` 作为「## 自定义指令」段**紧跟角色段之后**、运行环境之前追加。
- 兜底身份：`"你是 Coder，一个 AI 编程助手。"`。
- 上下文段（首轮 user 消息）：技能 / 项目规则 / 子代理协作 / MCP 状态等，由既有机制组装。

## 5. 相关外部入口（保留 / 新增 / 移除）

系统提示词相关的运行时外部入口：

- **保留**：`.coder/system.md`（**替换**角色段 `<role>`，项目级优先 → 全局兜底）。见 `identity.rs`。
- **新增**：`.coder/system_append.md`（追加段，作为「## 自定义指令」段**紧跟角色段之后**注入）。
  见 `identity.rs::load_append` → `build_system_prompt` 的 `.with_post_role_append("自定义指令", …)`。
- **移除**：
  - `system-instruction.xml` 的 `rules`（security/guidelines/risk/constraints）与 `env` 元素。
  - `.coder/system-rules.md` 外部入口（`system_rules.rs` 已删除）。
  - 设置页「系统附加指令 / 自定义指令」（`settings.system_prompt` 链路已删除）。
  - 模式切换（`modes` / `.coder/modes/`，`modes.rs` 已删除）。

## 6. 实现要点

`crates/app/src/system_instruction.rs`（手写解析器）：

```rust
pub const BUILTIN_XML: &str = include_str!("../resources/system-instruction.xml");

/// 内置指令：解析失败即 panic（编译期单测保证合法）。
pub fn builtin() -> SystemInstruction;

/// 解析 + 校验：失败返回 Err(原因)。
pub fn parse(xml: &str) -> Result<SystemInstruction, String>;

pub struct SystemInstruction {
    pub role: Option<String>,
    pub tools: Vec<String>,
}
```

- 元素栈 `stack: Vec<String>` + 单文本缓冲；`seen_top: Vec<String>` 去重（`UP_ELEMENTS = ["role","tools"]`）。
- 内置模板 `crates/app/resources/system-instruction.xml`；改文案只改此文件（无需动 Rust 代码）。

## 7. 测试计划（已覆盖）

- **内置**：`builtin()` 成功解析（单测断言内置 XML 合法 + 关键条款齐备）。
- **parse**：两层齐备 / 空节 / 未知元素→Err（含旧 `rules` 元素）/ 未知属性→Err /
  版本不符→Err / 重复元素→Err / 无符号行兼容 / 注释忽略 / `role` 保留换行。
- **稳定**：同一 XML 多次解析 + build 逐字节一致。
- **顺序不变量**：system 段分段顺序固定（身份与目标 → 自定义指令[追加] → 运行环境 → 工具使用），空段跳过。
