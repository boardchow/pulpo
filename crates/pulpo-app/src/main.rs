use std::path::Path;
use std::process::ExitCode;

use pulpo_server::{server, workspaces};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.as_slice() {
        [command, rest @ ..] if command == "serve" => server::serve(rest),
        [command, root] if command == "forget-workspace" => workspaces::forget_root(Path::new(root)),
        _ => Ok(()),
    };
    if let Err(e) = result {
        eprintln!("{e:#}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
