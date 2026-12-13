//! `tj messages`: the messages of a running server whose method failed, to send again or drop
//! (docs/host-protocol.md, "Failed messages").

use serde_json::{json, Value as Json};

pub fn run(args: &[String]) -> Result<(), String> {
    let usage = "usage: tj messages [send|drop <id>|<Class.method>|all] [--target <url>]";
    let (act, rest) = match args {
        [a, which, rest @ ..] if (a == "send" || a == "drop") && !which.starts_with("--") => (Some((a, which)), rest),
        rest => (None, rest),
    };
    let target = match rest {
        [] => "http://127.0.0.1:4700",
        [flag, url] if flag == "--target" => url.as_str(),
        _ => return Err(usage.into()),
    };
    let url = format!("{}/_tj/messages", target.trim_end_matches('/'));
    match act {
        Some((action, which)) => {
            let ok = crate::auth::ask(ureq::post(&url), Some(json!({ "action": action, "which": which })))?;
            let (what, n) = if action == "send" { ("sent again", &ok["sent"]) } else { ("dropped", &ok["dropped"]) };
            println!("{n} {what}");
        }
        None => print!("{}", report(&crate::auth::ask(ureq::get(&url), None)?, crate::engine::now_ms())),
    }
    Ok(())
}

fn report(list: &Json, now: f64) -> String {
    let messages = list["messages"].as_array().map(Vec::as_slice).unwrap_or_default();
    let unreadable: Vec<&str> = list["unreadable"].as_array().into_iter().flatten().filter_map(Json::as_str).collect();
    let mut out = String::new();
    if !unreadable.is_empty() {
        out.push_str(&format!("cannot be read: {}\n    restore them from a backup, or: tj messages drop <id>\n", unreadable.join(", ")));
    }
    if messages.is_empty() {
        return if out.is_empty() { "no failed messages\n".into() } else { out };
    }
    for m in messages {
        let s = |k: &str| m[k].as_str().unwrap_or_default();
        let minutes = ((now - m["at"].as_f64().unwrap_or(now)) / 60_000.0).max(0.0) as u64;
        let partly = if m["partly"] == true { "  (failed part way: what it saved before stays)" } else { "" };
        out.push_str(&format!("{}  {}.{}  from {}  {minutes} min ago{partly}\n    {}\n", s("id"), s("to"), s("method"), s("from"), s("error")));
    }
    let total = list["total"].as_u64().unwrap_or(0);
    if total > messages.len() as u64 {
        out.push_str(&format!("the latest {} of {total}\n", messages.len()));
    }
    out.push_str("fix the cause, then: tj messages send <id>|<Class.method>|all\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_report_names_each_message_and_what_to_do() {
        assert_eq!(report(&json!({ "total": 0, "messages": [] }), 0.0), "no failed messages\n");
        let text = report(&json!({ "total": 0, "messages": [], "unreadable": ["6"] }), 0.0);
        assert!(text.starts_with("cannot be read: 6\n") && text.contains("tj messages drop"), "{text}");
        let m = json!({ "id": "7", "from": "Ask/a1", "to": "Job/j1", "method": "answered", "error": "boom", "at": 60_000.0, "partly": true });
        let text = report(&json!({ "total": 3, "messages": [m] }), 180_000.0);
        assert!(text.starts_with("7  Job/j1.answered  from Ask/a1  2 min ago  (failed part way") && text.contains("boom\nthe latest 1 of 3\n") && text.contains("tj messages send"), "{text}");
    }
}
