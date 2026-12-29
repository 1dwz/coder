//! 交付前的**验证门禁**：本次任务改过文件，就必须真跑过一次执行类工具（v12）。
//!
//! # 为什么这条判据必须住服务端
//!
//! 「改了代码就实际执行验证命令」这句话在 `AGENTS.md` 与角色的交付说明里都写着，
//! 但它此前只是一句提示词：模型可以改完三个文件、一次都不跑，然后在 `finish_task` 里
//! 写一块 `checks`，填上 `{"label":"cargo test","value":"1195 passed","ok":true}`。
//! 交付卡上一切正常，用户看不出区别，而这件事**没有任何痕迹**能暴露它。
//!
//! 「跑过没有」是可查的事实：工具真的执行了、结果 `ok:true`。宿主管着工具轮，
//! 就有能力把这句话变成一次判定（记账见 [`crate::platform::db::Db::record_exec`]），
//! 而不是继续写在提示词里指望模型自觉。
//!
//! # 三条边界（每一条都挡掉一类误伤）
//!
//! 1. **没有写类改动就不要求执行**：纯问答、纯检索、纯调研的任务本来就没有可跑的东西。
//!    判据取「本次交付范围内的文件改动是否非空」，与 `files` 块同源
//!    （[`crate::platform::db::Db::file_edits_for_delivery`]）。
//! 2. **`done` / `partial` 只认成功的执行**：失败的 `run_command` 不证明任何事。
//!    但它**会被记账**（`ok=0` 的行，见 [`record`]）——那是下一条判据的原料。
//! 3. **`blocked` 是逃生口，但不是自报即放行**：真的做不动时（环境缺依赖、权限不足），
//!    如实交付阻塞是**正确**行为，不该被门禁拦成「必须假装跑过」。
//!    但放行要求一条**可查事实**：本 run 里至少有过一次执行尝试（`ok=0` 也算）。
//!    零次尝试不是阻塞，是没做——改完文件一次命令都没跑、写 `status=blocked` 就绕过整条
//!    门禁，正是这条边界要堵的缺口（此前判据就是模型自己填的那个字符串）。
//!    `partial` / `done` 都不放行——「有遗留」与「做完了」都必须有成功跑过的证据。
//!
//! # 读不出读数怎么办
//!
//! 库故障时**放行并告警**：门禁的价值是挡「明知没跑却交付」，而不是让一次读库失败把所
//! 有任务永久卡死（7x24 标准：降级要留痕，但不能以不可用为代价）。这条降级必须显式写在
//! 这里——静默回落到「放行」与静默回落到「拒绝」一样危险。
//!
//! # 判据与 `files` 块同口径的原因
//!
//! 两个判据都只认**本 run**（见两个 `*_for_delivery` 的文档），这样「交付里列了改动」
//! 与「这些改动被验证过」始终是同一时间窗，不会把别的 run 的读数混进来。

use crate::platform::db::Db;

/// 计入「执行过」的工具（**唯一判据**）。
///
/// 只收这两个：只有它们的语义是「在本机真的跑了一条命令」。其余工具都不构成验证——
/// 读文件证明读过、写文件证明写过，都不是「跑过」。
/// `background_run` 计入的理由：它确实启动了进程；本条门禁问的是「跑没跑」，
/// 不是「跑通了没有」（后者由模型在 `checks` 块里按真实结果陈述）。
pub const EXEC_TOOLS: [&str; 2] = ["run_command", "background_run"];

/// 验证门禁的提示里最多列几条**改动文件**的路径。
///
/// 取 5：够模型认出「改了哪些文件」，又不会把一份文件清单灌进上下文。
const HINT_EXECS: usize = 5;

/// 该工具是否计入「执行过」。
pub fn is_exec(tool: &str) -> bool {
    EXEC_TOOLS.contains(&tool)
}

