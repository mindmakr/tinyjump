//! Server-to-server object replicas (`remotes.json` next to `<app.tj>`).
//!
//! A server holds replicas of another tinyjump server's `@server` objects and calls them
//! through the same durable outbox, `Idempotency-Key` once-only calls, and resumable
//! `/api/events` SSE change streams that devices use, authenticated with API keys.
//!
//! Each class may point to a single server (legacy form), a prefix-sharded map (for tenant
//! or regional residency routing), or a Jump Consistent Hash ring:
//!
//!   remotes.json:
//!   {
//!     "Stock": { "url": "https://inventory.example.com", "keyEnv": "INVENTORY_API_KEY" },
//!     "Order": {
//!       "strategy": "prefix",
//!       "routes": {
//!         "eu:": { "url": "https://eu.example.com", "keyEnv": "EU_API_KEY" },
//!         "ksa:": { "url": "https://ksa.example.com", "keyEnv": "KSA_API_KEY" }
//!       },
//!       "default": { "url": "https://global.example.com", "keyEnv": "GLOBAL_API_KEY" }
//!     },
//!     "Session": {
//!       "strategy": "hash",
//!       "shards": [
//!         { "url": "https://s0.example.com", "keyEnv": "SHARD_API_KEY" },
//!         { "url": "https://s1.example.com", "keyEnv": "SHARD_API_KEY" }
//!       ]
//!     }
//!   }

use crate::engine::{netloc_allowed, public_only, FETCH_ALLOW_ENV};
use ring::digest::{digest, SHA256};
use serde_json::{Map, Value as Json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;
use tj_core::vm::program::Program;

const SSE_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const SSE_READ_TIMEOUT: Duration = if cfg!(test) { Duration::from_millis(300) } else { Duration::from_secs(2) };
const RECONNECT_MIN: Duration = if cfg!(test) { Duration::from_millis(50) } else { Duration::from_secs(1) };
const RECONNECT_MAX: Duration = if cfg!(test) { Duration::from_millis(500) } else { Duration::from_secs(30) };
const MAX_SSE_EVENT_BYTES: usize = 1 << 20;

/// Lamping–Veach Jump Consistent Hash: deterministic, zero-state, minimal-remapping shard picker.
pub fn jump_consistent_hash(mut key: u64, num_buckets: usize) -> usize {
    if num_buckets <= 1 {
        return 0;
    }
    let mut b: i64 = -1;
    let mut j: i64 = 0;
    while j < num_buckets as i64 {
        b = j;
        key = key.wrapping_mul(2_862_933_555_777_941_757).wrapping_add(1);
        j = ((b + 1) as f64 * (f64::from(1u32 << 31) / (((key >> 33) + 1) as f64))) as i64;
    }
    b.max(0) as usize
}

/// Deterministic 64-bit hash of an object ID for Jump Consistent Hash routing.
pub fn hash_key_u64(id: &str) -> u64 {
    let h = digest(&SHA256, id.as_bytes());
    let b = h.as_ref();
    u64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
}

/// One remote tinyjump server endpoint configured in `remotes.json` or `shards.json`.
#[derive(Clone, Debug)]
pub struct RemoteTarget {
    pub url: String,
    pub key_env: Option<String>,
    pub api_key: Option<String>,
}

impl RemoteTarget {
    pub fn dedup_key(&self) -> (String, Option<String>) {
        (self.url.clone(), self.key_env.clone())
    }
}

/// Routing rule for a single class: single server, prefix map, or Jump Consistent Hash ring.
#[derive(Clone, Debug)]
pub enum ShardRule {
    Single(Arc<RemoteTarget>),
    /// `routes` is sorted by descending prefix length for longest-prefix matching.
    Prefix {
        routes: Vec<(String, Arc<RemoteTarget>)>,
        default: Option<Arc<RemoteTarget>>,
    },
    Hash {
        shards: Vec<Arc<RemoteTarget>>,
    },
}

impl ShardRule {
    pub fn parse(
        cfg: &Json,
        label: &str,
        require_env: bool,
        private_fetch: bool,
        fetch_allow: &[String],
        shared: &mut HashMap<(String, Option<String>), Arc<RemoteTarget>>,
    ) -> Result<ShardRule, String> {
        let map = cfg.as_object().ok_or_else(|| format!("{label}: entry must be a JSON object"))?;
        match map.get("strategy") {
            None => {
                let target = parse_target(map, label, require_env, private_fetch, fetch_allow, shared)?;
                Ok(ShardRule::Single(target))
            }
            Some(Json::String(s)) if s == "prefix" => {
                let routes_obj = map
                    .get("routes")
                    .and_then(Json::as_object)
                    .ok_or_else(|| format!("{label}: strategy \"prefix\" needs a \"routes\" object"))?;
                if routes_obj.is_empty() {
                    return Err(format!("{label}: \"routes\" must contain at least one prefix"));
                }
                let mut routes = Vec::with_capacity(routes_obj.len());
                for (prefix, target_json) in routes_obj {
                    if prefix.is_empty() || prefix.contains('*') || prefix.contains('/') {
                        return Err(format!("{label}: invalid route prefix {prefix:?} (must be non-empty and must not contain '*' or '/')"));
                    }
                    let tmap = target_json
                        .as_object()
                        .ok_or_else(|| format!("{label}: route {prefix:?} must be a JSON object"))?;
                    let target = parse_target(tmap, &format!("{label}.routes[{prefix:?}]"), require_env, private_fetch, fetch_allow, shared)?;
                    routes.push((prefix.clone(), target));
                }
                // Longest prefix wins so e.g. "eu:de:" beats "eu:".
                routes.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.0.cmp(&b.0)));
                let default = match map.get("default") {
                    None | Some(Json::Null) => None,
                    Some(d) => {
                        let dmap = d.as_object().ok_or_else(|| format!("{label}: \"default\" must be a JSON object"))?;
                        Some(parse_target(dmap, &format!("{label}.default"), require_env, private_fetch, fetch_allow, shared)?)
                    }
                };
                Ok(ShardRule::Prefix { routes, default })
            }
            Some(Json::String(s)) if s == "hash" => {
                let arr = map
                    .get("shards")
                    .and_then(Json::as_array)
                    .ok_or_else(|| format!("{label}: strategy \"hash\" needs a \"shards\" array"))?;
                if arr.is_empty() {
                    return Err(format!("{label}: \"shards\" must contain at least one target"));
                }
                let mut shards = Vec::with_capacity(arr.len());
                for (idx, item) in arr.iter().enumerate() {
                    let imap = item
                        .as_object()
                        .ok_or_else(|| format!("{label}: shards[{idx}] must be a JSON object"))?;
                    let target = parse_target(imap, &format!("{label}.shards[{idx}]"), require_env, private_fetch, fetch_allow, shared)?;
                    shards.push(target);
                }
                Ok(ShardRule::Hash { shards })
            }
            Some(other) => Err(format!("{label}: unknown strategy {other}; use \"prefix\" or \"hash\" (or omit for single target)")),
        }
    }

    pub fn resolve(&self, id: &str) -> Option<&Arc<RemoteTarget>> {
        self.resolve_label(id).map(|(_, t)| t)
    }

    /// Resolves `id` to `(non_secret_shard_label, target)`.
    pub fn resolve_label(&self, id: &str) -> Option<(String, &Arc<RemoteTarget>)> {
        match self {
            ShardRule::Single(t) => Some(("single".to_string(), t)),
            ShardRule::Prefix { routes, default } => {
                for (prefix, t) in routes {
                    if id.starts_with(prefix) {
                        return Some((format!("prefix:{prefix}"), t));
                    }
                }
                default.as_ref().map(|t| ("default".to_string(), t))
            }
            ShardRule::Hash { shards } => {
                let idx = jump_consistent_hash(hash_key_u64(id), shards.len());
                shards.get(idx).map(|t| (format!("hash:{idx}"), t))
            }
        }
    }

    /// Returns all unique targets that may hold objects matching `id_pattern` (exact id or `prefix*`).
    pub fn targets_for_subscription(&self, id_pattern: &str) -> Vec<Arc<RemoteTarget>> {
        let Some(prefix) = id_pattern.strip_suffix('*') else {
            return self.resolve(id_pattern).cloned().into_iter().collect();
        };
        match self {
            ShardRule::Single(t) => vec![t.clone()],
            ShardRule::Hash { shards } => dedup_targets(shards.iter().cloned()),
            ShardRule::Prefix { routes, default } => {
                let mut matched = Vec::new();
                let mut strictly_covered = false;
                for (route_prefix, t) in routes {
                    if prefix.starts_with(route_prefix) {
                        matched.push(t.clone());
                        strictly_covered = true;
                        break;
                    }
                    if route_prefix.starts_with(prefix) {
                        matched.push(t.clone());
                    }
                }
                if !strictly_covered {
                    if let Some(d) = default {
                        matched.push(d.clone());
                    }
                }
                dedup_targets(matched)
            }
        }
    }

    pub fn all_targets(&self) -> Vec<Arc<RemoteTarget>> {
        match self {
            ShardRule::Single(t) => vec![t.clone()],
            ShardRule::Prefix { routes, default } => {
                let iter = routes.iter().map(|(_, t)| t.clone()).chain(default.clone());
                dedup_targets(iter)
            }
            ShardRule::Hash { shards } => dedup_targets(shards.iter().cloned()),
        }
    }
}

