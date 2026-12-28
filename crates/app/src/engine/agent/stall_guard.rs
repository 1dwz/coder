//! 重复工具调用守卫（stalled-tool guard）。
//!
//! 借鉴 QwenLM/qwen-code 的 `StalledToolGuard`
//! （`packages/core/src/core/stalled-tool-guard.ts`，2026-12 取证副本见 `.tmp/qwen-code`）：
//! 模型在同一个工具调用上原地打转——同一工具、同一参数、同一结果反复出现——时，宿主先注入
//! 一次提醒；仍不回头则如实停止本轮，不让任务把上下文与 token 烧在空转上。
//!
//! # 判据只有一套
//!
//! 每轮工具执行结束后，把「本轮新落进 `messages` 的 tool 结果」与 `calls` 按 `tool_call_id`
//! 配对，对每条**非豁免**调用算两个摘要：
//! - 调用签名 = sha256(规范工具名 + 规范化 JSON 参数)：对象键顺序不敏感（同一调用换个
//!   字段顺序不算新调用）；
//! - 结果摘要 = sha256(规范化结果 JSON，**先摘掉 `duration_ms` / `stored`**——它们每次执行
//!   都会变；不摘掉的话同一调用每次摘要都不同，守卫永远不触发）。
//!
//! 若 `(签名, 摘要)` 在之前的轮次出现过，这条调用就是「无新证据」；本轮**全部**非豁免调用
//! 都无新证据 → `streak += 1`，否则清零。连续 [`WARN_AFTER`] 轮注入一条提醒（每个连续段
//! 只注入一次），继续到 [`STOP_AFTER`] 轮停止本轮。
//!
//! # 哪些轮次 / 工具不算
//!
//! - [`EXEMPT_TOOLS`] 里的轮询 / 交互 / 协调工具不参与判定：等后台任务就得反复 poll，
//!   把「还在运行」原样带回给模型是它的语义，不是空转；`todo_write` / `finish_task` 这类
//!   协调工具重复调用也不说明卡住。整轮都是豁免调用时**不加也不清零**（既不算进展，也不算
//!   空转）。
//! - **助手写了正文也不算进展**（与 qwen 的 `StalledToolGuard` 的 `hasText` 清零刻意不同）：
//!   判据是「有没有拿到新证据」，叙述本身不是新证据；若「有正文就清零」，爱在每次工具调用前
//!   写一句旁白的模型可以靠旁白把 streak 永远清零，守卫等于不存在。
//!
//! 守卫状态只活在 run 内（不落库）：重启后的新一轮不继承旧 streak，效果是「至多多走
//! 几轮才重新提醒」，不会误伤。

use super::*;
use sha2::{Digest, Sha256};
use std::collections::VecDeque;

/// 连续多少个「无新证据」轮次后注入提醒（每个连续段只注入一次）。
pub const WARN_AFTER: u32 = 3;
/// 连续多少个「无新证据」轮次后停止本轮。
pub const STOP_AFTER: u32 = 6;
/// 已见 `(调用签名, 结果摘要)` 上限：长期 run 里不随调用次数增长。
pub const SEEN_MAX: usize = 256;

/// 提醒文案的固定记号（日志与测试按它定位，避免靠整句自然语言匹配）。
pub const STALL_MARKER: &str = "重复工具调用";

/// 豁免工具：轮询 / 交互 / 协调类——重复调用是它们的语义，不是空转。
///
/// 内部工具名一律按**常量**取（`engine::ask::TOOL_NAME` 等）：名字改了而这里没跟着改，
/// 症状是「忘了豁免 → 误杀」或「豁免了不存在的名字」，两处都静默。
pub const EXEMPT_TOOLS: &[&str] = &[
    "background_run",
    "background_wait",
    "background_output",
    "background_kill",
    "use_skill",
    "use_command",
    "mcp_reconnect",
    crate::engine::ask::TOOL_NAME,
    crate::engine::todo::TOOL_NAME,
    crate::engine::finish::TOOL_NAME,
    crate::engine::goal::tool::GET_GOAL_TOOL_NAME,
    crate::engine::goal::tool::CREATE_GOAL_TOOL_NAME,
    crate::engine::goal::tool::UPDATE_GOAL_TOOL_NAME,
    crate::engine::subagent::REQUEST_TOOL,
    crate::engine::subagent::ASSIGN_TOOL,
    crate::engine::subagent::WAIT_TOOL,
    crate::engine::subagent::LIST_TOOL,
    crate::engine::subagent::TRANSCRIPT_TOOL,
    crate::engine::subagent::DISMISS_TOOL,
];

