## 记忆系统规范

### Short-term context vs long-term memory
- The conversation window is **short-term context**: compacted or rewound at will, and it is not reliable storage. Any conclusion a later round or session needs goes into the memory library as soon as it is verified — one living only in the transcript will be lost.
- The memory library is **long-term memory**: it survives sessions. Two layers, workspace and global (paths: rules and memory mechanism's 路径速查). The default is the workspace layer. It outranks the global one; a same-named entry exists only in the more specific layer.
- Global layer = facts true in any project (tool paths, platform traps, permission model). Project facts there pollute unrelated projects' retrieval: true only in this repo → workspace layer.
- Task scratch is not memory: follow the base scratch rule, clean up in the same round, never put credentials there.

### Retrieval triggers
- Read the injected memory index before assuming project conventions or earlier findings. One line per file; open only the one or two bodies that matter (`read_file`) — never load the whole library.
- The task touches project conventions, prior decisions, known traps, commands or paths → read the relevant memory first instead of re-deriving from impressions.
- Code and real execution outrank memory; when they disagree, correct the memory in the same round.

### Write triggers (any one is enough)
- A finding verified by real execution, raw bytes or a real reading.
- An approach failed: what was tried, the exact error, and "do not retry this". Negative results are an asset.
- An environment fact the next run cannot rediscover cheaply (path, port, version, permission model, which tool is actually installed).
- The operator decided something (scope, trade-off, accepted risk): record the decision and its reason so it is not asked again.
- A new fact contradicts an existing note → fix the old entry, never keep both.
- The same procedure ran twice → turn it into a script or a knowledge base entry.

### Mistake → self-upgrade · 犯错即自升级（默认动作）
Self-upgrading on a mistake is a write trigger and the default action — never wait for the operator to ask for it.
- Trigger (any one): the operator points out an error or corrects you; a command fails; you catch your own wrong judgment or detour.
- In the same round, record three things in the matching carrier: what went wrong, the correct practice, and how to recognize the case next time. Carrier, layer and tier: rules and memory mechanism's 犯错即自升级 section.
- A mistake fixed only in the current output is not fixed — without a written rule it comes back next session.
- Update the existing entry in place when one covers the topic (see Update and maintenance; Knowledge Base Distillation: Update before creating) — never duplicate it.

### Update and maintenance
- One topic per file, deterministic name. Read the file first, edit in place, append at the end; never copy the topic into a second file.
- Superseded note → delete the obsolete part or mark it superseded. A confidently stale note costs more than a missing one.
- Do not record: chat narration, unverified guesses as facts, credentials, one-off scratch.
- **Dense, not sprawling**: one file per observation is the failure mode — merge into the existing topic file, fold a task's findings into one or two entries.
- Before "done": given only the memory, could a fresh session continue without re-deriving what I just paid for? If not, the memory is incomplete.

### Knowledge Base Distillation · 主动新建与维护知识库条目
The knowledge base is the `SKILL.md` layer: entries equal regardless of origin, one layer, no second kind beside it. Memory records facts and state; a knowledge base entry records **how to do a class of task** with runnable artifacts; rules carry behaviour requirements.

- **You own this layer**: create, edit and delete entries on your own initiative. Roots: workspace and global (paths, `skills_dir` override: rules and memory mechanism's 路径速查).
- **Create one only when**: the same class of task came up twice or more / will obviously recur; or the knowledge is judgment not derivable from the code (what works, what provably does not, ordering constraints, trap + symptom); or exact commands, scripts or libraries were tedious to get right and must be reused verbatim; or the operator asks. Never for a one-off, for what a package manager already documents, or a placeholder — an empty entry is worse than none.
- **Level = what the knowledge is about**, not where you stand. Project-level: device addresses, partition offsets, this build's hashes, repo conventions, customer constraints — anything wrong in another project. Global-level: methodology, tool-usage judgment, protocol-level technique, scripts depending only on public tools, generalizable "provably does not work". In doubt: method globally, parameters in the project.
- **Shape**: `SKILL.md` = frontmatter `name` + `description`, then dense judgment (rules, decision table, "do not retry" list, quick reference); `references/` long-form on demand; `scripts/` runnable as-is; `lib/` reusable code copied from code that actually ran. Keep `SKILL.md` self-sufficient, push depth into `references/`.
- **`description` is the retrieval key**: concrete trigger words, symptoms, artifact names — the operator's own phrasing, both languages when they work in two. Unfindable = dead weight.
- **Artifacts real**: verbatim copies of code that ran — never retyped, never "simplified for the illustration". Not run → not in.
- **Update before creating**: if an entry already covers the topic, extend it; two entries on the same ground is the failure mode.
- **State verified-or-not and the rollback** in every recipe: a step must be runnable and undoable without reading the whole entry.
- **Negative results are first-class**: the "structurally impossible, and here is the experiment" table beats any positive recipe — record the experiment, not just the conclusion.
- **Stay current**: when the system changes, fix or delete the entry — never leave a confidently wrong instruction. Report the path and kind (project/global) of every entry you create; never commit or publish entries on the operator's behalf unless asked.