/// 记一次执行类工具调用（**成功与失败都记**，由 `ok` 区分）。
///
/// `command` 由调用方在工具执行**之前**取出（`args` 会被移动进工具调用，执行之后取不到）。
/// 传 `None` 表示取不到命令原文：仍然记录这条执行事实，`detail` 落空串。这一行的作用是
/// 人读「跑的是什么」，不该因为取不到原文而丢掉整条证据。
///
/// 失败的行（`ok=0`）**不构成验证证据**（[`gate`] 的 `done` / `partial` 分支只看 `ok=1`），
/// 但它是 `blocked` 分支的唯一原料：区分「真的被环境挡住」与「一次都没试」。
///
/// 失败只记 debug，不打断工具轮：验证记录少一条的代价是门禁可能多拦一次（模型重跑一条
/// 命令即可），而让一次记账失败废掉整轮任务不可接受。
pub fn record(
    db: &Db,
    session_id: &str,
    run_id: &str,
    tool: &str,
    command: Option<&str>,
    result: &serde_json::Value,
) {
    if !is_exec(tool) {
        return;
    }
    let ok = result.get("ok") == Some(&serde_json::Value::Bool(true));
    // `run_command` / `background_run` 的命令字段都叫 `command`（`parse_command_args` 的契约）。
    let detail = command.unwrap_or_default();
    if let Err(e) = db.record_exec(run_id, session_id, tool, detail, ok) {
        tracing::debug!(run = %run_id, tool = %tool, "记录执行事实失败（门禁可能多拦一次）: {e:#}");
    }
}

/// 从工具参数里取出「跑的是什么」（`record` 的 `command` 实参）。
///
/// 必须在工具执行**之前**调用：参数对象随后会被移动进工具。
pub fn command_of(args: &serde_json::Value) -> Option<&str> {
    args.get("command").and_then(|v| v.as_str())
}

