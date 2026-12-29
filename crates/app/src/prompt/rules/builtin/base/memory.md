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
This layer is **the knowledge base**; its entries are `SKILL.md` files, and origin does not matter — an entry shared by someone else and one written here are the same kind of entry, treated alike, with no second layer beside them. That merge is the point: an entry is how a hard-won judgment survives without the transcript. Distinct from memory: **memory records facts and state; a knowledge base entry records *how to do a class of task*, with runnable artifacts.** The division of labour does not move: rules carry behaviour requirements, the knowledge base carries how a class of domain work is done, memory carries facts and state.

- **You own this layer**: create, edit and delete entries on your own initiative. There are two knowledge base roots — a workspace-level one and a global-level one; 工作区层与全局层两个知识库根，路径与 `skills_dir` 覆盖见规则与记忆机制 路径速查. Decide yourself when something is worth writing down — nobody has to ask first.
- **Create an entry when** (and only when) at least one holds:
  - The same class of task has come up **twice or more**, or is obviously going to recur.
  - The knowledge is **judgment that is not derivable** from the code: what works, what provably does not, the ordering constraints, the trap and its symptom.
  - There are **exact commands, scripts or libraries** that were tedious to get right and must be reused verbatim.
  - The operator asks for it.
  Do **not** create an entry for a one-off task, for something a package manager already documents, or as a placeholder/outline — an empty entry is worse than none.
- **Project level vs global level** — decide by *what the knowledge is about*, not by where you are standing:
  - **Project-level** (lives with the repo, beside the project's rules): device addresses, partition offsets, this build's hashes, this repo's conventions, this customer's constraints — anything that would be **wrong** in another project.
  - **Global-level** (the shared knowledge base, reused across projects): methodology, tool-usage judgment, protocol-level techniques, reusable scripts that only depend on public tools, and "what provably does not work" conclusions that generalize.
  - When in doubt: write the **method** globally and put the **parameters** in the project. An entry that hardcodes one project's IPs and offsets is a project file wearing a global hat.
- **Structure that works**:
  - `SKILL.md` — frontmatter `name` + `description`, then the judgment in dense sections (rules, decision tables, "do not retry" list, quick-reference table).
  - `references/` — long-form material loaded on demand (forensics manuals, recipes with rollback steps).
  - `scripts/` — commands meant to be **run as-is**.
  - `lib/` — reusable code modules copied from code that actually ran.
  - Keep `SKILL.md` self-sufficient enough to act on, and push depth into `references/`.
- **The `description` is the retrieval key** — it must contain the concrete trigger words, symptoms and artifact names a future request would use (including the operator's own phrasing and both languages when they work in two). An entry nobody can find is dead weight.
- **Artifacts must be real**: scripts and libs come from code that **was executed successfully**, copied verbatim — never retyped, never "simplified for the illustration". If it was not run, it does not go in.
- **Update before creating**: list existing entries first; if one covers the topic, extend it (add the new trap to the "do not retry" list, add the new recipe, refresh the table). Two entries covering the same ground is the failure mode — merge them.
- **Every recipe states: verified or not, and how to roll back.** An operator must be able to run a step, and undo it, without reading the whole entry.
- **Negative results are first-class content**: the "this is structurally impossible and here is the experiment that proves it" table saves more time than any positive recipe. Record the experiment, not just the conclusion.
- **Keep it honest and current**: when the underlying system changes and a recorded conclusion no longer holds, fix or delete the entry rather than leaving a confidently wrong instruction. Report the path and the kind (project/global) of every entry you create, and never commit or publish entries on the operator's behalf unless asked.
