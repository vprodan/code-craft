// code-craft: the program behind the Code Craft plugin's hooks and its facts
// command. Dispatches the command line; everything else lives in the modules.
mod classify;
mod error;
mod facts;
mod findings;
mod git;
mod hooks;
mod proc;
mod project;
mod render;
mod safefs;
mod snapshot;
mod state;

const USAGE: &str = "usage:
  code-craft hook session-start|turn-start|finish-check   (event JSON on stdin)
  code-craft facts [PATH] [--json] [--no-mark]
  code-craft --version";

fn main() {
    hooks::install_panic_hook();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.first().map(String::as_str) {
        Some("hook") => match args.get(1).and_then(|n| hooks::Hook::from_name(n)) {
            Some(hook) => hooks::run(hook),
            None => {
                // Unknown hook name: still exit 0 so Codex never sees a failure.
                state::log_error("hook", "start", "unknown hook name");
                0
            }
        },
        Some("facts") => facts::run(&args[1..]),
        Some("--version") | Some("-V") => {
            println!("code-craft {}", env!("CARGO_PKG_VERSION"));
            0
        }
        Some("-h") | Some("--help") => {
            println!("{USAGE}");
            0
        }
        _ => {
            eprintln!("{USAGE}");
            2
        }
    };
    std::process::exit(code);
}
