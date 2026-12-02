// SPDX-License-Identifier: GPL-3.0-or-later
//! `ldbpeek <copy of an extension's storage dir>` — lists every key with the size of its value.
//! `ldbpeek <dir> <key>` — prints that entry's top-level JSON fields (never the values).
//!
//! Works on a copy: a running browser holds a LOCK on its own database.

use std::path::Path;

use rusty_leveldb::{LdbIterator, Options, DB};
use serde_json::Value;

/// The JSON's structure with every string reduced to its length and first characters.
fn shape(value: &Value, depth: usize) -> String {
    let pad = "  ".repeat(depth);
    match value {
        Value::Object(map) => {
            let fields: Vec<String> = map.iter().map(|(k, v)| format!("\n{pad}  {k}: {}", shape(v, depth + 1))).collect();
            format!("object{{{}}}", fields.join(""))
        }
        Value::Array(a) => format!("array[{}] of {}", a.len(), a.first().map(|v| shape(v, depth + 1)).unwrap_or_else(|| "-".into())),
        Value::String(s) => format!("string[{}] {}…", s.len(), &s[..s.len().min(6)]),
        other => other.to_string(),
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let dir = args.next().unwrap_or_else(|| {
        eprintln!("usage: ldbpeek <dir> [key]");
        std::process::exit(2)
    });
    let want = args.next();
    let shape_only = args.any(|a| a == "--shape");

    let opts = Options { create_if_missing: false, ..Options::default() };
    let mut db = DB::open(Path::new(&dir), opts)?;
    let mut it = db.new_iter()?;
    it.seek_to_first();
    let mut n = 0usize;
    while let Some((k, v)) = it.next() {
        n += 1;
        match &want {
            None => println!("{:>7} B  {}", v.len(), String::from_utf8_lossy(&k)),
            Some(w) if k == w.as_bytes() => {
                println!("{w}: {} bytes", v.len());
                if shape_only {
                    if let Ok(json) = serde_json::from_slice::<Value>(&v) {
                        println!("  {}", shape(&json, 0));
                    } else if let Ok(text) = std::str::from_utf8(&v) {
                        println!("  raw string[{}]: {}…", text.len(), &text[..text.len().min(8)]);
                    }
                    continue;
                }
                if let Ok(json) = serde_json::from_slice::<Value>(&v) {
                    let mut fields: Vec<_> = json.as_object().map(|o| o.keys().cloned().collect()).unwrap_or_default();
                    fields.sort();
                    println!("  fields: {}", fields.join(", "));
                    if let Some(inner) = json.get("vault").and_then(Value::as_str) {
                        println!("  vault is a string, {} chars", inner.len());
                        if let Ok(v) = serde_json::from_str::<Value>(inner) {
                            let mut vf: Vec<_> = v.as_object().map(|o| o.keys().cloned().collect()).unwrap_or_default();
                            vf.sort();
                            println!("  vault fields: {}", vf.join(", "));
                        }
                    }
                }
            }
            Some(_) => {}
        }
    }
    if want.is_none() {
        println!("--- {n} keys");
    }
    Ok(())
}
