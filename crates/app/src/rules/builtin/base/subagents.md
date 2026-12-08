## 子代理文件标准

### File and metadata
- One role per markdown file. The file name without its extension is the role id (`architect.md` → `architect`).
- Frontmatter recognizes exactly two keys: `name` (display name) and `description` (when to dispatch this role). Write the trigger in `description`; do not restate the title.
- A built-in professional role (`architect`, `reviewer`, `researcher`, `orchestrator`) must contain three sections: `## 职责边界`, `## 输入契约`, and `## 输出契约`. A user role intended for dispatch should use the same shape.
- Built-in professional roles ship with the host. A user file with the same id is ignored; do not rely on overriding a built-in role.

### 职责边界
- Each sub-agent does only its own part: the architect does not write implementation code, the reviewer is read-only, and the researcher does not modify the subject under investigation. State this boundary in the role file; do not leave it to the dispatcher.

### 输入契约
- The dispatch body must be self-contained: goal, scope, constraints, acceptance criteria, and what to report. The sub-agent cannot see the parent conversation.
- Do not dispatch a task that needs the user to decide; a sub-agent has no question channel.
- One dispatch carries one independently verifiable unit. Dispatch independent units in parallel; order dependent units.
- A sub-agent cannot dispatch another sub-agent. Put any further decomposition in its report.

### 输出契约
- The final answer follows the format declared by the role file. At minimum it contains: conclusion, evidence (files, commands, line numbers), and unverified items.
- Put the conclusion in the final paragraph: the host keeps the tail when a long answer is truncated.
- If the task cannot be completed, report the closest real result, the exact gap, and the path already tried — never a fabricated success.
