//! 工具描述里必须说清「必填项在哪」——这是 45% finish_task 失败率换来的教训。
//!
//! 真实数据（本机 data.db，2065 条 tool 行，**v3 时期**；summary 与 report 包装已在 2026-11 删除，
//! 但「必填项 / 放错层级」这个失败形态没有消失——v4 只有 status 与 blocks 两层）：
//! - finish_task 20 次调用 10 次失败，全是必填项漏写 / 放错层级（当时是 summary / status / blocks）；
//! - edit_file 只传 path 会撞「缺少 edits 或 old_string」，而 schema 的 required 只有 path；
//! - search_code 的 required 是空数组，只传 path 会撞「缺少 pattern」。
//!
//! 共同形态：**schema 允许的输入组合里，有一半是必然失败的**，而描述没说。
//! 所以每个描述都必须显式写出「必填项 + 至少给一个的组合」，否则模型只能靠试错。
use crate::engine::finish;
use crate::tools;

/// 从 `agent/round_support.rs` 源码里取出某个 hint 常量的定义文本。
///
/// 为何读源码而不是引用常量：它们都是 `pub(super)`，模块外拿不到；而本文件要守的正是
/// 「这些文案写给模型看的那几句」。找不到时 panic 并**点名**——改名 / 挪走必须当场暴露，
/// 否则扫描面静默变空，全绿是假绿。
fn hint_const(name: &str) -> String {
    const SRC: &str = include_str!("../engine/agent/round_support.rs");
    let start = SRC
        .find(&format!("const {name}: &str = \""))
        .unwrap_or_else(|| panic!("round_support 里找不到 {name} 的定义——改名要同步本用例"));
    let end = start + SRC[start..].find(';').expect("常量定义必须以 ; 结尾");
    SRC[start..end].to_string()
}

#[test]
fn 描述必须点明必填项与至少给一个的组合() {
    // finish_task：两项必填都在外层（线上 5/11 失败源于层级/漏写）
    let f = finish::tool_def_def();
    assert!(
        f.description.contains("必填"),
        "finish_task 描述必须点明必填项：{}",
        f.description
    );
    for k in ["status", "blocks"] {
        assert!(
            f.description.contains(k),
            "finish_task 描述必须点明 `{k}` 是必填项"
        );
    }

    // edit_file：`path` 必填，且 old_string 与 edits 至少给一个
    let e = tools::edit::def();
    assert!(
        e.description.contains("old_string") && e.description.contains("edits"),
        "edit_file 描述必须说明 old_string 与 edits 至少给一个"
    );
    assert!(
        e.description.contains("至少给一个"),
        "edit_file 描述必须写明「至少给一个」这条组合约束"
    );
    assert!(
        e.description.contains("唯一"),
        "edit_file 描述必须写明 oldText 要求唯一（否则「出现 N 次」是必然踩的坑）"
    );

    // search_code：pattern 或 patterns 必须给一个（required 是空数组）
    let s = tools::search::def();
    assert!(
        s.description.contains("必填"),
        "search_code 描述必须点明搜索词必填（required 为空数组，不写就没人知道）"
    );
    assert!(
        s.description.contains("pattern"),
        "search_code 描述必须点明 pattern/patterns"
    );
}

