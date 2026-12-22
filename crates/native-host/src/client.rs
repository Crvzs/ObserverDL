//! Native-host client: forwards validated browser requests over the local
//! named pipe, auto-launching the sibling desktop executable when needed.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use tokio::time::Instant;

use crate::pipe;
use crate::protocol::{self, wipe_bytes, BridgeRequest, BridgeResponse, FrameError, MAX_FRAME_BYTES};

/// How long the native host waits for a freshly launched desktop app to open its pipe.
pub const AUTOLAUNCH_TIMEOUT: Duration = Duration::from_secs(5);

/// Upper bound on waiting for the desktop app's bridge response.
pub const PIPE_RESPONSE_TIMEOUT: Duration = Duration::from_secs(15);

/// Resolves `observerdl.exe` strictly relative to the native host executable's
/// own directory. Never searches `PATH`, the current working directory, or a shell.
pub fn sibling_observerdl_path(host_exe: &Path) -> Option<PathBuf> {
    let parent = host_exe.parent()?;
    if parent.as_os_str().is_empty() {
        return None;
    }
    Some(parent.join("observerdl.exe"))
}

/// Returns the launch flag used when auto-starting the desktop app for `request`.
///
/// `Ping` never launches the app so popup status checks stay passive.
pub fn autolaunch_argument(request: &BridgeRequest) -> Option<&'static str> {
    match request {
        BridgeRequest::CatchDownload { .. } => Some("--start-minimized"),
        BridgeRequest::GrabLinks { .. } => Some("--focus-grabber"),
        BridgeRequest::Ping | BridgeRequest::FocusWindow => None,
    }
}

fn launch_sibling(host_exe: &Path, argument: &str) -> Result<(), String> {
    let Some(app_exe) = sibling_observerdl_path(host_exe) else {
        return Err("observerdl.exe could not be resolved beside the native host".to_string());
    };
    if !app_exe.is_file() {
        return Err("ObserverDL is not running and observerdl.exe was not found beside the native host".to_string());
    }
    let mut command = Command::new(&app_exe);
    command
        .arg(argument)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW keeps the GUI child from flashing a console window.
        command.creation_flags(0x0800_0000);
    }
    command
        .spawn()
        .map(|_| ())
        .map_err(|err| format!("failed to launch observerdl.exe: {err}"))
}

