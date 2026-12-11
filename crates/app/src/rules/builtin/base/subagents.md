## 子代理文件标准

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

### Solo is a decision, not the default

A teammate is a real execution lane. Using it is a decision you state out loud, never a reward
reserved for work that already looks huge. Before starting anything that spans more than one file,
run one check:

- Answering it needs several unfamiliar files, call chains or upstream docs → dispatch
  `role="researcher"` and keep your own part moving meanwhile.
- It changes two or more write domains that share no files → one teammate per domain, in parallel,
  with the shared contract agreed before the first dispatch.
- The change is large, or touches data, auth or another irreversible path → dispatch
  `role="reviewer"` over the finished diff once your own verification passes.
- Two or more mutually exclusive designs exist and choosing wrong is expensive → dispatch
  `role="architect"` for the trade-off before any code is written.
- The same mechanical edit repeats across many sites → one teammate, one dispatch, one report.

Stay solo when the whole job is one file, one step, one runnable check, or the answer is already in
front of you. That is a valid outcome. What is not valid is silently grinding through a multi-day job
alone: if you keep it solo although the work did span several files, say so in one line and say why.

### Handling out work does not mean waiting idle

A dispatch returns a handle, not a result. Send the work, go do your own part, collect with
`wait_teammate` afterwards — never dispatch and then sit idle, and never wait on one teammate while
another could already be starting. Collecting one at a time throws away the parallelism that
justified the dispatch in the first place.

- A `wait_teammate` timeout is not a failure: it reports progress and hands control back. Continue
  your own work, wait again later, or end your turn — a finished teammate's conclusion is delivered
  back to you either way.
- `list_teammates` before applying for another one: a teammate from an earlier round takes
  follow-up work through `assign_task`, and the roster is finite.

### File and metadata
- One role per markdown file. The file name without its extension is the role id (`architect.md` → `architect`).
- Frontmatter recognizes three keys: `name` (display name), `description` (when to dispatch this role), and `dispatchable` (optional). Write the trigger in `description`; do not restate the title. `dispatchable` only matters when it is `false`: that keeps the role out of the dispatch list and makes dispatch attempts fail with a reason, because the role needs something a teammate session does not have (the question channel, or the tools to run other teammates). Omit the key otherwise.
- A built-in professional role (`architect`, `reviewer`, `researcher`, `orchestrator`) must contain three sections: `## 职责边界`, `## 输入契约`, and `## 输出契约`. A user role intended for dispatch should use the same shape — `orchestrator` is an entry role and cannot be dispatched, because a teammate session is not given the dispatch tools.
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