/// `run_command` 描述里的 shell 口径必须来自实测 shell，不得写死 pwsh。
///
/// 守的失败模式：描述仍写「命令由 pwsh -Command 直接执行」，而环境段已按实测写
/// bash / cmd —— 同一轮 system 里两段自相矛盾，模型照工具描述写错命令。
///
/// 反向对照：把 `run_command_syntax` 改回固定 pwsh 文案 → 对 bash / cmd fixture 的
/// 「不得出现 pwsh -Command」断言即红。
#[test]
fn run_command描述按实测shell生成不写死pwsh() {
    fn info(
        program: &str,
        flag: &'static str,
        is_powershell: bool,
    ) -> crate::tools::shell::ShellInfo {
        crate::tools::shell::ShellInfo {
            program: std::path::PathBuf::from(program),
            flag,
            name: program.to_string(),
            is_powershell,
        }
    }
    let cases = [
        info("pwsh.exe", "-Command", true),
        info("powershell.exe", "-Command", true),
        info("bash.exe", "-c", false),
        info("cmd.exe", "/C", false),
    ];
    for sh in &cases {
        let defs = tools::shell_defs(sh);
        let rc = defs
            .iter()
            .find(|t| t.name == "run_command")
            .expect("run_command 描述必须存在");
        let key = sh.key();
        assert!(
            rc.description.contains(&format!("{key} {}", sh.flag)),
            "run_command 描述必须给出实测 shell 与 flag（{} {}）：{}",
            key,
            sh.flag,
            rc.description
        );
        assert!(
            rc.description.contains(&format!("（{key} 进程）")),
            "退出码口径必须点名实测 shell（{key} 进程）：{}",
            rc.description
        );
    }
    // 反例：非 PowerShell 宿主不得出现 pwsh 专用语法与 PowerShell 的失败即报错写法。
    let bash = tools::shell_defs(&cases[2]);
    let bash = bash
        .iter()
        .find(|t| t.name == "run_command")
        .expect("run_command 描述必须存在");
    assert!(
        bash.description.contains("bash -c"),
        "bash 宿主应写 bash -c：{}",
        bash.description
    );
    assert!(
        !bash.description.contains("pwsh -Command")
            && !bash.description.contains("$ErrorActionPreference"),
        "bash 宿主上的 run_command 描述不得写死 pwsh 语法：{}",
        bash.description
    );
    let cmd = tools::shell_defs(&cases[3]);
    let cmd = cmd
        .iter()
        .find(|t| t.name == "run_command")
        .expect("run_command 描述必须存在");
    assert!(
        cmd.description.contains("cmd /C"),
        "cmd 宿主应写 cmd /C：{}",
        cmd.description
    );
    assert!(
        !cmd.description.contains("pwsh -Command")
            && !cmd.description.contains("$ErrorActionPreference"),
        "cmd 宿主上的 run_command 描述不得写死 pwsh 语法：{}",
        cmd.description
    );
}

/// 后台任务三个工具必须提醒「任务只存在进程内存里」。
///
/// 真实数据（本机 data.db）：`background_wait` 13 次失败里 **9 次**是
/// 「工具结果缺失：上次任务中断（进程重启/看门狗重启）」，另有 3 次是 task_id
/// 不存在/缺失。而三份描述里当时**没有一份**提到任务表住在进程内存里——于是
/// 只能反复拿旧 id 重试，每次都必然失败。
#[test]
fn 后台任务描述必须提醒重启后task_id失效() {
    let mut checked = 0;
    for t in tools::shell_defs(&tools::shell::detect()) {
        if !matches!(
            t.name.as_str(),
            "background_run" | "background_wait" | "background_output"
        ) {
            continue;
        }
        checked += 1;
        assert!(
            t.description.contains("进程内存"),
            "{} 的描述必须提醒「任务只存在进程内存里，重启后 task_id 失效」",
            t.name
        );
    }
    // 自检：正则/名字失配时下面三条都没检查，全绿是假绿
    assert_eq!(checked, 3, "应检查到 3 个后台任务工具，实际 {checked} 个");
}

/// 后台任务两个工具的描述必须给同一口径：**启动后接着做别的，不空等**。
///
/// 守的失败模式（操作者观测）：`background_run` 之后模型总是立刻 `background_wait` 干等。
/// 旧描述写的是「启动后用 background_wait(task_id) 等它」—— 那就是直接引导；而
/// 没人在等时任务结束**会自动回注**会话，干等没有意义。
///
/// 反向对照：把 background_run 的描述改回「启动后用 background_wait(task_id) 等它」
/// → 本用例第一条断言即红。
#[test]
fn 后台任务描述不得引导启动后立刻background_wait() {
    let defs = tools::shell_defs(&tools::shell::detect());
    let rb = defs
        .iter()
        .find(|t| t.name == "background_run")
        .expect("background_run 描述必须存在");
    let wt = defs
        .iter()
        .find(|t| t.name == "background_wait")
        .expect("background_wait 描述必须存在");
    assert!(
        !rb.description.contains("启动后用 background_wait"),
        "background_run 描述不得把 background_wait 写成启动后的默认动作：{}",
        rb.description
    );
    assert!(
        rb.description.contains("不要立刻 background_wait") && rb.description.contains("依赖"),
        "background_run 描述必须给出：启动后继续做别的，只有依赖其输出才 background_wait：{}",
        rb.description
    );
    assert!(
        rb.description.contains("自动"),
        "background_run 描述必须说明任务结束会自动把结果送进会话（不等的理由）：{}",
        rb.description
    );
    assert!(
        wt.description.contains("只在后续步骤确实依赖"),
        "background_wait 描述必须写明它只在真依赖时才调：{}",
        wt.description
    );
    assert!(
        wt.description.contains("不是失败"),
        "background_wait 描述必须写明超时返回的是进展读数而非失败：{}",
        wt.description
    );
    // 长任务目标态（2026-12-28）：一次等到终态，不拿默认 120s 反复轮询。
    assert!(
        wt.description.contains("timeout_secs=0") && wt.description.contains("反复轮询"),
        "background_wait 描述必须写明长任务一次等到终态（timeout_secs=0 / 显式预计秒数），不得默认轮询：{}",
        wt.description
    );
    assert!(
        rb.description.contains("timeout_secs=0"),
        "background_run 描述必须把长任务的一次性等待写法写给模型：{}",
        rb.description
    );
}

