use std::sync::Arc;

use crate::db::Db;
use crate::tools::BuiltinTools;

pub struct AppState {
    pub db: Db,
    pub tools: Arc<BuiltinTools>,
    pub http: reqwest::Client,
}

pub type SharedState = Arc<AppState>;