pub fn dedup_targets<I: IntoIterator<Item = Arc<RemoteTarget>>>(iter: I) -> Vec<Arc<RemoteTarget>> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for t in iter {
        if seen.insert(t.dedup_key()) {
            out.push(t);
        }
    }
    out
}

pub fn parse_target(
    map: &Map<String, Json>,
    label: &str,
    require_env: bool,
    private_fetch: bool,
    fetch_allow: &[String],
    shared: &mut HashMap<(String, Option<String>), Arc<RemoteTarget>>,
) -> Result<Arc<RemoteTarget>, String> {
    if map.contains_key("key") || map.contains_key("token") || map.contains_key("apiKey") {
        return Err(format!("{label}: must not store raw keys in JSON; use \"keyEnv\" naming an environment variable"));
    }
    let raw_url = map
        .get("url")
        .and_then(Json::as_str)
        .ok_or_else(|| format!("{label}: needs a string \"url\""))?;
    let url = validate_remote_url(raw_url, private_fetch, fetch_allow)
        .map_err(|e| format!("{label} \"url\": {e}"))?;
    let key_env = match map.get("keyEnv") {
        None | Some(Json::Null) => None,
        Some(Json::String(s)) if !s.trim().is_empty() => Some(s.trim().to_string()),
        _ => return Err(format!("{label}: \"keyEnv\" must be a non-empty environment variable name")),
    };
    let api_key = match (&key_env, require_env) {
        (Some(var), true) => {
            let v = std::env::var(var).ok().filter(|s| !s.trim().is_empty()).ok_or_else(|| {
                format!("{label}: requires environment variable {var} (API key for {url})")
            })?;
            Some(v.trim().to_string())
        }
        _ => None,
    };
    Ok(shared
        .entry((url.clone(), key_env.clone()))
        .or_insert_with(|| Arc::new(RemoteTarget { url, key_env, api_key }))
        .clone())
}

/// All remote `@server` classes configured for an app (single-target or sharded).
#[derive(Clone, Default, Debug)]
pub struct Remotes {
    by_class: HashMap<String, ShardRule>,
}

