//! Stateless edge shard router (`tj proxy <shards.json>`).
//!
//! Routes `/api/{Class}/{id}` and `/api/{Class}/{id}/{method}` requests to the owning
//! `tj serve` shard using the same prefix and Jump Consistent Hash rules as `remotes.json`.
//! Merges multi-shard `/api/events` SSE streams (including `POST /api/events/ticket`) into
//! a single client event stream. Operational `/_tj/*` endpoints (other than `/_tj/health`)
//! are refused (`403`) so operators always connect to a specific shard directly.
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
use crate::remotes::{dedup_targets, parse_target, percent_encode, strict_agent, RemoteTarget, ShardRule};
use serde_json::{json, Value as Json};
use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use tiny_http::{Header, Method, Request, Response, Server};

const MAX_BODY: u64 = 1 << 20;
const MAX_CONNECTIONS: usize = 512;
const UPSTREAM_TIMEOUT: Duration = Duration::from_secs(60);
const SSE_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const SSE_READ_TIMEOUT: Duration = if cfg!(test) { Duration::from_millis(250) } else { Duration::from_secs(2) };
const SSE_KEEPALIVE: Duration = Duration::from_secs(15);
const MAX_SSE_EVENT_BYTES: usize = 1 << 20;
const TICKET_LIFETIME: Duration = Duration::from_secs(60);
const MAX_TICKETS: usize = 1000;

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
    /// `(upstream_base_url, upstream_ticket)` pairs issued for one client SSE subscription.
    shards: Vec<(String, String)>,
}

struct ProxyState {
    config: ShardsConfig,
    agent: ureq::Agent,
    private_fetch: bool,
    fetch_allow: Arc<Vec<String>>,
    tickets: Mutex<HashMap<String, ProxyTicket>>,
    active: AtomicUsize,
}

impl ProxyState {
    fn new(config: ShardsConfig, private_fetch: bool, fetch_allow: Vec<String>) -> ProxyState {
        let allow = Arc::new(fetch_allow);
        let agent = strict_agent(UPSTREAM_TIMEOUT, private_fetch, allow.clone());
        ProxyState {
            config,
            agent,
            private_fetch,
            fetch_allow: allow,
            tickets: Mutex::default(),
            active: AtomicUsize::new(0),
        }
    }

    fn store_ticket(&self, shards: Vec<(String, String)>) -> Result<String, String> {
        let id = format!("tjp_{}", hex(&random::<16>()?));
        let now = Instant::now();
        let mut map = self.tickets.lock().map_err(|_| "ticket store unavailable".to_string())?;
        map.retain(|_, t| t.expires > now);
        if map.len() >= MAX_TICKETS {
            if let Some(oldest) = map.iter().min_by_key(|(_, t)| t.expires).map(|(k, _)| k.clone()) {
                map.remove(&oldest);
            }
        }
        map.insert(id.clone(), ProxyTicket { expires: now + TICKET_LIFETIME, shards });
        Ok(id)
    }

