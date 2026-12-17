//! `observerdl-native-host.exe` — browser native-messaging relay.
//!
//! Reads length-prefixed JSON requests from `stdin`, forwards them over the
//! current-user-scoped local named pipe to `observerdl.exe` (launching the
//! sibling desktop executable when needed), and writes framed responses to
//! `stdout`. It never logs request payloads or cookies.

use std::path::PathBuf;

use observerdl_native_host::{client, pipe};

fn main() {
    if std::env::args().any(|arg| arg == "--version") {
        println!(
            "{} {}",
            observerdl_core::branding::APP_NAME,
            env!("CARGO_PKG_VERSION")
        );
        return;
    }

    let pipe_name = std::env::var("OBSERVERDL_BRIDGE_PIPE")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(pipe::default_pipe_name);
    let host_exe = std::env::current_exe()
        .unwrap_or_else(|_| PathBuf::from("observerdl-native-host.exe"));

    if let Err(err) = client::relay_stdio(&pipe_name, &host_exe) {
        eprintln!("observerdl-native-host: {err:#}");
        std::process::exit(1);
    }
}
