//! The JSON boundary shared by hosts written in other languages (WASM/JavaScript,
//! JNI/Java, Swift). Each call returns a status code and a JSON payload.

use crate::runtime::{Options, Runtime};
use crate::ui::layout::Measure;
#[cfg(feature = "compiler")]
use crate::compile;
use crate::{Input, Store};
use serde_json::{json, Value as Json};

/// The payload is the outputs array.
pub const OK: i32 = 0;
/// The payload lists compile errors, or is `{ message }` for a bad input.
pub const INVALID: i32 = 1;
/// The payload is `{ message, trace }`.
pub const BOOT_FAILED: i32 = 2;
/// Alias for [`BOOT_FAILED`]: runtime error during function evaluation (`{ message, trace }`).
pub const RUNTIME_ERR: i32 = BOOT_FAILED;

#[derive(Default)]
pub struct JsonHost {
    runtime: Option<Runtime>,
}

impl JsonHost {
    /// Compiles (or decodes precompiled `//# tjb:1:...` bytecode) and boots `src`,
    /// replacing any running app. Native hosts pass a `measure` for layout.
    pub fn boot(&mut self, src: &str, store: Box<dyn Store>, measure: Option<Box<dyn Measure>>, now: f64, seed: u64, render: bool) -> (i32, String) {
        let program = if let Some(decoded) = crate::vm::program::Program::from_bundle(src) {
            match decoded {
                Ok(p) => p,
                Err(msg) => {
                    return (
                        INVALID,
                        Json::Array(vec![json!({ "message": msg, "hint": "rebuild the .tjb bundle with `tj build`", "line": 1, "col": 1, "text": format!("error: {msg}") })]).to_string(),
                    );
                }
            }
        } else {
            #[cfg(feature = "compiler")]
            {
                match compile(src) {
                    Ok(p) => p,
                    Err(errs) => {
                        let list: Vec<Json> = errs
                            .iter()
                            .map(|d| {
                                let (line, col) = crate::syntax::line_col(src, d.span.start as usize);
                                json!({ "message": d.message, "hint": d.hint, "line": line, "col": col, "text": d.render("app.tj", src) })
                            })
                            .collect();
                        return (INVALID, Json::Array(list).to_string());
                    }
                }
            }
            #[cfg(not(feature = "compiler"))]
            {
                let msg = "this AOT-only runtime boots precompiled .tjb bundles (`tj build`), not raw .tj source";
                let hint = "compile the app with `tj build` or rebuild the host with the `compiler` feature enabled";
                return (
                    INVALID,
                    Json::Array(vec![json!({ "message": msg, "hint": hint, "line": 1, "col": 1, "text": format!("error: {msg}\nhint: {hint}") })]).to_string(),
                );
            }
        };
        // Foreign-language hosts are devices: `@server` objects are replicas.
        match Runtime::boot(program, store, Options { render, ..Options::new(now, seed) }) {
            Ok((mut rt, outputs)) => {
                if let Some(m) = measure {
                    rt.set_measure(m);
                }
                self.runtime = Some(rt);
                (OK, to_json(&outputs))
            }
            Err(e) => (BOOT_FAILED, json!({ "message": e.message, "trace": e.trace }).to_string()),
        }
    }

    /// Compiles (or decodes precompiled `//# tjb:1:...` bytecode) and boots `src` in
    /// stateless mode (in-memory store, no rendering, zero host storage calls).
    pub fn boot_stateless(&mut self, src: &str, now: f64, seed: u64) -> (i32, String) {
        self.boot(src, Box::new(crate::runtime::store::NullStore), None, now, seed, false)
    }

    /// Synchronously invokes a top-level user function by name with a JSON array of
    /// arguments. Empty/whitespace `args_json` is treated as `[]`.
    pub fn call_fn(&mut self, now: f64, name: &str, args_json: &str) -> (i32, String) {
        let args: Vec<Json> = if args_json.trim().is_empty() {
            Vec::new()
        } else {
            match serde_json::from_str::<Json>(args_json) {
                Ok(Json::Array(a)) => a,
                Ok(_) => return (INVALID, json!({ "message": "bad args: expected a JSON array" }).to_string()),
                Err(e) => return (INVALID, json!({ "message": format!("bad args: {e}") }).to_string()),
            }
        };
        match self.runtime.as_mut() {
            Some(rt) => match rt.call_fn(now, name, &args) {
                Ok(val) => (OK, to_json(&val)),
                Err(e) => (RUNTIME_ERR, json!({ "message": e.message, "trace": e.trace }).to_string()),
            },
            None => (INVALID, json!({ "message": "not booted" }).to_string()),
        }
    }

