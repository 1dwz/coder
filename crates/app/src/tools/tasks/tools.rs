//! 后台任务的**四个工具入口**：`background_run` / `background_wait` / `background_output` / `background_kill`。
//!
//! 从 `tasks/mod.rs` 切出来的理由与判据：那边是「任务生命周期」（注册表、看门狗、终态、
//! 交付归属），这里是「模型怎么调用它」——参数解析、等待策略、取消感知、返回文案。
//! 两者改动动因不同：前者随并发与回收策略变，后者随工具契约与提示文案变。
//! 这是与 `view` 切分**同一条轴**的延续（`view` 切走的是「给模型看什么」）。
//!
//! 切分只改位置与可见性，**语义一行未改**。四个函数本来就只依赖 `&TaskManager`
//! （不依赖 `TaskManager` 的内部字段），因此不需要 `impl` 块，也不需要 `self`。

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use crate::contracts::ExecuteResponse;

use super::exec::{ASYNC_DEFAULT_TIMEOUT, ASYNC_HARD_LIMIT};
use super::view::{fit_side, fmt_task};
use super::{
    claim_delivery, exec, fmt_dur, lock_ok, now_ms, output_bytes, settle, Delivery, Task,
    TaskManager, WaiterGuard, DEFAULT_OUTPUT_LINES, DEFAULT_POLL_INTERVAL_SECS, DEFAULT_WAIT_SECS,
    MAX_OUTPUT_LINES, MAX_POLL_INTERVAL_SECS, MIN_POLL_INTERVAL_SECS,
};
use crate::tools::shell::ShellInfo;
use crate::tools::ToolContext;

// `ExecuteResponse` 作 Err 变体偏大（~152B），但它是工具层的统一返回类型，
// 换成 Box 会让所有工具调用点都多一次解引用；该函数在参数校验路径上，不在热路径。
#[allow(clippy::result_large_err)]
fn get_task(tm: &TaskManager, args: &serde_json::Value) -> Result<Arc<Task>, ExecuteResponse> {
    let Some(id) = args.get("task_id").and_then(|v| v.as_str()) else {
        return Err(ExecuteResponse::err("缺少 task_id 参数"));
    };
    tm.get(id).ok_or_else(|| {
        // 区分三种情形：① ID 无效；② 进程重启（任务仅存于内存）；③ **已过保留窗口被驱逐**
        // （2026-12 对抗审查第十六轮 P3）。漏掉③的症状是：文案说「服务已重启」，而同一句里
        // 列出的「当前内存中的任务」明明有别的、甚至更新的任务——两个读数自相矛盾，用户会
        // 去查一个根本不存在的重启。
        let known = tm.summary();
        ExecuteResponse::err(format!(
            "任务 {id} 不存在。可能原因：① ID 无效（核对 background_run 返回的 task_id）；\
             ② 服务已重启，历史任务丢失（任务仅保存在内存中，需重新 background_run）；\
             ③ 该任务已结束超过保留窗口（终态任务在内存里留不住那么久，后续读取就查不到了）。\n\
             当前内存中的任务: {known}"
        ))
    })
}

