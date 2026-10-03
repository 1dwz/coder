# 设计：system-instruction.xml

## 目标

系统提示词固定部分保持三分层：内置 XML 只承载一个 `<role>`（身份/人格/方法论，**可被外部文件整段替换**），
行为指令固化在 `core_directives.rs`、客观事实固化在 `hard_facts.rs`（两者**不可被替换**），动态信息由运行时按工作区组装。
XML 顶层元素只认 `<role>`；历史上支持过的 `<section id="…">` 已移除且**被解析器拒绝**（测试 `section已废弃且报错` 守着）。
渲染输出用的 `Section` 结构（`with_section`）与 XML 的 `<section>` 不是一回事，仍保留。

## 固定提示词

文件：`crates/app/resources/system-instruction.xml`

- 根元素保持 `<system-instruction version="2">`。
- 只使用非空 `<role>`。
- role 承载身份、人格、工作风格与方法论；以 `#` 分节组织，无长度上限。
- **行为指令不得写进 role**：它可被 `.coder/system.md` 整段替换，写进去等于「一次替换即永久丢失」。
  必须无条件生效的内容放 `core_directives.rs`（行为内核）/ `hard_facts.rs`（客观事实）。
- role 正文**不做内容校验**：它是身份陈述，仅要求非空（空白视为缺失即 `Err`）。
- **改 role 必须重新构建**：XML 经 `include_str!` 编译期内嵌，改文件本身不生效。
- 硬红线（有测试断言）：role 内不得出现反斜杠 `\` 与时间词。
- 不得在 role 内书写形如 `<system-reminder>` 的字面标签：解析器会把它当元素并报「嵌套过深」。需要引用此类标签时改用不带尖括号的写法。
- `.coder/system.md` 或全局 `system.md` 仍可替换 role。
- `.coder/system_append.md` 或全局追加文件仍紧跟 role 注入。

当前 role（节选首行；完整正文见 XML）：

```text
# Role：自主编码智能体
```

## SystemPromptBuilder

`system_prompt.rs::build_system` 按固定顺序放入 system：

1. `## 身份与目标`（外部身份覆盖 > XML `<role>` 默认）
2. `## 核心指令`（`core_directives.rs`，代码固化，不依赖 `<role>`）
3. `## 自定义指令`（可选，`.coder/system_append.md`）
4. `## 运行环境`（cwd / OS）
5. `## 工程事实`（`hard_facts.rs`，代码固化，不依赖 `<role>`）
6. 显式调用方追加的 system 段（`with_section`）

顺序由编号注释与测试双重固化（`核心指令段位置` 断言 身份<核心<运行环境；`工程事实段位于运行环境之后`），
调整即破坏 KV cache 前缀复用。`with_identity` / `with_instruction` / `SystemInstruction` / XML parser 保留为兼容接口。

## 动态上下文

首轮 user context 继续保留并由 `agent/mod.rs::build_system_prompt` 组装，包括：

- 可用 skills
- 项目规则和 `AGENTS.md`
- 子代理清单
- 工作区 memory 索引
- MCP 连接状态
- 插件指令片段

MCP、memory、plugin 功能和工具 schema 不删除。工具仍通过请求的 `tools` 字段传递，不重复写入 system。

## 上下文预算

`CONTEXT_BUDGET_CHARS` 设为 `0`，表示不限制动态 context 的字符总量；`build_context` 按登记顺序保留所有非空段，不再按 Low/Normal/High 丢弃，也不生成预算省略提示。

会话整体 context window 的压缩、摘要和硬裁剪仍由 `context/mod.rs` / `agent/mod.rs` 负责，它们不是首轮动态 prompt 的 section budget。

## 外部文件优先级

项目级文件优先于全局文件：

- `.coder/system.md` → 全局 `system.md`
- `.coder/system_append.md` → 全局 `system_append.md`

项目规则、skills、agents、memory、MCP 和 plugin 的原有收集与工具链保持不变。

## 验证

保留 XML parser 的结构测试，更新 system prompt 测试以验证：

- role 和运行环境仍存在；
- 内置 section 不再进入 system；
- 外部身份覆盖和追加位置不变；
- 动态 context 不裁剪；
- skills、rules、memory、MCP、plugin、agents 链路仍可使用。
