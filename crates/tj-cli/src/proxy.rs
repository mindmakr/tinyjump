//! Stateless edge shard router (`tj proxy <shards.json>`).
//!
//! Routes `/api/{Class}/{id}` and `/api/{Class}/{id}/{method}` requests to the owning
//! `tj serve` shard using the same prefix and Jump Consistent Hash rules as `remotes.json`.
//! Merges multi-shard `/api/events` SSE streams (including `POST /api/events/ticket`) into
//! a single client event stream using composite `tjv1:` vector cursors so independent shard
//! sequence spaces never skip events on reconnect. Operational `/_tj/*` endpoints (other than
//! `/_tj/health`) are refused (`403`) on decoded, normalized path segments.
//!
//!   shards.json:
//!   {
//!     "default": { "url": "https://shard-0.example.com" },
//!     "web": { "url": "https://web.example.com" },
//!     "classes": {
//!       "Order": {
//!         "strategy": "prefix",
//!         "routes": {
//!           "eu:": { "url": "https://eu.example.com" },
//!           "ksa:": { "url": "https://ksa.example.com" }
//!         },
//!         "default": { "url": "https://shard-0.example.com" }
//!       },
//!       "Session": {
//!         "strategy": "hash",
//!         "shards": [
//!           { "url": "https://s0.example.com" },
//!           { "url": "https://s1.example.com" }
//!         ]
//!       }
//!     }
//!   }

use crate::bytes::{hex, random};
use crate::http::{client_ip_opt, credentials_need_tls, TLS_TERMINATED_ENV};
use crate::identity::sha256_hex;
use crate::remotes::{
    dedup_targets, parse_target, percent_encode, read_bounded_line, strict_agent, strict_sse_agent,
    LineRead, RemoteTarget, ShardRule,
};
use serde_json::{json, Value as Json};
use std::collections::{BTreeMap, HashMap};
use std::io::{BufReader, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use tiny_http::{Header, Method, Request, Response, Server};

const MAX_BODY: u64 = 1 << 20;
const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const MAX_CONNECTIONS: usize = 512;
const MAX_SSE_READERS: usize = 1024;
const UPSTREAM_TIMEOUT: Duration = Duration::from_secs(60);
const SSE_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const SSE_READ_TIMEOUT: Duration = if cfg!(test) { Duration::from_millis(250) } else { Duration::from_secs(2) };
const SSE_KEEPALIVE: Duration = Duration::from_secs(15);
const MAX_SSE_EVENT_BYTES: usize = 1 << 20;
const TICKET_LIFETIME: Duration = Duration::from_secs(60);
const MAX_TICKETS: usize = 1000;
const MAX_TICKETS_PER_IP: usize = 32;
const MAX_LISTED: usize = 1000;
const VECTOR_CURSOR_PREFIX: &str = "tjv1:";

const FORWARD_RESPONSE_HEADERS: &[&str] = &[
    "Cache-Control",
    "Retry-After",
    "WWW-Authenticate",
    "ETag",
    "Vary",
];

/// Parsed `shards.json` routing table.
#[derive(Clone, Debug)]
pub struct ShardsConfig {
    pub default: Arc<RemoteTarget>,
    pub web: Option<Arc<RemoteTarget>>,
    pub classes: HashMap<String, ShardRule>,
}

impl ShardsConfig {
    pub fn load(path: &Path, private_fetch: bool, fetch_allow: &[String]) -> Result<ShardsConfig, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        Self::parse(&text, &path.display().to_string(), private_fetch, fetch_allow)
    }

    pub fn parse(text: &str, label: &str, private_fetch: bool, fetch_allow: &[String]) -> Result<ShardsConfig, String> {
        let root: Json = serde_json::from_str(text).map_err(|e| format!("{label} is not valid JSON: {e}"))?;
        let obj = root.as_object().ok_or_else(|| format!("{label} must be a JSON object"))?;
        let mut shared: HashMap<(String, Option<String>), Arc<RemoteTarget>> = HashMap::new();

        let default_map = obj
            .get("default")
            .and_then(Json::as_object)
            .ok_or_else(|| format!("{label}: missing required \"default\" shard object {{ \"url\": \"...\" }}"))?;
        let default = parse_target(default_map, &format!("{label}.default"), false, private_fetch, fetch_allow, &mut shared)?;

        let web = match obj.get("web") {
            None | Some(Json::Null) => None,
            Some(w) => {
                let wmap = w.as_object().ok_or_else(|| format!("{label}: \"web\" must be a JSON object {{ \"url\": \"...\" }}"))?;
                Some(parse_target(wmap, &format!("{label}.web"), false, private_fetch, fetch_allow, &mut shared)?)
            }
        };

        let mut classes = HashMap::new();
        if let Some(cval) = obj.get("classes") {
            let cmap = cval.as_object().ok_or_else(|| format!("{label}: \"classes\" must be a JSON object"))?;
            for (class, rule_json) in cmap {
                if class.is_empty() || class.contains('/') || class.contains('*') {
                    return Err(format!("{label}: invalid class name {class:?}"));
                }
                let rule = ShardRule::parse(rule_json, &format!("{label}.classes[{class:?}]"), false, private_fetch, fetch_allow, &mut shared)?;
                classes.insert(class.clone(), rule);
            }
        }

        Ok(ShardsConfig { default, web, classes })
    }

    pub fn resolve(&self, class: &str, id: &str) -> Option<(String, &Arc<RemoteTarget>)> {
        match self.classes.get(class) {
            Some(rule) => rule.resolve_label(id),
            None => Some(("default".to_string(), &self.default)),
        }
    }

    pub fn targets_for_subscription(&self, object: &str) -> Vec<Arc<RemoteTarget>> {
        let Some((class, id_pattern)) = object.split_once('/') else {
            return vec![self.default.clone()];
        };
        match self.classes.get(class) {
            Some(rule) => rule.targets_for_subscription(id_pattern),
            None => vec![self.default.clone()],
        }
    }

    pub fn unique_shard_count(&self) -> usize {
        let mut all = vec![self.default.clone()];
        if let Some(w) = &self.web {
            all.push(w.clone());
        }
        for rule in self.classes.values() {
            all.extend(rule.all_targets());
        }
        dedup_targets(all).len()
    }

    pub fn class_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.classes.keys().cloned().collect();
        names.sort();
        names
    }
}

struct ProxyTicket {
    expires: Instant,
    owner_ip: Option<String>,
    /// Ordered `(upstream_base_url, upstream_ticket)` pairs issued for one client SSE subscription.
    shards: Vec<(String, String)>,
}

struct ReaderSlot<'a> {
    counter: &'a AtomicUsize,
    count: usize,
}

impl Drop for ReaderSlot<'_> {
    fn drop(&mut self) {
        self.counter.fetch_sub(self.count, Ordering::Relaxed);
    }
}

struct TicketReservation<'a> {
    state: &'a ProxyState,
    id: String,
    hash: String,
    committed: bool,
}

impl TicketReservation<'_> {
    fn commit(mut self, shards: Vec<(String, String)>) -> Result<String, (u16, String)> {
        let mut map = self.state.tickets.lock().map_err(|_| (500, "ticket store unavailable".to_string()))?;
        let now = Instant::now();
        let entry = map.get_mut(&self.hash).ok_or_else(|| (500, "ticket reservation lost".to_string()))?;
        entry.shards = shards;
        entry.expires = now + TICKET_LIFETIME;
        self.committed = true;
        Ok(self.id.clone())
    }
}

impl Drop for TicketReservation<'_> {
    fn drop(&mut self) {
        if !self.committed {
            if let Ok(mut map) = self.state.tickets.lock() {
                map.remove(&self.hash);
            }
        }
    }
}

struct ActiveGuard(Arc<ProxyState>);

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::Relaxed);
    }
}

struct ProxyState {
    config: ShardsConfig,
    agent: ureq::Agent,
    ticket_agent: ureq::Agent,
    sse_agent: ureq::Agent,
    credentials_need_tls: bool,
    trust_proxy: bool,
    tickets: Mutex<HashMap<String, ProxyTicket>>,
    active: AtomicUsize,
    sse_readers: AtomicUsize,
}

