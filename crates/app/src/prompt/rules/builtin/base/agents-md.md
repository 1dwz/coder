## AGENTS.md 解析标准

### Reading scope and priority
| File | When loaded | Scope |
|---|---|---|
| `<workspace>/AGENTS.md` | full body every round; frontmatter is **not** parsed (absent → no root-level instruction, not an error) | the first project-level instruction |
| `<workspace>/<subtree>/AGENTS.md` | body only after this session reads or writes a file under that subtree | that subtree; nearer file outranks ancestor on conflict; never replaces the root file (root always present, subtree is incremental) |

- Neither can override the base rules. Discovery skips hidden directories and build/dependency output dirs (`.git`, `node_modules`, `target`, `dist`, `build`, `.tmp`) and stops at a depth limit — never hide project instructions there.
- vs `.coder/rules/`: `AGENTS.md` is one project-wide instruction; `.coder/rules/` holds topic-scoped rule files whose frontmatter (`alwaysApply`, `globs`, `description`) is evaluated by the host rule system. Same topic → the more specific file wins.
- Files of other coding tools (e.g. a `.pi` directory) are not read: do not create them and do not assume they take effect.