    /// Handles one JSON-encoded [`Input`].
    pub fn handle(&mut self, now: f64, input: &str) -> (i32, String) {
        let input: Input = match serde_json::from_str(input) {
            Ok(i) => i,
            Err(e) => return (INVALID, json!({ "message": format!("bad input: {e}") }).to_string()),
        };
        match self.runtime.as_mut() {
            Some(rt) => (OK, to_json(&rt.handle(now, input))),
            None => (INVALID, json!({ "message": "not booted" }).to_string()),
        }
    }
}

/// Parses the JSON array of keys a host store returns; anything else means no keys.
pub fn parse_keys(json: &str) -> Vec<String> {
    serde_json::from_str(json).unwrap_or_default()
}

fn to_json<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_string(v).expect("protocol types serialize")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MemStore;

    #[test]
    fn boots_handles_and_reports_errors() {
        let mut h = JsonHost::default();
        assert_eq!(h.handle(0.0, r#"{"type":"tick"}"#).0, INVALID, "not booted yet");
        let (code, body) = h.boot("function f() { return x }", Box::new(MemStore::default()), None, 0.0, 1, false);
        assert_eq!(code, INVALID);
        assert!(body.contains("unknown name 'x'"));
        let (code, _) = h.boot("object A { n = 0\n inc() { this.n += 1; return this.n } }", Box::new(MemStore::default()), None, 0.0, 1, false);
        assert_eq!(code, OK);
        let (code, body) = h.handle(1.0, r#"{"type":"call","object":"A/a","method":"inc","reply":7}"#);
        assert_eq!(code, OK);
        assert!(body.contains(r#""reply":7,"ok":1"#), "{body}");
        assert_eq!(h.handle(1.0, "nope").0, INVALID);
    }

    #[test]
    fn stateless_eval_runs_source_and_aot_bytecode_and_rejects_bad_calls() {
        let src = r#"
const answer = 42
function sum(a: number, b: number): number { return a + b }
function noop(): number { return answer }
function boom() { throw new Error("kaboom") }
async function slow(): Promise<number> { return await fetch("https://example.com") }
"#;
        let mut h = JsonHost::default();
        assert_eq!(h.call_fn(0.0, "sum", "[1,2]").0, INVALID, "not booted yet");

        let (code, _) = h.boot_stateless(src, 100.0, 7);
        assert_eq!(code, OK);
        assert_eq!(h.call_fn(101.0, "sum", "[19, 23]"), (OK, "42".into()));
        assert_eq!(h.call_fn(102.0, "noop", ""), (OK, "42".into()));
        assert_eq!(h.call_fn(103.0, "sum", "not-json").0, INVALID);
        assert_eq!(h.call_fn(103.0, "missing", "[]").0, RUNTIME_ERR);
        assert_eq!(h.call_fn(103.0, "answer", "[]").0, RUNTIME_ERR);
        assert_eq!(h.call_fn(103.0, "__arr_map", "[]").0, RUNTIME_ERR);

        let (code, body) = h.call_fn(104.0, "boom", "[]");
        assert_eq!(code, RUNTIME_ERR);
        assert!(body.contains("kaboom"), "{body}");

        let (code, body) = h.call_fn(105.0, "slow", "[]");
        assert_eq!(code, RUNTIME_ERR);
        assert!(body.contains("await"), "{body}");

        let deep = format!("{}{}", "[".repeat(70), "]".repeat(70));
        let (code, body) = h.call_fn(106.0, "sum", &deep);
        assert_eq!(code, RUNTIME_ERR);
        assert!(body.contains("nested more than"), "{body}");

        // Works identically with AOT precompiled `//# tjb:1:...` bundles.
        let program = crate::compile(src).unwrap();
        let bundle = crate::vm::bytecode::bundle_from_bytes(&program.to_bytes().unwrap());
        let mut aot = JsonHost::default();
        assert_eq!(aot.boot_stateless(&bundle, 200.0, 9).0, OK);
        assert_eq!(aot.call_fn(201.0, "sum", "[4, 5]"), (OK, "9".into()));
    }
}
