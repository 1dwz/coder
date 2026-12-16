//! 测试共享夹具（仅 `cfg(test)` 编译）。
//!
//! 这里收纳**跨模块重复**的测试装配代码，使每处测试只表达「它要验证什么」，
//! 而不是反复抄写同一段 `AppState` 构造。此前该构造在各测试模块里被复制了 19 份，
//! 任何字段变更（如给 `AppState` 加一个组件）都要同时改 19 处，漏一处即编译失败。
//!
//! 约定：
//! - 夹具返回的 `PathBuf` 由**调用方**负责清理（多数测试直接 `remove_dir_all`）。
//! - 目录名带进程 id，避免并行测试（`cargo test` 默认多线程）互相踩踏同一路径。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::platform::db::Db;
use crate::platform::state::{AppState, SharedState};

/// 造一个全新的临时目录（若已存在则先清空）。
///
/// `tag` 只用于人读的目录名，实际唯一性由 `std::process::id()` 保证。
pub fn fresh_temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("coder-test-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("创建测试临时目录失败");
    dir
}

/// 在 `dir` 上打开一个测试库。
pub fn open_db(dir: &Path) -> Db {
    Db::open(dir).expect("打开测试数据库失败")
}

/// 用给定数据目录装配一个 `SharedState`（与生产启动同构）。
///
/// 这是**唯一**的测试态 `AppState` 构造点：字段一旦变化只需改这里。
pub fn state_with_dir(dir: &Path) -> SharedState {
    let db = open_db(dir);
    let state = Arc::new(AppState {
        db: db.clone(),
        runs: Arc::new(crate::engine::runs::RunManager::new(db.clone())),
        tools: Arc::new(crate::tools::BuiltinTools::new()),
        mcp: Arc::new(crate::integrations::mcp::McpManager::load(dir)),
        plugins: Arc::new(crate::integrations::plugins::PluginManager::load(
            dir,
            crate::model::llm::build_client(),
        )),
        http: crate::model::llm::build_client(),
        tool_schema_cache: crate::tools::catalog::ToolSchemaCache::new(),
        residents: Arc::new(crate::platform::resident::ResidentRegistry::new()),
        data_dir: dir.to_path_buf(),
        goal: crate::platform::session_slot::GoalSlot::new(),
        turn_counts: std::sync::Mutex::new(std::collections::HashMap::new()),
    });
    // 与 `boot.rs::bootstrap` 同构：登记「怎么启动一个 run」。
    //
    // 为什么测试态也必须登记：`goal::engine` 的续跑经 `RunManager::spawn_run` 走这条回调；
    // 不登记时续跑**必然**降级为不执行，于是「续跑真的开了一轮」这条路径在测试里
    // 永远走不到——而那不是被测代码的行为。用 `agent::spawn_run` 与生产完全一致
    // （它带 panic 兜底）。含 `Weak` 的理由同 `boot.rs::bootstrap`：避免
    // `AppState → RunManager → 回调` 的引用环。
    {
        let weak = Arc::downgrade(&state);
        state.runs.set_spawn_hook(Arc::new(move |run_id| {
            if let Some(st) = weak.upgrade() {
                crate::engine::agent::spawn_run(st, run_id.to_string());
            }
        }));
    }
    state
}

/// `(库, 临时目录)`：库建在全新临时目录上。
pub fn db(tag: &str) -> (Db, PathBuf) {
    let dir = fresh_temp_dir(tag);
    let db = open_db(&dir);
    (db, dir)
}

/// `(SharedState, 临时目录)`：状态挂在全新临时目录上。
///
/// **注意**：本函数只把数据目录注入 `AppState.data_dir`，**不碰进程级的 `CODER_DATA_DIR`**。
/// 若被测代码会通过 `paths::data_dir()` 读那个环境变量（典型：技能目录
/// `skills::resolve_dir` → `paths::skills_dir`），必须再持 [`pin_data_dir`]。
/// 不持的后果是间歇性红：并行用例里改了该变量的那个恰好把守卫 Drop 掉，
/// 本用例就读到**真实**的 `%APPDATA%/coder`（机器上有多少技能、多少全局定义全凭运气）。
pub fn state(tag: &str) -> (SharedState, PathBuf) {
    let dir = fresh_temp_dir(tag);
    (state_with_dir(&dir), dir)
}

/// 把进程级 `CODER_DATA_DIR` 钉到一个**空**临时目录，返回 [`EnvGuard`]（Drop 时还原）。
///
/// 什么时候需要它：被测代码会经 `paths::data_dir()` 读进程级环境变量时。已知的唯一
/// 路径是技能目录（`skills::resolve_dir` → `paths::skills_dir` → `<数据目录>/skills`），
/// 而它直接决定 `use_skill` 是否被追加进下发集合——所以**任何断言工具集合的用例**
/// 都受它影响。
///
/// 为什么这条重要（2026-10-11 实测）：同一个用例会先跑 `build_tool_defs`（此刻读环境
/// 变量）再走一次需要重读环境变量的路径。两者**之间**若另一个用例的 `EnvGuard` 被 Drop，
/// 环境变量就还原成真实数据目录（本机 9 个技能）→ 第二次读到 `use_skill`、第一次没有
/// → 断言报「两处工具集合不一致」，而两边代码完全正确。
/// 症状是「过滤跑约一半失败、全量跑稳定通过」（因为全量时并行竞争窗口不同）。
///
/// ⚠️ **必须绑到变量上**（如 `let _pin = pin_data_dir("tag");`）：写成 `let _ =` 会立刻 Drop。
/// 且本守卫会**阻塞其他持 `ENV_LOCK` 的用例**（互相串行），因此不要把它包住耗时很长的范围。
pub fn pin_data_dir(tag: &str) -> crate::platform::paths::EnvGuard {
    let dir = fresh_temp_dir(&format!("data-pin-{tag}"));
    pin_data_dir_at(&dir)
}

