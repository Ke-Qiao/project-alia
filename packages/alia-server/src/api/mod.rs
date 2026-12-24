pub mod affective_lab;
pub mod auth;
pub mod channels;
pub mod cognition;
pub mod conversations;
pub mod devices;
pub mod expression;
pub mod health;
pub mod initiative;
pub mod insights;
pub mod memories;
pub mod personas;
pub mod plugins;
pub mod proactive;
pub mod rules;
pub mod scheduler;
pub mod sensors;
pub mod settings;
pub mod skills;
pub mod tool_confirmations;
pub mod tools;
pub mod users;
pub mod voice;

use axum::Router;

use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .merge(health::routes())
        .nest("/api/v1", api_routes())
}

fn api_routes() -> Router<AppState> {
    Router::new()
        .merge(auth::routes())
        .merge(affective_lab::routes())
        .merge(cognition::routes())
        .merge(initiative::routes())
        .merge(channels::routes())
        .merge(users::routes())
        .merge(devices::routes())
        .merge(expression::routes())
        .merge(voice::routes())
        .merge(conversations::routes())
        .merge(plugins::routes())
        .merge(proactive::routes())
        .merge(rules::routes())
        .merge(scheduler::routes())
        .merge(settings::routes())
        .merge(sensors::routes())
        .merge(memories::routes())
        .merge(personas::routes())
        .merge(insights::routes())
        .merge(skills::routes())
        .merge(tool_confirmations::routes())
        .merge(tools::routes())
}
