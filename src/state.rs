//! Dependency-injection container. Everything is an `Arc` so the router can
//! be cloned cheaply and workflows can outlive the request that submitted them.
use crate::auth::{AuthService, RateLimiter};
use crate::clash::Runtime;
use crate::config::Config;
use crate::geo::Manager as GeoManager;
use crate::platform::Executor;
use crate::policy::Store as PolicyStore;
use crate::releases::Client as ReleaseClient;
use crate::services::{ConfigFile, Lifecycle, Status};
use crate::subscription::Store as SubscriptionStore;
use crate::task::{Broker, Manager, Repository};
use std::sync::Arc;

#[derive(Clone)]
pub struct AppState {
    pub cfg: Arc<Config>,
    pub auth: Arc<AuthService>,
    pub limiter: Arc<RateLimiter>,
    pub manager: Arc<Manager>,
    pub repo: Arc<Repository>,
    pub broker: Arc<Broker>,
    pub exec: Arc<dyn Executor>,
    pub releases: Arc<ReleaseClient>,
    pub lifecycle: Arc<Lifecycle>,
    pub configfile: Arc<ConfigFile>,
    pub status: Arc<Status>,
    pub policy: Arc<PolicyStore>,
    /// Memoized `compile_with` output, keyed by policy revision.
    pub compiled: Arc<crate::policy::CompiledCache>,
    pub subscriptions: Arc<SubscriptionStore>,
    pub geo: Arc<GeoManager>,
    pub runtime: Arc<Runtime>,
    /// Probe history + node scoring (append-only JSONL under `data/history`).
    pub history: Arc<crate::history::Store>,
    /// Panel preferences (currently: which mirror GitHub downloads go through).
    pub download: Arc<crate::download::Store>,
    /// Overview latency probe targets (label / URL / direct-or-proxy).
    pub latency: Arc<crate::latency::Store>,
    /// Login-page wallpaper preference + local/Bing wallpaper pool.
    pub wallpaper: Arc<crate::wallpaper::Store>,
    /// Host/network telemetry + NAT probe + traffic history for the overview.
    pub hostinfo: Arc<crate::hostinfo::HostInfo>,
    /// Panel preferences: display timezone + journal log retention.
    pub panel: Arc<crate::panel::Store>,
    /// User-supplied rule-set URLs (downloaded into the Geo directory).
    pub rulesets: Arc<crate::rulesets::Store>,
    /// Watches a custom `local` DNS upstream and falls back to `default`.
    pub dns_guard: Arc<crate::dns_guard::DnsGuard>,
    pub started_at: String,
}

impl AppState {
    /// Managed rule-set definitions: installed Geo `.srs` assets plus custom
    /// rule sets downloaded by the panel.
    pub fn rule_sets(&self) -> Vec<serde_json::Value> {
        let mut sets = self.geo.rule_sets();
        sets.extend(self.rulesets.rule_sets());
        sets
    }
}

#[derive(Debug, Clone)]
pub struct AuthUser(pub String);
