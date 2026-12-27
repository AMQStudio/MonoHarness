//! Plugins that an assistant wrote. One JavaScript file (`plugin.js`) says what it is and does;
//! this crate checks it and serves it as a Waist-2 body, in a process of its own.

#![forbid(unsafe_code)]

mod engine;
mod login;
mod look;
mod serve;

use std::path::Path;

/// `<folder> --id ID [--describe | --login]`; without a flag it serves the plugin over stdio.
pub fn run(args: &[String]) -> u8 {
    let id = args.iter().skip_while(|arg| *arg != "--id").nth(1);
    let (Some(folder), Some(id)) = (args.first(), id) else {
        eprintln!("a plugin folder and --id are needed");
        return 2;
    };
    let file = Path::new(folder).join("plugin.js");
    let looked = look::look(&file, id);
    let is = |flag: &str| args.iter().any(|arg| arg == flag);
    if is("--describe") {
        println!("{looked}");
        return 0;
    }
    if looked["ok"] != serde_json::json!(true) {
        eprintln!("the plugin file is broken: {}", looked["problems"]);
        return 1;
    }
    if is("--login") {
        return login::run(&looked);
    }
    serve::run(&file, looked);
    0
}