impl Remotes {
    /// Loads optional `remotes.json` next to `entry`. When `require_env` is true (`tj serve`),
    /// missing or empty `keyEnv` environment variables fail closed; during `tj check` they are
    /// validated structurally without requiring live credentials.
    pub fn load(entry: &Path, program: &Program, require_env: bool, private_fetch: bool, fetch_allow: &[String]) -> Result<Remotes, String> {
        let file = entry.parent().unwrap_or(Path::new("")).join("remotes.json");
        let text = match std::fs::read_to_string(&file) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Remotes::default()),
            Err(e) => return Err(format!("cannot read {}: {e}", file.display())),
        };
        Self::parse(&text, &file.display().to_string(), program, require_env, private_fetch, fetch_allow)
    }

    pub fn parse(text: &str, label: &str, program: &Program, require_env: bool, private_fetch: bool, fetch_allow: &[String]) -> Result<Remotes, String> {
        let root: Json = serde_json::from_str(text).map_err(|e| format!("{label} is not valid JSON: {e}"))?;
        let obj = root.as_object().ok_or_else(|| format!("{label} must be a JSON object mapping @server class names to target or shard rules"))?;
        let mut by_class = HashMap::new();
        let mut shared: HashMap<(String, Option<String>), Arc<RemoteTarget>> = HashMap::new();
        for (class, cfg) in obj {
            let Some(cid) = program.object(class) else {
                return Err(format!("{label}: {class:?} is not declared in this app"));
            };
            if !program.objects[cid as usize].server {
                return Err(format!("{label}: {class:?} must be declared with @server to be a remote replica"));
            }
            let rule = ShardRule::parse(cfg, &format!("{label}: {class:?}"), require_env, private_fetch, fetch_allow, &mut shared)?;
            by_class.insert(class.clone(), rule);
        }
        Ok(Remotes { by_class })
    }

    #[cfg(test)]
    pub fn from_targets(entries: Vec<(String, RemoteTarget)>) -> Remotes {
        let mut by_class = HashMap::new();
        for (c, t) in entries {
            by_class.insert(c, ShardRule::Single(Arc::new(t)));
        }
        Remotes { by_class }
    }

    pub fn is_empty(&self) -> bool {
        self.by_class.is_empty()
    }

    pub fn classes(&self) -> Vec<String> {
        let mut names: Vec<String> = self.by_class.keys().cloned().collect();
        names.sort();
        names
    }

    pub fn target_for_object(&self, object: &str) -> Option<&Arc<RemoteTarget>> {
        let (class, id) = object.split_once('/')?;
        self.by_class.get(class)?.resolve(id)
    }

    /// Returns all unique targets responsible for `object` (exact `Class/id`, `Class/*`, or `Class/prefix*`).
    pub fn targets_for_subscription(&self, object: &str) -> Vec<Arc<RemoteTarget>> {
        let Some((class, id_pattern)) = object.split_once('/') else {
            return Vec::new();
        };
        let Some(rule) = self.by_class.get(class) else {
            return Vec::new();
        };
        rule.targets_for_subscription(id_pattern)
    }

    /// Maps each remote class name to all unique network `Destination`s across its shards
    /// for `@pii` flow & compliance checks.
    pub fn destinations(&self) -> HashMap<String, Vec<tj_core::Destination>> {
        self.by_class
            .iter()
            .map(|(c, rule)| {
                let mut set = BTreeSet::new();
                for t in rule.all_targets() {
                    set.insert(url_destination(&t.url));
                }
                (c.clone(), set.into_iter().collect())
            })
            .collect()
    }

    /// Executes one durable outbox `Effect::Call` against the remote shard owning `object`.
    /// Returns `Ok(result)` on HTTP 200, `Err((msg, field, false))` on permanent 4xx refusal,
    /// or `Err((msg, None, true))` (`unreachable = true`) on 5xx / transport errors so the
    /// outbox retries with the same `Idempotency-Key`.
    pub fn call(&self, agent: &ureq::Agent, object: &str, method: &str, args: &[Json], call_id: &str) -> Result<Json, (String, Option<String>, bool)> {
        let Some((class, id)) = object.split_once('/') else {
            return Err((format!("invalid remote object {object:?}"), None, false));
        };
        let Some(target) = self.target_for_object(object) else {
            if self.by_class.contains_key(class) {
                return Err((format!("no shard route configured for {object:?}"), None, false));
            }
            return Err(("server objects live here; there is no server to call".into(), None, false));
        };
        let url = format!("{}/api/{}/{}/{}", target.url, percent_encode(class), percent_encode(id), percent_encode(method));
        let mut req = agent
            .post(&url)
            .set("Content-Type", "application/json")
            .set("Idempotency-Key", call_id);
        if let Some(key) = &target.api_key {
            req = req.set("Authorization", &format!("Bearer {key}"));
        }
        let body = serde_json::to_string(args).unwrap_or_else(|_| "[]".into());
        let resp = match req.send_string(&body) {
            Ok(r) | Err(ureq::Error::Status(_, r)) => r,
            Err(ureq::Error::Transport(t)) => {
                use std::error::Error as _;
                let policy = t
                    .source()
                    .and_then(|s| s.downcast_ref::<std::io::Error>())
                    .is_some_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied);
                return Err((format!("remote server call failed: {}", t.kind()), None, !policy));
            }
        };
        let status = resp.status();
        let text = resp.into_string().map_err(|e| (format!("remote server reply unreadable: {e}"), None, true))?;
        let parsed: Option<Json> = serde_json::from_str(&text).ok();
        if (200..300).contains(&status) {
            let Some(j) = parsed else {
                return Err(("remote server returned non-JSON reply".into(), None, true));
            };
            if let Some(e) = j.get("error").and_then(Json::as_str) {
                let field = j.get("field").and_then(Json::as_str).map(str::to_string);
                return Err((e.to_string(), field, false));
            }
            return Ok(j.get("ok").cloned().unwrap_or(Json::Null));
        }
        // 5xx, 408, and 429 are transient and retried; 3xx redirects (disabled) and other 4xx
        // responses are permanent failures.
        let msg = parsed
            .as_ref()
            .and_then(|j| j.get("error").and_then(Json::as_str))
            .map(str::to_string)
            .unwrap_or_else(|| format!("remote server returned HTTP {status}"));
        let field = parsed.as_ref().and_then(|j| j.get("field").and_then(Json::as_str)).map(str::to_string);
        let retryable = status >= 500 || status == 408 || status == 429;
        Err((msg, if retryable { None } else { field }, retryable))
    }
}