    fn take_ticket(&self, id: &str) -> Option<Vec<(String, String)>> {
        let now = Instant::now();
        let mut map = self.tickets.lock().ok()?;
        map.retain(|_, t| t.expires > now);
        map.remove(id).map(|t| t.shards)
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
    let config = ShardsConfig::load(Path::new(&path), private_fetch, &fetch_allow)?;
    eprintln!(
        "tj proxy listening on http://{host}:{port} ({} shard(s), classes: [{}])",
        config.unique_shard_count(),
        config.class_names().join(", ")
    );
    serve(config, &host, port, private_fetch, fetch_allow)
}

pub fn serve(config: ShardsConfig, host: &str, port: u16, private_fetch: bool, fetch_allow: Vec<String>) -> Result<(), String> {
    let addr = format!("{host}:{port}");
    let server = Server::http(&addr).map_err(|e| format!("cannot listen on {addr}: {e}"))?;
    serve_on_server(server, config, private_fetch, fetch_allow, Arc::new(AtomicBool::new(false)));
    Ok(())
}

fn serve_on_server(
    server: Server,
    config: ShardsConfig,
    private_fetch: bool,
    fetch_allow: Vec<String>,
    shutdown: Arc<AtomicBool>,
) {
    let state = Arc::new(ProxyState::new(config, private_fetch, fetch_allow));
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
        let st = state.clone();
        let stop = shutdown.clone();
        let spawned = thread::Builder::new().name("tj-proxy-conn".into()).spawn(move || {
            handle_request(req, &st, &stop);
            st.active.fetch_sub(1, Ordering::Relaxed);
        });
        if spawned.is_err() {
            state.active.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

fn handle_request(req: Request, state: &ProxyState, shutdown: &Arc<AtomicBool>) {
    let full_url = req.url().to_string();
    let (raw_path, query) = match full_url.split_once('?') {
        Some((p, q)) => (p, q),
        None => (full_url.as_str(), ""),
    };
    let segs: Vec<&str> = raw_path.split('/').filter(|s| !s.is_empty()).collect();
    let method = req.method().clone();

    // 1. Operational endpoints: only `/_tj/health` is public on the edge router.
    if segs.first() == Some(&"_tj") {
        if method == Method::Get && segs.as_slice() == ["_tj", "health"] {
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
    if method == Method::Post && segs.as_slice() == ["api", "events", "ticket"] {
        handle_ticket(req, state);
        return;
    }

    // 3. Multi-shard SSE stream multiplexing.
    if method == Method::Get && segs.as_slice() == ["api", "events"] {
        handle_events(req, query, state, shutdown);
        return;
    }

    // 4. Sharded object API calls & reads.
    if segs.first() == Some(&"api") {
        if segs.len() == 3 && method == Method::Get {
            let class = percent_decode_simple(segs[1]);
            let id = percent_decode_simple(segs[2]);
            let Some((label, target)) = state.config.resolve(&class, &id) else {
                let _ = req.respond(json_response(404, &json!({ "error": format!("no shard route configured for {class}/{id}") })));
                return;
            };
            forward_http(req, &state.agent, &target.url, raw_path, query, Some(&label));
            return;
        }
        if segs.len() == 4 && method == Method::Post {
            let class = percent_decode_simple(segs[1]);
            let id = percent_decode_simple(segs[2]);
            let Some((label, target)) = state.config.resolve(&class, &id) else {
                let _ = req.respond(json_response(404, &json!({ "error": format!("no shard route configured for {class}/{id}") })));
                return;
            };
            forward_http(req, &state.agent, &target.url, raw_path, query, Some(&label));
            return;
        }
    }

    // 5. Fallback (whoami, webhooks, static web assets) -> `web` or `default`.
    let target = state.config.web.as_ref().unwrap_or(&state.config.default);
    forward_http(req, &state.agent, &target.url, raw_path, query, None);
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
    let mut by_shard: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for item in arr {
        let Some(obj) = item.as_str() else {
            let _ = req.respond(json_response(400, &json!({ "error": "objects entries must be strings" })));
            return;
        };
        let targets = state.config.targets_for_subscription(obj);
        if targets.is_empty() {
            let _ = req.respond(json_response(404, &json!({ "error": format!("no shard route configured for {obj}") })));
            return;
        }
        for t in targets {
            let list = by_shard.entry(t.url.clone()).or_default();
            if !list.iter().any(|x| x == obj) {
                list.push(obj.to_string());
            }
        }
    }
    let auth_hdr = req_header(&req, "Authorization");
    let mut upstream_tickets = Vec::with_capacity(by_shard.len());
    for (url, objects) in by_shard {
        let mut r = state
            .agent
            .post(&format!("{url}/api/events/ticket"))
            .set("Content-Type", "application/json");
        if let Some(auth) = &auth_hdr {
            r = r.set("Authorization", auth);
        }
        let payload = json!({ "objects": objects }).to_string();
        let resp = match r.send_string(&payload) {
            Ok(resp) | Err(ureq::Error::Status(_, resp)) => resp,
            Err(ureq::Error::Transport(e)) => {
                let _ = req.respond(json_response(502, &json!({ "error": format!("upstream shard unreachable: {}", e.kind()) })));
                return;
            }
        };
        let status = resp.status();
        let text = resp.into_string().unwrap_or_default();
        if !(200..300).contains(&status) {
            let _ = req.respond(raw_response(status, "application/json", text.into_bytes(), None));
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
    match state.store_ticket(upstream_tickets) {
        Ok(id) => {
            let _ = req.respond(json_response(200, &json!({ "ok": { "ticket": id } })));
        }
        Err(e) => {
            let _ = req.respond(json_response(500, &json!({ "error": e })));
        }
    }
}

fn handle_events(req: Request, query: &str, state: &ProxyState, shutdown: &Arc<AtomicBool>) {
    let pairs = parse_query_pairs(query);
    let since = pairs.iter().find(|(k, _)| k == "since").map(|(_, v)| v.as_str()).unwrap_or("0");
    let ticket_param = pairs.iter().find(|(k, _)| k == "ticket").map(|(_, v)| v.as_str());
    let last_event_id = req_header(&req, "Last-Event-ID");
    let auth_hdr = req_header(&req, "Authorization");

    let upstream_urls: Vec<String> = if let Some(tid) = ticket_param {
        let Some(entries) = state.take_ticket(tid) else {
            let _ = req.respond(json_response(401, &json!({ "error": "invalid or expired event ticket" })));
            return;
        };
        entries
            .into_iter()
            .map(|(url, t)| format!("{url}/api/events?ticket={}&since={}", percent_encode(&t), percent_encode(since)))
            .collect()
    } else {
        let mut objects = Vec::new();
        let mut seqs = Vec::new();
        for (k, v) in &pairs {
            if k == "object" {
                objects.push(v.clone());
            } else if k == "seq" {
                seqs.push(v.clone());
            }
        }
        if objects.is_empty() {
            let _ = req.respond(json_response(400, &json!({ "error": "missing object= or ticket= parameter" })));
            return;
        }
        let use_seqs = seqs.len() == objects.len();
        let mut by_shard: BTreeMap<String, Vec<(String, Option<String>)>> = BTreeMap::new();
        for (idx, obj) in objects.iter().enumerate() {
            let targets = state.config.targets_for_subscription(obj);
            if targets.is_empty() {
                let _ = req.respond(json_response(404, &json!({ "error": format!("no shard route configured for {obj}") })));
                return;
            }
            let seq = if use_seqs { Some(seqs[idx].clone()) } else { None };
            for t in targets {
                by_shard.entry(t.url.clone()).or_default().push((obj.clone(), seq.clone()));
            }
        }
        by_shard
            .into_iter()
            .map(|(url, objs)| {
                let mut qs = String::new();
                for (o, s) in &objs {
                    if !qs.is_empty() {
                        qs.push('&');
                    }
                    qs.push_str("object=");
                    qs.push_str(&percent_encode(o));
                    if let Some(sv) = s {
                        qs.push_str("&seq=");
                        qs.push_str(&percent_encode(sv));
                    }
                }
                qs.push_str("&since=");
                qs.push_str(&percent_encode(since));
                format!("{url}/api/events?{qs}")
            })
            .collect()
    };

    let (tx, rx) = mpsc::sync_channel::<String>(256);
    let stop = Arc::new(AtomicBool::new(false));
    let mut readers = Vec::with_capacity(upstream_urls.len());
    for url in upstream_urls {
        let tx = tx.clone();
        let stop = stop.clone();
        let shutdown = shutdown.clone();
        let auth = auth_hdr.clone();
        let lei = last_event_id.clone();
        let private_fetch = state.private_fetch;
        let allow = state.fetch_allow.clone();
        readers.push(thread::Builder::new().name("tj-proxy-sse".into()).spawn(move || {
            let mut b = ureq::AgentBuilder::new()
                .timeout_connect(SSE_CONNECT_TIMEOUT)
                .timeout_read(SSE_READ_TIMEOUT)
                .redirects(0);
            if !private_fetch || !allow.is_empty() {
                let allow_c = allow.clone();
                b = b.resolver(move |netloc: &str| {
                    if !allow_c.is_empty() && !crate::engine::netloc_allowed(netloc, &allow_c) {
                        return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "host blocked by TJ_FETCH_ALLOW"));
                    }
                    if !private_fetch {
                        crate::engine::public_only(netloc)
                    } else {
                        use std::net::ToSocketAddrs;
                        Ok(netloc.to_socket_addrs()?.collect())
                    }
                });
            }
            let agent = b.build();
            let mut r = agent.get(&url).set("Accept", "text/event-stream");
            if let Some(a) = &auth {
                r = r.set("Authorization", a);
            }
            if let Some(id) = &lei {
                r = r.set("Last-Event-ID", id);
            }
            let Ok(resp) = r.call() else { return };
            let mut reader = BufReader::new(resp.into_reader());
            let mut block = String::new();
            let mut line = Vec::new();
            while !stop.load(Ordering::Relaxed) && !shutdown.load(Ordering::Relaxed) {
                line.clear();
                match reader.read_until(b'\n', &mut line) {
                    Ok(0) => break,
                    Ok(_) => {
                        if block.len() + line.len() > MAX_SSE_EVENT_BYTES {
                            break;
                        }
                        let Ok(s) = std::str::from_utf8(&line) else {
                            block.clear();
                            continue;
                        };
                        let trimmed = s.trim_end_matches(['\r', '\n']);
                        if trimmed.is_empty() {
                            if !block.is_empty() && !block.starts_with(':') {
                                block.push('\n');
                                if tx.send(std::mem::take(&mut block)).is_err() {
                                    break;
                                }
                            } else {
                                block.clear();
                            }
                        } else if !trimmed.starts_with(':') {
                            block.push_str(trimmed);
                            block.push('\n');
                        }
                    }
                    Err(e) if matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock) => continue,
                    Err(_) => break,
                }
            }
        }));
    }
    drop(tx);

    let mut writer = req.into_writer();
    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nX-Accel-Buffering: no\r\nConnection: close\r\n\r\n";
    if writer.write_all(head.as_bytes()).is_err() || writer.flush().is_err() {
        stop.store(true, Ordering::Relaxed);
        return;
    }
    while !shutdown.load(Ordering::Relaxed) {
        match rx.recv_timeout(SSE_KEEPALIVE) {
            Ok(ev) => {
                if writer.write_all(ev.as_bytes()).is_err() || writer.flush().is_err() {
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

fn forward_http(mut req: Request, agent: &ureq::Agent, base_url: &str, raw_path: &str, query: &str, shard_label: Option<&str>) {
    let url = if query.is_empty() {
        format!("{base_url}{raw_path}")
    } else {
        format!("{base_url}{raw_path}?{query}")
    };
    let mut ureq_req = agent.request(req.method().as_str(), &url);
    for hdr_name in ["Authorization", "Idempotency-Key", "Content-Type", "X-TinyJump-Timestamp", "X-TinyJump-Signature", "X-TinyJump-Delivery"] {
        if let Some(v) = req_header(&req, hdr_name) {
            ureq_req = ureq_req.set(hdr_name, &v);
        }
    }
    let forwarded = req
        .remote_addr()
        .map(|a| a.ip().to_string())
        .or_else(|| req_header(&req, "X-Forwarded-For"));
    if let Some(ip) = forwarded {
        let combined = match req_header(&req, "X-Forwarded-For") {
            Some(prev) => format!("{prev}, {ip}"),
            None => ip,
        };
        ureq_req = ureq_req.set("X-Forwarded-For", &combined);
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
    let mut body = Vec::new();
    let _ = resp.into_reader().take(MAX_BODY * 4).read_to_end(&mut body);
    let _ = req.respond(raw_response(status, &content_type, body, shard_label));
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

fn header(k: &str, v: &str) -> Header {
    Header::from_bytes(k.as_bytes(), v.as_bytes()).expect("valid HTTP header")
}

fn json_response(status: u16, v: &Json) -> Response<std::io::Cursor<Vec<u8>>> {
    raw_response(status, "application/json", serde_json::to_vec(v).unwrap_or_default(), None)
}

fn raw_response(status: u16, content_type: &str, body: Vec<u8>, shard_label: Option<&str>) -> Response<std::io::Cursor<Vec<u8>>> {
    let mut resp = Response::from_data(body)
        .with_status_code(status)
        .with_header(header("Content-Type", content_type));
    if let Some(label) = shard_label {
        resp = resp.with_header(header("X-TJ-Shard", label));
    }
    resp
}

fn parse_query_pairs(query: &str) -> Vec<(String, String)> {
    query
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|pair| match pair.split_once('=') {
            Some((k, v)) => (percent_decode_simple(k), percent_decode_simple(v)),
            None => (percent_decode_simple(pair), String::new()),
        })
        .collect()
}

fn percent_decode_simple(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Some(v) = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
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

    #[test]
    fn routes_prefix_hash_health_and_merges_multi_shard_sse() {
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
        let cfg = ShardsConfig::parse(
            &json!({
                "default": { "url": url_a },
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
        let handle = thread::spawn(move || serve_on_server(server, cfg, true, Vec::new(), stop));

        let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(5)).build();

        let read_json = |r: ureq::Response| -> Json {
            serde_json::from_str(&r.into_string().unwrap()).unwrap()
        };

        // /_tj/health allowed; /_tj/inspect blocked (403).
        let health = read_json(agent.get(&format!("{proxy_url}/_tj/health")).call().unwrap());
        assert_eq!(health["ok"], true);
        assert_eq!(health["shards"], 2);
        let inspect_status = agent.get(&format!("{proxy_url}/_tj/inspect")).call().unwrap_err().into_response().unwrap().status();
        assert_eq!(inspect_status, 403);

        // Multi-shard ticket + SSE stream receives live changes from BOTH shards.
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
            let deadline = Instant::now() + Duration::from_secs(3);
            let mut line = String::new();
            while Instant::now() < deadline && seen.len() < 2 {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) => break,
                    Ok(_) => {
                        if let Some(d) = line.strip_prefix("data:") {
                            if let Ok(j) = serde_json::from_str::<Json>(d.trim()) {
                                if let Some(obj) = j["object"].as_str() {
                                    seen.push(obj.to_string());
                                }
                            }
                        }
                    }
                    Err(_) => break,
                }
            }
            seen
        });

        thread::sleep(Duration::from_millis(120));

        // Write EU order via proxy -> shard A; KSA order via proxy -> shard B.
        let eu_resp = agent
            .post(&format!("{proxy_url}/api/Order/eu:1/place"))
            .set("Content-Type", "application/json")
            .send_string(r#"["eu"]"#)
            .unwrap();
        assert_eq!(eu_resp.header("X-TJ-Shard"), Some("prefix:eu:"));

        let ksa_resp = agent
            .post(&format!("{proxy_url}/api/Order/ksa:1/place"))
            .set("Content-Type", "application/json")
            .send_string(r#"["ksa"]"#)
            .unwrap();
        assert_eq!(ksa_resp.header("X-TJ-Shard"), Some("prefix:ksa:"));

        // Verify physical shard isolation: shard A has eu:1, shard B has ksa:1.
        let a_eu = read_json(agent.get(&format!("{url_a}/api/Order/eu:1")).call().unwrap());
        assert_eq!(a_eu["ok"]["region"], "eu");
        let b_ksa = read_json(agent.get(&format!("{url_b}/api/Order/ksa:1")).call().unwrap());
        assert_eq!(b_ksa["ok"]["region"], "ksa");
        let a_ksa = read_json(agent.get(&format!("{url_a}/api/Order/ksa:1")).call().unwrap());
        assert_eq!(a_ksa["ok"]["region"], "", "shard A must not hold shard B's order");

        // Hash routing returns consistent hash:<idx> header.
        let s1 = agent
            .post(&format!("{proxy_url}/api/Session/u1/setUser"))
            .set("Content-Type", "application/json")
            .send_string(r#"["ana"]"#)
            .unwrap();
        let shard_hdr = s1.header("X-TJ-Shard").unwrap().to_string();
        assert!(shard_hdr.starts_with("hash:"), "{shard_hdr}");

        let mut seen = sse_handle.join().unwrap();
        seen.sort();
        assert_eq!(seen, vec!["Order/eu:1", "Order/ksa:1"]);

        shutdown.store(true, Ordering::Relaxed);
        let _ = handle.join();
        let _ = std::fs::remove_dir_all(dir_a);
        let _ = std::fs::remove_dir_all(dir_b);
    }
}
