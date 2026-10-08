# AI agent 的 mode / preset / profile 系统：设计模式与反模式（外部调研存档）

**性质**：外部项目调研存档（第三方实现的参考笔记），**不是本仓现状说明**。
与 `mode-system-survey.md` 互补：那一份按仓库逐个查（codex / claude-code / gemini-cli / pi），
本份按**设计问题**横向对比（表格组织 / 锁定语义 / prompt 合成 / 反模式）。

**引用纪律**：按 `[读源码]` / `[片段]`（仅 code search ±1 行命中）/ `[文档]`（官方文档，未见实现）/ `[未找到]` 分级。
本仓若与之不同，**以本仓代码为准**。

---

## 一句话结论

业界**没有人**把「只读 / 编排 / 极简」做成一张纯正交轴矩阵，也没有人做成单一无维度的 mode 开关。
成熟实现全部收敛成同一个形状：**对外一张「模式表」（每行是一个命名组合），对内这些维度仍是各自独立的轴，
且模式行由这些轴的取值拼出来**。

踩坑集中在三处接缝：

1. **切模式时的重同步** —— model / tool registry / system prompt 三者要不要跟着重建；
2. **历史可回放性** —— 模式改了工具集或模型后，旧 `tool_calls` / `thinking` 签名再也发不出去；
3. **模式与用户自定义 prompt 的合成方式** —— 替换 vs 追加 vs 互斥分段。

反模式里被最强烈点名的是「只读靠 prompt 而不是靠派发层门禁」与「静默/黏性降级」。

---

## 1. 这张表怎么组织

| 维度 | 读到的事实 | 证据锚点 |
|---|---|---|
| 表格组织 | 7 个实现里 6 个用「一行一模式 + 行内多维」，正交轴只做底层；唯一例外是 ACP，先做 modes 后改用 `configOptions` 显式拆轴 | codex `config_types.rs` / gemini `plan.toml` / opencode `agent.ts` / costrict `mode.ts` / agentclientprotocol.com |
| 锁定语义 | 协议层明确**不锁**（「can be changed at any point」）；实际失败全是「切了但没同步」 | session-modes 文档；claude-code#95633、codex#49776、gemini-cli#23230 |
| prompt 冲突 | 4 种处理方式并存：整块替换 / 追加后者胜出 / **互斥分段** / 显式 opt-out 开关。互斥分段是最少吵架的一种 | gemini `snippets.ts` 三元式；Claude SDK 对照表；Codex AGENTS.md「later wins」 |

### 1.1 OpenCode —— 最干净的一版：模式表 = 代理表，`mode` 只是**角色**轴

`sst/opencode`（dev 分支）`packages/opencode/src/agent/agent.ts` `[读源码]`：
模式行就是代理定义（name / prompt / tools / model），`mode` 只是一个字段。

### 1.2 Codex —— 一行模式**内嵌**模型+推理档+dev instructions

`openai/codex` `codex-rs/protocol/src/config_types.rs` `[读源码]`：
`struct CollaborationMode { mode: ModeKind, settings: Settings }`，`Settings { model, reasoning_effort, developer_instructions }`。
**模式行捆绑模型与推理档** —— 这正是本仓**明确不采纳**的形状（见本仓建议 3）。
另有 `TUI_VISIBLE_COLLABORATION_MODES`：**「存在哪些模式」与「用户可选哪些模式」分成两张表**。

### 1.3 Gemini CLI —— 模式是**每条规则上的作用域标签**

`google-gemini/gemini-cli` `packages/core/src/policy/types.ts` + `policies/plan.toml` `[读源码]`：
`PolicyRule.modes?: ApprovalMode[]` —— 模式不是「一行配置」，而是规则的作用域。
`MODES_BY_PERMISSIVENESS = [PLAN, DEFAULT, AUTO_EDIT, YOLO]`，要求能力集**单调递增**。

---

## 2. 锁定语义与「切了但没同步」的真实事故

- **协议层不锁**：ACP（agentclientprotocol.com）明确「can be changed at any point」。
- **实际失败全是重同步问题**：
  - `anthropics/claude-code#95633` —— 切模式时临时丢弃/恢复另一子系统规则（allowed-tools）失败；
  - `openai/codex#49776` —— 配置改了但 turn context 没带；
  - `google-gemini/gemini-cli#23230` —— 自动升档（确认结果直接改全局模式）。
