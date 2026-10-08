# 模式系统（多模式 / 专属指令 / 会话锁定）设计

**时效定位：现状描述。** 本文描述当前生效的模式系统。可变值（模式表、roster、端点、常量）
以代码与 `.coder/memory/运行模式与只读门禁.md` 为准；本文只写设计意图与边界。

## 1. 要解决的问题

`plan`（只读）与 `minimal`（极简）此前只做**能力裁剪**：裁剪工具集、拒写类。
但「模式」的完整语义应包含**工作方式**——同一个模型在不同模式下该怎么干活。
缺了这半截，用户只能在「全能力」与「只读」之间二选一，没有「只调度不亲自动手」
（编排者）这类中间形态，也无法给某语言/某项目配一套专属纪律。

本设计交付三件事：

1. **多模式**：一张模式表，每个模式 = 工具 roster + 只读性 + **专属系统指令**；
2. **会话开始前可选、开始后锁定**：模式在会话首次提交任务时定格，此后不可改；
3. **与自定义身份互斥**：工作区存在 `.coder/system.md` 时模式系统整体禁用。

## 2. 定义载体（三层，先到先得）

```
内置（modes.rs::builtin，代码声明，唯一来源，不依赖配置文件）
  ↓ 被同名覆盖
<工作区>/.coder/modes/*.md   # frontmatter(description/read_only/tools/lock) + 正文=专属指令
```

- 内置与工作区**同名时工作区胜**（与子代理「内置不可覆盖」相反）：模式是**用户自己的工作方式**，
  覆盖内置比新增一个近似的自定义模式更好用。
- 每个 `.md` 用 `crate::frontmatter::split` 解析（与技能、子代理同一套，避免第三个解析器
  再次踩「行内 `---` 切在汉字中间」的线上事故）。
- `tools` 键**区分「没写」与「写了空」**：没写 = 不裁剪（全量）；写了 `[]` = 全拒。
  （与 `ToolRestriction::allow` 的 `None` / `Some(空集)` 同语义。）
- 坏文件逐项跳过并告警，**不影响其余模式**（否则一个写坏的 `.md` 会让「所有模式突然没了」）。
- 模式名做合法性校验（`[A-Za-z0-9-_.]`，≤64）：模式名是**文件名与 URL 段的攻击面**
  （外部调研结论：codex `ProfileV2Name::from_str` 禁止 `.` 与 `/` 正是为此）。

## 3. 内置模式

| 模式 | read_only | roster | 会话锁定 | 专属指令要点 |
|---|---|---|---|---|
| `default` | false | 全量 | 否 | 无（不向模型描述一个不存在的限制） |
| `orchestrator` 编排者 | false | 只读侦察 + 派发/计划/提问/收尾 | **是** | 先拆解、并行必派发、**自己不写文件** |
| `minimal` 极简 | true | 只读检索 + 提问 + 协议工具 | **是** | 最少轮次给答案 |
| `plan` 只读 | true | 全量但 deny 写类 | 否 | 列名被禁工具 + 只给方案 |

**编排者模式是本设计的核心新增**：它的价值不在提示词，而在**机械保证**——
roster 白名单里**没有任何**写类 / 执行类工具（`modes.rs::ORCHESTRATOR_TOOLS`），
因此「只调度不亲自动手」不是靠模型自觉，而是**没得选**。它同时保留只读侦察
（`read_file` / `list_dir` / `search_code`），否则「凡可并行一律派发」会退化成瞎猜。

## 4. 判定链（唯一判据源）

- `Mode::restriction()`：模式 → `ToolRestriction`（`tools: None` 不限；`read_only` 再 deny 写类）。
- `RunMode::restriction_at(cwd)`：解析到定义则用它的；**解析不到 = 全拒**
  （`Default` 除外——它是「无模式」语义，恒 open）。工作区自定义模式的 roster 只能靠 `cwd` 解析。
- `tools::pipeline::Pipeline::new(cwd, mode, policy)`：**下发期与执行期共用**，且**必须传 cwd**。
  - `tool_catalog::apply_pipeline` 在装配期过滤下发集合；
  - `agent::execute_tool_round` 的 `verdict` 在执行期兜第二道。
- 拒绝文案唯一实现在 `RunMode::deny_reason_at(cwd, tool)`。

