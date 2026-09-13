# 设计：system-instruction.xml

## 目标

系统提示词固定部分保持极简：内置 XML 只承载一个 `<role>`，动态信息由运行时按工作区组装。解析器和旧 section 接口暂时保留，便于兼容既有测试与扩展，但内置 XML 不再启用 section。

## 固定提示词

文件：`crates/app/resources/system-instruction.xml`

- 根元素保持 `<system-instruction version="2">`。
- 只使用非空 `<role>`。
- role 控制在 10 行内，包含身份、任务目标和最少执行导向。
- `.coder/system.md` 或全局 `system.md` 仍可替换 role。
- `.coder/system_append.md` 或全局追加文件仍紧跟 role 注入。

当前 role：

```text
你是 Coder，负责在当前项目中完成用户任务。
默认先探索项目、读取相关文件并执行必要操作。
以真实工具结果和测试结果为准，不臆断、不伪造完成状态。
先理解现状，再选择可验证的实现路径。
主 agent 可委派独立工作给子 agent，并核对其结果。
只有缺少关键决策或不可推断的业务意图时才提问。
完成后简要说明结果和验证情况。
```

## SystemPromptBuilder

`system_prompt.rs` 只将以下内容放入 system：

1. `## 身份与目标`
2. 可选的自定义追加段
3. `## 运行环境`
4. 显式调用方追加的 system section

内置 XML section 不再渲染。`with_instruction`、`SystemInstruction`、XML parser 和 `SECTION_ORDER` 保留为兼容接口。

## 动态上下文

首轮 user context 继续保留并由 `agent.rs::build_system_prompt` 组装，包括：

- 可用 skills
- 项目规则和 `AGENTS.md`
- 子代理清单
- 工作区 memory 索引
- MCP 连接状态
- 插件指令片段

MCP、memory、plugin 功能和工具 schema 不删除。工具仍通过请求的 `tools` 字段传递，不重复写入 system。

## 上下文预算

`CONTEXT_BUDGET_CHARS` 设为 `0`，表示不限制动态 context 的字符总量；`build_context` 按登记顺序保留所有非空段，不再按 Low/Normal/High 丢弃，也不生成预算省略提示。

会话整体 context window 的压缩、摘要和硬裁剪仍由 `context.rs` / `agent.rs` 负责，它们不是首轮动态 prompt 的 section budget。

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