impl ProxyState {
    fn new(
        config: ShardsConfig,
        private_fetch: bool,
        fetch_allow: Vec<String>,
        credentials_need_tls: bool,
        trust_proxy: bool,
    ) -> ProxyState {
        let allow = Arc::new(fetch_allow);
        let agent = strict_agent(UPSTREAM_TIMEOUT, private_fetch, allow.clone());
        let ticket_agent = strict_agent(SSE_CONNECT_TIMEOUT, private_fetch, allow.clone());
        let sse_agent = strict_sse_agent(SSE_CONNECT_TIMEOUT, SSE_READ_TIMEOUT, private_fetch, allow);
        ProxyState {
            config,
            agent,
            ticket_agent,
            sse_agent,
            credentials_need_tls,
            trust_proxy,
            tickets: Mutex::default(),
            active: AtomicUsize::new(0),
            sse_readers: AtomicUsize::new(0),
        }
    }

    fn reserve_sse_readers(&self, n: usize) -> Option<ReaderSlot<'_>> {
        let mut cur = self.sse_readers.load(Ordering::Relaxed);
        loop {
            if cur + n > MAX_SSE_READERS {
                return None;
            }
            match self.sse_readers.compare_exchange_weak(cur, cur + n, Ordering::SeqCst, Ordering::Relaxed) {
                Ok(_) => return Some(ReaderSlot { counter: &self.sse_readers, count: n }),
                Err(next) => cur = next,
            }
        }
    }

    fn reserve_ticket(&self, owner_ip: Option<String>) -> Result<TicketReservation<'_>, (u16, String)> {
        let id = format!("tjp_{}", hex(&random::<32>().map_err(|e| (500, e))?));
        let hash = sha256_hex(&id);
        let now = Instant::now();
        let mut map = self.tickets.lock().map_err(|_| (500, "ticket store unavailable".to_string()))?;
        map.retain(|_, t| t.expires > now);
        if map.len() >= MAX_TICKETS {
            return Err((503, "too many pending stream tickets; try again shortly".to_string()));
        }
        if let Some(ip) = &owner_ip {
            let owned = map.values().filter(|t| t.owner_ip.as_deref() == Some(ip.as_str())).count();
            if owned >= MAX_TICKETS_PER_IP {
                return Err((429, "too many pending stream tickets for this client; try again shortly".to_string()));
            }
        }
        map.insert(hash.clone(), ProxyTicket { expires: now + TICKET_LIFETIME, owner_ip, shards: Vec::new() });
        Ok(TicketReservation { state: self, id, hash, committed: false })
    }

    fn take_ticket(&self, id: &str) -> Option<Vec<(String, String)>> {
        let now = Instant::now();
        let mut map = self.tickets.lock().ok()?;
        map.retain(|_, t| t.expires > now);
        let key = sha256_hex(id);
        if map.get(&key).is_some_and(|t| t.shards.is_empty()) {
            return None;
        }
        map.remove(&key).map(|t| t.shards)
    }
}

/// CLI entry point for `tj proxy <shards.json> [--host <addr>] [--port <n>]`.
pub fn run(args: &[String]) -> Result<(), String> {
    let mut file: Option<String> = None;
    let mut host = "127.0.0.1".to_string();
    let mut port: u16 = 4700;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--host" => host = it.next().ok_or("--host needs a value")?.clone(),
            "--port" => port = it.next().ok_or("--port needs a value")?.parse().map_err(|_| "--port must be a number")?,
            other if !other.starts_with("--") && file.is_none() => file = Some(other.to_string()),
            other => return Err(format!("unknown `tj proxy` argument {other:?}\nusage: tj proxy <shards.json> [--host <addr>] [--port <n>]")),
        }
    }
    let path = file.ok_or("usage: tj proxy <shards.json> [--host <addr>] [--port <n>]")?;
    let private_fetch = std::env::var(crate::engine::PRIVATE_FETCH_ENV).is_ok_and(|v| v == "1");
    let fetch_allow = crate::engine::fetch_allow_from_env()?;
    let need_tls = credentials_need_tls(false, &host, std::env::var(TLS_TERMINATED_ENV).ok().as_deref());
    let trust_proxy = std::env::var("TJ_TRUST_PROXY").is_ok_and(|v| v == "1");
    let config = ShardsConfig::load(Path::new(&path), private_fetch, &fetch_allow)?;
    if need_tls {
        eprintln!("warning: {host} is reachable over plain HTTP without {TLS_TERMINATED_ENV}=1; requests carrying credentials will be refused (403)");
    }
    eprintln!(
        "tj proxy listening on http://{host}:{port} ({} shard(s), classes: [{}])",
        config.unique_shard_count(),
        config.class_names().join(", ")
    );
    serve(config, &host, port, private_fetch, fetch_allow, need_tls, trust_proxy)
}

pub fn serve(
    config: ShardsConfig,
    host: &str,
    port: u16,
    private_fetch: bool,
    fetch_allow: Vec<String>,
    need_tls: bool,
    trust_proxy: bool,
) -> Result<(), String> {
    let addr = format!("{host}:{port}");
    let server = Server::http(&addr).map_err(|e| format!("cannot listen on {addr}: {e}"))?;
    serve_on_server(server, config, private_fetch, fetch_allow, need_tls, trust_proxy, Arc::new(AtomicBool::new(false)));
    Ok(())
}

fn serve_on_server(
    server: Server,
    config: ShardsConfig,
    private_fetch: bool,
    fetch_allow: Vec<String>,
    need_tls: bool,
    trust_proxy: bool,
    shutdown: Arc<AtomicBool>,
) {
    let state = Arc::new(ProxyState::new(config, private_fetch, fetch_allow, need_tls, trust_proxy));
    while !shutdown.load(Ordering::Relaxed) {
        let req = match server.recv_timeout(Duration::from_millis(200)) {
            Ok(Some(r)) => r,
            Ok(None) => continue,
            Err(_) => break,
        };
        if state.active.load(Ordering::Relaxed) >= MAX_CONNECTIONS {
            let _ = req.respond(json_response(503, &json!({ "error": "proxy busy" })));
            continue;
        }
        state.active.fetch_add(1, Ordering::Relaxed);
        let guard = ActiveGuard(state.clone());
        let stop = shutdown.clone();
        let spawned = thread::Builder::new().name("tj-proxy-conn".into()).spawn(move || {
            let _guard = guard;
            handle_request(req, &_guard.0, &stop);
        });
        let _ = spawned;
    }
}

/// Validates and strictly RFC-3986 percent-decodes an HTTP request-target path into segments.
/// Rejects non-`/`-rooted paths (preventing `@attacker.com` SSRF), backslashes, control chars,
/// double slashes, malformed `%XX`, decoded `/`/`\`/`\0`, and `.`/`..` dot segments.
fn parse_canonical_path(raw_path: &str) -> Result<(Vec<String>, String), (u16, String)> {
    if !raw_path.starts_with('/') {
        return Err((400, "request path must start with '/'".into()));
    }
    if raw_path.bytes().any(|b| b < 0x20 || b == 0x7f || b == b'\\') {
        return Err((400, "request path contains forbidden characters".into()));
    }
    if raw_path == "/" {
        return Ok((Vec::new(), "/".to_string()));
    }
    let trimmed = raw_path.strip_prefix('/').unwrap_or(raw_path);
    let trimmed = trimmed.strip_suffix('/').unwrap_or(trimmed);
    let mut segs = Vec::new();
    for raw_seg in trimmed.split('/') {
        if raw_seg.is_empty() {
            return Err((400, "request path must not contain empty segments".into()));
        }
        let decoded = strict_percent_decode_path(raw_seg)?;
        if decoded.is_empty()
            || decoded == "."
            || decoded == ".."
            || decoded.contains('/')
            || decoded.contains('\\')
            || decoded.bytes().any(|b| b < 0x20 || b == 0x7f)
        {
            return Err((400, "request path contains an invalid segment".into()));
        }
        segs.push(decoded);
    }
    let canonical = format!("/{}", segs.iter().map(|s| percent_encode(s)).collect::<Vec<_>>().join("/"));
    Ok((segs, canonical))
}

/// RFC 3986 path segment percent-decoder: preserves `+` literally (never turns `+` into space).
fn strict_percent_decode_path(s: &str) -> Result<String, (u16, String)> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            if i + 2 >= b.len() || !b[i + 1].is_ascii_hexdigit() || !b[i + 2].is_ascii_hexdigit() {
                return Err((400, "malformed percent-encoding in path".into()));
            }
            let hex_s = std::str::from_utf8(&b[i + 1..i + 3]).map_err(|_| (400, "malformed percent-encoding in path".to_string()))?;
            let v = u8::from_str_radix(hex_s, 16).map_err(|_| (400, "malformed percent-encoding in path".to_string()))?;
            out.push(v);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| (400, "invalid UTF-8 in path".into()))
}

