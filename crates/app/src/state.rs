use std::sync::Arc;

use crate::db::Db;
use crate::plugin_manager::PluginManager;

pub struct AppState {
    pub db: Db,
    pub plugins: Arc<PluginManager>,
    pub http: reqwest::Client,
}

pub type SharedState = Arc<AppState>;