/// Validates a remote server or webhook URL: requires `https://` unless it targets an exact
/// loopback address (`127.0.0.1`, `localhost`, `[::1]`) or `TJ_ALLOW_PRIVATE_FETCH=1`.
/// Rejects embedded credentials (`user@host`), whitespace, query strings (for base URLs),
/// and fragments, and enforces `TJ_FETCH_ALLOW` when configured.
pub fn validate_http_url(raw: &str, allow_query: bool, private_fetch: bool, fetch_allow: &[String]) -> Result<String, String> {
    let trimmed = raw.trim();
    let (is_https, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        (false, r)
    } else {
        return Err("must start with https:// (or http:// for loopback)".into());
    };
    if trimmed.chars().any(char::is_whitespace) || rest.contains('#') {
        return Err("must not contain whitespace or '#' fragments".into());
    }
    if !allow_query && rest.contains('?') {
        return Err("base URL must not contain a '?' query string".into());
    }
    let authority = rest.split(['/', '?']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') || authority.contains('\\') {
        return Err("invalid host authority (credentials and backslashes are not allowed)".into());
    }
    let host = if let Some(v6) = authority.strip_prefix('[') {
        let (addr, after) = v6.split_once(']').ok_or("unterminated IPv6 address")?;
        if !after.is_empty() && !after.strip_prefix(':').is_some_and(|p| !p.is_empty() && p.parse::<u16>().is_ok()) {
            return Err("invalid port".into());
        }
        addr.to_ascii_lowercase()
    } else {
        match authority.split_once(':') {
            Some((h, port)) => {
                if port.is_empty() || port.parse::<u16>().is_err() {
                    return Err("invalid port".into());
                }
                h.to_ascii_lowercase()
            }
            None => authority.to_ascii_lowercase(),
        }
    };
    if host.is_empty() {
        return Err("missing host".into());
    }
    let loopback = matches!(host.as_str(), "localhost" | "127.0.0.1" | "::1");
    if loopback && !private_fetch {
        return Err("loopback URLs require TJ_ALLOW_PRIVATE_FETCH=1 or tj dev".into());
    }
    if !is_https && !loopback && !private_fetch {
        return Err("must use https:// (plain http:// is only allowed for loopback or when TJ_ALLOW_PRIVATE_FETCH=1)".into());
    }
    if !fetch_allow.is_empty() && !netloc_allowed(authority, fetch_allow) {
        return Err(format!("host {host:?} is not allowed by {FETCH_ALLOW_ENV}"));
    }
    Ok(if allow_query { trimmed.to_string() } else { trimmed.trim_end_matches('/').to_string() })
}

/// Extracts a privacy/compliance `Destination` (`Host` for HTTPS, `Cleartext` for HTTP) from a
/// validated remote server or webhook URL.
pub fn url_destination(url: &str) -> tj_core::Destination {
    let (secure, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else {
        return tj_core::Destination::Unknown;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = if let Some(v6) = authority.strip_prefix('[') {
        v6.split_once(']').map(|(h, _)| format!("[{h}]")).unwrap_or_default()
    } else {
        authority.split(':').next().unwrap_or("").to_string()
    }
    .to_ascii_lowercase();
    if host.is_empty() {
        tj_core::Destination::Unknown
    } else if secure {
        tj_core::Destination::Host(host)
    } else {
        tj_core::Destination::Cleartext(host)
    }
}

fn validate_remote_url(raw: &str, private_fetch: bool, fetch_allow: &[String]) -> Result<String, String> {
    validate_http_url(raw, false, private_fetch, fetch_allow)
}

/// Builds a `ureq::Agent` with redirects disabled (so API keys and HMAC signatures never leak
/// across redirects) and the standard `public_only` + `TJ_FETCH_ALLOW` DNS resolver.
pub fn strict_agent(timeout: Duration, private_fetch: bool, fetch_allow: Arc<Vec<String>>) -> ureq::Agent {
    let mut b = ureq::AgentBuilder::new().timeout(timeout).redirects(0);
    if !private_fetch || !fetch_allow.is_empty() {
        let allow = fetch_allow.clone();
        b = b.resolver(move |netloc: &str| {
            if !allow.is_empty() && !netloc_allowed(netloc, &allow) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!("outbound host is not allowed by {FETCH_ALLOW_ENV}"),
                ));
            }
            if !private_fetch {
                public_only(netloc)
            } else {
                use std::net::ToSocketAddrs;
                Ok(netloc.to_socket_addrs()?.collect())
            }
        });
    }
    b.build()
}

pub fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Callback invoked by `RemoteHub` when an SSE stream delivers a replica update or reconnects.
pub trait SyncSink: Send + Sync + 'static {
    fn on_sync(&self, object: String, state: Json, seq: u64);
    fn on_online(&self);
}

struct TargetStream {
    objects: Mutex<BTreeMap<String, u64>>,
    version: AtomicU64,
    wake: Condvar,
}

/// Manages persistent SSE `/api/events` streams to every remote tinyjump server this server
/// subscribes to, feeding `Input::Sync` and `Input::Online` back to the runtime thread.
pub struct RemoteHub {
    remotes: Arc<Remotes>,
    sink: Arc<dyn SyncSink>,
    private_fetch: bool,
    fetch_allow: Arc<Vec<String>>,
    shutdown: Arc<AtomicBool>,
    streams: Mutex<HashMap<String, Arc<TargetStream>>>,
}

impl RemoteHub {
    pub fn new(remotes: Arc<Remotes>, sink: Arc<dyn SyncSink>, private_fetch: bool, fetch_allow: Arc<Vec<String>>) -> RemoteHub {
        RemoteHub {
            remotes,
            sink,
            private_fetch,
            fetch_allow,
            shutdown: Arc::new(AtomicBool::new(false)),
            streams: Mutex::default(),
        }
    }

    /// Registers a subscription (`Class/id`, `Class/*`, or `Class/prefix*` at `seq`) emitted by
    /// `Output::Subscribe` on every remote shard responsible for matching objects.
    pub fn subscribe(&self, object: String, seq: u64) {
        let targets = self.remotes.targets_for_subscription(&object);
        if targets.is_empty() {
            if object.split_once('/').is_some_and(|(class, _)| self.remotes.by_class.contains_key(class)) {
                eprintln!("[tj] warning: no shard route configured for subscription {object:?}");
            }
            return;
        }
        for target in targets {
            self.subscribe_target(target, object.clone(), seq);
        }
    }