fn query_has_ticket(query: &str) -> Result<bool, String> {
    Ok(parse_query_pairs(query)?.iter().any(|(k, v)| k == "ticket" && !v.is_empty()))
}

fn collect_response_headers(resp: &ureq::Response) -> Vec<(String, String)> {
    let mut extra = Vec::new();
    for &name in FORWARD_RESPONSE_HEADERS {
        if let Some(val) = resp.header(name) {
            extra.push((name.to_string(), val.to_string()));
        }
    }
    extra
}

fn handle_request(req: Request, state: &ProxyState, shutdown: &Arc<AtomicBool>) {
    let full_url = req.url().to_string();
    let (raw_path, query) = match full_url.split_once('?') {
        Some((p, q)) => (p, q),
        None => (full_url.as_str(), ""),
    };
    let (segs, canonical_path) = match parse_canonical_path(raw_path) {
        Ok(v) => v,
        Err((status, msg)) => {
            let _ = req.respond(json_response(status, &json!({ "error": msg })));
            return;
        }
    };
    let seg_refs: Vec<&str> = segs.iter().map(String::as_str).collect();
    let method = req.method().clone();

    if state.credentials_need_tls {
        let has_ticket = match query_has_ticket(query) {
            Ok(v) => v,
            Err(msg) => {
                let _ = req.respond(json_response(400, &json!({ "error": msg })));
                return;
            }
        };
        if req_header(&req, "Authorization").is_some()
            || seg_refs.first() == Some(&"webhooks")
            || has_ticket
        {
            let _ = req.respond(json_response(
                403,
                &json!({ "error": format!("refusing credentials or webhooks over plain HTTP; terminate TLS in front of tj proxy and set {TLS_TERMINATED_ENV}=1") }),
            ));
            return;
        }
    }

    // 1. Operational endpoints: only `/_tj/health` is exposed on the edge router.
    if seg_refs.first() == Some(&"_tj") {
        if method == Method::Get && seg_refs.as_slice() == ["_tj", "health"] {
            let _ = req.respond(json_response(
                200,
                &json!({
                    "ok": true,
                    "shards": state.config.unique_shard_count(),
                    "classes": state.config.class_names(),
                }),
            ));
        } else {
            let _ = req.respond(json_response(
                403,
                &json!({ "error": "operational endpoints are not exposed through tj proxy; connect to the target shard directly" }),
            ));
        }
        return;
    }

    // 2. Multi-shard SSE ticket issuing.
    if method == Method::Post && seg_refs.as_slice() == ["api", "events", "ticket"] {
        handle_ticket(req, state);
        return;
    }

    // 3. Multi-shard SSE stream multiplexing.
    if method == Method::Get && seg_refs.as_slice() == ["api", "events"] {
        handle_events(req, query, state, shutdown);
        return;
    }

    // 4. Sharded object API calls & reads.
    if seg_refs.first() == Some(&"api") {
        if (seg_refs.len() == 3 && method == Method::Get) || (seg_refs.len() == 4 && method == Method::Post) {
            let class = seg_refs[1];
            let id = seg_refs[2];
            let Some((label, target)) = state.config.resolve(class, id) else {
                let _ = req.respond(json_response(404, &json!({ "error": format!("no shard route configured for {class}/{id}") })));
                return;
            };
            forward_http(req, state, &target.url, &canonical_path, query, Some(&label));
            return;
        }
        // Other API endpoints (e.g. `/api/whoami`) ALWAYS go to `default`, never static `web`.
        forward_http(req, state, &state.config.default.url, &canonical_path, query, None);
        return;
    }

    // 5. Incoming webhooks always go to `default`, never static `web`.
    if seg_refs.first() == Some(&"webhooks") {
        forward_http(req, state, &state.config.default.url, &canonical_path, query, None);
        return;
    }

    // 6. Static web assets -> `web` (or `default` fallback).
    let target = state.config.web.as_ref().unwrap_or(&state.config.default);
    forward_http(req, state, &target.url, &canonical_path, query, None);
}

fn handle_ticket(mut req: Request, state: &ProxyState) {
    let body = match read_body(&mut req) {
        Ok(b) => b,
        Err((status, msg)) => {
            let _ = req.respond(json_response(status, &json!({ "error": msg })));
            return;
        }
    };
    let parsed: Json = match serde_json::from_slice(&body) {
        Ok(j) => j,
        Err(e) => {
            let _ = req.respond(json_response(400, &json!({ "error": format!("invalid JSON: {e}") })));
            return;
        }
    };
    let Some(arr) = parsed.get("objects").and_then(Json::as_array) else {
        let _ = req.respond(json_response(400, &json!({ "error": "send {\"objects\": [...]}" })));
        return;
    };
    if arr.is_empty() || arr.len() > MAX_LISTED {
        let _ = req.respond(json_response(400, &json!({ "error": format!("list between 1 and {MAX_LISTED} objects") })));
        return;
    }
    let seqs: Vec<u64> = match parsed.get("seqs") {
        None | Some(Json::Null) => Vec::new(),
        Some(Json::Array(sarr)) => {
            let parsed_seqs: Option<Vec<u64>> = sarr.iter().map(Json::as_u64).collect();
            let Some(v) = parsed_seqs else {
                let _ = req.respond(json_response(400, &json!({ "error": "`seqs` must be an array of change numbers" })));
                return;
            };
            if !v.is_empty() && v.len() != arr.len() {
                let _ = req.respond(json_response(400, &json!({ "error": "`seqs` length must match `objects`" })));
                return;
            }
            v
        }
        Some(_) => {
            let _ = req.respond(json_response(400, &json!({ "error": "`seqs` must be an array of change numbers" })));
            return;
        }
    };

    // Group per-object subscriptions by shard. IMPORTANT: for multi-shard wildcards
    // (`targets.len() > 1`), never forward the client's single scalar `seq` to every shard —
    // shard B may have a much smaller `change_seq` than shard A and would skip missed events.
    let mut by_shard: BTreeMap<String, BTreeMap<String, Option<u64>>> = BTreeMap::new();
    for (idx, item) in arr.iter().enumerate() {
        let Some(obj) = item.as_str().filter(|s| !s.is_empty()) else {
            let _ = req.respond(json_response(400, &json!({ "error": "objects entries must be non-empty strings" })));
            return;
        };
        let targets = state.config.targets_for_subscription(obj);
        if targets.is_empty() {
            let _ = req.respond(json_response(404, &json!({ "error": format!("no shard route configured for {obj}") })));
            return;
        }
        let seq = if targets.len() == 1 { seqs.get(idx).copied() } else { None };
        for t in targets {
            let map = by_shard.entry(t.url.clone()).or_default();
            map.entry(obj.to_string())
                .and_modify(|prev| {
                    *prev = match (*prev, seq) {
                        (Some(a), Some(b)) => Some(a.min(b)),
                        (Some(a), None) | (None, Some(a)) => Some(a),
                        (None, None) => None,
                    };
                })
                .or_insert(seq);
        }
    }

    let auth_hdr = req_header(&req, "Authorization");
    let client_ip = client_ip_opt(&req, state.trust_proxy);
    // Reserve the proxy ticket slot BEFORE calling upstream shards so a rate-limited
    // client cannot exhaust upstream shard ticket tables with orphaned tickets.
    let reservation = match state.reserve_ticket(client_ip.clone()) {
        Ok(r) => r,
        Err((status, e)) => {
            let _ = req.respond(json_response(status, &json!({ "error": e })));
            return;
        }
    };
    let mut upstream_tickets = Vec::with_capacity(by_shard.len());
    for (url, entries) in by_shard {
        let objs: Vec<String> = entries.keys().cloned().collect();
        let shard_seqs: Vec<u64> = entries.values().map(|s| s.unwrap_or(0)).collect();
        let has_nonzero_seq = shard_seqs.iter().any(|&s| s > 0);
        let payload = if has_nonzero_seq {
            json!({ "objects": objs, "seqs": shard_seqs }).to_string()
        } else {
            json!({ "objects": objs }).to_string()
        };
        let mut r = state
            .ticket_agent
            .post(&format!("{url}/api/events/ticket"))
            .set("Content-Type", "application/json");
        if let Some(auth) = &auth_hdr {
            r = r.set("Authorization", auth);
        }
        if let Some(ip) = &client_ip {
            r = r.set("X-Forwarded-For", ip);
        }
        let resp = match r.send_string(&payload) {
            Ok(resp) | Err(ureq::Error::Status(_, resp)) => resp,
            Err(ureq::Error::Transport(e)) => {
                let _ = req.respond(json_response(502, &json!({ "error": format!("upstream shard unreachable: {}", e.kind()) })));
                return;
            }
        };
        let status = resp.status();
        let extra = collect_response_headers(&resp);
        let text = resp.into_string().unwrap_or_default();
        if !(200..300).contains(&status) {
            let _ = req.respond(raw_response(status, "application/json", text.into_bytes(), &extra, None));
            return;
        }
        let ticket = serde_json::from_str::<Json>(&text)
            .ok()
            .and_then(|j| j.get("ok")?.get("ticket")?.as_str().map(str::to_string));
        let Some(t) = ticket else {
            let _ = req.respond(json_response(502, &json!({ "error": "upstream shard did not return an event ticket" })));
            return;
        };
        upstream_tickets.push((url, t));
    }
    match reservation.commit(upstream_tickets) {
        Ok(id) => {
            let _ = req.respond(json_response(200, &json!({ "ok": { "ticket": id } })));
        }
        Err((status, e)) => {
            let _ = req.respond(json_response(status, &json!({ "error": e })));
        }
    }
}

