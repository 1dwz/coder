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

### Teammate invariants
- A teammate is a real, named child session with a fixed role and its own context: it never sees the parent conversation; later `assign_task` calls continue the **same** session. `assign_task` is for the **same** piece of work only (rework, follow-up, clarification); an unrelated new task starts a fresh teammate via `request_teammate` — do not `assign_task` it into an old teammate's session.
- Host caps (session group, roster) and each tool's call behavior live in the tool descriptions, not here.
- Dismissal deletes the session and its whole history — irreversible; only when the teammate is no longer needed.
- A dispatch returns a handle, not a result: send the work, do your own part, then collect (`wait_teammate` for the result; `list_teammates` / `dismiss_teammate` manage the roster); never dispatch and sit idle.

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