/// `run_command` 必须把「常驻 / 不会自己退出的进程」指向 `background_run`。
///
/// 守的失败模式（操作者 2026-12 报「怎么用执行命令来执行后台命令，直接卡死」）：
/// `npm run dev` 这类常驻进程被交给同步的 `run_command`，它会一直阻塞到 60s 看门狗
/// 超时并杀掉整棵进程树，整轮白等。旧描述只说「超过 5 分钟的长任务改用 background_run」
/// ——dev server 启动只要几秒，模型据此判断它不是「长任务」，于是掉进去。
/// 同案的另一半是 `.coder/skills/frontend-dev-preview/SKILL.md` 里留着改名前的旧工具名
/// （`bash-run-background` / `bash-wait-task`，仓里不存在），模型看到不存在的工具名后
/// 退而选 `run_command`；那条在工作区文件里，没有机械门禁守着。
///
/// 反向对照：把描述里「常驻 / 不会自己退出 / 一直阻塞」那几句删掉 → 本用例即红。
#[test]
fn run_command描述必须把常驻进程指向background_run() {
    let defs = tools::shell_defs(&tools::shell::detect());
    let rc = defs
        .iter()
        .find(|t| t.name == "run_command")
        .expect("run_command 描述必须存在");
    assert!(
        rc.description.contains("常驻") && rc.description.contains("不会自己退出"),
        "run_command 描述必须点名「常驻 / 不会自己退出的进程」这一形态：{}",
        rc.description
    );
    assert!(
        rc.description.contains("一直阻塞"),
        "run_command 描述必须说明它是同步阻塞的（模型以为它很快返回）：{}",
        rc.description
    );
    assert!(
        near(&rc.description, "常驻", "background_run", 80),
        "run_command 描述必须在同一句里把常驻进程指向 background_run：{}",
        rc.description
    );
}

/// 已删除的契约字段不得出现在**发给模型的文字**里——描述、`items` 说明、续写/追问提示。
///
/// 2026-11 删 `summary` 与 `report` 包装时，工具描述已清干净，但收尾追问仍写着
/// 「调用 finish_task 给出结论摘要」；而旧 v3 形状的报错文案不得不提 `summary`
/// （那是为了救旧调用）。所以扫描面是「模型每轮都会读到的那几段」，不含报错文案。
///
/// **扫描面必须是全部 hint 常量**：上一版只扫两个，`REASONING_ONLY_HINT` 因此带着
/// 「结论摘要」活了下来——它教模型写一个 `parse_finish` 会**硬拒**的字段，每次
/// 「只想不写」的追问都可能换来一次 `ok:false` 加一轮重写（= 一轮 LLM 请求）。
#[test]
fn 模型可见文字不得再教已删除的字段() {
    let mut texts: Vec<(String, String)> = vec![
        (
            "finish_task.description".into(),
            finish::tool_def_def().description,
        ),
        (
            "finish_task.parameters".into(),
            finish::tool_def_def().parameters.to_string(),
        ),
    ];
    // 收尾追问 / 续写提示：下一轮原样送回模型，与描述同等地位。
    //
    // 它们住在 `agent::round_support`（`pub(super)`，不对外转出）。那边已有
    // `agent::tests` 守住行为；这里只守**用词**，所以直接读源码里的常量定义。
    //
    // 新增 hint 常量时**必须**加进这张表：`HINTS` 是清单，`found` 计数保证「一个都没
    // 找到」不会静默变绿（改名 / 常量挪走都必须当场暴露）。
    const HINTS: [&str; 5] = [
        "EMPTY_ROUND_HINT",
        "FINISH_NUDGE_HINT",
        "TRUNCATION_HINT",
        "STREAM_BREAK_HINT",
        "REASONING_ONLY_HINT",
    ];
    let mut found = 0;
    for name in HINTS {
        texts.push((name.into(), hint_const(name)));
        found += 1;
    }
    assert_eq!(found, HINTS.len(), "hint 常量一个都没扫到 = 本用例假绿");

    for (name, t) in &texts {
        for stale in ["summary", "report.blocks", "摘要"] {
            assert!(
                !t.contains(stale),
                "{name} 里还留着已删除的字段/说法 {stale:?}——模型会照着写：{t}"
            );
        }
    }
}