/// 守卫的裁定：`None` = 什么也不做。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StallDecision {
    /// 首次达到阈值：调用方把这段文字作为宿主临时 user 消息注入，继续本轮。
    Warn(String),
    /// 仍不回头：调用方 emit error 并结束本轮。
    Stop(String),
}

/// 一次运行内的重复调用守卫状态（不落库，随 run 生命周期消亡）。
#[derive(Debug, Default)]
pub struct StallGuard {
    /// 已见过的 `(调用签名, 结果摘要)`，FIFO 有界（[`SEEN_MAX`]）。
    seen: VecDeque<(String, String)>,
    /// 当前连续「无新证据」的轮次数。
    streak: u32,
}

impl StallGuard {
    pub fn new() -> Self {
        Self::default()
    }

    /// 当前连续「无新证据」的轮次数（日志与测试读数）。
    pub fn streak(&self) -> u32 {
        self.streak
    }

    /// 已记录的 `(签名, 摘要)` 条数（有界性测试读数）。
    #[cfg(test)]
    pub fn seen_len(&self) -> usize {
        self.seen.len()
    }

    /// 观察一轮工具执行结果，返回该做的处置。
    ///
    /// `calls` 是本轮 assistant 声明的调用（[`ToolCall`]，含 `id` / 工具名 / 原始参数）；
    /// `tool_messages` 是本轮新落进 `messages` 的 role=tool 消息（按 `tool_call_id` 与
    /// `calls` 配对）。
    pub fn observe_round(
        &mut self,
        calls: &[crate::model::llm::ToolCall],
        tool_messages: &[ChatMessage],
    ) -> Option<StallDecision> {
        let mut evaluated = 0usize;
        let mut repeats = 0usize;
        let mut names: Vec<String> = Vec::new();
        let mut pending: Vec<(String, String)> = Vec::new();
        for msg in tool_messages {
            if msg.role != "tool" {
                continue;
            }
            let Some(id) = msg.tool_call_id.as_deref() else {
                continue;
            };
            let Some(call) = calls.iter().find(|c| c.id == id) else {
                continue;
            };
            let name = canonical_tool_name(&call.function.name);
            if is_exempt(&name) {
                continue;
            }
            let sig = call_signature(&name, &call.function.arguments);
            let digest = result_digest(msg.content.as_deref().unwrap_or(""));
            evaluated += 1;
            if !names.iter().any(|n| n == &name) {
                names.push(name);
            }
            if self.seen.iter().any(|(s, d)| s == &sig && d == &digest) {
                repeats += 1;
            }
            pending.push((sig, digest));
        }
        // 本轮见过的 (签名, 摘要) 一律记下（不论本轮算不算进展）：下次原样重发才认得出。
        for pair in pending {
            if self.seen.iter().any(|p| p == &pair) {
                continue;
            }
            if self.seen.len() >= SEEN_MAX {
                self.seen.pop_front();
            }
            self.seen.push_back(pair);
        }
        // 整轮都是豁免调用（没有可判定的调用）：不加也不清零。
        if evaluated == 0 {
            return None;
        }
        if repeats == evaluated {
            self.streak += 1;
        } else {
            self.streak = 0;
        }
        if self.streak == WARN_AFTER {
            return Some(StallDecision::Warn(warn_text(self.streak, &names)));
        }
        if self.streak == STOP_AFTER {
            return Some(StallDecision::Stop(stop_text(&names)));
        }
        None
    }
}

/// 该规范工具名是否豁免（轮询 / 交互 / 协调类）。
pub fn is_exempt(canonical_name: &str) -> bool {
    EXEMPT_TOOLS.contains(&canonical_name)
}

