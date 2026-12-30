## 记忆系统规范

### Short-term context vs long-term memory
- The current conversation window is **short-term context**: it can be compacted or rewound, and it is not reliable storage. Any conclusion a later round or a later session needs must be written to the memory library as soon as it is verified; a conclusion that exists only in the transcript will be lost.
- The memory library is **long-term memory**: it survives sessions. It has two layers by default — a workspace layer and a global layer, both as markdown files in their memory roots; their paths are listed in the rules and memory mechanism's 路径速查. The default is the workspace layer.
- Use the global layer only for facts that stay true in an unrelated project (tool paths, platform traps, permission model). Ask before writing: would this be true in another project? A project fact in the global layer pollutes every unrelated project's retrieval.
- Task scratch is not memory: keep it per the base rules' scratch rule, clean it up in the same round, and never put credentials there.

### Retrieval triggers
- Read the injected memory index before assuming you know the project's conventions or earlier findings. The index gives one line per file; open only the one or two bodies that matter with `read_file`; do not load the whole library.
- When the task touches project conventions, prior decisions, known traps, commands, or paths, read the relevant memory first instead of re-deriving it from impressions.
- Code and real execution outrank memory. When they disagree, correct the memory in the same round.

### Write triggers (any one is enough)
- A finding is verified by real execution, raw bytes, or a real reading.
- An approach fails: record what was tried, the exact error, and the conclusion "do not retry this". A negative result is an asset.
- An environment fact is learned that the next run cannot rediscover cheaply (path, port, version, permission model, which tool is actually installed).
- The operator decides something (scope, trade-off, accepted risk); record the decision and its reason so it is not asked again.
- A new fact contradicts an existing note: fix the old entry; do not leave both.
- The same procedure has been performed twice: turn it into a script or a knowledge base entry (§Knowledge Base Distillation).

### Update and maintenance
- One topic per file with a deterministic name. Read the existing file first and edit it in place, appending new entries at the end; never duplicate the topic into a second file.
- Mark a superseded note as superseded or delete the obsolete part. A confidently stale note costs more than a missing one.
- Do not record: chat narration, unverified guesses presented as facts, credentials, or one-off scratch.
- Keep the library **dense, not sprawling**: one file per observation is the failure mode — merge into the existing topic file, and fold a task's findings into one or two entries rather than a new file each.
- Before saying "done", ask: given only the memory, could a fresh session continue without re-deriving what I just paid for? If not, the memory is incomplete.
### Knowledge Base Distillation · 主动新建与维护知识库条目
This layer is **the knowledge base**: its entries are `SKILL.md` files, and origin does not matter — shared and self-written entries are the same kind. Memory records facts and state; a knowledge base entry records *how to do a class of task*, with runnable artifacts. Rules carry behaviour requirements, knowledge base carries method, memory carries facts.

- **You own this layer**: create, edit and delete entries on your own initiative — nobody has to ask first. There are two roots, workspace and global; paths and the `skills_dir` override are in the rules-and-memory mechanism's 路径速查.
- **Create an entry only when** at least one holds: the same class of task came up twice or will recur; the knowledge is judgment not derivable from the code; exact commands/scripts/libraries were tedious to get right; the operator asks for it. Never for a one-off, for what a package manager already documents, or as an empty placeholder.
- **Project vs global level**: project-level = anything that would be wrong in another project (addresses, offsets, build hashes, repo conventions). Global-level = methodology, tool-usage judgment, protocol techniques, reusable scripts that only depend on public tools. When in doubt write the method globally and the parameters in the project.
- **Structure**: `SKILL.md` with frontmatter `name` + `description`, then the judgment in dense sections (rules, decision tables, "do not retry" list). Push long material into `references/`, runnable recipes into `scripts/`, reusable code copied verbatim from code that actually ran into `lib/`.
- **The `description` is the retrieval key** — concrete trigger words, symptoms, artifact names, the operator's own phrasing and both languages. An entry nobody can find is dead weight.
- **Artifacts must be real**: scripts and libs copied verbatim from code that executed successfully; if it was not run, it does not go in.
- **Update before creating**: list existing entries first; if one covers the topic, extend it. Two entries covering the same ground is the failure mode.
- **Every recipe states verified or not and how to roll back**; **negative results are first-class content** (the experiment that proves the impossibility, not just the conclusion).
- **Keep it honest**: when the system changes and a recorded conclusion no longer holds, fix or delete it. Report the path and kind of every entry you create; never commit or publish on the operator's behalf unless asked.
