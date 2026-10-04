# 子代理类型（Agents）使用指导

Coder 的「子代理类型」机制：主 agent 派发子任务时，通过 `spawn_subagent` 的 `agent` 字段指定
**用哪一种子代理**执行。内置两类，并支持 `.coder/agents/*.md` 自定义。

---

## 1. 一分钟上手

`spawn_subagent` 的 tasks 每项可带 `agent` 字段：

```json
{
  "tasks": [
    {
      "name": "调研模块",
      "description": "梳理 crates/app/src 各模块职责",
      "task": "阅读 crates/app/src，输出各模块职责与依赖关系，附文件:行证据",
      "agent": "research"
    },
    {
      "name": "批量改名",
      "description": "把文档中的旧名称统一替换",
      "task": "在 docs/ 下把 X 改名为 Y，报告改动文件清单",
      "agent": "general"
    }
  ]
}
```

- `agent` 缺省 = `general`（通用子代理）。
- `agent` 指定的类型不存在 → 回落 `general` 并记 warn，任务不中断。

---

## 2. 内置子代理类型

| 类型 | 名称 | 适用场景 | 纪律 |
| --- | --- | --- | --- |
| `general` | 通用子代理 | 代码调研、目录探索、批量处理等可并行独立任务（默认选型） | 通用执行者，先复述目标→执行→给结论 |
| `research` | 研究分析子代理 | 需要深入调研/对比分析/根因定位，且结论要有据可查 | **只读为主**、系统性检索、每条结论附证据（文件:行） |

研究分析子代理额外要求：区分「事实」与「推断」、主动寻找反例、输出结构化报告
（结论先行 → 证据链 → 存疑处 → 建议下一步），不做笼统评价。

---

## 3. 自定义子代理类型

### 3.1 位置与命名

```text
<工作区>/.coder/agents/<类型名>.md       # 项目级（优先）
<数据目录>/agents/<类型名>.md            # 全局（默认 %APPDATA%\coder\agents\，跨项目兜底）
```

- 同名以**工作区优先**；自定义**不能覆盖内置类型名**（`general`/`research`，会被忽略）。
- 一类型一文件：`<类型名>.md`；读取时机为每次派发时扫描，增删文件即时生效。

### 3.2 文件格式（元数据 / frontmatter）

```markdown
---
name: 数据库迁移专员
description: 负责 schema 迁移脚本的编写与验证
when_to_use: 需要新增/修改表结构、写迁移脚本时
tools: read_file, write_file, run_command
---
你是数据库迁移专员……（整段正文即该类型的子代理系统指令）
```

| 字段 | 必填 | 缺省行为 |
| --- | --- | --- |
| `name` | 否 | 回退为文件名（去 `.md`）；也是 `agent` 字段的匹配值 |
| `description` | 否 | 回退为正文首个非标题行；注入主 agent 的类型清单 |
| `when_to_use` | 否 | 清单中「何时用」提示，辅助模型选型 |
| `tools` | 否 | 逗号分隔的工具白名单；缺省/空 = 不限制（当前作为提示随系统指令注入） |

正文字段：**整段正文**即子代理系统指令，运行该类型时置于其任务前。

> **模型不在 frontmatter 里配**（写 `model:` 会被静默忽略，因为解析器不读该键）：
> 子代理用哪个模型统一在**设置 → 模型 → 用途绑定**里配，存取 `settings` 表的
> `subagent_models`。解析链（左优先）：类型专属 → 子代理默认 → 父会话级指定 → 默认模型。
> 详见 `docs/CONFIGURATION.md` §1.1.1 与 `.coder/memory/模型配置与用途绑定.md`。

### 3.3 上限与容错

| 项 | 值 |
| --- | --- |
| 单条正文 | ≤ 32 KB（超出截断） |
| 类型总数 | ≤ 60（超出跳过；内置 2 个恒占位） |
| 描述/何时用 | ≤ 200 字符（超出截断） |

空定义（无正文）跳过；重名跳过后者；目录不存在返回仅内置两类——均不报错、不阻塞 agent 循环。

---

## 4. 注入边界与清单

- 主 agent 的系统提示注入「可用子代理类型」清单（**仅元数据**：名称 + 描述 + 何时用），
  帮助其决定 `agent` 选型；**指令正文不进主 agent 上下文**。
- 子代理运行时：其**类型系统指令**置于任务前，在独立子会话中执行。

| 内容 | 主 agent | 子代理 |
| --- | --- | --- |
| 类型清单（名称+描述+何时用） | ✅ 注入 | ❌ |
| 类型指令正文 | ❌ | ✅ 注入 |

---

## 5. 查询 API

```bash
# 列出工作区可用子代理类型（元数据，无指令正文）
curl "http://127.0.0.1:7610/api/agents?session_id=<sid>"
# 或直接指定工作目录
curl "http://127.0.0.1:7610/api/agents?cwd=D:/proj"
# → {"dir":".coder/agents","global_dir":"C:\\Users\\<用户>\\AppData\\Roaming\\coder\\agents",
#    "agents":[{"name":"general","description":"...","when_to_use":"...","tools":[],"builtin":true,"source":"<builtin>"}, ...]}
```

前端入口：「⚙ 设置 → 📋 工具与能力」分区的「子代理类型」一节。

---

## 6. 设计说明

| 项 | 值 | 说明 |
| --- | --- | --- |
| 递归深度 | 限深 1 | 子代理会话不注册 `spawn_subagent`，不能再派生子代理 |
| 并发上限 | 5 | 同次派发的多个子任务并发执行 |
| 重试策略 | 3 次，退避 3s/9s | 单任务失败自动重试；类型不存在时的回落不计为失败 |
| 结果截断 | 20KB | 回填与入库按 UTF-8 边界截断 |
| 子会话标题 | `[子代理] {name}` | 可在前端回看执行全过程 |

---

## 7. 相关代码位置

| 模块 | 职责 |
| --- | --- |
| `crates/app/src/agents.rs` | 子代理类型解析（内置两类 + frontmatter/正文/上限容错）、`render_catalog` |
| `subagent/mod.rs` | `SubTask.agent`（类型）；派发时拼装类型系统指令到任务前；按类型解析模型覆盖（`subagent_model_override`）并经 `SubagentRunner` 第 5 参传入 |
| `agent/mod.rs` | `build_system_prompt` 注入「可用子代理类型」清单 |
| `routes/mod.rs` | `GET /api/agents`（元数据） |
| `crates/app/src/paths.rs` | `agents_dir()`（全局目录） |
| `frontend/src/settingsCatalog.jsx` | 设置页「工具与能力」分区的「子代理类型」一节 |