/// Stable 8-hex shard identifier derived from the shard's canonical URL (never positional,
/// so adding or reordering shards never shifts vector-cursor entries onto another shard).
fn shard_cursor_id(url: &str) -> String {
    sha256_hex(url)[..8].to_string()
}

/// Parses a composite multi-shard cursor (`tjv1:<8hex>=500,<8hex>=12`).
fn parse_vector_cursor(raw: &str) -> Option<BTreeMap<String, u64>> {
    let body = raw.trim().strip_prefix(VECTOR_CURSOR_PREFIX)?;
    let mut map = BTreeMap::new();
    if body.is_empty() {
        return Some(map);
    }
    for part in body.split(',') {
        let (k, v) = part.split_once('=')?;
        let id = k.trim();
        if id.len() != 8 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let seq = v.trim().parse::<u64>().ok()?;
        map.insert(id.to_ascii_lowercase(), seq);
    }
    Some(map)
}

fn format_vector_cursor(seqs: &BTreeMap<String, u64>) -> String {
    let mut out = String::from(VECTOR_CURSOR_PREFIX);
    for (i, (id, s)) in seqs.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&format!("{id}={s}"));
    }
    out
}

fn shard_since(
    multi: bool,
    cid: &str,
    vector_cursor: Option<&BTreeMap<String, u64>>,
    last_event_id: Option<&str>,
    since_scalar: &str,
) -> String {
    if multi {
        vector_cursor.and_then(|m| m.get(cid).copied()).unwrap_or(0).to_string()
    } else if let Some(seq) = vector_cursor.and_then(|m| m.get(cid).copied()) {
        seq.to_string()
    } else {
        last_event_id.filter(|id| !id.starts_with(VECTOR_CURSOR_PREFIX)).unwrap_or(since_scalar).to_string()
    }
}

type UpstreamErr = (u16, String, Vec<(String, String)>);