    fn subscribe_target(&self, target: Arc<RemoteTarget>, object: String, seq: u64) {
        let key = format!("{}|{}", target.url, target.key_env.as_deref().unwrap_or(""));
        let mut map = match self.streams.lock() {
            Ok(m) => m,
            Err(_) => return,
        };
        let (stream, spawn) = match map.get(&key) {
            Some(s) => (s.clone(), false),
            None => {
                let s = Arc::new(TargetStream {
                    objects: Mutex::default(),
                    version: AtomicU64::new(0),
                    wake: Condvar::new(),
                });
                map.insert(key, s.clone());
                (s, true)
            }
        };
        let changed = if let Ok(mut objs) = stream.objects.lock() {
            register_subscription(&mut objs, object, seq)
        } else {
            false
        };
        if changed {
            stream.version.fetch_add(1, Ordering::SeqCst);
            stream.wake.notify_all();
        }
        if spawn {
            let shutdown = self.shutdown.clone();
            let sink = self.sink.clone();
            let private_fetch = self.private_fetch;
            let fetch_allow = self.fetch_allow.clone();
            let _ = thread::Builder::new().name("tj-remote-sse".into()).spawn(move || {
                run_sse_worker(target, stream, sink, shutdown, private_fetch, fetch_allow);
            });
        }
    }
}

impl Drop for RemoteHub {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        if let Ok(map) = self.streams.lock() {
            for s in map.values() {
                s.wake.notify_all();
            }
        }
    }
}

/// Builds a redirect-free `ureq::Agent` for SSE streams with `public_only` + `TJ_FETCH_ALLOW`
/// enforcement (shared by `RemoteHub` and `tj proxy`).
pub(crate) fn strict_sse_agent(
    connect_timeout: Duration,
    read_timeout: Duration,
    private_fetch: bool,
    fetch_allow: Arc<Vec<String>>,
) -> ureq::Agent {
    let mut b = ureq::AgentBuilder::new()
        .timeout_connect(connect_timeout)
        .timeout_read(read_timeout)
        .redirects(0);
    if !private_fetch || !fetch_allow.is_empty() {
        let allow = fetch_allow.clone();
        b = b.resolver(move |netloc: &str| {
            if !allow.is_empty() && !netloc_allowed(netloc, &allow) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!("outbound remote host is not allowed by {FETCH_ALLOW_ENV}"),
                ));
            }
            if !private_fetch {
                public_only(netloc)
            } else {
                use std::net::ToSocketAddrs;
                Ok(netloc.to_socket_addrs()?.collect())
            }
        });
    }
    b.build()
}

fn run_sse_worker(
    target: Arc<RemoteTarget>,
    stream: Arc<TargetStream>,
    sink: Arc<dyn SyncSink>,
    shutdown: Arc<AtomicBool>,
    private_fetch: bool,
    fetch_allow: Arc<Vec<String>>,
) {
    let agent = strict_sse_agent(SSE_CONNECT_TIMEOUT, SSE_READ_TIMEOUT, private_fetch, fetch_allow);
    let mut backoff = RECONNECT_MIN;
    let mut logged_outage = false;

    while !shutdown.load(Ordering::SeqCst) {
        let ver = stream.version.load(Ordering::SeqCst);
        let (objects, since) = {
            let Ok(objs) = stream.objects.lock() else { return };
            if objs.is_empty() {
                let _ = stream.wake.wait_timeout(objs, Duration::from_millis(200));
                continue;
            }
            let list: Vec<(String, u64)> = objs.iter().map(|(o, seq)| (o.clone(), *seq)).collect();
            let min_seq = objs.values().copied().min().unwrap_or(0);
            (list, min_seq)
        };
        let mut query = String::new();
        for (o, seq) in &objects {
            if !query.is_empty() {
                query.push('&');
            }
            query.push_str("object=");
            query.push_str(&percent_encode(o));
            query.push_str(&format!("&seq={seq}"));
        }
        query.push_str(&format!("&since={since}"));
        let url = format!("{}/api/events?{query}", target.url);
        let mut req = agent.get(&url).set("Accept", "text/event-stream");
        if let Some(key) = &target.api_key {
            req = req.set("Authorization", &format!("Bearer {key}"));
        }
        if since > 0 {
            req = req.set("Last-Event-ID", &since.to_string());
        }
        match req.call() {
            Ok(resp) => {
                backoff = RECONNECT_MIN;
                if std::mem::take(&mut logged_outage) {
                    eprintln!("[tj] remote SSE stream to {} reconnected", target.url);
                }
                sink.on_online();
                let mut reader = BufReader::new(resp.into_reader());
                let mut event_name = String::new();
                let mut data_buf = String::new();
                let mut line = Vec::new();
                loop {
                    if shutdown.load(Ordering::SeqCst) || stream.version.load(Ordering::SeqCst) != ver {
                        break;
                    }
                    match read_bounded_line(&mut reader, &mut line, MAX_SSE_EVENT_BYTES) {
                        Ok(LineRead::Eof) => break,
                        Ok(LineRead::TooLong) => {
                            eprintln!("[tj] remote SSE stream {} exceeded {} byte line limit; reconnecting", target.url, MAX_SSE_EVENT_BYTES);
                            break;
                        }
                        Ok(LineRead::Line) => {
                            let parsed_line = std::str::from_utf8(&line).ok().map(|s| s.trim_end_matches(['\r', '\n']).to_string());
                            line.clear();
                            let Some(l) = parsed_line else {
                                event_name.clear();
                                data_buf.clear();
                                continue;
                            };
                            if l.is_empty() {
                                if !data_buf.is_empty() {
                                    handle_sse_event(&event_name, &data_buf, &stream, &objects, &*sink, &target.url);
                                }
                                event_name.clear();
                                data_buf.clear();
                            } else if let Some(ev) = l.strip_prefix("event:") {
                                event_name = ev.trim().to_string();
                            } else if let Some(d) = l.strip_prefix("data:") {
                                let part = d.trim_start();
                                if data_buf.len() + part.len() + 1 > MAX_SSE_EVENT_BYTES {
                                    eprintln!("[tj] remote SSE stream {} exceeded {} byte event limit; reconnecting", target.url, MAX_SSE_EVENT_BYTES);
                                    break;
                                }
                                if !data_buf.is_empty() {
                                    data_buf.push('\n');
                                }
                                data_buf.push_str(part);
                            }
                        }
                        Err(e) if matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock) => {
                            continue;
                        }
                        Err(_) => break,
                    }
                }
            }
            Err(err) => {
                if !logged_outage {
                    let why = match &err {
                        ureq::Error::Status(s, _) => format!("HTTP {s}"),
                        ureq::Error::Transport(t) => format!("{}", t.kind()),
                    };
                    eprintln!("[tj] remote SSE stream to {} failed ({why}); retrying", target.url);
                    logged_outage = true;
                }
                let Ok(guard) = stream.objects.lock() else { return };
                if !shutdown.load(Ordering::SeqCst) && stream.version.load(Ordering::SeqCst) == ver {
                    let _ = stream.wake.wait_timeout(guard, backoff);
                }
                backoff = (backoff * 2).min(RECONNECT_MAX);
            }
        }
    }
}

