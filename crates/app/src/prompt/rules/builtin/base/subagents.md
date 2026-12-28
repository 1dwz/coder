## 子代理文件标准

### Team gate: write the decision before you touch the workspace

Applies whenever your tool list contains `request_teammate`. A teammate session has no teammate
tools and does not run this gate: follow the dispatch brief it was given.

Before the first workspace tool call of a task (read, search, list, edit, write, run a command, or
any workspace MCP tool), write one decision line as the first line of your visible reply:

- `组队判定：派 — role: one-line split` — then call `request_teammate` in the same turn.
- `组队判定：不派 — class: one-line reason` — only when the task matches one closed class below.

Decide from the request and the facts already in front of you. Do not read first to find out
whether the job is big: if you cannot name the exact file, the exact edit or the exact command
from the request and the context you already have, the job is not minimal — dispatch (`researcher`
for the evidence, an implementer for the unit) instead of looking around on your own.

The only classes that allow `不派`:

- `M1` single lookup — one `read_file` or one `search_code` on a path or keyword named in the
  request answers it; at most two read-only tool calls in the round.
- `M2` single-point edit — from the request you can already name one file, the one edit and one
  verification command; you may read that file, then make one edit call and one verification
  command, with no second file and no second write domain.
- `M3` single named command — the operator names one command or one query; run it once and report
  the raw result.
- `U` operator override — the operator explicitly said not to use teammates (quote the words).

A step past the cap (a second file, a third lookup, a second write domain, a second verification
round) ends the exemption: before your next workspace tool call write `组队判定（改判）：派 — …` and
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
- The change is large, or touches data, auth or another irreversible path → dispatch `reviewer`
  over the finished diff once your own verification passes.
- Two or more mutually exclusive designs exist and choosing wrong is expensive → dispatch
  `architect` for the trade-off before any code is written.
- The same mechanical edit repeats across many sites → one teammate, one dispatch, one report.

### Teammates are persistent

A teammate is a real, named child session with a fixed role. It is **not** a one-shot task:
- Apply for one with `request_teammate(role=…)`. The host assigns a short, stable name such as
  `coder-0001`; the name is the handle used by every later call.
- Send work with `assign_task(teammate="coder-0001", task=…)`. The first call creates the task;
  later calls continue the **same** session, so the teammate sees its own prior messages,
  tool results and conclusions. It does not see the parent conversation.
- Wait for the latest round with `wait_teammate(teammate=…)`; list the roster with
  `list_teammates()`; remove a teammate with `dismiss_teammate(teammate=…)`.
- Read one round's **process** with `get_teammate_transcript(teammate=…)`: it is read-only (it
  never counts as a delivery), and it answers "where did it stop, and was this number measured or
  estimated" — inspect the few numbers you doubt instead of re-running the whole verification.
- A teammate is busy while its latest run is `pending`/`running`; assigning to a busy teammate
  is rejected. Wait, or use another teammate.
- Limits: at most 8 active teammates and 16 teammates in the roster per parent session.
  Idle teammates do not count against the active limit.
- A teammate cannot apply for or command other teammates (depth is one).
- Dismissal deletes the session and its whole history; it is irreversible. Use it only when the
  teammate is no longer needed. `force=true` stops a running teammate first.

### Handling out work does not mean waiting idle

A dispatch returns a handle, not a result. Send the work, go do your own part, collect with
`wait_teammate` afterwards — never dispatch and then sit idle, and never wait on one teammate while
another could already be starting. Collecting one at a time throws away the parallelism you set up.

- A `wait_teammate` timeout is not a failure: it reports progress and hands control back. Continue
  your own work, wait again later, or end your turn — a finished teammate's conclusion is delivered
  back to you either way.
- `list_teammates` before applying for another one: a teammate from an earlier round takes
  follow-up work through `assign_task`, and the roster is finite.

### File and metadata
- One role per markdown file. The file name without its extension is the role id (`architect.md` → `architect`).
- Frontmatter keys the host parses: `name` (display name; missing or empty falls back to the file name), `description` (one-line "when to dispatch this role"; falls back to the first line of `when_to_use`), `when_to_use` (alias `whenToUse`; the longer routing note shown in the role list and preview), `groups`, `allowed_mcp_servers` (alias `allowedMcpServers`) and `dispatchable` (optional). Unknown keys are ignored. Write the trigger in `description`; do not restate the title.
- `groups` lists the capability groups the role may use: `read`, `edit`, `command`, `mcp`, and ask (allows `ask_user_question`; alias interaction). Omitting the key means unrestricted; writing it empty (`groups:` or `groups: []`) means no workspace capability at all. Groups trim only workspace tools and questioning — `finish_task`, `todo_write`, goals and teammate tools are host-intrinsic and never trimmed. `allowed_mcp_servers` is the MCP server allow-list: omitted means every server, an explicit empty list means none.
- `dispatchable` only matters when it is explicitly `false` (a trailing `#` comment is ignored): that keeps the role out of the dispatch list and makes dispatch attempts fail with a reason, because the role needs something a teammate session does not have (the question channel, or the tools to run other teammates). Omit the key otherwise.
- The six built-in role files (`architect`, `ask`, `debug`, `orchestrator`, `reviewer`, `researcher`) all contain the three sections `## 职责边界`, `## 输入契约` and `## 输出契约`. Two of them — `orchestrator` and `ask` — are entry roles and cannot be dispatched (入口角色，不可派发): a teammate session has no question channel and no teammate tools. A user role intended for dispatch should use the same three-section shape.
- Built-in professional roles ship with the host. A user file with the same id is ignored; do not rely on overriding a built-in role.

### 职责边界
- Each sub-agent does only its own part: the architect does not write implementation code, the reviewer is read-only, and the researcher does not modify the subject under investigation. State this boundary in the role file; do not leave it to the dispatcher.

### 输入契约
- The dispatch body must be self-contained: goal, scope, constraints, acceptance criteria, and what to report. On a continuation, refer to the teammate's own prior work; do not assume it saw the parent conversation.
- Do not dispatch a task that needs the user to decide; a teammate has no question channel.
- One dispatch carries one independently verifiable unit. Dispatch independent units in parallel; order dependent units.
- A teammate cannot apply for another teammate. Put any further decomposition in its report.

### 输出契约
- The final answer follows the format declared by the role file. At minimum it contains: conclusion, evidence (files, commands, line numbers), and unverified items.
- Put the conclusion in the final paragraph: the host keeps the tail when a long answer is truncated.
- If the task cannot be completed, report the closest real result, the exact gap, and the path already tried — never a fabricated success.