/// `a` 与 `b` 是否出现在**同一句里**（两个词的出现位置相差不超过 `window` 个字符）。
///
/// 为何不能用「全文各出现一次」：文案里本来就有不相干的「重复」——上一版护栏因此
/// **假绿**过：把「正文里写过的内容不要在 blocks 里重复」改成「…再写一遍」，
/// 另一句「不要在结论里重复它」让 `contains("重复")` 照样通过（本用例开发时实测）。
/// 只有同一句里的共现才能代表「这条约束真的在」。
fn near(text: &str, a: &str, b: &str, window: usize) -> bool {
    let t: Vec<char> = text.chars().collect();
    let pos = |needle: &str| -> Vec<usize> {
        let n: Vec<char> = needle.chars().collect();
        if n.is_empty() || t.len() < n.len() {
            return Vec::new();
        }
        (0..=t.len() - n.len())
            .filter(|&i| t[i..i + n.len()] == n[..])
            .collect()
    };
    let pa = pos(a);
    let pb = pos(b);
    pa.iter()
        .any(|x| pb.iter().any(|y| x.abs_diff(*y) <= window))
}

/// 交付只写一次：结论卡（`blocks`）与正文不得各写一遍。
///
/// 真实形态（操作者 2026-11 报的「同一个结果输出两遍」）：模型先把完整答案写成正文，
/// 被收尾追问「没调用 finish_task」后**把同一段答案再写进 `blocks`**——界面上就是
/// 一遍完整正文 + 一张内容相同的结论卡。两处文案都在往这个方向推：工具描述没说死
/// 正文与 `blocks` 的边界，追问又写着「调用 finish_task 交付结论」（= 让它重新产出）。
///
/// 本用例只能证「两处都写着这条约束」（改一处漏一处是本仓最高频事故），
/// 证不了模型会遵守——它是软约束，遵守情况只能看线上输出。
#[test]
fn 交付不得在正文与结论块里各写一遍() {
    for (name, t) in [
        (
            "finish_task.description".to_string(),
            finish::tool_def_def().description,
        ),
        (
            "FINISH_NUDGE_HINT".to_string(),
            hint_const("FINISH_NUDGE_HINT"),
        ),
    ] {
        assert!(
            near(&t, "blocks", "重复", 24),
            "{name} 得在同一句里说清「结论写 blocks、别把正文再重复一遍」——\
             否则模型会把同一段话交付两次：{t}"
        );
    }
}

/// 「一次做完」：进度汇报不得当成交付——这条要求必须同时住在规则与收尾追问里。
///
/// 真实形态（操作者 2026-11 反复报的敷衍）：模型做完一半就发一段「已完成 A，还剩 B，
/// 要不要继续？」然后停下等人回话。收尾追问只拉回一次（`FINISH_NUDGE_HINT`），拉不回来时
/// 那段正文就成了最终结果——所以两处必须同口径：只改一处，等于这条要求不存在。
///
/// 判据是两条**共现标记**，缺一条即红：
///   - 「要不要继续」：点名那种句式本身，而不是泛泛说「做完再交」；
///   - 「对外发布」：能停下问人的那一类必须与基础规则 Action Scope 的 ask-first set 对齐。
///
/// 反向对照（已实测，两个方向）：把 `BASE_SYSTEM_RULES` 里「should I continue」那句删掉
/// → 本用例点名该常量；把 `FINISH_NUDGE_HINT` 里的同一句删掉 → 点名 `FINISH_NUDGE_HINT`。
///
/// 载体在 2026-12 搬过两次：这条要求原先还住宿主规则 `coder-task-commitment.md`（宿主规则层
/// 已整层删除），随后短暂回到内置身份正文 `Default.md`，**2026-12 末随纪律搬到
/// `rules::builtin::BASE_SYSTEM_RULES`**（纪律住身份里会跟着角色消失，所以它不属于人格）。
/// 判据按各自语言取标记，**不要合成一份**：合成后只需改一种语言就能让另一边静默失配。
#[test]
fn 进度汇报不得当交付() {
    let hint = hint_const("FINISH_NUDGE_HINT");
    // 基础规则而不是人格：角色文件整份替换 role 段，这条要求住在身份里会跟着消失。
    let discipline = crate::prompt::rules::builtin::BASE_SYSTEM_RULES;
    for (mark, what) in [
        ("should I continue", "「要不要继续」这类请示不算交付"),
        ("outward publication", "基础规则 ask-first set 的对外发布"),
    ] {
        assert!(
            discipline.contains(mark),
            "基础规则缺少{what}——模型写完进度汇报就停，那段汇报会被当成最终结果"
        );
    }
    for (mark, what) in [
        ("要不要继续", "「要不要继续」这类请示不算交付"),
        (
            "对外发布",
            "hint 里的对外发布（与基础规则 Action Scope 同口径）",
        ),
    ] {
        assert!(
            hint.contains(mark),
            "FINISH_NUDGE_HINT 缺少{what}——拉不回那一次，进度汇报就成了最终结果：\n{hint}"
        );
    }
}