fn handle_events(req: Request, query: &str, state: &ProxyState, shutdown: &Arc<AtomicBool>) {
    let pairs = match parse_query_pairs(query) {
        Ok(p) => p,
        Err(msg) => {
            let _ = req.respond(json_response(400, &json!({ "error": msg })));
            return;
        }
    };
    let since_raw = pairs.iter().find(|(k, _)| k == "since").map(|(_, v)| v.as_str()).unwrap_or("0");
    let since_scalar = if since_raw.starts_with(VECTOR_CURSOR_PREFIX) { "0" } else { since_raw };
    let ticket_param = pairs.iter().find(|(k, _)| k == "ticket").map(|(_, v)| v.as_str());
    let last_event_id = req_header(&req, "Last-Event-ID");
    let auth_hdr = req_header(&req, "Authorization");
    let client_ip = client_ip_opt(&req, state.trust_proxy);

    let vector_cursor = last_event_id
        .as_deref()
        .and_then(parse_vector_cursor)
        .or_else(|| parse_vector_cursor(since_raw));

    let upstream_specs: Vec<(String, String, String)> = if let Some(tid) = ticket_param {
        let Some(entries) = state.take_ticket(tid) else {
            let _ = req.respond(json_response(401, &json!({ "error": "invalid or expired event ticket" })));
            return;
        };
        let multi = entries.len() > 1;
        entries
            .into_iter()
            .map(|(url, t)| {
                let cid = shard_cursor_id(&url);
                let s = shard_since(multi, &cid, vector_cursor.as_ref(), last_event_id.as_deref(), since_scalar);
                (cid, format!("{url}/api/events?ticket={}&since={}", percent_encode(&t), percent_encode(&s)), s)
            })
            .collect()
    } else {
        let mut objects = Vec::new();
        let mut seqs = Vec::new();
        for (k, v) in &pairs {
            if k == "object" {
                objects.push(v.clone());
            } else if k == "seq" {
                match v.parse::<u64>() {
                    Ok(n) => seqs.push(n),
                    Err(_) => {
                        let _ = req.respond(json_response(400, &json!({ "error": format!("bad seq {v:?}: expected a non-negative integer") })));
                        return;
                    }
                }
            }
        }
        if objects.is_empty() {
            let _ = req.respond(json_response(400, &json!({ "error": "missing object= or ticket= parameter" })));
            return;
        }
        if objects.len() > MAX_LISTED {
            let _ = req.respond(json_response(400, &json!({ "error": format!("list at most {MAX_LISTED} objects") })));
            return;
        }
        if !seqs.is_empty() && seqs.len() != objects.len() {
            let _ = req.respond(json_response(400, &json!({ "error": "`seq` count must match `object` count" })));
            return;
        }
        let mut by_shard: BTreeMap<String, BTreeMap<String, Option<u64>>> = BTreeMap::new();
        for (idx, obj) in objects.iter().enumerate() {
            let targets = state.config.targets_for_subscription(obj);
            if targets.is_empty() {
                let _ = req.respond(json_response(404, &json!({ "error": format!("no shard route configured for {obj}") })));
                return;
            }
            // Only forward per-object seq when uniquely owned by one shard; multi-shard wildcards
            // must rely on per-shard `tjv1:` vector cursors (or safe replay from 0).
            let seq = if targets.len() == 1 { seqs.get(idx).copied() } else { None };
            for t in targets {
                let map = by_shard.entry(t.url.clone()).or_default();
                map.entry(obj.clone())
                    .and_modify(|prev| {
                        *prev = match (*prev, seq) {
                            (Some(a), Some(b)) => Some(a.min(b)),
                            (Some(a), None) | (None, Some(a)) => Some(a),
                            (None, None) => None,
                        };
                    })
                    .or_insert(seq);
            }
        }
        let multi = by_shard.len() > 1;
        by_shard
            .into_iter()
            .map(|(url, objs)| {
                let cid = shard_cursor_id(&url);
                let s = shard_since(multi, &cid, vector_cursor.as_ref(), last_event_id.as_deref(), since_scalar);
                let has_nonzero_seq = objs.values().any(|v| v.unwrap_or(0) > 0);
                let mut qs = String::new();
                for (o, sv) in &objs {
                    if !qs.is_empty() {
                        qs.push('&');
                    }
                    qs.push_str("object=");
                    qs.push_str(&percent_encode(o));
                    if has_nonzero_seq {
                        qs.push_str("&seq=");
                        qs.push_str(&sv.unwrap_or(0).to_string());
                    }
                }
                qs.push_str("&since=");
                qs.push_str(&percent_encode(&s));
                (cid, format!("{url}/api/events?{qs}"), s)
            })
            .collect()
    };

    let Some(_reader_slot) = state.reserve_sse_readers(upstream_specs.len()) else {
        let _ = req.respond(json_response(503, &json!({ "error": "proxy SSE reader capacity reached; try again shortly" })));
        return;
    };

    // Connect to ALL upstream shards BEFORE writing 200 OK so 401/403/429/502 surface honestly.
    let multi = upstream_specs.len() > 1;
    let mut connect_handles = Vec::with_capacity(upstream_specs.len());
    for (cid, url, shard_since) in upstream_specs {
        let agent = state.sse_agent.clone();
        let auth = auth_hdr.clone();
        let ip = client_ip.clone();
        connect_handles.push(thread::Builder::new().name("tj-proxy-sse-conn".into()).spawn(move || {
            let mut r = agent.get(&url).set("Accept", "text/event-stream");
            if let Some(a) = &auth {
                r = r.set("Authorization", a);
            }
            if let Some(ip) = &ip {
                r = r.set("X-Forwarded-For", ip);
            }
            if shard_since != "0" && !shard_since.is_empty() {
                r = r.set("Last-Event-ID", &shard_since);
            }
            match r.call() {
                Ok(resp) => Ok((cid, shard_since.parse::<u64>().unwrap_or(0), resp)),
                Err(ureq::Error::Status(status, resp)) => {
                    let extra = collect_response_headers(&resp);
                    let body = resp.into_string().unwrap_or_default();
                    Err((status, body, extra))
                }
                Err(ureq::Error::Transport(e)) => {
                    Err((502, json!({ "error": format!("upstream shard unreachable: {}", e.kind()) }).to_string(), Vec::new()))
                }
            }
        }));
    }

    let mut connected = Vec::with_capacity(connect_handles.len());
    let mut first_err: Option<UpstreamErr> = None;
    for h in connect_handles {
        match h.ok().and_then(|jh| jh.join().ok()) {
            Some(Ok(ok)) => connected.push(ok),
            Some(Err(e)) => {
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
            None => {
                if first_err.is_none() {
                    first_err = Some((502, json!({ "error": "failed to connect to upstream shard" }).to_string(), Vec::new()));
                }
            }
        }
    }
    if let Some((status, body, extra)) = first_err {
        drop(connected);
        let _ = req.respond(raw_response(status, "application/json", body.into_bytes(), &extra, None));
        return;
    }

    let mut shard_seqs: BTreeMap<String, u64> = BTreeMap::new();
    for (cid, init_seq, _) in &connected {
        shard_seqs.insert(cid.clone(), *init_seq);
    }

    let (tx, rx) = mpsc::sync_channel::<(String, Option<u64>, String)>(256);
    let stop = Arc::new(AtomicBool::new(false));
    let mut readers = Vec::with_capacity(connected.len());
    for (cid, _init_seq, resp) in connected {
        let tx = tx.clone();
        let stop = stop.clone();
        let shutdown = shutdown.clone();
        readers.push(thread::Builder::new().name("tj-proxy-sse".into()).spawn(move || {
            let mut reader = BufReader::new(resp.into_reader());
            let mut line = Vec::new();
            let mut block_lines: Vec<String> = Vec::new();
            let mut block_bytes: usize = 0;
            let mut event_seq: Option<u64> = None;
            while !stop.load(Ordering::Relaxed) && !shutdown.load(Ordering::Relaxed) {
                match read_bounded_line(&mut reader, &mut line, MAX_SSE_EVENT_BYTES) {
                    Ok(LineRead::Eof) => {
                        // A shard closed: signal other readers + client writer to close so client reconnects cleanly.
                        stop.store(true, Ordering::Relaxed);
                        break;
                    }
                    Ok(LineRead::TooLong) => {
                        stop.store(true, Ordering::Relaxed);
                        break;
                    }
                    Ok(LineRead::Line) => {
                        let parsed = std::str::from_utf8(&line).ok().map(|s| s.trim_end_matches(['\r', '\n']).to_string());
                        line.clear();
                        let Some(trimmed) = parsed else {
                            block_lines.clear();
                            block_bytes = 0;
                            event_seq = None;
                            continue;
                        };
                        if trimmed.is_empty() {
                            if !block_lines.is_empty() {
                                let payload = if multi {
                                    let mut out = String::with_capacity(block_bytes + 16);
                                    for bl in &block_lines {
                                        if !bl.starts_with("id:") {
                                            out.push_str(bl);
                                            out.push('\n');
                                        }
                                    }
                                    out
                                } else {
                                    let mut out = String::with_capacity(block_bytes + 1);
                                    for bl in &block_lines {
                                        out.push_str(bl);
                                        out.push('\n');
                                    }
                                    out.push('\n');
                                    out
                                };
                                block_lines.clear();
                                block_bytes = 0;
                                let seq = event_seq.take();
                                if tx.send((cid.clone(), seq, payload)).is_err() {
                                    break;
                                }
                            }
                        } else if !trimmed.starts_with(':') {
                            if let Some(idv) = trimmed.strip_prefix("id:") {
                                if let Ok(n) = idv.trim().parse::<u64>() {
                                    event_seq = Some(n);
                                }
                            } else if event_seq.is_none() {
                                if let Some(d) = trimmed.strip_prefix("data:") {
                                    if let Ok(j) = serde_json::from_str::<Json>(d.trim()) {
                                        event_seq = j.get("seq").and_then(Json::as_u64);
                                    }
                                }
                            }
                            if block_bytes + trimmed.len() + 1 > MAX_SSE_EVENT_BYTES {
                                stop.store(true, Ordering::Relaxed);
                                break;
                            }
                            block_bytes += trimmed.len() + 1;
                            block_lines.push(trimmed);
                        }
                    }
                    Err(e) if matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock) => {
                        continue;
                    }
                    Err(_) => {
                        stop.store(true, Ordering::Relaxed);
                        break;
                    }
                }
            }
        }));
    }
    drop(tx);

    let mut writer = req.into_writer();
    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nX-Accel-Buffering: no\r\nConnection: close\r\n\r\n";
    if writer.write_all(head.as_bytes()).is_err() || writer.flush().is_err() {
        stop.store(true, Ordering::Relaxed);
        drop(rx);
        for h in readers.into_iter().flatten() {
            let _ = h.join();
        }
        return;
    }
    while !shutdown.load(Ordering::Relaxed) && !stop.load(Ordering::Relaxed) {
        match rx.recv_timeout(SSE_KEEPALIVE) {
            Ok((cid, seq_opt, ev)) => {
                let to_write = if multi {
                    if let Some(s) = seq_opt {
                        shard_seqs.entry(cid).and_modify(|cur| *cur = (*cur).max(s)).or_insert(s);
                    }
                    format!("id: {}\n{ev}\n", format_vector_cursor(&shard_seqs))
                } else {
                    ev
                };
                if writer.write_all(to_write.as_bytes()).is_err() || writer.flush().is_err() {
                    break;
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                if writer.write_all(b": keepalive\n\n").is_err() || writer.flush().is_err() {
                    break;
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    stop.store(true, Ordering::Relaxed);
    drop(rx);
    for h in readers.into_iter().flatten() {
        let _ = h.join();
    }
}

fn forward_http(
    mut req: Request,
    state: &ProxyState,
    base_url: &str,
    canonical_path: &str,
    query: &str,
    shard_label: Option<&str>,
) {
    let url = if query.is_empty() {
        format!("{base_url}{canonical_path}")
    } else {
        format!("{base_url}{canonical_path}?{query}")
    };
    let mut ureq_req = state.agent.request(req.method().as_str(), &url);
    for hdr_name in ["Authorization", "Idempotency-Key", "Content-Type", "X-TinyJump-Timestamp", "X-TinyJump-Signature", "X-TinyJump-Delivery"] {
        if let Some(v) = req_header(&req, hdr_name) {
            ureq_req = ureq_req.set(hdr_name, &v);
        }
    }
    if let Some(ip) = client_ip_opt(&req, state.trust_proxy) {
        ureq_req = ureq_req.set("X-Forwarded-For", &ip);
    }

    let result = match req.method() {
        Method::Post | Method::Put | Method::Patch => match read_body(&mut req) {
            Ok(body) => ureq_req.send_bytes(&body),
            Err((status, msg)) => {
                let _ = req.respond(json_response(status, &json!({ "error": msg })));
                return;
            }
        },
        _ => ureq_req.call(),
    };

    let resp = match result {
        Ok(r) | Err(ureq::Error::Status(_, r)) => r,
        Err(ureq::Error::Transport(e)) => {
            let _ = req.respond(json_response(502, &json!({ "error": format!("upstream shard unreachable: {}", e.kind()) })));
            return;
        }
    };
    let status = resp.status();
    let content_type = resp.header("Content-Type").unwrap_or("application/octet-stream").to_string();
    let mut extra_headers = Vec::new();
    for &name in FORWARD_RESPONSE_HEADERS {
        if let Some(val) = resp.header(name) {
            extra_headers.push((name.to_string(), val.to_string()));
        }
    }
    let mut body = Vec::new();
    if resp.into_reader().take((MAX_RESPONSE_BYTES + 1) as u64).read_to_end(&mut body).is_err() {
        let _ = req.respond(json_response(502, &json!({ "error": "upstream response unreadable" })));
        return;
    }
    if body.len() > MAX_RESPONSE_BYTES {
        let _ = req.respond(json_response(502, &json!({ "error": "upstream response exceeded proxy size limit" })));
        return;
    }
    let _ = req.respond(raw_response(status, &content_type, body, &extra_headers, shard_label));
}

fn read_body(req: &mut Request) -> Result<Vec<u8>, (u16, String)> {
    let mut buf = Vec::new();
    req.as_reader()
        .take(MAX_BODY + 1)
        .read_to_end(&mut buf)
        .map_err(|e| (400, format!("cannot read request body: {e}")))?;
    if buf.len() as u64 > MAX_BODY {
        return Err((413, format!("request body exceeds {MAX_BODY} bytes")));
    }
    Ok(buf)
}

fn req_header(req: &Request, name: &str) -> Option<String> {
    req.headers()
        .iter()
        .find(|h| h.field.as_str().as_str().eq_ignore_ascii_case(name))
        .map(|h| h.value.as_str().to_string())
}

fn safe_header(k: &str, v: &str) -> Option<Header> {
    Header::from_bytes(k.as_bytes(), v.as_bytes()).ok()
}

fn json_response(status: u16, v: &Json) -> Response<std::io::Cursor<Vec<u8>>> {
    raw_response(status, "application/json", serde_json::to_vec(v).unwrap_or_default(), &[], None)
}

fn raw_response(
    status: u16,
    content_type: &str,
    body: Vec<u8>,
    extra_headers: &[(String, String)],
    shard_label: Option<&str>,
) -> Response<std::io::Cursor<Vec<u8>>> {
    let mut resp = Response::from_data(body).with_status_code(status);
    if let Some(h) = safe_header("Content-Type", content_type) {
        resp = resp.with_header(h);
    }
    for (k, v) in extra_headers {
        if let Some(h) = safe_header(k, v) {
            resp = resp.with_header(h);
        }
    }
    if let Some(label) = shard_label {
        let ascii_label = if label.is_ascii() {
            label.to_string()
        } else {
            percent_encode(label)
        };
        if let Some(h) = safe_header("X-TJ-Shard", &ascii_label) {
            resp = resp.with_header(h);
        }
    }
    resp
}

fn parse_query_pairs(query: &str) -> Result<Vec<(String, String)>, String> {
    let mut pairs = Vec::new();
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (k, v) = match pair.split_once('=') {
            Some((k, v)) => (percent_decode_query(k)?, percent_decode_query(v)?),
            None => (percent_decode_query(pair)?, String::new()),
        };
        pairs.push((k, v));
    }
    Ok(pairs)
}

fn percent_decode_query(s: &str) -> Result<String, String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() && b[i + 1].is_ascii_hexdigit() && b[i + 2].is_ascii_hexdigit() {
            if let Some(v) = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8(out).map_err(|_| "invalid UTF-8 in query parameter".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::Audit;
    use crate::auth::Automation;
    use crate::engine::Engine;
    use crate::http::{self, Front};
    use crate::identity::Identity;
    use crate::leases::Leases;
    use crate::plugins::Plugins;
    use crate::remotes::{hash_key_u64, jump_consistent_hash};

    #[test]
    fn validates_canonical_paths_and_blocks_ssrf_and_encoding_bypasses() {
        assert!(parse_canonical_path("@attacker.com/steal").is_err());
        assert!(parse_canonical_path(".attacker.com/steal").is_err());
        assert!(parse_canonical_path("/x/../_tj/inspect").is_err());
        assert!(parse_canonical_path("/_tj/%2e%2e/api").is_err());
        assert!(parse_canonical_path("/_tj//inspect").is_err());
        assert!(parse_canonical_path("/api/a%2Fb").is_err());
        assert!(parse_canonical_path("/api/a%ZZ").is_err());
        assert!(parse_canonical_path("/api/Order/%+1").is_err());
        assert_eq!(percent_decode_query("%+1").unwrap(), "% 1");
        assert!(parse_canonical_path("/api\\evil").is_err());

        // `%5Ftj` decodes to `_tj` so route matcher blocks it as 403.
        let (segs, _) = parse_canonical_path("/%5Ftj/inspect").unwrap();
        assert_eq!(segs, vec!["_tj", "inspect"]);

        // `+` stays literal in URL path segments (never turned into space).
        let (segs, canon) = parse_canonical_path("/api/Session/user+1/setUser").unwrap();
        assert_eq!(segs, vec!["api", "Session", "user+1", "setUser"]);
        assert_eq!(canon, "/api/Session/user%2B1/setUser");
    }

    #[test]
    fn composite_vector_cursor_round_trips() {
        let id_a = shard_cursor_id("https://a.example.com");
        let id_b = shard_cursor_id("https://b.example.com");
        let mut seqs = BTreeMap::new();
        seqs.insert(id_a.clone(), 5000);
        seqs.insert(id_b.clone(), 12);
        let encoded = format_vector_cursor(&seqs);
        assert!(encoded.starts_with(VECTOR_CURSOR_PREFIX));
        let parsed = parse_vector_cursor(&encoded).unwrap();
        assert_eq!(parsed.get(&id_a), Some(&5000));
        assert_eq!(parsed.get(&id_b), Some(&12));
        assert!(parse_vector_cursor("5000").is_none());
        assert!(parse_vector_cursor("tjv1:0=5000,1=12").is_none(), "positional indices are rejected");
        assert_eq!(shard_since(false, &id_a, Some(&parsed), None, "0"), "5000");
        assert_eq!(shard_since(false, "ffffffff", Some(&parsed), None, "99"), "99");
        assert_eq!(shard_since(true, "ffffffff", Some(&parsed), Some("77"), "99"), "0");
    }

    #[test]
    fn ticket_per_ip_cap_returns_429_without_evicting_live_tickets() {
        let cfg = ShardsConfig::parse(r#"{"default":{"url":"http://127.0.0.1:4701"}}"#, "shards.json", true, &[]).unwrap();
        let st = ProxyState::new(cfg, true, Vec::new(), false, false);
        let mut first = String::new();
        for i in 0..MAX_TICKETS_PER_IP {
            let r = st.reserve_ticket(Some("203.0.113.1".into())).unwrap();
            let t = r.commit(vec![("http://127.0.0.1:4701".into(), format!("u{i}"))]).unwrap();
            if i == 0 {
                first = t;
            }
        }
        let err = st.reserve_ticket(Some("203.0.113.1".into())).err().unwrap();
        assert_eq!(err.0, 429);
        assert!(st.take_ticket(&first).is_some(), "live tickets must never be evicted");
        // Dropping an uncommitted reservation immediately frees the slot for the same IP.
        let resv = st.reserve_ticket(Some("203.0.113.1".into())).unwrap();
        drop(resv);
        assert!(st.reserve_ticket(Some("203.0.113.1".into())).is_ok());
    }

    #[test]
    fn ticket_cap_rejects_before_calling_upstream_and_sse_reader_cap_and_bad_utf8_query() {
        let upstream_calls = Arc::new(AtomicUsize::new(0));
        let upstream_calls_c = upstream_calls.clone();
        let up_srv = Server::http("127.0.0.1:0").unwrap();
        let up_port = up_srv.server_addr().to_ip().unwrap().port();
        thread::spawn(move || {
            for req in up_srv.incoming_requests() {
                upstream_calls_c.fetch_add(1, Ordering::SeqCst);
                let _ = req.respond(json_response(200, &json!({ "ok": { "ticket": "u_tkt" } })));
            }
        });

        let cfg = ShardsConfig::parse(&json!({ "default": { "url": format!("http://127.0.0.1:{up_port}") } }).to_string(), "shards.json", true, &[]).unwrap();
        let state = Arc::new(ProxyState::new(cfg.clone(), true, Vec::new(), false, true));

        // 1. SSE reader capacity enforcement & drop release.
        let slot = state.reserve_sse_readers(MAX_SSE_READERS).expect("reserve full capacity");
        assert!(state.reserve_sse_readers(1).is_none(), "must reject beyond MAX_SSE_READERS");
        drop(slot);
        assert!(state.reserve_sse_readers(1).is_some(), "drop must release reader slots");

        // 2. HTTP-level ticket cap rejects 33rd request BEFORE hitting upstream.
        let server = Server::http("127.0.0.1:0").unwrap();
        let proxy_url = format!("http://127.0.0.1:{}", server.server_addr().to_ip().unwrap().port());
        let stop = Arc::new(AtomicBool::new(false));
        let stop_c = stop.clone();
        let h = thread::spawn(move || serve_on_server(server, cfg, true, Vec::new(), false, true, stop_c));
        let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(3)).build();

        for _ in 0..MAX_TICKETS_PER_IP {
            let r = agent
                .post(&format!("{proxy_url}/api/events/ticket"))
                .set("Content-Type", "application/json")
                .set("X-Forwarded-For", "198.51.100.7")
                .send_string(r#"{"objects":["Order/eu:1"]}"#)
                .unwrap();
            assert_eq!(r.status(), 200);
        }
        assert_eq!(upstream_calls.load(Ordering::SeqCst), MAX_TICKETS_PER_IP);
        let status_429 = agent
            .post(&format!("{proxy_url}/api/events/ticket"))
            .set("Content-Type", "application/json")
            .set("X-Forwarded-For", "198.51.100.7")
            .send_string(r#"{"objects":["Order/eu:1"]}"#)
            .unwrap_err()
            .into_response()
            .unwrap()
            .status();
        assert_eq!(status_429, 429);
        assert_eq!(
            upstream_calls.load(Ordering::SeqCst),
            MAX_TICKETS_PER_IP,
            "rate-limited ticket request must never contact upstream shard"
        );

        // 3. Invalid UTF-8 percent-encoded query returns 400.
        let status_400 = agent
            .get(&format!("{proxy_url}/api/events?object=Order/%FF"))
            .call()
            .unwrap_err()
            .into_response()
            .unwrap()
            .status();
        assert_eq!(status_400, 400, "invalid UTF-8 query must return 400");

        stop.store(true, Ordering::Relaxed);
        let _ = h.join();
    }

    #[test]
    fn validates_shards_json() {
        let err = ShardsConfig::parse("{}", "shards.json", true, &[]).unwrap_err();
        assert!(err.contains("default"), "{err}");

        let err = ShardsConfig::parse(
            r#"{"default":{"url":"http://example.com"}}"#,
            "shards.json",
            false,
            &[],
        )
        .unwrap_err();
        assert!(err.contains("https://"), "{err}");

        let cfg = ShardsConfig::parse(
            r#"{
              "default": { "url": "http://127.0.0.1:4701" },
              "classes": {
                "Order": {
                  "strategy": "prefix",
                  "routes": {
                    "eu:": { "url": "http://127.0.0.1:4701" },
                    "ksa:": { "url": "http://127.0.0.1:4702" }
                  }
                },
                "Session": {
                  "strategy": "hash",
                  "shards": [
                    { "url": "http://127.0.0.1:4701" },
                    { "url": "http://127.0.0.1:4702" }
                  ]
                }
              }
            }"#,
            "shards.json",
            true,
            &[],
        )
        .unwrap();
        assert_eq!(cfg.unique_shard_count(), 2);
        assert_eq!(cfg.class_names(), vec!["Order", "Session"]);
        assert_eq!(cfg.resolve("Order", "eu:1").unwrap().0, "prefix:eu:");
        assert_eq!(cfg.resolve("Order", "ksa:1").unwrap().0, "prefix:ksa:");
        assert!(cfg.resolve("Order", "us:1").is_none());
        assert_eq!(cfg.resolve("Other", "1").unwrap().0, "default");
    }

    fn spawn_shard(src: &str, name: &str) -> (String, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("tj-proxy-shard-{name}-{}", std::process::id()));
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
    }

    fn spawn_static_web() -> String {
        let server = Server::http("127.0.0.1:0").unwrap();
        let port = server.server_addr().to_ip().unwrap().port();
        thread::spawn(move || {
            for req in server.incoming_requests() {
                let _ = req.respond(Response::from_string("STATIC_WEB").with_status_code(200));
            }
        });
        format!("http://127.0.0.1:{port}")
    }

    #[test]
    fn routes_security_checks_and_multi_shard_sse_vector_cursor() {
        let src = r#"
@server @read("anyone") object Order {
  region: string = ""
  @allow("anyone") place(r: string) { this.region = r }
}
@server @read("anyone") object Session {
  user: string = ""
  @allow("anyone") setUser(u: string) { this.user = u }
}
"#;
        let (url_a, dir_a) = spawn_shard(src, "a");
        let (url_b, dir_b) = spawn_shard(src, "b");
        let web_url = spawn_static_web();
        let cfg = ShardsConfig::parse(
            &json!({
                "default": { "url": url_a },
                "web": { "url": web_url },
                "classes": {
                    "Order": {
                        "strategy": "prefix",
                        "routes": {
                            "eu:": { "url": url_a },
                            "ksa:": { "url": url_b },
                        },
                    },
                    "Session": {
                        "strategy": "hash",
                        "shards": [{ "url": url_a }, { "url": url_b }],
                    },
                },
            })
            .to_string(),
            "shards.json",
            true,
            &[],
        )
        .unwrap();

        let server = Server::http("127.0.0.1:0").unwrap();
        let proxy_port = server.server_addr().to_ip().unwrap().port();
        let proxy_url = format!("http://127.0.0.1:{proxy_port}");
        let shutdown = Arc::new(AtomicBool::new(false));
        let stop = shutdown.clone();
        let handle = thread::spawn(move || serve_on_server(server, cfg, true, Vec::new(), false, true, stop));

        let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(5)).build();
        let read_json = |r: ureq::Response| -> Json {
            serde_json::from_str(&r.into_string().unwrap()).unwrap()
        };

        // 1. /_tj/health allowed; encoded/traversal /_tj/* blocked (400/403).
        let health = read_json(agent.get(&format!("{proxy_url}/_tj/health")).call().unwrap());
        assert_eq!(health["ok"], true);
        assert_eq!(health["shards"], 3);
        assert_eq!(agent.get(&format!("{proxy_url}/_tj/inspect")).call().unwrap_err().into_response().unwrap().status(), 403);
        assert_eq!(agent.get(&format!("{proxy_url}/%5Ftj/inspect")).call().unwrap_err().into_response().unwrap().status(), 403);
        assert_eq!(agent.get(&format!("{proxy_url}/_t%6a/reload")).call().unwrap_err().into_response().unwrap().status(), 403);

        // 2. `/api/whoami` routes to `default`, NOT static `web`; `/` routes to `web`.
        let whoami = read_json(agent.get(&format!("{proxy_url}/api/whoami")).call().unwrap());
        assert!(whoami["ok"].get("id").is_some(), "whoami must hit default shard, got {whoami}");
        let index = agent.get(&format!("{proxy_url}/")).call().unwrap().into_string().unwrap();
        assert_eq!(index, "STATIC_WEB");

        // 3. Percent-encoded `/%61pi/Order/ksa:1/place` still routes to `ksa:` shard.
        let enc_resp = agent
            .post(&format!("{proxy_url}/%61pi/Order/ksa:99/place"))
            .set("Content-Type", "application/json")
            .send_string(r#"["ksa"]"#)
            .unwrap();
        assert_eq!(enc_resp.header("X-TJ-Shard"), Some("prefix:ksa:"));
        let b_99 = read_json(agent.get(&format!("{url_b}/api/Order/ksa:99")).call().unwrap());
        assert_eq!(b_99["ok"]["region"], "ksa");
        let a_99 = read_json(agent.get(&format!("{url_a}/api/Order/ksa:99")).call().unwrap());
        assert_eq!(a_99["ok"]["region"], "");

        // 4. `+` in object ID routes identically to Jump Consistent Hash on literal `user+1`.
        let expected_idx = jump_consistent_hash(hash_key_u64("user+1"), 2);
        let plus_resp = agent
            .post(&format!("{proxy_url}/api/Session/user+1/setUser"))
            .set("Content-Type", "application/json")
            .send_string(r#"["alice"]"#)
            .unwrap();
        assert_eq!(plus_resp.header("X-TJ-Shard"), Some(format!("hash:{expected_idx}").as_str()));

        // 5. Multi-shard SSE ticket + vector cursor (`tjv1:`) reconnect works without skipping lower-seq shard.
        let ticket_res = read_json(
            agent
                .post(&format!("{proxy_url}/api/events/ticket"))
                .set("Content-Type", "application/json")
                .send_string(r#"{"objects":["Order/*"]}"#)
                .unwrap(),
        );
        let ticket = ticket_res["ok"]["ticket"].as_str().unwrap().to_string();
        assert!(ticket.starts_with("tjp_"));

        let sse_url = format!("{proxy_url}/api/events?ticket={ticket}&since=0");
        let sse_handle = thread::spawn(move || {
            let resp = ureq::AgentBuilder::new().timeout_read(Duration::from_secs(3)).build().get(&sse_url).call().unwrap();
            let mut reader = BufReader::new(resp.into_reader());
            let mut seen = Vec::new();
            let mut last_id = String::new();
            let deadline = Instant::now() + Duration::from_secs(3);
            let mut line = Vec::new();
            while Instant::now() < deadline && seen.len() < 2 {
                match read_bounded_line(&mut reader, &mut line, 65536) {
                    Ok(LineRead::Eof) | Ok(LineRead::TooLong) => break,
                    Ok(LineRead::Line) => {
                        let s = String::from_utf8_lossy(&line).trim().to_string();
                        line.clear();
                        if let Some(idv) = s.strip_prefix("id:") {
                            last_id = idv.trim().to_string();
                        } else if let Some(d) = s.strip_prefix("data:") {
                            if let Ok(j) = serde_json::from_str::<Json>(d.trim()) {
                                if let Some(obj) = j["object"].as_str() {
                                    if obj == "Order/eu:1" || obj == "Order/ksa:1" {
                                        seen.push(obj.to_string());
                                    }
                                }
                            }
                        }
                    }
                    Err(_) => break,
                }
            }
            (seen, last_id)
        });

        thread::sleep(Duration::from_millis(120));
        assert_eq!(
            agent
                .post(&format!("{proxy_url}/api/Order/eu:1/place"))
                .set("Content-Type", "application/json")
                .send_string(r#"["eu"]"#)
                .unwrap()
                .header("X-TJ-Shard"),
            Some("prefix:eu:")
        );
        assert_eq!(
            agent
                .post(&format!("{proxy_url}/api/Order/ksa:1/place"))
                .set("Content-Type", "application/json")
                .send_string(r#"["ksa"]"#)
                .unwrap()
                .header("X-TJ-Shard"),
            Some("prefix:ksa:")
        );

        let (mut seen, last_id) = sse_handle.join().unwrap();
        seen.sort();
        assert_eq!(seen, vec!["Order/eu:1", "Order/ksa:1"]);
        assert!(last_id.starts_with(VECTOR_CURSOR_PREFIX), "expected composite tjv1: cursor, got {last_id:?}");

        // 6. Direct non-ticket SSE reconnect with BOTH a skewed scalar `seq=9999999999999999`
        //    AND `Last-Event-ID: tjv1:...` still delivers Shard B's low-seq event Order/ksa:2!
        let direct_url = format!("{proxy_url}/api/events?object=Order%2F*&seq=9999999999999999");
        let last_id_c = last_id.clone();
        let direct_handle = thread::spawn(move || {
            let resp = ureq::AgentBuilder::new()
                .timeout_read(Duration::from_secs(3))
                .build()
                .get(&direct_url)
                .set("Last-Event-ID", &last_id_c)
                .call()
                .unwrap();
            let mut reader = BufReader::new(resp.into_reader());
            let mut line = Vec::new();
            let deadline = Instant::now() + Duration::from_secs(3);
            while Instant::now() < deadline {
                match read_bounded_line(&mut reader, &mut line, 65536) {
                    Ok(LineRead::Line) => {
                        let s = String::from_utf8_lossy(&line).trim().to_string();
                        line.clear();
                        if let Some(d) = s.strip_prefix("data:") {
                            if d.contains("Order/ksa:2") {
                                return true;
                            }
                        }
                    }
                    Ok(_) | Err(_) => break,
                }
            }
            false
        });
        thread::sleep(Duration::from_millis(120));
        agent
            .post(&format!("{proxy_url}/api/Order/ksa:2/place"))
            .set("Content-Type", "application/json")
            .send_string(r#"["ksa"]"#)
            .unwrap();
        assert!(direct_handle.join().unwrap(), "multi-shard wildcard scalar seq must not skip Order/ksa:2");

        // 7. Authenticated ticket reconnect with skewed `seqs: [9999999999999999]` does NOT skip
        //    Order/ksa:1 or Order/ksa:2 on the lower-seq shard!
        let skewed_ticket = read_json(
            agent
                .post(&format!("{proxy_url}/api/events/ticket"))
                .set("Content-Type", "application/json")
                .send_string(r#"{"objects":["Order/*"],"seqs":[9999999999999999]}"#)
                .unwrap(),
        )["ok"]["ticket"]
            .as_str()
            .unwrap()
            .to_string();
        let skew_resp = ureq::AgentBuilder::new()
            .timeout_read(Duration::from_secs(2))
            .build()
            .get(&format!("{proxy_url}/api/events?ticket={skewed_ticket}&since=0"))
            .call()
            .unwrap();
        let mut skew_reader = BufReader::new(skew_resp.into_reader());
        let mut skew_line = Vec::new();
        let mut saw_ksa2 = false;
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && !saw_ksa2 {
            match read_bounded_line(&mut skew_reader, &mut skew_line, 65536) {
                Ok(LineRead::Line) => {
                    let s = String::from_utf8_lossy(&skew_line).trim().to_string();
                    skew_line.clear();
                    if s.starts_with("data:") && s.contains("Order/ksa:2") {
                        saw_ksa2 = true;
                    }
                }
                Ok(_) | Err(_) => break,
            }
        }
        assert!(saw_ksa2, "ticket reconnect with skewed multi-shard wildcard seq must replay Order/ksa:2");

        shutdown.store(true, Ordering::Relaxed);
        let _ = handle.join();
        let _ = std::fs::remove_dir_all(dir_a);
        let _ = std::fs::remove_dir_all(dir_b);
    }

    #[test]
    fn refuses_credentials_without_tls_and_surfaces_upstream_sse_401() {
        // 1. Upstream returning 401 on SSE surfaces as 401 (never hidden behind 200 OK).
        let unauth_srv = Server::http("127.0.0.1:0").unwrap();
        let unauth_port = unauth_srv.server_addr().to_ip().unwrap().port();
        thread::spawn(move || {
            for req in unauth_srv.incoming_requests() {
                let _ = req.respond(json_response(401, &json!({ "error": "unauthorized" })));
            }
        });
        let cfg = ShardsConfig::parse(&json!({ "default": { "url": format!("http://127.0.0.1:{unauth_port}") } }).to_string(), "shards.json", true, &[]).unwrap();
        let server = Server::http("127.0.0.1:0").unwrap();
        let proxy_url = format!("http://127.0.0.1:{}", server.server_addr().to_ip().unwrap().port());
        let stop = Arc::new(AtomicBool::new(false));
        let stop_c = stop.clone();
        let h = thread::spawn(move || serve_on_server(server, cfg, true, Vec::new(), false, false, stop_c));

        let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(3)).build();
        let status = agent.get(&format!("{proxy_url}/api/events?object=Order%2F*")).call().unwrap_err().into_response().unwrap().status();
        assert_eq!(status, 401, "upstream SSE 401 must propagate honestly");
        stop.store(true, Ordering::Relaxed);
        let _ = h.join();

        // 2. Non-loopback proxy without TJ_TLS_TERMINATED=1 refuses Authorization header (403).
        let cfg2 = ShardsConfig::parse(&json!({ "default": { "url": format!("http://127.0.0.1:{unauth_port}") } }).to_string(), "shards.json", true, &[]).unwrap();
        let server2 = Server::http("127.0.0.1:0").unwrap();
        let proxy_url2 = format!("http://127.0.0.1:{}", server2.server_addr().to_ip().unwrap().port());
        let stop2 = Arc::new(AtomicBool::new(false));
        let stop2_c = stop2.clone();
        let h2 = thread::spawn(move || serve_on_server(server2, cfg2, true, Vec::new(), true, false, stop2_c));
        let status2 = agent
            .get(&format!("{proxy_url2}/api/whoami"))
            .set("Authorization", "Bearer secret")
            .call()
            .unwrap_err()
            .into_response()
            .unwrap()
            .status();
        assert_eq!(status2, 403);
        let status_wh = agent
            .post(&format!("{proxy_url2}/webhooks/stripe"))
            .set("Content-Type", "application/json")
            .send_string("{}")
            .unwrap_err()
            .into_response()
            .unwrap()
            .status();
        assert_eq!(status_wh, 403, "plain-HTTP /webhooks/* must be refused when credentials_need_tls");
        let status_ticket = agent
            .get(&format!("{proxy_url2}/api/events?ticket=abc"))
            .call()
            .unwrap_err()
            .into_response()
            .unwrap()
            .status();
        assert_eq!(status_ticket, 403, "plain-HTTP ?ticket= must be refused when credentials_need_tls");
        stop2.store(true, Ordering::Relaxed);
        let _ = h2.join();
    }
}