- **推论**：**会话级锁定**（首轮定死、中途不可改）天然规避了这一整类问题。
  代价是灵活性下降，换来的是一致的工具集与可回放的历史。

---

## 3. 模式 prompt 与用户自定义 prompt 的冲突处理（四种做法）

| 做法 | 代表 | 特点 |
|---|---|---|
| 整块替换 | gemini `GEMINI_SYSTEM_MD`、pi `forceSystemPrompt` | 替换后**不留分段**，失去段级 diff 能力 |
| 追加（后者胜出） | Codex `AGENTS.md`「later wins」 | 简单，但冲突时行为不可预测 |
| **互斥分段** | gemini `snippets.ts` 三元式（`primaryWorkflows` ↔ `planningWorkflow`） | **最少吵架**的一种 |
| 显式 opt-out | claude-code `omitClaudeMd` | 用户可开关，但要用户知道它存在 |

**共同点**：没有任何一家允许「模式 prompt 覆盖行为内核（安全约束）」。
claude-code 官方声明 system prompt 不公开，**只支持 append**；
codex 的 permissions instructions 走**独立的 developer 消息**，不碰身份段。

---

## 4. 反模式清单（每条都有指名批评者）

1. **只读靠 prompt 而不是靠派发层门禁** —— 模型仍能看到并尝试写工具。
   （本仓对照：`run_mode` 的「不下发 + 执行期兜第二道」是正确做法。）
2. **静默降级 / 黏性降级** —— 请求的模式无法满足时悄悄换成另一个。
   （本仓对照：`RunMode::parse_requested` 严格拒绝，`parse` 读库宽松 —— 两口分立是正确做法。）
3. **模式泄漏到子代理** —— 派发子任务时模式没传下去，一次派发即绕过限制。
   （本仓对照：`run_mode` 的「子代理继承」已覆盖。）
4. **配置文件解析失败即全能力** —— 坏一个文件反而拿到最大权限。
   （本仓对照：`preset` 名字解析不到时**全拒**，不是全放行。）
5. **模式携带 model / 推理档** —— 形成两个都能指定模型的地方，进而要靠 `plan_mode_*` 独立字段
   去收拾混乱（codex `config_persistence.rs` 的 ephemeral 值清除逻辑即为此）。
6. **用正则表达路径策略** —— gemini plan 模式的 10 条 `argsPattern` 正则，其自身注释都承认需要
   `split, traversal-safe, ReDoS-safe` 层层设防；第 7 条 `plan.md` 裸文件名允许写任意目录同名文件。
   **路径策略必须用结构化判定。**

---

## 5. 对本仓的启示（只列有证据支撑的）

> 完整论证见 `mode-system-survey.md` §5。本节只列结论。

1. **模式只能追加/替换身份段，绝不碰 `## 核心指令` / `## 工程事实`。**
   pi 的 `customPrompt` 教训：实现会悄悄比注释多做删除（连带删掉 tools/rules/docs 三段）。
   本仓的三分法（可替换身份 / 不可替换行为内核 / 不可替换客观事实）**优于这四个项目**，不得稀释。
2. **切换必须「先落盘 / 再改内存 / 显式带进本轮」**，且被压制的规则必须能精确恢复。
   本仓选择**会话级锁定**（首轮定死），从根上规避这类问题。
3. **模式控「工具集 / 只读性」，拒绝携带 model 与思考等级** —— 后者走本仓既有的「用途绑定」轴。
4. **工作区配置永远不能放宽权限，冲突时「取严」而非「静默忽略」**，拒绝原因须带「被哪一层禁止」。
5. **模式的 prompt 片段用「定界标签 + 段级 diff 补丁 + 截断必须告知模型」三件套。**
   其中「截断告知」是本仓**当前唯一无对应实现且可直接落地**的一条：
   被裁掉的工具结果应在给模型的文本里留下「这里被裁了、约束仍然有效」的字样。

> 未采纳：codex 的 11 层配置栈与内联 `[profiles.x]`（上游自己已废弃）、
> pi 的 `customPrompt` 语义（实现缺陷）、gemini 的正则路径策略（脆弱）。