fn try_coordinated_launch(
    pipe_name: &str,
    host_exe: &Path,
    argument: &str,
) -> Result<(), String> {
    let lock_name = pipe::autolaunch_mutex_name_for_pipe(pipe_name);
    let _lock = pipe::AutoLaunchLock::acquire(&lock_name, Duration::from_secs(2));
    let is_default_pipe = pipe_name.eq_ignore_ascii_case(&pipe::default_pipe_name());
    let default_mutex = pipe::default_instance_mutex_name();

    // Another native-host may have just spawned observerdl.exe while we waited for the lock.
    if is_default_pipe && pipe::InstanceGuard::is_held(&default_mutex) {
        return Ok(());
    }
    if pipe::connect_pipe(pipe_name).is_ok() {
        return Ok(());
    }

    launch_sibling(host_exe, argument)?;

    // Briefly hold the launch lock until the newly spawned app claims its instance mutex
    // so concurrent native hosts skip spawning duplicates.
    if is_default_pipe {
        let wait_deadline = std::time::Instant::now() + Duration::from_millis(800);
        while std::time::Instant::now() < wait_deadline {
            if pipe::InstanceGuard::is_held(&default_mutex) {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }
    Ok(())
}

async fn connect_with_retry(
    pipe_name: &str,
    host_exe: &Path,
    launch_argument: Option<&'static str>,
) -> Result<tokio::net::windows::named_pipe::NamedPipeClient, String> {
    let allow_launch = launch_argument.is_some();
    let deadline = Instant::now()
        + if allow_launch {
            AUTOLAUNCH_TIMEOUT
        } else {
            Duration::from_millis(750)
        };
    let mut launched = false;
    let mut backoff = Duration::from_millis(15);

    loop {
        match pipe::connect_pipe(pipe_name) {
            Ok(client) => return Ok(client),
            Err(err) if pipe::is_pipe_busy(&err) => {
                if Instant::now() >= deadline {
                    return Err("ObserverDL bridge pipe is busy".to_string());
                }
            }
            Err(err) if pipe::is_pipe_not_found(&err) => {
                if !launched {
                    match launch_argument {
                        Some(argument) => {
                            let pipe_owned = pipe_name.to_string();
                            let host_owned = host_exe.to_path_buf();
                            tokio::task::spawn_blocking(move || {
                                try_coordinated_launch(&pipe_owned, &host_owned, argument)
                            })
                            .await
                            .map_err(|err| format!("failed to coordinate ObserverDL launch: {err}"))??;
                            launched = true;
                        }
                        None => return Err("ObserverDL is not running".to_string()),
                    }
                }
                if Instant::now() >= deadline {
                    return Err("ObserverDL did not open its browser bridge in time".to_string());
                }
            }
            Err(err) => {
                return Err(format!("could not connect to ObserverDL bridge: {err}"));
            }
        }
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(Duration::from_millis(250));
    }
}

async fn send_and_read(
    mut client: tokio::net::windows::named_pipe::NamedPipeClient,
    payload: &[u8],
) -> Result<BridgeResponse, String> {
    let exchange = async {
        protocol::write_payload_async(&mut client, payload)
            .await
            .map_err(|err| err.to_string())?;
        let frame = protocol::read_frame_async(&mut client)
            .await
            .map_err(|err| err.to_string())?;
        match frame {
            Some(bytes) => serde_json::from_slice::<BridgeResponse>(&bytes)
                .map_err(|err| format!("invalid bridge response: {err}")),
            None => Err("ObserverDL closed the bridge without replying".to_string()),
        }
    };

    match tokio::time::timeout(PIPE_RESPONSE_TIMEOUT, exchange).await {
        Ok(result) => result,
        Err(_) => Err("ObserverDL did not respond in time".to_string()),
    }
}

/// Delivers `request` to the desktop app over `pipe_name` and returns its response.
///
/// The serialized payload (which may contain an ephemeral cookie) is volatile-wiped
/// before returning, and `request` itself is dropped/zeroed immediately after
/// serialization. Errors are plain-English and never include header values.
pub async fn deliver_request(
    pipe_name: &str,
    request: BridgeRequest,
    host_exe: &Path,
    allow_autolaunch: bool,
) -> BridgeResponse {
    let launch_argument = if allow_autolaunch {
        autolaunch_argument(&request)
    } else {
        None
    };
    let mut payload = match serde_json::to_vec(&request) {
        Ok(payload) => payload,
        Err(err) => return BridgeResponse::rejected(format!("could not encode request: {err}")),
    };
    // Drop and volatile-wipe ephemeral request fields before any I/O.
    drop(request);
    if payload.len() > MAX_FRAME_BYTES {
        wipe_bytes(&mut payload);
        return BridgeResponse::rejected(format!(
            "message exceeds the {MAX_FRAME_BYTES}-byte limit"
        ));
    }

    let client = match connect_with_retry(pipe_name, host_exe, launch_argument).await {
        Ok(client) => client,
        Err(reason) => {
            wipe_bytes(&mut payload);
            return BridgeResponse::rejected(reason);
        }
    };

    let result = send_and_read(client, &payload).await;
    wipe_bytes(&mut payload);
    match result {
        Ok(response) => response,
        Err(reason) => BridgeResponse::rejected(reason),
    }
}

/// Reads length-prefixed requests from `stdin`, delivers them over the bridge,
/// and writes one length-prefixed response per request to `stdout`.
///
/// Only protocol frames are written to `stdout`; diagnostics never include
/// request payloads or cookies.
pub fn relay_stdio(pipe_name: &str, host_exe: &Path) -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    let stdout = std::io::stdout();
    let mut output = stdout.lock();

    loop {
        match protocol::read_frame_sync(&mut input) {
            Ok(Some(mut bytes)) => {
                let response = match protocol::parse_request_json(&bytes) {
                    Ok(request) => {
                        wipe_bytes(&mut bytes);
                        runtime.block_on(deliver_request(pipe_name, request, host_exe, true))
                    }
                    Err(reason) => {
                        wipe_bytes(&mut bytes);
                        BridgeResponse::rejected(reason)
                    }
                };
                if let Err(err) = protocol::write_frame_sync(&mut output, &response) {
                    anyhow::bail!("failed to write native response: {err}");
                }
            }
            Ok(None) => return Ok(()),
            Err(FrameError::TooLarge { .. }) | Err(FrameError::EmptyFrame) => {
                let response =
                    BridgeResponse::rejected("message failed native framing validation");
                let _ = protocol::write_frame_sync(&mut output, &response);
                return Ok(());
            }
            Err(err) => anyhow::bail!("native input error: {err}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sibling_resolution_only_uses_host_directory() {
        let host = Path::new(r"C:\Apps\ObserverDL\observerdl-native-host.exe");
        let sibling = sibling_observerdl_path(host).unwrap();
        assert_eq!(sibling, Path::new(r"C:\Apps\ObserverDL\observerdl.exe"));
        assert!(sibling_observerdl_path(Path::new("observerdl-native-host.exe")).is_none());
    }

    #[test]
    fn autolaunch_arguments_match_cli_flags() {
        let catch = BridgeRequest::CatchDownload {
            url: "https://example.test/a.bin".into(),
            filename: None,
            referer: None,
            user_agent: None,
            cookie: None,
        };
        let grab = BridgeRequest::GrabLinks {
            urls: vec!["https://example.test/".into()],
            page_url: None,
        };
        assert_eq!(autolaunch_argument(&catch), Some("--start-minimized"));
        assert_eq!(autolaunch_argument(&grab), Some("--focus-grabber"));
        assert_eq!(autolaunch_argument(&BridgeRequest::Ping), None);
    }

    #[tokio::test]
    async fn ping_without_running_app_rejects_without_launching() {
        let host = Path::new(r"C:\Apps\ObserverDL\observerdl-native-host.exe");
        let response = deliver_request(
            r"\\.\pipe\observerdl-nonexistent-test-pipe",
            BridgeRequest::Ping,
            host,
            true,
        )
        .await;
        assert!(matches!(response, BridgeResponse::Rejected { .. }));
    }
}