/// background_run：启动后台任务，立即返回 task_id。
pub async fn background_run(
    tm: &TaskManager,
    sh: &ShellInfo,
    cwd: PathBuf,
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> ExecuteResponse {
    let a = match exec::parse_command_args(args, ASYNC_DEFAULT_TIMEOUT, ASYNC_HARD_LIMIT) {
        Ok(a) => a,
        Err(resp) => return *resp,
    };

    if !cwd.is_dir() {
        return ExecuteResponse::err(format!("工作目录不存在: {}", cwd.display()));
    }

    // 归属：从带外上下文取（不从 args 取，避免私有键污染工具参数）。
    // 走 `try_create` 而不是裸构造：运行中的后台任务有上限（`MAX_ACTIVE_TASKS`），
    // 撞上限时**明确拒绝并给出可执行出路**，而不是继续堆内存。
    let task = match tm.try_create(
        &a.command,
        a.timeout,
        ctx.session_id.clone(),
        ctx.run_id.clone(),
    ) {
        Ok(t) => t,
        Err(e) => return ExecuteResponse::err(format!("{e}")),
    };
    if let Err(e) = tm.launch(task.clone(), sh, cwd, a.env, a.input).await {
        // 启动失败：进程根本没起来，**不触发注入**（spec FR-007）。
        // 直接置终态而不走 `finish`：`finish` 会触发回调，而启动失败不是「任务跑完了」。
        //
        // 仍须写 `delivery`：不写的话这一份终态就是「未交付」的——将来任何人加一条
        // 「把未交付的终态补发出去」的清理逻辑，都会把一条**进程从未存在过**的任务当成
        // 跑完的任务报给用户。归属写成 `Tool` 是指「本次工具返回就是它的交付」，
        // 而下面那句错误响应正是那次返回。
        let mut inner = lock_ok(&task.inner);
        inner.status = "failed".into();
        inner.ended_at = Some(now_ms());
        inner.delivery = Some(Delivery::Tool);
        drop(inner);
        task.done.send_replace(true); // 启动失败也要放掉看门狗
        return ExecuteResponse::err(e);
    }
    ExecuteResponse::ok(started_notice(&task.id, &task.command, a.timeout))
}

/// `background_run` 成功回执的正文。
///
/// 它与工具描述是同一口径：**启动后接着做别的工作，不要立刻 `background_wait` 空等**。
/// 旧回执写的是「用 background_wait 自动等待完成」——那是模型「一启动就干等」的
/// 最直接引导（每次调用都能看到，比描述更靠前），不要再写回去。
/// 护栏：`tools::tasks::tests::启动回执不得引导立刻background_wait`。
pub(super) fn started_notice(task_id: &str, command: &str, timeout: u64) -> String {
    format!(
        "后台任务已启动。\n任务 ID: {task_id}\n命令: {command}\n超时: {timeout}s\n\n\
         接着做别的能做的工作，不要立刻 background_wait 空等——没人在等时，任务结束会自动把结果送进会话。\n\
         只有后续步骤确实依赖它的输出，才 background_wait(task_id=\"{task_id}\")；**长任务（构建 / 测试等）一次等到终态：传 timeout_secs=0 或预计秒数 600–900，不要用默认 120 秒反复轮询**；\
         平时可用 background_output 看进度、background_kill 提前终止。",
    )
}

/// 等待期间的取消提示：明确告知「任务未结束、等待已中止、可用 background_output 查看进度」。
/// 文案必须能自证语义——模型据此继续下一轮而不是误以为后台任务失败。
fn cancelled_notice(task: &Task) -> String {
    let mut text = fmt_task(task, 20);
    text.push_str(
        "\n\n等待已中止：本次任务被用户取消，已停止等待该后台任务。\
         后台任务本身仍在运行（未被终止）；如需查看进度可用 background_output，\
         如需终止它可用 background_kill。",
    );
    text
}

/// 等待被「运行中插入」打断的提示：明确告知「不是失败、后台任务仍在运行、可稍后再等」。
/// 文案必须能自证语义——模型据此先去处理用户插入的新消息，而不是误以为后台任务失败；
/// 且必须给出确定的后续动作（再 background_wait 或 background_output），否则模型会丢掉结果。
fn interrupted_notice(task: &Task) -> String {
    let mut text = fmt_task(task, 20);
    text.push_str(&format!(
        "\n\n等待被插入的新消息打断（不是失败）：用户在你的等待期间插入了一条新消息，先处理它。\
         后台任务本身仍在运行（未被终止）；如仍需结果，稍后可再 background_wait(task_id=\"{}\")（长任务传 timeout_secs=0 等终态）或用 background_output 查看进度。",
        task.id
    ));
    text
}

///
/// 取消感知是必须的（而不是可选优化）：本函数的等待上限是 `ASYNC_HARD_LIMIT`（24 小时），
/// 而 agent 循环只在**每条工具调用之前**检查取消信号。若这里不感知取消，用户点「停止」后
/// agent 会一直挂在工具 `.await` 上——信号已发出但无人在等，直到工具自然返回才生效，
/// 表现为「停止按钮无效」。取消时返回一条明确说明，而不是静默丢弃。
///
/// # 为什么默认等待上限不是「任务剩余超时」（2026-10-28 生产实测后改）
///
/// 旧实现不传 `timeout_secs` 时默认值 = 任务剩余的**整个**超时预算（`background_run` 缺省
/// 3600s、上限 86400s）。于是一次 `background_wait` 会让这一轮 LLM 请求停在工具里长达 1~24 小时，
/// 期间：没有任何工具轮边界、没有新事件、界面只剩一行 `running`、模型也无法改用别的做法。
/// 生产日志里的形态就是它的反面证据——同一会话里 `background_wait` 前后隔着 **2 分 21 秒**
/// （22:22:50 `background_run` → 22:25:11 `background_wait` 返回），而这期间任务的输出一直在涨。
///
/// 改为 [`DEFAULT_WAIT_SECS`]：「等一会儿，还没完就把控制权交回去」。调用方要更久就显式传
/// `timeout_secs`（上限仍是 `ASYNC_HARD_LIMIT`），语义从「默认无限等」变成「默认等一段、
/// 明确要长等才长等」。
pub async fn background_wait(
    tm: &TaskManager,
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> ExecuteResponse {
    let task = match get_task(tm, args) {
        Ok(t) => t,
        Err(e) => return e,
    };
    // 已终态：直接返回终态内容，并**认领交付归属**——本次工具结果就是这份终态的交付。
    // 认领失败（已被会话注入送过了）不影响返回内容：模型看工具结果是它自己的上下文，
    // 与「有没有另投一份进会话」是两回事，这里只记一条日志，不改变模型看到的事实。
    if !lock_ok(&task.inner).is_active() {
        claim_delivery(&task, Delivery::Tool);
        return ExecuteResponse::ok(fmt_task(&task, 20));
    }
    // 登记「有人在等」：`finish()` 据此判定「模型会从工具结果里看到终态，不该再注入」。
    //
    // 必须是 **RAII**（[`WaiterGuard`]）：本函数有多条出口（已终态 / 取消 / 等待完成 /
    // 等待超时 / panic），任何一个忘了注销都会让这个任务**永久**不再注入——而症状是
    // 「没人在等它时它也不吭声」，最难发现的一类。
    let mut waiter = Some(WaiterGuard::new(&task));
    // **登记后必须重查一次终态**：上面那次检查与本行之间，任务可能刚好结束而 `finish()`
    // 已经看过一个「waiters=0」的快照——那份终态于是被它认领成了 `Inject`。
    // 此处重查后走与下面相同的收尾：认领 `Tool`（会被已有归属拦下，不会覆盖）并返回。
    //
    // 不重查的后果：`finish()` 注入一份、本次工具又返回一份，又是一次重复交付——
    // 而这正是本设计要消除的那个缺陷。
    if !lock_ok(&task.inner).is_active() {
        claim_delivery(&task, Delivery::Tool);
        return ExecuteResponse::ok(fmt_task(&task, 20));
    }
    // 进入等待前先查一次：取消可能发生在上一轮工具之后、本轮进入之前。
    //
    // 位置在**登记之后**：取消路径也让 `finish()` 看得到「刚才真有人在等」。提前注销换来的
    // 只是两个出口都不交付（丢结果）——而丢结果比多投一份严重得多。
    if ctx.is_cancelled() {
        // 同一个出口问题也要在这里解决：本次调用已经登记了 `WaiterGuard`，而
        // 「取消」与「任务恰好结束」可能同时发生。裸返回一句「等待已中止」的话，
        // 那份终态会从两个出口一起消失——`finish()` 在锁内看到 `waiters=1` 便跳过注入，
        // 工具这里又没把它带出来（见 [`settle`] 的文档）。
        //
        // 这条窗口只跨一次 `ctx.is_cancelled()` 判断，单测无法确定性造出时序，
        // 故由结构断言守：`取消分支也必须经settle而不是裸返回取消提示`。
        // **先注销 waiter 再 settle**：否则 settle 重查时 `waiters` 仍为 1，finish 会跳过注入，
        // 而随后本函数返回又不再交付终态。
        drop(waiter.take());
        return settle(&task, || cancelled_notice(&task));
    }
    // 进入等待前队列里已有一条待消费的用户插入（上一轮工具之后、本轮进入之前到达）：
    // 不能让它被挡在工具 `.await` 后面（最长 24 小时）——立刻返回「被打断」回执，
    // 把控制权交回轮边界去消费它。位置在取消检查之后：取消优先（用户点停止 = 整个 run 不该继续）。
    // 同样是 settle 出口（先注销 waiter 再 settle，理由与取消分支相同：否则 finish 在锁内
    // 看到 waiters=1 会跳过注入，而这里返回的又不是终态 → 丢结果）。
    if ctx.has_pending_insert() {
        drop(waiter.take());
        return settle(&task, || interrupted_notice(&task));
    }

    // 本轮剩余可等待量：以**进程实际启动时刻**（`started_at`）为基准，与看门狗同一时钟。
    //
    // 为什么不能用 `created_at`：看门狗（`launch` 内 spawn）从**启动那一刻**起睡 `task.timeout` 秒。
    // `create()` 与进程真正 launch 之间还有可观的真实工作（spawn 进程、接管两条管道、
    // 起 stdin 写入任务），用创建时刻起算会把这段等待也算进已耗时，得到偏小的 `remaining`。
    //
    // 后果在「调用方不传 timeout_secs」时最严重——那时默认值就取这个 `remaining`：
    // 一旦 `saturating_sub` 打到 0、被 `.max(1)` 抬成 1 秒，`background_wait` 无论
    // 调用方期望等多久都只等 1 秒就返回「等待超时，任务仍在运行」，模型据此误判任务卡死
    // 或空转重试。（回归护栏：`background_wait_创建超期但刚启动时仍能等待到完成`，
    // 旧实现在该用例下实测报「等待超时（1s）」。）
    // `started_at` 为 None（尚未 launch）时退回创建时刻，语义与旧实现一致。
    let start_ref = lock_ok(&task.inner).started_at.unwrap_or(task.created_at);
    let elapsed = ((now_ms() - start_ref) / 1000).max(0) as u64;
    // 任务的**执行时限**（看门狗口径），用作等待上限的硬顶：等过一个早已超时的任务没有意义。
    let remaining = task.timeout.saturating_sub(elapsed).max(1);
    // 默认等待量：`DEFAULT_WAIT_SECS` 与剩余执行时限取小。
    // 取小是为了不在任务即将被看门狗杀掉时还抱着它等——那种等待必然以 `timed_out` 收场。
    let default_wait = DEFAULT_WAIT_SECS.min(remaining);
    // `timeout_secs=0` 是「等到任务终态」的哨兵（长编译/大测试一次等到结束，不反复轮询）：
    // 上限取任务剩余执行时限（已 ≤ ASYNC_HARD_LIMIT）；其余值仍按 clamp_timeout 夹取。
    // 取消仍经 `select!` 即时生效，所以长等不会让「停止」失灵。
    let max_wait = match args.get("timeout_secs").and_then(|v| v.as_u64()) {
        Some(0) => remaining.min(ASYNC_HARD_LIMIT),
        Some(v) => exec::clamp_timeout(Some(v), default_wait, ASYNC_HARD_LIMIT),
        None => default_wait,
    };
    let mut interval = Duration::from_secs(
        args.get("poll_interval_secs")
            .and_then(|v| v.as_u64())
            .unwrap_or(DEFAULT_POLL_INTERVAL_SECS)
            .clamp(MIN_POLL_INTERVAL_SECS, MAX_POLL_INTERVAL_SECS),
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(max_wait);

    // 任务结束信号：`finish()`（正常退出 / 超时 / kill）与启动失败三处都会 `send_replace(true)`。
    //
    // **不订阅它就是真缺陷**（实测）：只有看门狗在 `select!` 里等 `done`，而本函数仅等
    // `sleep(interval)` 与取消信号——于是任务什么时候结束它**不知道**，只能等下一档退避睡完
    // 再去探一次 `is_active`。退避是指数翻倍的，第四档就到 40s（封顶 60s），所以在 60~120s
    // 这个最常见的时长区间，探测延迟可以长达 40s。
    //
    // 实测读数（生产库两条 `background_wait` 结果）：
    //   · 任务实际跑 56.5s，`background_wait` 返回 `duration_ms: 75033`；
    //   · 任务实际跑 52.2s，`background_wait` 返回 `duration_ms: 75030`。
    // 两者都精确落在 `5+10+20+40=75s`——任务早在 52s 就结束了，它还在睡第四个 40s 的觉。
    // 用户看到的就是「已经跑完的工具行一直挂着 running」，模型这边则是每条 wait 白烧掉
    // 几十秒的墙钟时间。
    let mut done_rx = task.done.subscribe();
    // 等待起点与「上一次输出量」：用来在等待超时时给出**进展读数**而不是只说「还在跑」。
    // 没有它，模型无法区分「正在产出的长任务」与「挂死的进程」，只能盲等或盲杀。
    let wait_started = std::time::Instant::now();
    let mut last_bytes = output_bytes(&task);

    loop {
        // 先看终态再看钟：`subscribe()` 只会观测**订阅之后**的变化，若任务在
        // 「上面那次 `is_active` 检查」与「本行订阅」之间结束，`changed()` 永远不会触发。
        // 把状态检查放在循环头，这一步就不依赖任何通知时序。
        if !lock_ok(&task.inner).is_active() {
            // 终态：本次工具结果即该终态的交付，认领下来（见 [`Delivery`]）。
            drop(waiter.take());
            claim_delivery(&task, Delivery::Tool);
            return ExecuteResponse::ok(fmt_task(&task, 20));
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            // 进展读数：这段时间里输出涨了多少。
            // 它把「超时」分成两种可判断的情形，模型据此决定是继续等还是杀：
            //   · 字节数在涨 → 它在干活，继续 background_wait 或直接读输出；
            //   · 字节数没动 → 可能挂死，考虑 background_kill 或换个做法。
            let bytes = output_bytes(&task);
            let grew = bytes.saturating_sub(last_bytes);
            // `settle` 而不是直接返回：本出口持有 `WaiterGuard`，若任务恰恰在这段窗口里
            // 结束，`finish()` 会因为没有「未认领的终态」而跳过注入，而这里若只报「仍在运行」，
            // 那份终态就没人交付了（见 `settle` 的文档）。
            drop(waiter.take());
            return settle(&task, || {
                let mut text = fmt_task(&task, 20);
                text += &format!(
                    "\n\n等待超时（{max_wait}s），任务仍在运行。\n\
                     这段等待内：输出 {}（累计 {} 字节），已运行 {}。\n\
                     这是进展读数，不是失败：可以先去推进别的工作（没人在等时，任务结束会自动把结果送进会话），\
                     后续步骤确实依赖它时再 background_wait（长任务下一次直接传 timeout_secs=0 等到终态，不要用默认值反复轮询）。\n\
                     输出在增长说明它在干活，也可以用 background_output 看进度；\
                     输出长时间不增长则可能挂死，可考虑 background_kill 后换个做法。",
                    if grew > 0 {
                        format!("增长 {grew} 字节")
                    } else {
                        "**没有增长**".to_string()
                    },
                    bytes,
                    fmt_dur(wait_started.elapsed().as_millis() as i64)
                );
                text
            });
        }
        tokio::select! {
            _ = tokio::time::sleep(interval.min(remaining)) => {}
            // 取消：立即返回，把控制权交还 agent 循环（它会在下一处检查点优雅收尾）。
            // 后台任务本身**不**被杀：取消的是「本次 run 的等待」，不是用户的后台任务。
            // 同样走 `settle`：取消到真的离开这段代码之间，任务可能刚好结束。
            _ = ctx.cancelled() => {
                drop(waiter.take());
                return settle(&task, || cancelled_notice(&task));
            }
            // 运行中插入：用户在你的等待期间插了一条新消息 → 立即结束本次等待，
            // 把控制权交还 agent 循环去轮边界消费它（工具 `.await` 期间主循环没有机会读 inbox）。
            // 后台任务本身**不**被杀：打断的是「本次等待」，不是用户的后台任务。
            // 同样走 `settle`：从感知插入到真的离开这段代码之间，任务可能刚好结束——
            // 裸返回打断文案会让 finish 跳过注入，那份终态两边都没交付。
            // 结构护栏：`插入打断分支也必须经settle而不是裸返回打断提示`。
            _ = ctx.insert_arrived() => {
                drop(waiter.take());
                return settle(&task, || interrupted_notice(&task));
            }
            // 任务结束：立即醒，不必空睡满当前退避档（见 `done_rx` 上方实测读数）。
            // `changed()` 在发送端已置位且本接收端未读过时会立即返回；
            // 若返回 `Err`（发送端被丢弃，意味着任务对象已无其它持有者），也直接进入下一轮复查。
            _ = done_rx.changed() => {}
        }
        last_bytes = output_bytes(&task);
        interval = interval.mul_f64(2.0).min(Duration::from_secs(60));
    }
}

// 单侧输出切分在渲染层 `super::view`（已在其 import 里带上）。

/// background_output：读取后台任务 stdout/stderr（head/tail + max_lines）。
pub async fn background_output(tm: &TaskManager, args: &serde_json::Value) -> ExecuteResponse {
    let task = match get_task(tm, args) {
        Ok(t) => t,
        Err(e) => return e,
    };
    // `read_mode` 只认 `head` / `tail`，非法值**报错**而不是静默当 tail
    // （2026-11-17）：模型写 `read_mode: "middle"` / `"first"` / `"begin"` 时会拿到
    // **另一端**的输出，而回执里没有任何线索——它会据此断言「开头没有报错」，
    // 而开头根���没给过它。这与「读不到 ≠ 没有」是同一族，只是伪装成了一次成功调用。
    //
    // 缺省（不传）仍是 `tail`：那是既有契约，也是「最近发生了什么」最常用的视角。
    let mode = match args.get("read_mode").and_then(|v| v.as_str()) {
        None => "tail",
        Some(m) if m == "head" || m == "tail" => m,
        Some(other) => {
            return ExecuteResponse::err(format!(
                "read_mode 只支持 \"head\" 或 \"tail\"，收到 {other:?}。\
                 想从头看用 head，想看最近用 tail（不传默认 tail）。"
            ))
        }
    };
    let max = args
        .get("max_lines")
        .and_then(|v| v.as_u64())
        .unwrap_or(DEFAULT_OUTPUT_LINES)
        .clamp(1, MAX_OUTPUT_LINES) as usize;

    let inner = lock_ok(&task.inner);
    let mut text = format!("任务 {}（状态: {}）\n", task.id, inner.status);
    // 两侧各自走「行数 + 字节」两条预算（唯一实现在 [`limit::fit`]）。
    //
    // 为何必须加字节预算：`max_lines` 只限行数，而单行长度无上界——一条每秒刷一行的
    // 构建日志可以每行几千字符，`max_lines=2000` 就是几 MB 的工具结果。它会先落库、
    // 再进入后续每一轮请求，最后被 agent 层那句「让该工具把结果写入文件」的通用文案
    // 裁定——而这个工具根本没有该能力（与 `list_dir` 当年撞 512KB 完全同形）。
    // pi 的 bash 工具同样是「行数 + 字节两条预算，谁先到谁算」，并用
    // `truncateTail` 保尾：报错与最终结论在最后几行。
    let out_fit = fit_side(&inner.stdout, mode, max);
    let out = &out_fit.text;
    if !out.trim().is_empty() {
        text += &format!("\n--- stdout（{mode}，最多 {max} 行）---\n{out}");
    }
    let err_fit = fit_side(&inner.stderr, mode, max);
    let err = &err_fit.text;
    if !err.trim().is_empty() {
        text += &format!("\n\n--- stderr（{mode}，最多 {max} 行）---\n{err}");
    }
    if out.trim().is_empty() && err.trim().is_empty() {
        text += "\n（暂无输出）";
    }
    let head_lost = out_fit.head_lost || err_fit.head_lost;
    if head_lost {
        // 缓冲区因超上限已裁剪，请求方向的头部内容不可恢复——返回的是现存起始段（实为中段），
        // 必须显式说明，否则模型会把中段当作「开头」。
        text += "\n\n[注意：输出超过缓冲上限，**开头部分已被丢弃且不可恢复**；\
                 以上 head 内容实为现存数据的起始段（中段）。如需更早内容，请让任务重跑并分段输出或写入文件。]";
    }
    if out_fit.truncated || err_fit.truncated {
        // **按被截断的那一侧报数**，不能取两侧的 max。
        //
        // 真实后台任务常见「stdout 很大、stderr 只有几行警告」，`max_lines` 只够截断
        // stdout 而 stderr 完整。取 max 会报出 stdout 的字节数——与被截断内容无关的数字，
        // 而模型正是靠它判断「还剩多少要看」。（实测：stderr 400 字节被截断、
        // stdout 5001 字节完整，旧文案报 5001。）
        //
        // 文案取 [`limit::Fit::note`]：它自己会说清是行数先到还是字节先到、
        // 以及下一次该传什么——旧文案只会「可调整 read_mode/max_lines 查看更多」，
        // 不说往哪个方向调、调到多少，模型于是反复试探。
        //
        // 两侧**各起一个方括号块**（而不是塞进同一个 `[stdout …；stderr …]`）：
        // 合在一起时「这一句说的是哪一侧」只能靠句首那个词区分，模型摘一句引用就会
        // 丢掉主语；分开后每块自带侧名，且「只在某侧被截断时就只出现那一块」也一眼可辨。
        if out_fit.truncated {
            text += &format!("\n\n[stdout {}]", out_fit.note);
        }
        if err_fit.truncated {
            text += &format!("\n\n[stderr {}]", err_fit.note);
        }
    }
    ExecuteResponse::ok(text)
}

/// background_kill：终止运行中的后台任务（整个进程树）。
pub async fn background_kill(tm: &TaskManager, args: &serde_json::Value) -> ExecuteResponse {
    let task = match get_task(tm, args) {
        Ok(t) => t,
        Err(e) => return e,
    };
    if !lock_ok(&task.inner).is_active() {
        return ExecuteResponse::ok(format!(
            "任务 {} 已是 {} 状态，无需终止。",
            task.id,
            lock_ok(&task.inner).status
        ));
    }
    let killed = match lock_ok(&task.inner).pid {
        Some(pid) => exec::kill_tree(pid),
        None => true,
    };
    if !killed {
        tracing::warn!(task = %task.id, "终止命令未成功：进程树可能仍残留");
    }
    // 走唯一收敛点：置 killed + 放行看门狗 + 触发注入。
    // 并发窗口下 `finish` 返回 None（另一线程刚好把它标成终态），如实回报当前状态。
    let msg = match tm.finish(&task, "killed", None) {
        Some(_) if killed => format!("任务 {} 已终止（整个进程树已杀）。", task.id),
        Some(_) => format!(
            "任务 {} 已置 terminated，但进程树清理未成功（详见日志），可能仍有残留进程。",
            task.id
        ),
        None => format!(
            "任务 {} 已是 {} 状态，无需终止。",
            task.id,
            lock_ok(&task.inner).status
        ),
    };
    ExecuteResponse::ok(msg)
}
