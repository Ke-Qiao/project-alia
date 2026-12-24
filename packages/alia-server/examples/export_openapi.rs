//! Export the server OpenAPI document without starting the runtime.
//!
//! The document is the same `ApiDoc` served at `/scalar`; no database,
//! configuration, listener or provider is touched.
//!
//! ```sh
//! cargo run -p alia-server --example export_openapi -- path/to/openapi.json
//! ```
//!
//! Without a path argument the JSON is written to stdout.

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

use utoipa::OpenApi;

fn main() -> ExitCode {
    let json = match alia_server::openapi::ApiDoc::openapi().to_pretty_json() {
        Ok(json) => json,
        Err(error) => {
            eprintln!("failed to serialize the OpenAPI document: {error}");
            return ExitCode::FAILURE;
        }
    };

    match env::args_os().nth(1).map(PathBuf::from) {
        Some(path) => {
            if let Err(error) = fs::write(&path, format!("{json}\n")) {
                eprintln!("failed to write {}: {error}", path.display());
                return ExitCode::FAILURE;
            }
        }
        None => println!("{json}"),
    }
    ExitCode::SUCCESS
}
