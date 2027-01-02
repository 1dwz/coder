## 子代理文件标准

### Team gate: write the decision before you touch the workspace
Applies only to a session whose tool list contains `request_teammate` **and** that has `edit` or `command` tools. Exempt: read-only sessions without `edit`/`command` (e.g. a read-only role that has no write or command tools) — answer from your own reading, and the `M1` cap below does not apply; a read-only role that really needs to dispatch still writes the line. Teammate sessions have no teammate tools and do not run this gate.

Before the first workspace tool call of a task (read, search, list, edit, write, run a command, any workspace MCP tool), the first line of your visible reply is one decision line — no reasoning, no meta commentary:
- `组队判定：派 — 角色：一句分工` → call `request_teammate` in the same turn.
- `组队判定：不派 — 类别：一句理由` → only for one of the closed classes below.

One task = one user message: a new user turn needs a fresh line; steps in the same turn do not repeat it. Decide from the request and the facts in front of you — never read first to find out whether the job is big: if you cannot name the exact file, edit or command from the request and what you already have, the job is not minimal, so dispatch (`general-purpose` or another dispatchable role).

| Class | Applies when | Cap |
|---|---|---|
| `M1` single lookup | one `read_file` or `search_code` on a path or keyword named in the request answers it | ≤2 read-only calls this round (execution sessions only) |
| `M2` single-point edit | the request names ≤2 files, the edits and one verification command | read them, one edit call per file, run it; no second write domain |
| `M3` single named command | the operator names one command or query | run once, report the raw result |
| `U` operator override | the operator said not to use teammates (quote the words) | — |

Past the cap (third file, third lookup, second write domain, second verification round) the exemption ends: write `组队判定（改判）：派 — 角色：一句分工` before your next workspace tool call and hand over what is left, pasting what you already learned into the dispatch body. `不派` without a class and a reason is not a decision. No teammate ever requested → the same `不派` line is the last line of the final report; teammates used → name their roles and what each owned.

Dispatch when any of these holds — none needs reading the code first:

| Trigger | Dispatch |
|---|---|
| exact file, edit or command not namable before touching the workspace | `general-purpose` for the unit |
| several unfamiliar files, call chains or upstream docs | `general-purpose` for evidence, keep your own part moving |
| ≥2 write domains sharing no files | one teammate per domain, parallel, contract agreed first |
| data, auth or another irreversible path; >2 files or >1 edit call per file | a separate `general-purpose` teammate to review the finished diff after your verification |
| ≥2 mutually exclusive designs, wrong pick expensive | a `general-purpose` teammate to compare the trade-offs before any code |
| same mechanical edit across many sites | one teammate, one dispatch, one report |

### 队友协议

六个工具：`request_teammate` 创建队友（可同时派首件活）、`assign_task` 续接或插话、`wait_teammate` 收结论、`get_teammate_transcript` 只读看过程、`list_teammates` 盘点名册、`dismiss_teammate` 删除。调用形状、参数细节与上限数字以各自的工具描述为准。

- A teammate is a real, named child session with a fixed role and its own context: it never sees the parent conversation; later `assign_task` calls continue the **same** session. `assign_task` is for the **same** piece of work only (rework, follow-up, clarification); an unrelated new task starts a fresh teammate via `request_teammate` — do not `assign_task` it into an old teammate's session.
- A dispatch returns a handle, not a result: send the work, do your own part, then collect (`wait_teammate` for the result; `list_teammates` / `dismiss_teammate` manage the roster); never dispatch and sit idle.
- Host caps (session group, roster) and each tool's call behavior live in the tool descriptions, not here.

#### 创建：request_teammate
- 先 `list_teammates` 盘点名册（上下文压缩或重启后尤其）：同一件事的旧队友用 `assign_task` 续接，不相关的新任务才新建。
- `role` 填「可派发的角色」段列出的 **id**（不是名称）；省略即缺省 `general-purpose`。没有对口角色就派 `general-purpose`——未知或不可派发的 id 会被当场拒绝并列出可选项，别猜。
- 首件任务直接写进 `task`（可选；省略只建空闲队友，等 `assign_task` 派活）；写法同「下发」一节：自包含。
- `name` 是可选别名：只用 `[a-z0-9_-]`（长度上下限见描述）；`<角色>-0001` 形状被拒（自动号保留、删除后不复用）；重名报错时换名，或先删掉占名的旧队友。
- 角色在创建时锁定、续接不换；队友看不到父会话，没有提问通道，也不能再派队友（要继续拆的活写进它的汇报）。
- 被上限拒绝时：先 `wait_teammate` 收掉一个，或自己把这件事做完；名册满先按「删除」一节腾位。

#### 分配：谁接哪件活
- 一个队友只接一件可独立验证的活：互不依赖、写域不重叠的同一轮一起派（共用契约先定），有依赖的按顺序派；不要为了「分得细」把同一份活拆给两个队友。
- 一件事只给一个队友：同一件事的后续用 `assign_task` 续接；不相关的新任务新建队友，不续接旧队友。

#### 下发：task 正文与 assign_task
- 每次派活的 `task` 必须自包含：目标、范围（可写 / 只读边界）、硬约束、验收标准、要汇报什么——按「输入契约」写全；队友看不到本次对话。
- 同一件事的返工、补充、澄清用 `assign_task(teammate, task)`：它按自己的历史（上一轮产物、结论、工具结果）接着做。
- 队友在跑时普通 `assign_task` 被拒（`busy`，回执带当前 run 与状态）：等它这轮结束再派，或 `wait_teammate` 收结论；只想补一句约束、纠偏用 `insert=true` 插话——并进当前那一轮、下一个轮次边界生效，不新建一轮、不打断生成；它没在跑时被拒。没有任务队列。
- 需要操作者拍板的活不派：队友没有提问通道，只能回传阻塞点。