fn covers_pattern(pattern: &str, key: &str) -> bool {
    pattern
        .strip_suffix('*')
        .is_some_and(|pref| pref.contains('/') && key.starts_with(pref))
}

/// Registers `object` in `objs`, deduplicating `Class/id` and narrower prefixes against an
/// existing `Class/*` or broader `Class/prefix*` stream (and pruning narrower entries when a
/// broader pattern is added) to avoid O(N^2) SSE reconnect storms during `Class.all(prefix?)`
/// catch-up. Returns `true` when the active SSE query must reconnect.
fn register_subscription(objs: &mut BTreeMap<String, u64>, object: String, seq: u64) -> bool {
    if objs.keys().any(|existing| existing != &object && covers_pattern(existing, &object)) {
        return false;
    }
    if object.ends_with('*') {
        objs.retain(|k, _| k == &object || !covers_pattern(&object, k));
    }
    match objs.get(&object) {
        Some(&existing) if existing >= seq => false,
        Some(_) => {
            objs.insert(object, seq);
            false
        }
        None => {
            objs.insert(object, seq);
            true
        }
    }
}

pub(crate) enum LineRead {
    Line,
    Eof,
    TooLong,
}

/// Appends bytes into `out` until `\n` or EOF without discarding partial bytes on `TimedOut`
/// or `WouldBlock` errors; caller clears `out` after consuming `LineRead::Line`.
pub(crate) fn read_bounded_line<R: BufRead>(reader: &mut R, out: &mut Vec<u8>, max_bytes: usize) -> std::io::Result<LineRead> {
    loop {
        let buf = reader.fill_buf()?;
        if buf.is_empty() {
            return Ok(if out.is_empty() { LineRead::Eof } else { LineRead::Line });
        }
        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if out.len() + take > max_bytes {
                reader.consume(take);
                out.clear();
                return Ok(LineRead::TooLong);
            }
            out.extend_from_slice(&buf[..take]);
            reader.consume(take);
            return Ok(LineRead::Line);
        }
        let n = buf.len();
        if out.len() + n > max_bytes {
            reader.consume(n);
            out.clear();
            return Ok(LineRead::TooLong);
        }
        out.extend_from_slice(buf);
        reader.consume(n);
    }
}

