//! 模型热切换：每个工具轮把库里的配置同步进本轮（从 `run_loop.rs` 的循环首段抽出）。
//!
//! 为什么单独一个文件：这里是「一轮开始时该用哪份模型配置」的**唯一判据**——
//! 自述事实（配置名 / 上游 id / 图片能力）变了才重建 system（保住上游前缀缓存），
//! 而执行参数（窗口 / 输出上限 / 端点 / 密钥）每轮无条件替换。它只改 `cfg` /
//! `model_identity` / `messages` 这三项本轮状态，不参与 `run_loop.rs` 的配额 / 取消 / 工具轮控制流；
//! 改动理由也不同。
//!
//! 抽出来**语义一行未改**：两档判据、`refresh_env` 的 `Some`/`None` 两分支、`mem::replace`
//! 的先后顺序全部照搬（只把循环里的局部变量换成 `&mut` 参数）。

use super::round_support::load_llm_config;
use super::system_assembly::{build_system_text, shell_facts};
use crate::config::settings::ModelIdentity;
use crate::model::llm::{ChatMessage, LlmConfig};
use crate::platform::state::SharedState;

/// 本轮可写的模型状态：配置、system 的自述事实投影、消息序列。
///
/// 三项一起进出是因为本函数**只**改这三样（`cfg` 与 `model_identity` 的更新要让后续轮次
/// 看见，`messages[0]` 可能要整段重写）。拆成三个独立参数会让签名到 8 个，也看不出谁是输出。
pub(super) struct RoundModel<'a> {
    pub(super) cfg: &'a mut LlmConfig,
    pub(super) model_identity: &'a mut ModelIdentity,
    pub(super) messages: &'a mut Vec<ChatMessage>,
}

pub(super) async fn sync_model_config(
    state: &SharedState,
    session_id: &str,
    cwd: &str,
    sink: &crate::engine::runs::RunSink,
    touched: &[String],
    model: RoundModel<'_>,
) {
    let RoundModel {
        cfg,
        model_identity,
        messages,
    } = model;
    // 模型**每个工具轮重新确认**（热切换）：会话级切换是立即写库的
    // （`POST /api/sessions/:id/model`），而历史上它要到下一个 run 才生效——运行中切模型于是
    // 表现为「界面已显示新模型、任务还在用旧的」，且两边都不报错。
    // 处置分两档（别合并）：**system 只在自述事实真变了的时候重建**（稳态下 system 一个字节
    // 都不动，上游前缀缓存不被无谓击穿），而**执行参数每轮无条件换成最新那份**。
    //
    // 位置在自动压缩检查**之前**：`context_window` 是这次解析出的那份配置的字段，
    // 本轮的压缩阈值必须按它判定——见下面 `identity_changed` / `exec_changed` 的注释。
    //
    // 自述事实 = 渲染进 system 的那份投影（配置名 / 上游 id / 图片能力）：只有它变了才
    // 刷新 system，因此「system 说的模型」与「本轮请求的模型」不可能分叉。
    // 代价：每轮一次设置读取 + 模型列表 JSON 解析——与一轮 LLM 请求相比可忽略。
    //
    // 解析不出来（模型被删/停用 → mock 模式）时不动本轮：`run_exec` 开头的 `cfg` 仍可用，
    // 中断任务比继续跑一轮更糟；下一次真的配好了会在那一轮生效。
    if let Some((mut next_cfg, next_identity)) = load_llm_config(state, session_id).await {
        // 会话粘性：`load_llm_config` 返回的配置不带会话 id（那是调用方补的）。
        next_cfg.session_id = session_id.to_string();
        // **执行参数每轮都换，不等 identity 变化**（2026-12 修）：
        // `context_window` / `max_tokens` / 思考档位 / 端点 / 密钥都不出现在提示词里，
        // 换掉它们不重写任何前缀，却直接决定这一轮请求怎么发、**压缩阈值怎么算**。
        //
        // 旧实现只在 `model_identity` 变化时才整体替换 `cfg`，于是「只改窗口、不改模型」
        // 的编辑要等到**下一个任务**才生效：界面读的是库里的新窗口（实测 400k、占用 454k
        // 显示 113%），循环里仍拿旧窗口（1M → 阈值 85 万）判定 ⇒ 既不压缩，也说不清为什么。
        // 同一条事实两个答案（界面一个、执行一个），正是「改了不生效」的典型形态。
        let identity_changed = next_identity != *model_identity;
        let exec_changed = cfg.context_window != next_cfg.context_window
            || cfg.max_tokens != next_cfg.max_tokens
            || cfg.base_url != next_cfg.base_url
            || cfg.api_key != next_cfg.api_key;
        let old_model = cfg.model.clone();
        *cfg = next_cfg;
        if identity_changed {
            let old_identity = std::mem::replace(model_identity, next_identity);
            // 段里的 token 清单是环境段的一部分：整段替换要把它一起带上，
            // 否则新段比旧段少一段内容，替换后这份清单静默消失。
            let tokens = crate::security::tokens::prompt_section();
            let replaced = messages
                .first()
                .and_then(|m| m.content.as_deref())
                .and_then(|sys| {
                    crate::prompt::render::refresh_env(
                        sys,
                        cwd,
                        &tokens,
                        Some(&old_identity),
                        Some(&*model_identity),
                        &shell_facts(state),
                    )
                });
            let text = match replaced {
                Some(t) => t,
                None => {
                    // 旧环境段不在 system 里（自定义指令改过它、或 system 结构被外部改过）：
                    // 整份重渲染一次——「system 说的模型」必须等于本轮请求的那个，不能留矛盾。
                    tracing::warn!(
                        run = %sink.run_id(),
                        "环境段未能就地替换，改为整份重渲染 system（模型事实须与本轮请求一致）"
                    );
                    build_system_text(
                        &state.db,
                        state,
                        cwd,
                        Some(session_id),
                        Some(&*model_identity),
                        touched,
                    )
                    .await
                }
            };
            if let Some(first) = messages.first_mut() {
                first.content = Some(text);
            }
            tracing::info!(
                run = %sink.run_id(),
                from = %old_model,
                to = %cfg.model,
                vision = cfg.vision,
                "本会话的模型已变化，本轮起即时生效（system 自述事实同步刷新）"
            );
        } else if exec_changed {
            // 只改执行参数（窗口 / 输出上限 / 端点 / 密钥）：system 一个字节都不动，
            // 前缀缓存不受影响，只记一行便于事后归因「那次改动到底什么时候生效的」。
            tracing::info!(
                run = %sink.run_id(),
                model = %cfg.model,
                context_window = cfg.context_window,
                max_tokens = cfg.max_tokens,
                "模型的执行参数已更新，本轮起即时生效（system 无需重写）"
            );
        }
    }
}