/// 描述里不得混进 CR：`\r` 会把一整行拆成视觉上的两行，且白占体积。
#[test]
fn 工具描述不含回车符() {
    for (name, d) in [
        ("finish_task", finish::tool_def_def()),
        ("edit_file", tools::edit::def()),
        ("search_code", tools::search::def()),
    ] {
        assert!(
            !d.description.contains('\r'),
            "{name} 的描述里混进了 CR——多半是续行符后面直接接了 CRLF"
        );
    }
}

/// 模型可见文字不得提到本机不存在的 qwen 工具名与未移植能力。
///
/// 守的失败模式（2026-12-29 审计实测的 4 处）：Goal 续跑提示 / verifier system 提示写着
/// qwen 的聚合包装器 `agent` / `advisor` / `workflow` / `thread_read`（本机是队友六工具与
/// background / subagent 回注）；`propose_goal` 描述引用未移植的 `/goal-draft`；
/// `update_goal(waiting)` 的回执提到不存在的 terminal status file；`mcp_reconnect` /
/// `use_command` 描述还指向已经搬进 system `<capabilities>` 段的「首轮上下文」。模型会
/// 照着这些名字去找不存在的东西，或按不存在的机制行动。
///
/// 扫描面就是模型真读到的那几份文本：工具定义（随 `tools` 字段下发）与续跑提示源码
/// （`continuation.rs` 的常量是私有的，只能读源码——与 `hint_const` 同一手法）。
/// 反向对照：把 `continuation.rs` 的 EVIDENCE_LINE 改回 `(agent, advisor, workflow,
/// thread_read)` → 本用例点名 `goal/continuation.rs`。
#[test]
fn 模型可见文字不得提到本机不存在的工具与能力() {
    let texts: Vec<(String, String)> = vec![
        (
            "goal/verifier.rs::GOAL_VERIFIER_SYSTEM_PROMPT".into(),
            crate::engine::goal::verifier::GOAL_VERIFIER_SYSTEM_PROMPT.to_string(),
        ),
        (
            "goal/continuation.rs".into(),
            include_str!("../engine/goal/continuation.rs").to_string(),
        ),
        (
            "goal/tools.rs::tool_defs".into(),
            format!("{:?}", crate::engine::goal::tools::tool_defs(true)),
        ),
        (
            "locate.rs::tool_defs".into(),
            format!("{:?}", crate::engine::locate::tool_defs()),
        ),
        (
            "commands.rs::tool_def".into(),
            crate::prompt::commands::tool_def().to_string(),
        ),
        (
            "skills.rs::tool_def".into(),
            crate::prompt::skills::tool_def().to_string(),
        ),
        (
            "mcp_reconnect.rs::tool_def".into(),
            format!(
                "{:?}",
                crate::tools::mcp_reconnect::mcp_reconnect_tool_def()
            ),
        ),
        // 以下三份的文案是私有的 / 由输入拼出的，读源码扫（与 `hint_const` 同一手法）：
        // 提醒与工具回执文案同样原样发给模型。
        (
            "agent/stall_guard.rs".into(),
            include_str!("../engine/agent/stall_guard.rs").to_string(),
        ),
        (
            "engine/todo.rs".into(),
            include_str!("../engine/todo.rs").to_string(),
        ),
        (
            "goal/tools.rs".into(),
            include_str!("../engine/goal/tools.rs").to_string(),
        ),
    ];
    for banned in [
        "advisor",
        "thread_read",
        "workflow",
        "/goal-draft",
        "terminal status file",
        "首轮上下文",
    ] {
        for (name, t) in &texts {
            assert!(
                !t.contains(banned),
                "{name} 提到本机不存在的东西 {banned:?}——模型会照着去找：{t}"
            );
        }
    }
}