/// 交付闸门：本次任务改过文件却没有可查的执行痕迹时拒绝。
///
/// `requested_status` 是模型请求的 `status`（`done` / `partial` / `blocked`）。
/// 两条判据（见模块文档的第三条边界）：
/// - `done` / `partial`：至少一条 `ok=1`（真的跑通过）；
/// - `blocked`：至少一条**尝试**（`ok=0` 也算）——「零次尝试」不是阻塞，是没做。
///
/// 返回 `Err(文案)` = 拒绝，文案直接作为工具结果回给模型。文案里必须给出**它能做什么**
/// （跑哪条命令、或者按 blocked 交付），否则模型只能猜。
pub fn gate(db: &Db, session_id: &str, run_id: &str, requested_status: &str) -> Result<(), String> {
    let blocked = requested_status.trim() == "blocked";
    let edits = match db.file_edits_for_delivery(session_id, run_id) {
        Ok(e) => e,
        Err(e) => {
            // 降级放行 + 告警：读不出改动读数时无法判定，卡死任务是更糟的结果。
            tracing::warn!(
                run = %run_id,
                "读取改动读数失败，跳过验证门禁（本次交付未被校验）: {e:#}"
            );
            return Ok(());
        }
    };
    if edits.is_empty() {
        return Ok(());
    }
    let execs = match db.exec_count_for_delivery(session_id, run_id) {
        Ok(n) => n,
        Err(e) => {
            tracing::warn!(
                run = %run_id,
                "读取执行记录失败，跳过验证门禁（本次交付未被校验）: {e:#}"
            );
            return Ok(());
        }
    };
    if execs > 0 {
        return Ok(());
    }
    // 「尝试」读数只读一次，两条分支共用：`blocked` 用它判放行，其余分支用它决定
    // **文案该说什么**——两种状态的下一步动作完全不同（试过失败：修好重跑；一次没跑：
    // 先跑一条），而旧文案对两者都写「用 `status=blocked` 交付，不会被这条门禁拦下」，
    // 在「零次尝试」下是**假承诺**：那个 `blocked` 交付必定被下面的第二判据拒绝。
    let attempts: Option<i64> = match db.failed_exec_count_for_delivery(session_id, run_id) {
        Ok(n) => Some(n),
        Err(e) => {
            tracing::warn!(
                run = %run_id,
                "读取执行尝试记录失败，跳过验证门禁（本次交付未被校验）: {e:#}"
            );
            None
        }
    };
    // `blocked` 的**第二判据**：必须有「试过但没成功」的痕迹。
    // 为什么不能直接放行：`requested_status` 是模型自己填的，一条不跑就写 `blocked`
    // 等于把整条门禁的判据交回给被约束方。而「试过一次然后失败」是模型不做就会
    // 不存在的真实行——它也是阻塞真相的可查证据。
    if blocked {
        match attempts {
            // 零次尝试：不是阻塞，是没做。
            Some(0) => {}
            // 试过并失败（`Some(n)`），或读数不可用（`None`，已告警降级）：放行。
            _ => return Ok(()),
        }
        return Err(format!(
            "本次任务改动了 {} 个文件，却**一次执行类工具调用都没有过**\
             （`run_command` / `background_run`），而你声称 `status=blocked`。\n\
             零次尝试不是阻塞，是没做：真的被环境挡住时，你至少会试过一条命令并看到它失败。\n\
             正确做法（这条门禁**没有「无需验证」的豁免通道**——改的是注释或文档也一样）：\n\
             1. 现在执行一条能坐实阻塞的命令，看到它失败后再按 `status=blocked` 交付；\n\
             2. 或者跑一条能通过的命令（测试 / 构建 / 类型检查），成功后再按 `status=done` 交付。",
            edits.len()
        ));
    }
    let files: Vec<String> = edits
        .iter()
        .take(HINT_EXECS)
        .map(|e| e.path.clone())
        .collect();
    let list = files.join("、");
    Err(match attempts {
        // 一次都没跑：原文案 + 一条**如实**的提醒（`blocked` 也要求尝试痕迹）。
        Some(0) => format!(
            "本次任务改动了 {} 个文件（{list}），但**没有任何一次执行类工具调用**\
             （`run_command` / `background_run`）。改动没有被实际跑过——结论卡上写「已验证」\
             却拿不出一次真实执行，正是这条门禁要挡的形态。\n\
             两种正确做法：\n\
             1. 现在执行能证明结果的命令（测试 / 构建 / 类型检查 / 脚本），成功后再调用 finish_task；\n\
             2. 确实无法执行时（缺依赖、无权限、环境不允许），先真的跑一条命令确认它失败，\
             再按 `status=blocked` 交付并在结论里说清卡在哪——`blocked` 同样要求本 run 里\
             至少有过一次执行尝试，零次尝试会被这条门禁拒绝。",
            edits.len()
        ),
        // 试过、但都失败了：下一步是「修好后重跑」，而不是「换个 status 试试」。
        Some(_) => format!(
            "本次任务改动了 {} 个文件（{list}），但**没有任何一次成功的执行**：\
             你已经执行过命令，它失败了。\n\
             两种正确做法：\n\
             1. 修好后重跑一条能证明结果的命令（测试 / 构建 / 类型检查 / 脚本），成功后再调用 finish_task；\n\
             2. 确实修不好时（缺依赖、无权限、环境不允许），用 `status=blocked` 交付，\
             并在结论里说清卡在哪——如实报告阻塞是正确行为，这条门禁不会拦它。",
            edits.len()
        ),
        // 读数不可用：不断言「跑过几次」（那会是编造的事实），只陈述已确证的那一半。
        None => format!(
            "本次任务改动了 {} 个文件（{list}），而**成功执行的条数是 0**；\
             「执行尝试」这条读数读取失败，本次交付未被完整校验。\n\
             若你确实还没跑过：现在执行一条能证明结果的命令再调用 finish_task；\
             若已经跑过并成功，宿主这次没读到——把命令与结果写进结论卡。",
            edits.len()
        ),
    })
}

#[cfg(test)]
mod tests;
