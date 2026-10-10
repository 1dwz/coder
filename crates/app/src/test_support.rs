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

use crate::db::Db;
use crate::state::{AppState, SharedState};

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
    Arc::new(AppState {
        db: db.clone(),
        runs: Arc::new(crate::runs::RunManager::new(db.clone())),
        tools: Arc::new(crate::tools::BuiltinTools::new()),
        mcp: Arc::new(crate::mcp::McpManager::load(dir)),
        plugins: Arc::new(crate::plugins::PluginManager::load(
            dir,
            crate::llm::build_client(),
        )),
        http: crate::llm::build_client(),
        tool_schema_cache: crate::tool_catalog::ToolSchemaCache::new(),
        residents: Arc::new(crate::resident::ResidentRegistry::new()),
        catalog: Arc::new(crate::model_catalog::ModelCatalog::new()),
        data_dir: dir.to_path_buf(),
    })
}

/// `(库, 临时目录)`：库建在全新临时目录上。
pub fn db(tag: &str) -> (Db, PathBuf) {
    let dir = fresh_temp_dir(tag);
    let db = open_db(&dir);
    (db, dir)
}

/// `(SharedState, 临时目录)`：状态挂在全新临时目录上。
pub fn state(tag: &str) -> (SharedState, PathBuf) {
    let dir = fresh_temp_dir(tag);
    (state_with_dir(&dir), dir)
}

/// 把响应当成 JSON 读出来（端点测试里重复了十来次的 `to_bytes` + `from_slice`）。
///
/// 只用于**期望 2xx 且响应体是 JSON** 的场合；错误路径按 `resp.status()` 断言状态码，
/// 不要去猜错误体。
pub async fn json_body(resp: axum::response::Response) -> serde_json::Value {
    let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024)
        .await
        .expect("读取响应体失败");
    serde_json::from_slice(&bytes).unwrap_or_else(|e| {
        panic!(
            "响应体不是合法 JSON: {e}（原文: {}）",
            String::from_utf8_lossy(&bytes)
        )
    })
}
