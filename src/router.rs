//! Route table + dependency wiring. Middleware order is fixed:
//! request-id/access-log/CORS → auth guard → validation → handler.
use crate::handlers;
use crate::middleware;
use crate::state::AppState;
use crate::staticfiles;
use axum::{
    middleware::from_fn_with_state,
    routing::{delete, get, post, put},
    Router,
};

pub fn build(state: AppState) -> Router {
    // Public: liveness, readiness and the auth endpoints themselves.
    let public = Router::new()
        .route("/health", get(handlers::status::health))
        .route("/ready", get(handlers::status::ready))
        .route("/api/v1/auth/login", post(handlers::auth::login))
        .route("/api/v1/auth/refresh", post(handlers::auth::refresh))
        .route("/api/v1/auth/logout", post(handlers::auth::logout))
        // Login-page wallpapers (shown before authentication).
        .route("/api/v1/wallpaper", get(handlers::wallpaper::get))
        .route("/api/v1/wallpaper/bing", get(handlers::wallpaper::bing))
        .route(
            "/api/v1/wallpaper/bing/image/:id",
            get(handlers::wallpaper::bing_image),
        )
        .route(
            "/api/v1/wallpaper/local/:name",
            get(handlers::wallpaper::local_file),
        );

    // Everything else needs a valid access-token cookie (works for SSE too).
    let protected = Router::new()
        .route("/api/v1/auth/me", get(handlers::auth::me))
        .route("/api/v1/auth/change-password", post(handlers::auth::change_password))
        // Capability contract: the UI renders from this instead of guessing.
        .route("/api/v1/meta", get(handlers::meta::get))
        .route("/api/v1/status", get(handlers::status::status))
        // Overview dashboard telemetry (host/network/NAT/traffic history).
        .route("/api/v1/network", get(handlers::network::get))
        .route("/api/v1/network/nat", post(handlers::network::nat))
        .route(
            "/api/v1/runtime/traffic-history",
            get(handlers::network::traffic_history),
        )
        .route("/api/v1/releases", get(handlers::releases::list))
        // lifecycle
        .route("/api/v1/lifecycle/install", post(handlers::lifecycle::install))
        .route("/api/v1/lifecycle/upgrade", post(handlers::lifecycle::upgrade))
        .route("/api/v1/lifecycle/restart", post(handlers::lifecycle::restart))
        .route("/api/v1/lifecycle/start", post(handlers::lifecycle::start))
        .route("/api/v1/lifecycle/stop", post(handlers::lifecycle::stop))
        // raw config.json
        .route("/api/v1/config", get(handlers::configfile::get).put(handlers::configfile::save))
        .route("/api/v1/config/backups", get(handlers::configfile::backups))
        .route("/api/v1/config/restore", post(handlers::configfile::restore))
        // tasks + SSE
        .route("/api/v1/tasks", get(handlers::tasks::list))
        .route("/api/v1/tasks/:id", get(handlers::tasks::get))
        .route("/api/v1/tasks/:id/cancel", post(handlers::tasks::cancel))
        .route("/api/v1/tasks/:id/stream", get(handlers::tasks::stream))
        // runtime (Clash API)
        .route("/api/v1/runtime/overview", get(handlers::runtime::overview))
        .route(
            "/api/v1/runtime/connections",
            get(handlers::runtime::connections).delete(handlers::runtime::close_all),
        )
        .route(
            "/api/v1/runtime/connections/:id",
            delete(handlers::runtime::close_one),
        )
        .route("/api/v1/runtime/proxies", get(handlers::runtime::proxies))
        .route(
            "/api/v1/runtime/latency",
            get(handlers::runtime::latency_get).put(handlers::runtime::latency_config),
        )
        .route(
            "/api/v1/runtime/latency/refresh",
            post(handlers::runtime::latency_refresh),
        )
        .route(
            "/api/v1/runtime/latency/reset",
            post(handlers::runtime::latency_reset),
        )
        .route("/api/v1/runtime/delay", post(handlers::runtime::delay))
        .route("/api/v1/runtime/exit/probe", post(handlers::runtime::probe_exit))
        .route("/api/v1/runtime/speed", post(handlers::runtime::probe_speed))
        .route(
            "/api/v1/runtime/delay/history",
            get(handlers::runtime::delay_history),
        )
        .route("/api/v1/runtime/version", get(handlers::runtime::version))
        // live kernel log tail (overview panel) + retention cleanup
        .route("/api/v1/runtime/logs", get(handlers::logs::logs))
        .route("/api/v1/runtime/logs/clean", post(handlers::logs::clean))
        // subscriptions
        .route(
            "/api/v1/subscriptions",
            get(handlers::subscriptions::list).post(handlers::subscriptions::create),
        )
        .route(
            "/api/v1/subscriptions/test",
            post(handlers::subscriptions::test),
        )
        .route(
            "/api/v1/subscriptions/:id",
            put(handlers::subscriptions::update).delete(handlers::subscriptions::delete),
        )
        .route(
            "/api/v1/subscriptions/:id/refresh",
            post(handlers::subscriptions::refresh),
        )
        // geo assets
        .route("/api/v1/geo", get(handlers::geo::status))
        .route("/api/v1/geo/install", post(handlers::geo::install))
        .route("/api/v1/geo/remove", post(handlers::geo::remove))
        // custom rule-set sources + online refresh
        .route(
            "/api/v1/rulesets",
            get(handlers::rulesets::list).put(handlers::rulesets::save),
        )
        .route("/api/v1/rulesets/refresh", post(handlers::rulesets::refresh))
        // panel preferences (download mirror, timezone, log retention)
        .route(
            "/api/v1/settings/download",
            get(handlers::settings::get_download).put(handlers::settings::put_download),
        )
        .route(
            "/api/v1/settings/panel",
            get(handlers::settings::get_panel).put(handlers::settings::put_panel),
        )
        // Login-page wallpaper preference (read endpoint above is public).
        .route("/api/v1/wallpaper", put(handlers::wallpaper::put))
        // firewall / transparent proxy
        .route("/api/v1/firewall", get(handlers::firewall::status))        .route("/api/v1/firewall/plan", post(handlers::firewall::plan))
        .route("/api/v1/firewall/apply", post(handlers::firewall::apply))
        .route("/api/v1/firewall/stop", post(handlers::firewall::stop))
        // policy document
        .route("/api/v1/policy", get(handlers::policy::get).put(handlers::policy::put))
        .route("/api/v1/policy/catalog", get(handlers::policy::catalog))
        .route("/api/v1/policy/compiled", get(handlers::policy::compiled))
        .route("/api/v1/policy/plan", get(handlers::policy::plan))
        .route("/api/v1/policy/apply", post(handlers::policy::apply))
        .route("/api/v1/policy/reset", post(handlers::policy::reset))
        .route("/api/v1/policy/backups", get(handlers::policy::backups))
        .route("/api/v1/policy/backups/restore", post(handlers::policy::restore_backup))
        .route("/api/v1/policy/dns", put(handlers::policy::put_dns))
        // DNS upstream guard (custom local upstream -> default fallback)
        .route("/api/v1/dns/status", get(handlers::dns::status))
        .route("/api/v1/dns/check", post(handlers::dns::check))
        .route("/api/v1/policy/dns/rules", post(handlers::policy::create_dns_rule))
        .route(
            "/api/v1/policy/dns/rules/:id",
            put(handlers::policy::update_dns_rule).delete(handlers::policy::delete_dns_rule),
        )
        .route("/api/v1/policy/settings", put(handlers::policy::put_settings))
        // node import (share links / clash yaml / sing-box json / url)
        .route("/api/v1/policy/nodes/import", post(handlers::policy::import_nodes))
        // policy collections
        .route("/api/v1/policy/nodes", post(handlers::policy::create_node))
        .route(
            "/api/v1/policy/nodes/:id",
            put(handlers::policy::update_node).delete(handlers::policy::delete_node),
        )
        .route("/api/v1/policy/groups", post(handlers::policy::create_group))
        .route(
            "/api/v1/policy/groups/:id",
            put(handlers::policy::update_group).delete(handlers::policy::delete_group),
        )
        .route("/api/v1/policy/rules", post(handlers::policy::create_rule))
        .route(
            "/api/v1/policy/rules/:id",
            put(handlers::policy::update_rule).delete(handlers::policy::delete_rule),
        )
        .route("/api/v1/policy/inbounds", post(handlers::policy::create_inbound))
        .route(
            "/api/v1/policy/inbounds/:id",
            put(handlers::policy::update_inbound).delete(handlers::policy::delete_inbound),
        )
        .layer(from_fn_with_state(state.clone(), middleware::auth_guard));

    Router::new()
        .merge(public)
        .merge(protected)
        .fallback(staticfiles::serve)
        .layer(from_fn_with_state(state.clone(), middleware::request_context))
        .with_state(state)
}