/// 注入提醒的正文（宿主临时 user 消息，不落库）。
///
/// 「换一种做法 / 用已有证据推进 / 如实说明卡点」三选一——与 qwen 的 reminder 同口径：只告诉
/// 模型『没有新信息』，不替它决定下一步该干嘛。
fn warn_text(streak: u32, names: &[String]) -> String {
    format!(
        "（系统提示：{STALL_MARKER}——你已连续 {streak} 轮用相同参数调用同一工具（{}），\
         返回结果与之前完全相同，没有带来新信息。不要原样重试同一调用：请换一种做法\
         （改参数、换工具、换个位置查找），或基于已有结果直接推进；\
         若确实被阻塞，调用 finish_task 如实说明卡点。）",
        names.join("、")
    )
}

/// 停止本轮时写入 `runs.error` / error 事件的正文。
fn stop_text(names: &[String]) -> String {
    format!(
        "模型连续 {STOP_AFTER} 轮重复相同的工具调用（{}）且返回结果完全一致，\
         没有新进展，已停止本轮以避免空转。请检查任务是否缺少必要信息，\
         或换一种做法后重试",
        names.join("、")
    )
}

/// 规范化 JSON：对象键按字典序、数组保序、标量按 serde 序列化。
///
/// 显式排序而不是依赖 `serde_json::Map` 的遍历顺序：那份顺序取决于 `preserve_order`
/// 这个 feature 开关，开着是插入序、关着才是有序 BTreeMap——不写死就会在换 feature 时
/// 悄悄改变摘要。
pub(crate) fn canonical_json(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            let mut out = String::from("{");
            for (i, k) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(k).unwrap_or_default());
                out.push(':');
                out.push_str(&canonical_json(&m[*k]));
            }
            out.push('}');
            out
        }
        serde_json::Value::Array(a) => {
            let mut out = String::from("[");
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&canonical_json(x));
            }
            out.push(']');
            out
        }
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