/// 把进程级 `CODER_DATA_DIR` 钉到**调用方指定**的目录，返回 [`EnvGuard`]（Drop 时还原）。
///
/// 与 [`pin_data_dir`] 的分工：那个新建一个空目录（大多数用例要的就是「干净」），
/// 本函数钉到已经准备好的目录（用例自己往里写了配置，或要跨多次调用复用同一份）。
///
/// 调用方**必须自己清目录**（本函数不建也不删）。
pub fn pin_data_dir_at(dir: &Path) -> crate::platform::paths::EnvGuard {
    let guard = crate::platform::paths::EnvGuard::lock_now();
    let prev = std::env::var("CODER_DATA_DIR").ok();
    std::env::set_var("CODER_DATA_DIR", dir);
    guard.with_prev(prev)
}

/// 新建一个空数据目录、把它钉住、跑 `f`，完成后**清理目录并还原变量**。
///
/// 这是「既要隔离又不想自己管目录」的用例的统一入口——`commands` 与其它
/// 需要临时数据目录的模块共用它（曾有逐字同形的实现，只差 tag 字串）。
///
/// **tag 里会再拼上线程 id**：[`fresh_temp_dir`] 的目录名只保证**进程内**唯一，
/// 而同一模块的多个用例（同一个 tag）默认并行跑，它们会在 `fresh_temp_dir` 里
/// 互相 `remove_dir_all` 对方的目录——实测症状是「单跑绿、全量跑红」，
/// 且失败在断言下游（目录被清掉后才报「文件不存在」这类与夹具无关的错）。
///
/// 与 [`state`] 的区别：本函数改的是**进程级环境变量**（`paths::data_dir()` 读它），
/// 因此它会阻塞其他持 `ENV_LOCK` 的用例（互相串行），别把耗时很长的范围包进来。
pub fn with_temp_data_dir<T>(tag: &str, f: impl FnOnce(&Path) -> T) -> T {
    let dir = fresh_temp_dir(&format!("{tag}-{:?}", std::thread::current().id()));
    let out = {
        let _pin = pin_data_dir_at(&dir);
        f(&dir)
    };
    let _ = std::fs::remove_dir_all(&dir);
    out
}

/// 测试读体的上限：**不能比「最大的合法响应」紧**。
///
/// `/api/prompt` 返回整份 system，而 system 的长度**不设上限**（身份 + 规则 + 记忆 + 能力清单，
/// 仓里的纪律就是「不因长度拒绝内容」）。曾经写死 64 KiB：默认身份从 15 KB 长到 25 KB 后，
/// 两个指令预览用例当场 panic 在 `LengthLimitError` —— 是**夹具上限**溢出，不是端点出错。
/// 取 1 MiB：比当前最大合法 system（实测 ~80 KB）宽两个数量级，同时仍旧是一个有界值。
const TEST_BODY_LIMIT: usize = 1 << 20;

/// 把响应当成 JSON 读出来（端点测试里重复了十来次的 `to_bytes` + `from_slice`）。
///
/// 只用于**期望 2xx 且响应体是 JSON** 的场合；错误路径按 `resp.status()` 断言状态码，
/// 不要去猜错误体。
pub async fn json_body(resp: axum::response::Response) -> serde_json::Value {
    let bytes = axum::body::to_bytes(resp.into_body(), TEST_BODY_LIMIT)
        .await
        .expect("读取响应体失败");
    serde_json::from_slice(&bytes).unwrap_or_else(|e| {
        panic!(
            "响应体不是合法 JSON: {e}（原文: {}）",
            String::from_utf8_lossy(&bytes)
        )
    })
}

/// 直接对一个 `Router` 发一条 **POST + JSON** 请求，返回 `(状态码, 响应体 JSON)`。
///
/// 与 [`json_body`] 的分工：那个只读 2xx 的体（错误路径不看体）；本函数**错误路径也要体**
/// ——POST 端点的大量契约就在 400/404 的 `error` 文案里（用户看到的就是那句话），
/// 只断言状态码会让「文案指错了原因」这类缺陷全绿。
///
/// 返回 `(状态码, 体)` 而不是 `Result`：调用方的判据总是「状态码 + 文案」，不该在这里
/// 替它决定哪个分支算失败。
#[cfg(test)]
pub async fn post_json(
    app: axum::Router,
    uri: String,
    body: serde_json::Value,
) -> (axum::http::StatusCode, serde_json::Value) {
    use tower::ServiceExt as _;
    let req = axum::http::Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "application/json")
        .body(axum::body::Body::from(body.to_string()))
        .expect("构造请求失败");
    let resp = app.oneshot(req).await.expect("路由未响应");
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), TEST_BODY_LIMIT)
        .await
        .expect("读取响应体失败");
    let json = serde_json::from_slice(&bytes).unwrap_or_else(|e| {
        panic!(
            "POST 响应体不是 JSON: {e}（原文: {}）",
            String::from_utf8_lossy(&bytes)
        )
    });
    (status, json)
}
