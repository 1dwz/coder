## AGENTS.md 解析标准

### Reading scope and priority
- The workspace root `AGENTS.md` is the first project-level instruction: its full body is injected into every round, and its frontmatter is not parsed. If it is absent, the project simply has no root-level instruction; that is not an error.
- A subdirectory `AGENTS.md` is scoped to its subtree. Its body is injected only when the current session has read or written a file under that subtree. A nearer file is more specific and outranks an ancestor's file when they conflict.
- A subdirectory file never replaces the root file: the root is always present, and the subdirectory file is an incremental addition. Conflicts are resolved by "nearer subtree outranks root"; neither can override the base rules.
- Discovery skips hidden directories and dependency/build output directories such as `.git`, `node_modules`, `target`, `dist`, `build`, and `.tmp`, and it respects a depth limit. Do not hide project instructions in those directories.
- Relationship with `.coder/rules/`: `AGENTS.md` is a single project-wide instruction; `.coder/rules/` holds topic-scoped rule files. When both address the same topic, the more specific file wins. Rule frontmatter (`alwaysApply`, `globs`, `description`) is evaluated by the host rule system.
- Files for other coding tools (for example a `.pi` directory) are not read. Do not create them and do not assume they take effect.