模式（任务级）与 `.coder/tools.json`（工作区级）是**两套正交门禁**，取交集。
项目级那套不折进名字集合：它的 MCP 轴是「前缀 + 清单」语义（清单外的 `mcp__*` 无法枚举）。

## 5. 会话级锁定

模式在**会话首次提交任务时定格**（`sessions.mode` + `sessions.mode_locked`），此后该会话
所有轮次都用它。换模式需新建会话。

- `Db::lock_session_mode` 单条 SQL 完成「条件更新（`mode_locked=0` 才写）+ 回读」，
  并发的两个首个任务不会写出两个不同的锁定值。
- `sessions.mode` 与 `sessions.mode_locked` **两列分开**：`mode = NULL` 既可能是「未锁定」
  也可能是「锁定为默认全能力」，一个列区分不了。
- `modes::resolve_with_lock(requested, locked)`：未锁定 → 取请求模式并写锁；
  已锁定 → 一律用锁定值，**带不同显式模式时报错**（静默忽略会让用户以为切换生效了）。
- **为什么锁定而不是每轮可切**：中途切模式会让工具集、历史 `tool_calls` 与提示词三者不同步
  （外部调研结论：codex / claude-code / gemini-cli 的实际故障集中于此）。会话级锁定是
  更保守、更少坑的选择，代价是灵活性。

## 6. 与自定义身份的互斥

`modes::disabled_reason(cwd)`：工作区存在 `.coder/system.md`（或 `.pi/system.md`）时返回人读原因。

- 身份段是可被外部文件**整段替换**的软内容；模式专属指令也往同一段位注入「工作方式」，
  两者会互相打架（用户写了身份却仍被模式指令改行为，或反之）。
- 禁用只由**本工作区自己写的**身份文件触发；全局 `<数据目录>/system.md` 不禁用
  （否则用户在任意项目里都会失去模式选择且找不到原因）。
- 被禁用时 `RunMode::parse_requested` **连省略模式的默认请求也拒**，
  且原因必须点名那个文件——不得静默降级成默认模式。

## 7. 三段边界（不碰行为内核）

模式的专属指令注入 **context 段的「运行模式」段**（`Priority::High`），
**绝不碰** `## 身份与目标` / `## 核心指令` / `## 工程事实`。

外部调研结论：pi 的 `customPrompt` 实现会**悄悄比注释多做删除**（连带删掉 tools/rules/docs 三段），
是已知反模式。本仓的三分层（可替换身份 / 不可替换行为内核 / 不可替换客观事实）优于四家参照实现，
**不得用任何「模式能整段替换 prompt」的设计去稀释它**。

模式**不携带 model 与思考等级**：后者走本仓既有的「用途绑定」轴（见
`.coder/memory/模型配置与用途绑定.md`）。若模式也能指定模型，就会出现两个都能指定模型的地方
（外部调研：codex 为此专门分了 `plan_mode_reasoning_effort` 等独立字段）。

## 8. API 与前端

- `GET /api/modes?cwd=` —— 模式清单（`modes` / `disabled_reason` / `selectable` / `default` / `dir`）。
  `/api/presets` 保留为兼容别名。**不返回 `prompt` 正文**（只给 `has_prompt`）。
- 会话 DTO 带 `mode`（锁定值）与 `mode_selectable`（false = 有身份文件）。
- 前端 `runModes.js` 的 `modeSelectorState` 给出选择器状态：三条判据
  （工作区有身份文件 / 会话已开始 / 未锁定）；**已锁定时展示锁定值**（不是用户上次的草稿）。
- 提交参数由 `modePayload` 生成：`''`/`'default'` → `undefined`（整个 `mode` 键不出现）。

## 9. 测试锚点

- `modes/tests.rs`：内置表契约、编排者 roster 无写类、工作区覆盖、`tools` 空与非空语义、
  坏文件隔离、身份文件禁用 + **删掉后恢复（反向对照）**、锁定合成。
- `run_mode.rs`：`parse_requested` 严格 / `parse_stored` 宽松、编排者拒写类、
  自定义模式按 cwd 解析（反向对照：无 cwd 解析不到）、身份文件禁用。
- `routes/tests.rs`：会话模式首个任务定格、锁定为默认后拒具体模式、有身份文件时拒绝任何模式请求。
- 前端：`runModes.test.mjs`（选择器三判据）、`runMode.test.mjs`（请求体）、
  `toolsTab.test.mjs`（只读开关在丢失/锁定时禁用）。