/// `asked`: what this connection listed. Anything added since keeps its own number, as this
/// connection did not send what came before.
fn handle_sse_event(event: &str, data: &str, stream: &TargetStream, asked: &[(String, u64)], sink: &dyn SyncSink, url: &str) {
    let Ok(j) = serde_json::from_str::<Json>(data) else { return };
    match event {
        "changed" => {
            let Some(obj) = j.get("object").and_then(Json::as_str) else { return };
            let Some(seq) = j.get("seq").and_then(Json::as_u64) else { return };
            let state = j.get("state").cloned().unwrap_or(Json::Null);
            if let Ok(mut objs) = stream.objects.lock() {
                for (pat, s) in objs.iter_mut() {
                    if (pat == obj || covers_pattern(pat, obj)) && asked.iter().any(|(o, _)| o == pat) {
                        *s = (*s).max(seq);
                    }
                }
            }
            sink.on_sync(obj.to_string(), state, seq);
        }
        "refused" => {
            if let Some(list) = j.get("objects").and_then(Json::as_array) {
                let names: Vec<String> = list.iter().filter_map(Json::as_str).map(str::to_string).collect();
                if !names.is_empty() {
                    eprintln!("[tj] remote {url} refused subscription for: {}", names.join(", "));
                    let mut removed = false;
                    if let Ok(mut objs) = stream.objects.lock() {
                        for n in &names {
                            if objs.remove(n).is_some() {
                                removed = true;
                            }
                        }
                    }
                    if removed {
                        stream.version.fetch_add(1, Ordering::SeqCst);
                        stream.wake.notify_all();
                    }
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use serde_json::json;

    struct Deaf;
    impl SyncSink for Deaf {
        fn on_sync(&self, _: String, _: Json, _: u64) {}
        fn on_online(&self) {}
    }

    #[test]
    fn a_list_added_while_a_stream_is_open_is_asked_for_from_its_own_start() {
        let stream = TargetStream { objects: Mutex::new(BTreeMap::from([("Stock/a".into(), 5)])), version: AtomicU64::new(0), wake: Condvar::new() };
        let asked = [("Stock/a".to_string(), 5)];
        assert!(register_subscription(&mut stream.objects.lock().unwrap(), "Stock/*".into(), 0));
        let change = |seq: u64| json!({ "object": "Stock/a", "state": {}, "seq": seq }).to_string();
        handle_sse_event("changed", &change(9), &stream, &asked, &Deaf, "");
        assert_eq!(stream.objects.lock().unwrap()["Stock/*"], 0, "the old connection did not send the others");
        handle_sse_event("changed", &change(9), &stream, &[("Stock/*".into(), 0)], &Deaf, "");
        assert_eq!(stream.objects.lock().unwrap()["Stock/*"], 9);
    }

    #[test]
    fn validates_remotes_json_and_blocks_raw_secrets_and_plain_http() {
        let prog = tj_core::compile(
            r#"
@server object Stock { count: number = 0 }
object LocalOnly { x: number = 0 }
"#,
        )
        .unwrap();
        // Raw secret rejected.
        let err = Remotes::parse(r#"{"Stock":{"url":"https://a.example.com","key":"tjk_bad"}}"#, "remotes.json", &prog, false, false, &[]).unwrap_err();
        assert!(err.contains("keyEnv"), "{err}");
        // Plain HTTP non-loopback rejected.
        let err = Remotes::parse(r#"{"Stock":{"url":"http://a.example.com"}}"#, "remotes.json", &prog, false, false, &[]).unwrap_err();
        assert!(err.contains("https://"), "{err}");
        // Non-@server object rejected.
        let err = Remotes::parse(r#"{"LocalOnly":{"url":"https://a.example.com"}}"#, "remotes.json", &prog, false, false, &[]).unwrap_err();
        assert!(err.contains("@server"), "{err}");
        // Unknown class rejected.
        let err = Remotes::parse(r#"{"Missing":{"url":"https://a.example.com"}}"#, "remotes.json", &prog, false, false, &[]).unwrap_err();
        assert!(err.contains("not declared"), "{err}");
        // Fetch allowlist enforced.
        let err = Remotes::parse(r#"{"Stock":{"url":"https://evil.example.net"}}"#, "remotes.json", &prog, false, false, &["api.example.com".into()]).unwrap_err();
        assert!(err.contains("TJ_FETCH_ALLOW"), "{err}");
        // Loopback URLs are rejected when private_fetch == false (matching public_only at runtime).
        let err = Remotes::parse(r#"{"Stock":{"url":"http://127.0.0.1:4700"}}"#, "remotes.json", &prog, false, false, &[]).unwrap_err();
        assert!(err.contains("TJ_ALLOW_PRIVATE_FETCH"), "{err}");
        // Valid HTTPS + allowlist passes.
        let ok = Remotes::parse(r#"{"Stock":{"url":"https://api.example.com/","keyEnv":"MY_KEY"}}"#, "remotes.json", &prog, false, false, &["api.example.com".into()]).unwrap();
        assert_eq!(ok.classes(), vec!["Stock"]);
        assert_eq!(ok.target_for_object("Stock/s1").unwrap().url, "https://api.example.com");
        assert_eq!(ok.destinations().get("Stock"), Some(&vec![tj_core::Destination::Host("api.example.com".into())]));

        // C-050.5: Class/* deduplicates per-instance subscriptions and prunes existing ones.
        let mut subs = BTreeMap::new();
        assert!(register_subscription(&mut subs, "Stock/s1".into(), 0));
        assert!(register_subscription(&mut subs, "Stock/*".into(), 0));
        assert_eq!(subs.keys().cloned().collect::<Vec<_>>(), vec!["Stock/*"]);
        assert!(!register_subscription(&mut subs, "Stock/s2".into(), 0));
        assert!(!register_subscription(&mut subs, "Stock/s3".into(), 0));
        assert_eq!(subs.len(), 1);

        // Topic prefixes (`Class/prefix*`) deduplicate narrower streams/ids and are pruned by `Class/*`.
        let mut topic_subs = BTreeMap::new();
        assert!(register_subscription(&mut topic_subs, "Stock/eu:1".into(), 0));
        assert!(register_subscription(&mut topic_subs, "Stock/eu:*".into(), 0));
        assert_eq!(topic_subs.keys().cloned().collect::<Vec<_>>(), vec!["Stock/eu:*"]);
        assert!(!register_subscription(&mut topic_subs, "Stock/eu:2".into(), 0));
        assert!(!register_subscription(&mut topic_subs, "Stock/eu:sub:*".into(), 0));
        assert!(register_subscription(&mut topic_subs, "Stock/us:*".into(), 0));
        assert_eq!(topic_subs.keys().cloned().collect::<Vec<_>>(), vec!["Stock/eu:*", "Stock/us:*"]);
        assert!(register_subscription(&mut topic_subs, "Stock/*".into(), 0));
        assert_eq!(topic_subs.keys().cloned().collect::<Vec<_>>(), vec!["Stock/*"]);
    }

    #[test]
    fn sharded_remotes_prefix_and_hash_route_and_fan_out() {
        let prog = tj_core::compile(
            r#"
@server object Order { total: number = 0 }
@server object Session { user: string = "" }
"#,
        )
        .unwrap();
        let cfg = r#"{
          "Order": {
            "strategy": "prefix",
            "routes": {
              "eu:": { "url": "https://eu.example.com", "keyEnv": "EU_KEY" },
              "eu:de:": { "url": "https://de.example.com", "keyEnv": "DE_KEY" },
              "ksa:": { "url": "https://ksa.example.com", "keyEnv": "KSA_KEY" }
            },
            "default": { "url": "https://global.example.com" }
          },
          "Session": {
            "strategy": "hash",
            "shards": [
              { "url": "https://s0.example.com" },
              { "url": "https://s1.example.com" },
              { "url": "https://s2.example.com" }
            ]
          }
        }"#;
        let remotes = Remotes::parse(cfg, "remotes.json", &prog, false, false, &[]).unwrap();

        // Longest prefix wins, with fallback to default.
        assert_eq!(remotes.target_for_object("Order/eu:de:1").unwrap().url, "https://de.example.com");
        assert_eq!(remotes.target_for_object("Order/eu:fr:1").unwrap().url, "https://eu.example.com");
        assert_eq!(remotes.target_for_object("Order/ksa:1").unwrap().url, "https://ksa.example.com");
        assert_eq!(remotes.target_for_object("Order/us:1").unwrap().url, "https://global.example.com");

        // Wildcard subscription fan-out: `eu:*` is strictly covered by `eu:` + `eu:de:`,
        // so `default` (`global`) is not hit; `e*` is not strictly covered so `default` is included.
        let mut eu_urls: Vec<String> = remotes.targets_for_subscription("Order/eu:*").into_iter().map(|t| t.url.clone()).collect();
        eu_urls.sort();
        assert_eq!(eu_urls, vec!["https://de.example.com", "https://eu.example.com"]);
        let mut e_urls: Vec<String> = remotes.targets_for_subscription("Order/e*").into_iter().map(|t| t.url.clone()).collect();
        e_urls.sort();
        assert_eq!(e_urls, vec!["https://de.example.com", "https://eu.example.com", "https://global.example.com"]);
        let de_urls: Vec<String> = remotes.targets_for_subscription("Order/eu:de:*").into_iter().map(|t| t.url.clone()).collect();
        assert_eq!(de_urls, vec!["https://de.example.com"]);
        let all_urls: Vec<String> = remotes.targets_for_subscription("Order/*").into_iter().map(|t| t.url.clone()).collect();
        assert_eq!(all_urls.len(), 4);

        // Compliance destinations capture EVERY shard host for the class.
        assert_eq!(
            remotes.destinations().get("Order"),
            Some(&vec![
                tj_core::Destination::Host("de.example.com".into()),
                tj_core::Destination::Host("eu.example.com".into()),
                tj_core::Destination::Host("global.example.com".into()),
                tj_core::Destination::Host("ksa.example.com".into()),
            ])
        );

        // Missing default returns None for unmatched prefix.
        let no_default = Remotes::parse(
            r#"{"Order":{"strategy":"prefix","routes":{"eu:":{"url":"https://eu.example.com"}}}}"#,
            "remotes.json",
            &prog,
            false,
            false,
            &[],
        )
        .unwrap();
        assert!(no_default.target_for_object("Order/us:1").is_none());

        // Jump Consistent Hash is deterministic and spreads across all 3 shards.
        let mut counts = [0usize; 3];
        for i in 0..300 {
            let id = format!("sess-{i}");
            let b1 = jump_consistent_hash(hash_key_u64(&id), 3);
            let b2 = jump_consistent_hash(hash_key_u64(&id), 3);
            assert_eq!(b1, b2);
            counts[b1] += 1;
        }
        assert!(counts.iter().all(|&c| c > 50), "uneven distribution: {counts:?}");
        assert_eq!(remotes.targets_for_subscription("Session/*").len(), 3);

        // Raw secret inside nested shard target is rejected.
        let bad = Remotes::parse(
            r#"{"Order":{"strategy":"prefix","routes":{"eu:":{"url":"https://eu.example.com","apiKey":"secret"}}}}"#,
            "remotes.json",
            &prog,
            false,
            false,
            &[],
        );
        assert!(bad.unwrap_err().contains("keyEnv"));
    }

    #[test]
    fn sharded_remote_hub_calls_and_fans_out_sse_across_two_live_shards() {
        use crate::audit::Audit;
        use crate::auth::Automation;
        use crate::engine::Engine;
        use crate::http::{self, Front};
        use crate::identity::Identity;
        use crate::leases::Leases;
        use crate::plugins::Plugins;
        use tiny_http::Server;

        let src = r#"
@server @read("anyone") object Order {
  region: string = ""
  @allow("anyone") place(r: string) { this.region = r }
}
"#;
        let spawn = |tag: &str| -> (String, std::path::PathBuf) {
            let dir = std::env::temp_dir().join(format!("tj-remotes-shard-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let (audit, _) = Audit::start(&dir).unwrap();
            let engine = Engine::start(src.to_string(), dir.clone(), false, true, Arc::new(Plugins::default()), audit.clone()).unwrap();
            let server = Server::http("127.0.0.1:0").unwrap();
            let port = server.server_addr().to_ip().unwrap().port();
            let front = Arc::new(Front::new(engine, None, None, Automation::Open, Identity::anonymous(), audit, Leases::in_memory(), false));
            thread::spawn(move || {
                for req in server.incoming_requests() {
                    let f = front.clone();
                    thread::spawn(move || http::handle_for_test(req, &f));
                }
            });
            (format!("http://127.0.0.1:{port}"), dir)
        };

        struct RecordingSink {
            seen: Mutex<BTreeSet<(String, String)>>,
        }
        impl SyncSink for RecordingSink {
            fn on_sync(&self, object: String, state: Json, _seq: u64) {
                let region = state.get("region").and_then(Json::as_str).unwrap_or("").to_string();
                if let Ok(mut set) = self.seen.lock() {
                    set.insert((object, region));
                }
            }
            fn on_online(&self) {}
        }

        let (url_a, dir_a) = spawn("a");
        let (url_b, dir_b) = spawn("b");
        let prog = tj_core::compile(src).unwrap();
        let cfg = serde_json::json!({
            "Order": {
                "strategy": "prefix",
                "routes": {
                    "eu:": { "url": url_a },
                    "ksa:": { "url": url_b },
                }
            }
        })
        .to_string();
        let remotes = Arc::new(Remotes::parse(&cfg, "remotes.json", &prog, true, true, &[]).unwrap());
        let sink = Arc::new(RecordingSink { seen: Mutex::default() });
        let hub = RemoteHub::new(remotes.clone(), sink.clone(), true, Arc::new(Vec::new()));
        hub.subscribe("Order/*".into(), 0);

        thread::sleep(Duration::from_millis(120));
        let agent = strict_agent(Duration::from_secs(5), true, Arc::new(Vec::new()));
        remotes.call(&agent, "Order/eu:1", "place", &[serde_json::json!("eu")], "c-eu-1").unwrap();
        remotes.call(&agent, "Order/ksa:1", "place", &[serde_json::json!("ksa")], "c-ksa-1").unwrap();

        let expected: BTreeSet<(String, String)> = [
            ("Order/eu:1".to_string(), "eu".to_string()),
            ("Order/ksa:1".to_string(), "ksa".to_string()),
        ]
        .into_iter()
        .collect();
        let mut matched = false;
        for _ in 0..60 {
            if sink.seen.lock().unwrap().is_superset(&expected) {
                matched = true;
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
        assert!(matched, "RemoteHub must receive updates from both shards, got {:?}", *sink.seen.lock().unwrap());

        drop(hub);
        let _ = std::fs::remove_dir_all(dir_a);
        let _ = std::fs::remove_dir_all(dir_b);
    }
}
