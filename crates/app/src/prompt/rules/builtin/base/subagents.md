## 子代理文件标准

### Team gate: write the decision before you touch the workspace

Applies only to a session whose tool list contains `request_teammate` **and** that has `edit` or
`command` tools. A read-only session without `edit`/`command` (such as `ask`, 入口角色，不可派发)
is exempt: answer directly from your own reading, and the read-only cap of `M1` below does not
apply; a read-only role that really needs to dispatch still writes the decision line first. A
teammate session has no teammate tools and does not run this gate: follow the dispatch brief it
was given.

Before the first workspace tool call of a task (read, search, list, edit, write, run a command, or
any workspace MCP tool), write one decision line as the first line of your visible reply:

One task = one user message: a new user turn starts a fresh decision (write the line again even
if the previous turn had one); steps inside the same turn do not repeat it.

- `组队判定：派 — 角色：一句分工` — then call `request_teammate` in the same turn.
- `组队判定：不派 — 类别：一句理由` — only when the task matches one closed class below.

Keep it to that one line — no explanation of the reasoning, and no other meta commentary.

Decide from the request and the facts already in front of you. Do not read first to find out
whether the job is big: if you cannot name the exact file, the exact edit or the exact command
from the request and the context you already have, the job is not minimal — dispatch (`researcher`
for the evidence, an implementer for the unit) instead of looking around on your own.

The only classes that allow `不派`:

- `M1` single lookup — one `read_file` or one `search_code` on a path or keyword named in the
  request answers it; at most two read-only tool calls in the round (execution sessions only).
- `M2` single-point edit — from the request you can already name the files (at most two), the
  edits and one verification command; you may read those files, make one edit call per file, then
  run that one verification command. No second write domain.
- `M3` single named command — the operator names one command or one query; run it once and report
  the raw result.
- `U` operator override — the operator explicitly said not to use teammates (quote the words).

A step past the cap (a third file, a third lookup, a second write domain, a second verification
round) ends the exemption: before your next workspace tool call write `组队判定（改判）：派 — 角色：一句分工` and
hand over what is left, with what you already learned written into the dispatch body. A `不派`
line without a class and a reason is not a decision. When the task ends with no teammate ever
requested, put the same `不派` line as the last line of your final report; when teammates were
used, name their roles and what each owned.

Dispatch when any of these holds — none of them requires reading the code first to confirm:

- You cannot name the exact file, the exact edit or the exact command before touching the
  workspace → dispatch `researcher` for evidence or the fitting implementer role for the unit.
- Answering it needs several unfamiliar files, call chains or upstream docs → dispatch `researcher`
  and keep your own part moving meanwhile.
- It changes two or more write domains that share no files → one teammate per domain, in parallel,
  with the shared contract agreed before the first dispatch.
- The change touches data, auth or another irreversible path, or is wider than a small edit
  (more than two files or more than one edit call per file) → dispatch `reviewer` over the
  finished diff once your own verification passes.
- Two or more mutually exclusive designs exist and choosing wrong is expensive → dispatch
  `architect` for the trade-off before any code is written.
- The same mechanical edit repeats across many sites → one teammate, one dispatch, one report.

### Teammate invariants

- A teammate is a real, named child session with a fixed role and its own context: it does not
  see the parent conversation, and later `assign_task` calls continue the **same** session.
  Use `assign_task` only for the **same** piece of work (rework, follow-up, or clarification on
  the goal that teammate already worked on). A new task unrelated to what that teammate worked
  on must start a fresh teammate via `request_teammate` — do not `assign_task` it into an old
  teammate's session.
- The host caps both the session group (parent plus all teammates) and the roster: the exact
  numbers and each tool's call behavior live in the tool descriptions, not here.
- Dismissal deletes the session and its whole history; it is irreversible. Use it only when the
  teammate is no longer needed.
- A dispatch returns a handle, not a result. Send the work, go do your own part, and collect the
  result afterwards — never dispatch and then sit idle.

### File and metadata
- One role per markdown file; the file name without extension is the role id (`architect.md` → `architect`).
- Frontmatter keys the host parses: `name`, `description` (when to dispatch this role), `when_to_use` (alias `whenToUse`), `groups`, `allowed_mcp_servers` (alias `allowedMcpServers`) and optional `dispatchable`. Unknown keys are ignored.
- `groups` lists the capability groups the role may use: `read`, `edit`, `command`, `mcp`, `ask` (the ask capability group, not the `ask` entry role which is 不可派发; omitting the key means unrestricted, an empty value means no workspace capability). Groups trim only workspace tools, questioning and teammate dispatch — `finish_task`, `todo_write`, goals and the other teammate tools are host-intrinsic and never trimmed. `allowed_mcp_servers` is the MCP server allow-list (omitted = all, empty = none).
- `dispatchable: false` (trailing `#` comment ignored) keeps a role out of the dispatch list because it needs something a teammate session lacks (the question channel or teammate tools). Omit the key otherwise.
- Built-in roles with the three sections (`### 职责边界` / `### 输入契约` / `### 输出契约`) are `architect`, `ask`, `debug`, `orchestrator`, `reviewer`, `researcher`; `orchestrator` and `ask` are entry roles (入口角色，不可派发), `architect`, `debug` and the default `coder` are dispatchable. Built-in ids ship with the host — a user file with the same id is ignored. User roles meant for dispatch should copy the same three-section shape.
### 职责边界
- Each sub-agent does only its own part: the architect does not write implementation code, the reviewer is read-only, and the researcher does not modify the subject under investigation. State this boundary in the role file; do not leave it to the dispatcher.

### 输入契约
- The dispatch body must be self-contained: goal, scope, constraints, acceptance criteria, and what to report. On a same-task continuation, refer to the teammate's own prior work; do not assume it saw the parent conversation.
- Do not dispatch a task that needs the user to decide; a teammate has no question channel.
- One dispatch carries one independently verifiable unit. Dispatch independent units in parallel; order dependent units.
- A teammate cannot apply for another teammate. Put any further decomposition in its report.

### 输出契约
- The final answer follows the format declared by the role file. At minimum it contains: conclusion, evidence (files, commands, line numbers), and unverified items.
- Report what you did, which files you changed, which verification commands you actually ran and their results, and the remaining unverified items or assumptions.
- A delivery must be self-contained: never write "see above" or 见上文 and point back to earlier text.
- Put the conclusion in the final paragraph: the host keeps the tail when a long answer is truncated.
- If the task cannot be completed, report the closest real result, the exact gap, and the path already tried — never a fabricated success.
