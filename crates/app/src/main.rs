//! coder：Windows AI 编程服务器（入口薄壳）。
//!
//! 全部模块与启动流程住在 lib（`crates/app/src/lib.rs` / `boot/mod.rs`），bin 只有这一层：
//! 这样 `cargo test -p app --lib` 才是完整的单测入口，`main.rs` 不再持有逻辑。

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    coder_app::run(std::env::args().skip(1).collect()).await
}
