//! sing-box manager — Rust/Axum entry point.
//!
//! Composition root: configuration is loaded and validated once, all services
//! are constructed with explicit dependencies, then handed to the router.
mod auth;
mod clash;
mod compat;
mod config;
mod dns_guard;
mod devnames;
mod download;
mod error;
mod exit;
mod firewall;
mod geo;
mod handlers;
mod history;
mod hostinfo;
mod httputil;
mod ids;
mod latency;
mod logging;
mod meta;
mod middleware;
mod platform;
mod panel;
mod rulesets;
mod plan;
mod policy;
mod releases;
mod router;
mod services;
mod state;
mod staticfiles;
mod subscription;
mod task;
mod traffic_history;
mod wallpaper;

use serde_json::json;
use std::{net::SocketAddr, sync::Arc, time::Duration};

#[tokio::main]
async fn main() {
    let (cfg, warnings) = match config::load() {
        Ok(v) => v,
        Err(e) => {
            eprintln!("configuration error: {e}");
            std::process::exit(1);
        }
    };
    for w in &warnings {
        logging::warn("configuration", json!({ "warning": w }));
    }
    let cfg = Arc::new(cfg);

    let build = || -> Result<state::AppState, String> {
        // Must happen before the platform/geo clients can be asked to
        // download anything, so their URL rewriting sees the stored mirror.
        let download = download::Store::open(&cfg.data_dir);
        let exec = platform::build_executor(&cfg)?;
        let repo = task::Repository::open(&cfg.data_dir, cfg.task_retention, cfg.task_log_limit)?;
        let broker = task::Broker::new();
        let manager = task::Manager::new(repo.clone(), broker.clone());
        let release_client = releases::Client::new(&cfg);
        let policy_store = policy::Store::open(&cfg.data_dir)?;
        // Make sure the Clash API address + secret exist before the runtime
        // client is constructed, so the panel can talk to the kernel.
        policy::ensure_runtime(&policy_store, &cfg).map_err(|e| e.message)?;
        let clash_secret = policy_store.get().settings.clash_secret;
        let runtime = clash::Runtime::new(&cfg, &clash_secret);
        let subscriptions = subscription::Store::open(&cfg.data_dir)?;
        let geo = geo::Manager::new(&cfg);
        let rulesets = rulesets::Store::open(&cfg, geo.root());
        let lifecycle = services::Lifecycle::new(
            &cfg,
            exec.clone(),
            release_client.clone(),
            manager.clone(),
        );
        let configfile = services::ConfigFile::new(&cfg, exec.clone());
        let status = services::Status::new(
            exec.clone(),
            release_client.clone(),
            manager.clone(),
            policy_store.clone(),
        );
        Ok(state::AppState {
            cfg: cfg.clone(),
            auth: Arc::new(auth::AuthService::new(&cfg)),
            limiter: Arc::new(auth::RateLimiter::new(
                cfg.login_rate_limit,
                cfg.login_rate_window_secs,
            )),
            manager,
            repo,
            broker,
            exec,
            releases: release_client,
            lifecycle,
            configfile,
            status,
            policy: policy_store,
            compiled: std::sync::Arc::new(policy::CompiledCache::default()),
            subscriptions,
            geo,
            runtime,
            history: history::Store::open(&cfg.data_dir),
            download,
            latency: latency::Store::open(&cfg.data_dir),
            wallpaper: wallpaper::Store::open(&cfg.data_dir),
            hostinfo: hostinfo::HostInfo::open(&cfg),
            panel: panel::Store::open(
                &cfg.data_dir,
                &cfg.timezone,
                cfg.log_retention_days,
                cfg.rule_update_interval_hours,
            ),
            rulesets,
            dns_guard: Arc::new(dns_guard::DnsGuard::new()),
            started_at: chrono::Utc::now().to_rfc3339(),
        })
    };

    let state = match build() {
        Ok(s) => s,
        Err(e) => {
            logging::error("startup failed", json!({ "error": e }));
            std::process::exit(1);
        }
    };

    rulesets::repair_policy_references(&state);

    let addr = cfg.addr.clone();
    let mode = cfg.mode.as_str();
    let shutdown_timeout = Duration::from_secs(cfg.shutdown_timeout_secs);
    dns_guard::spawn(state.clone());
    hostinfo::spawn(state.clone());
    handlers::logs::spawn_cleanup(state.clone());
    rulesets::spawn(state.clone());
    let app = router::build(state.clone());

    let listener = match tokio::net::TcpListener::bind(&addr).await {
        Ok(l) => l,
        Err(e) => {
            logging::error("cannot bind", json!({ "addr": addr, "error": e.to_string() }));
            std::process::exit(1);
        }
    };
    logging::info(
        "server listening",
        json!({ "addr": addr, "mode": mode, "url": format!("http://{addr}") }),
    );

    let serve = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal());

    if let Err(e) = serve.await {
        logging::error("server error", json!({ "error": e.to_string() }));
    }
    state.manager.shutdown(shutdown_timeout).await;
    logging::info("server stopped", json!({}));
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    {
        let terminate = async {
            if let Ok(mut stream) =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            {
                stream.recv().await;
            } else {
                std::future::pending::<()>().await;
            }
        };
        tokio::select! {
            _ = ctrl_c => {},
            _ = terminate => {},
        }
    }
    #[cfg(not(unix))]
    {
        ctrl_c.await;
    }
}
