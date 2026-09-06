mod agent;
mod db;
mod llm;
mod plugin_manager;
mod routes;
mod settings;
mod skills;
mod state;
mod win_dialog;

use std::path::PathBuf;
use std::sync::Arc;

use state::AppState;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info".into()),
        )
        .init();

    let port: u16 = std::env::var("CODER_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(7610);
    let data_dir = PathBuf::from(std::env::var("CODER_DATA_DIR").unwrap_or_else(|_| "data".into()));
    let addon_dir = PathBuf::from(std::env::var("CODER_ADDON_DIR").unwrap_or_else(|_| "addon".into()));
    let main_url = format!("http://127.0.0.1:{port}");

    let db = db::Db::open(&data_dir)?;
    let http = reqwest::Client::new();
    let plugins = Arc::new(plugin_manager::PluginManager::new(
        addon_dir.clone(),
        main_url.clone(),
        http.clone(),
    ));
    plugins.start().await;

    let state: state::SharedState = Arc::new(AppState { db, plugins, http });
    let app = routes::router(state.clone());

    let addr = format!("127.0.0.1:{port}");
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    tracing::info!(
        "coder 主进程启动: {addr} | 数据目录: {} | 插件目录: {}",
        data_dir.display(),
        addon_dir.display()
    );

    axum::serve(listener, app).await?;
    Ok(())
}