fn sha256_hex(s: &str) -> String {
    let digest = Sha256::digest(s.as_bytes());
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// 调用签名：规范工具名 + 规范化参数。参数不是合法 JSON 时按原文算（仍然可比）。
pub fn call_signature(canonical_name: &str, raw_args: &str) -> String {
    let args = serde_json::from_str::<serde_json::Value>(raw_args)
        .map(|v| canonical_json(&v))
        .unwrap_or_else(|_| raw_args.to_string());
    sha256_hex(&format!("{canonical_name}\n{args}"))
}

/// 结果摘要：去掉每次都会变的字段后再规范化。
///
/// `duration_ms` 每次执行都不同（`tools::results_to_json` 与 `persist_tool_results` 各写
/// 一次，后者覆盖前者）；`stored` 指向本次落盘副本的临时路径（名字带时间戳 / 随机段）。
/// 不摘掉它们，「原样重复同一调用」每轮的摘要都不同，守卫永远不会触发——这是本模块最
/// 容易被「看起来更严格」改坏的一处（护栏 `结果摘要忽略易变字段` 守着）。
pub fn result_digest(text: &str) -> String {
    let normalized = match serde_json::from_str::<serde_json::Value>(text) {
        Ok(serde_json::Value::Object(mut m)) => {
            m.remove("duration_ms");
            m.remove("stored");
            canonical_json(&serde_json::Value::Object(m))
        }
        Ok(other) => canonical_json(&other),
        Err(_) => text.to_string(),
    };
    sha256_hex(&normalized)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::llm::{ToolCall, ToolCallFunction};

    /// 判据：同一工具 + 同一参数 + 同一结果（易变字段除外）连续出现时，第 1 次是新证据
    /// （streak 0），第 2~4 次凑满 `WARN_AFTER`，第 4 次执行后返回 `Warn`；再持续两轮到
    /// `STOP_AFTER` 返回 `Stop`；且提醒只在 `streak == WARN_AFTER` 那一次出现（不刷屏）。
    /// 改坏哪一处会红：把阈值判据改成 `>=` → 后续轮也返回 Warn；把 streak 清零 → 永不触发。
    #[test]
    fn 同一调用同结果连续三轮才提醒_持续到阈值则停止() {
        let args = r#"{"path":"a.txt"}"#;
        let mut guard = StallGuard::new();
        let result = |dur: u64| format!(r#"{{"ok":true,"output":"hello","duration_ms":{dur}}}"#);
        let round = |guard: &mut StallGuard, id: &str, dur: u64| {
            let calls = vec![call(id, "read_file", args)];
            let msgs = vec![tool_msg(id, &result(dur))];
            guard.observe_round(&calls, &msgs)
        };
        assert_eq!(round(&mut guard, "c1", 10), None, "第 1 次是新证据");
        assert_eq!(guard.streak(), 0);
        assert_eq!(round(&mut guard, "c2", 20), None);
        assert_eq!(guard.streak(), 1, "duration_ms 不同不算新证据");
        assert_eq!(round(&mut guard, "c3", 30), None);
        assert_eq!(guard.streak(), 2);
        let warn = round(&mut guard, "c4", 40).expect("第 4 次执行后应注入提醒");
        assert!(
            matches!(&warn, StallDecision::Warn(t) if t.contains(STALL_MARKER)),
            "提醒要带固定记号并点名重复的工具: {warn:?}"
        );
        assert_eq!(guard.streak(), 3);
        assert_eq!(round(&mut guard, "c5", 50), None, "提醒只注入一次");
        assert_eq!(round(&mut guard, "c6", 60), None);
        assert_eq!(guard.streak(), 5);
        let stop = round(&mut guard, "c7", 70).expect("连续 6 轮应停止本轮");
        assert!(
            matches!(&stop, StallDecision::Stop(t) if t.contains("read_file")),
            "停止文案要点名重复的工具: {stop:?}"
        );
    }

    /// 判据：结果真的变了（或者这一轮里有任意一条调用是新证据）→ streak 清零，
    /// 不会把「边查边改」的正常长任务误判为空转。
    /// 改坏哪一处会红：把 `repeats == evaluated` 改成只看首条 / 不比较摘要 → streak 不清零。
    #[test]
    fn 结果变化或混入新调用都算进展清零() {
        let mut guard = StallGuard::new();
        let observe = |g: &mut StallGuard, id: &str, out: &str| {
            let calls = vec![call(id, "read_file", r#"{"path":"a.txt"}"#)];
            let msgs = vec![tool_msg(id, &format!(r#"{{"ok":true,"output":"{out}"}}"#))];
            g.observe_round(&calls, &msgs)
        };
        // 第 1 次是新证据；第 2、3 次是同一调用同一结果 → streak=2
        let _ = observe(&mut guard, "c1", "v1");
        let _ = observe(&mut guard, "c2", "v1");
        let _ = observe(&mut guard, "c3", "v1");
        assert_eq!(guard.streak(), 2);
        // 同样的调用但结果变了：有新证据 → 清零
        let _ = observe(&mut guard, "c4", "v2");
        assert_eq!(guard.streak(), 0, "结果变化必须算进展");
        // 同轮混入一条新调用（另一参数）：整轮不是「全部无新证据」→ 清零
        let calls = vec![
            call("c5", "read_file", r#"{"path":"a.txt"}"#),
            call("c6", "read_file", r#"{"path":"b.txt"}"#),
        ];
        let msgs = vec![
            tool_msg("c5", r#"{"ok":true,"output":"v1"}"#),
            tool_msg("c6", r#"{"ok":true,"output":"fresh"}"#),
        ];
        let _ = guard.observe_round(&calls, &msgs);
        assert_eq!(guard.streak(), 0);
    }

    /// 判据：豁免工具（轮询 / 交互 / 协调）反复出现不推进 streak、也不清零。
    /// 改坏哪一处会红：把 `is_exempt` 判断删掉 → `background_wait` 重复 8 轮就返回 Warn。
    #[test]
    fn 豁免工具重复不算停顿() {
        let mut guard = StallGuard::new();
        for i in 0..8 {
            let id = format!("w{i}");
            let calls = vec![call(&id, "background_wait", r#"{"task_id":"t1"}"#)];
            let msgs = vec![tool_msg(&id, r#"{"ok":true,"output":"running"}"#)];
            assert_eq!(
                guard.observe_round(&calls, &msgs),
                None,
                "background_wait 重复不是空转"
            );
            assert_eq!(guard.streak(), 0);
        }
        // 豁免轮不打断也不清零已有的 streak：先攒 2 轮，豁免轮之后继续数到 3 就提醒。
        let calls = vec![call("r1", "read_file", r#"{"path":"a.txt"}"#)];
        let msgs = vec![tool_msg("r1", r#"{"ok":true,"output":"x"}"#)];
        let _ = guard.observe_round(&calls, &msgs);
        let _ = guard.observe_round(&calls, &msgs);
        let _ = guard.observe_round(&calls, &msgs);
        assert_eq!(guard.streak(), 2);
        let w = vec![call("w1", "background_wait", r#"{"task_id":"t1"}"#)];
        let wm = vec![tool_msg("w1", r#"{"ok":true,"output":"running"}"#)];
        assert_eq!(guard.observe_round(&w, &wm), None);
        assert_eq!(guard.streak(), 2, "豁免轮不加也不清零");
        assert!(matches!(
            guard.observe_round(&calls, &msgs),
            Some(StallDecision::Warn(_))
        ));
    }

    /// 判据：`seen` 有界（长期 run 的内存不随调用次数增长）+ 计数口径不漏。
    /// 改坏哪一处会红：删掉 `pop_front` → `seen_len` 超过 `SEEN_MAX`。
    #[test]
    fn seen表有界且按先进先出淘汰() {
        let mut guard = StallGuard::new();
        for i in 0..(SEEN_MAX + 100) {
            let id = format!("c{i}");
            let calls = vec![call(&id, "read_file", &format!(r#"{{"path":"f{i}.txt"}}"#))];
            let msgs = vec![tool_msg(&id, &format!(r#"{{"ok":true,"output":"{i}"}}"#))];
            let _ = guard.observe_round(&calls, &msgs);
        }
        assert_eq!(guard.seen_len(), SEEN_MAX, "超过上限必须淘汰最旧的");
        assert_eq!(guard.streak(), 0, "每条都是新调用 → 始终不算停顿");
    }

    /// 判据：参数的对象键顺序不影响调用签名；结果摘要忽略 `duration_ms` / `stored`，
    /// 但真的输出变化仍得到不同摘要。
    /// 改坏哪一处会红：`canonical_json` 不排序 → 键序不同的同一调用被当成两个签名；
    /// `result_digest` 不摘 `duration_ms` → 同结果不同耗时得到不同摘要。
    #[test]
    fn 参数键序与易变字段不影响判等() {
        assert_eq!(
            call_signature("edit_file", r#"{"path":"a","old":"x","new":"y"}"#),
            call_signature("edit_file", r#"{"new":"y","path":"a","old":"x"}"#),
            "对象键顺序不同的同一调用必须同签名"
        );
        assert_ne!(
            call_signature("edit_file", r#"{"path":"a"}"#),
            call_signature("edit_file", r#"{"path":"b"}"#)
        );
        assert_eq!(
            result_digest(r#"{"ok":true,"output":"x","duration_ms":7}"#),
            result_digest(r#"{"duration_ms":9999,"output":"x","ok":true}"#),
            "duration_ms 与键序不得影响结果摘要"
        );
        assert_eq!(
            result_digest(r#"{"ok":true,"output":"x","stored":"/tmp/tool-1.txt"}"#),
            result_digest(r#"{"stored":"/tmp/tool-2.txt","output":"x","ok":true}"#),
            "stored 是每次都会变的落盘路径，不得影响摘要"
        );
        assert_ne!(
            result_digest(r#"{"ok":true,"output":"x"}"#),
            result_digest(r#"{"ok":true,"output":"y"}"#),
            "输出真的变了必须得到不同摘要"
        );
    }

    fn call(id: &str, name: &str, args: &str) -> ToolCall {
        ToolCall {
            id: id.into(),
            r#type: "function".into(),
            function: ToolCallFunction {
                name: name.into(),
                arguments: args.into(),
            },
        }
    }

    fn tool_msg(id: &str, content: &str) -> ChatMessage {
        ChatMessage {
            role: "tool".into(),
            content: Some(content.into()),
            tool_calls: None,
            tool_call_id: Some(id.into()),
            images: Vec::new(),
            reasoning: None,
        }
    }
}