#### 收集：wait_teammate 与 get_teammate_transcript
- 只在后续步骤确实依赖它的结论时才 `wait_teammate`；不等它，跑完会自动回注「队友交付」（父会话空闲时自动开新轮）。
- `teammate` 省略（或 `any` / `*`，且没有同名队友）= 等任意一个：谁先到终态先回谁；`timeout_secs` 的缺省与上限见工具描述；超时不是失败（`running:true`，返回进展并交回控制权）——一次等够，别用默认值反复轮询；用户中途插话会立即结束等待（`interrupted:true`，不是失败）。
- 结论在 `output`；`has_result=false` 表示没正文也没结论卡——用 `get_teammate_transcript`（只读、可反复读、不影响交付）看它卡在哪一步；核对关键数字与步骤也用它，不用为每个数字重跑。
- 已交付过的那一份（`already_delivered:true`）默认只回一行摘要与取全文方式；要全文再传 `full=true`。
- 拿到结论按验收标准自己复核（读改过的文件、重跑验证），不照单全收。

#### 删除：dismiss_teammate
- 删除清掉队友的会话与全部历史（消息、run、绑定），**不可恢复**；回执带删前最后一份结论（`last_result`）——先读它，删完就再也读不到。
- 该删：结论已拿到且不再有同一件事的后续（回收名册名额）；名册满要腾位（先 `list_teammates` 找空闲且已了结的）；决定放弃一个跑偏或卡住的队友（`force=true` 先停后台任务与当前轮再删）；要用的名字被旧队友占着。
- 不该删：还没拿到结论、或还要续接同一件事的队友（历史与上下文一并没了）；在跑且没决定放弃的（默认拒绝并返回 `busy`）；别为腾并发名额杀掉还要结果的队友。
- 删后名册立刻空出一位；自动号不复用（旧名字不会指向新队友），别名可再用。

### File and metadata
One role per markdown file; the file stem is the role id (`my-role.md` → `my-role`). An optional frontmatter `id` must match that stem; a mismatch warns and the file is skipped. `<data directory>/Agents/example.md` is a reference sample only: it is never loaded as a role (case-insensitive `example` stem is skipped) and is overwritten from the built-in example at every startup. When asked to create a role/agent, read `<data directory>/Agents/example.md` first, copy it to a different `<id>.md`, and edit the copy. Frontmatter keys the host parses:

| Key | Meaning |
|---|---|
| `id` | optional; when present it must equal the file stem (filename without `.md`); a mismatch warns and the file is skipped; omitted → file name |
| `name` | display name; empty → file name |
| `description` | one-line "when to dispatch this role", falling back to the first line of `when_to_use`; put the trigger here, not the title |
| `when_to_use` (alias `whenToUse`) | longer routing note in the role list and preview |
| `tools` | capability groups `read` / `edit` / `command` / `mcp` / `ask` (`ask_user_question`). Omitted → unrestricted; `tools:` / `tools: []` → no workspace capability. Trims only workspace tools and questioning — `finish_task`, `todo_write`, goals are host-intrinsic, never trimmed; teammate tools are governed by `team_tools` |
| `allowed_mcp_servers` (alias `allowedMcpServers`) | MCP allow-list; omitted → all, `[]` → none |
| `dispatchable` | defaults to `false`; only explicit `true` (trailing `#` comment ignored) puts the role in the dispatch list for `request_teammate(role=…)` |
| `team_tools` | defaults to `false`; only explicit `true` (trailing `#` comment ignored) grants the six teammate tools (`request_teammate`, `assign_task`, `wait_teammate`, `list_teammates`, `get_teammate_transcript`, `dismiss_teammate`); teammate sessions never get them (depth limit 1) |
| `model` | optional model name for teammate sessions of this role (exact match against the configured model list, must be enabled; an unknown or disabled name rejects the request and lists the available names); omitted → the teammate uses the parent session's model when one is set, else the default |

Minimal role file skeleton (built-in reference):

```text
---
id: my-role
name: My Role
description: One-line trigger: when to dispatch this role
when_to_use: Longer routing note for the role list and preview
tools: read, edit, command, mcp
dispatchable: true
team_tools: false
---
## 职责边界
...
## 输入契约
...
## 输出契约
...
```

Unknown keys ignored. The built-in dispatchable role is `general-purpose`; `coder` is the default entry role (入口角色，不可派发) and is never dispatched as a teammate. Built-in roles carry `## 职责边界`, `## 输入契约`, `## 输出契约`. A user role meant for dispatch uses the same three-section shape. Built-in roles ship with the host — a user file with the same id is ignored.

### 职责边界
Each sub-agent does only its own part: a planner writes no implementation code, a reviewer is read-only, a researcher never modifies the subject. State the boundary in the role file; never leave it to the dispatcher.

### 输入契约
- Dispatch body is self-contained: goal, scope, constraints, acceptance criteria, what to report. A same-task continuation may refer to the teammate's own prior work; never assume it saw the parent conversation.
- Do not dispatch a task that needs the user to decide; a teammate has no question channel.
- One dispatch = one independently verifiable unit; independent units parallel, dependent units ordered.
- A teammate cannot apply for another teammate; put further decomposition in its report.

### 输出契约
- The role file's format, at minimum conclusion, evidence (files, commands, line numbers), unverified items. Report what you did, which files changed, which verification commands actually ran and their results, and what remains unverified or assumed.
- Self-contained delivery: never write "see above" or 见上文.
- Conclusion in the final paragraph — the host keeps the tail when a long answer is truncated.
- Not completable → report the closest real result, the exact gap, and the path already tried — never a fabricated success.
