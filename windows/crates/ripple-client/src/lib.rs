//! A synchronous Rust client for ripple's named pipe IPC.
//!
//! It connects to `\\.\pipe\ripple` (or another pipe name, such as `ripple-dry-run`) using only
//! the standard library, exchanging one line of JSON per request and reply, and re-exports the
//! shared wire types from [`ripple_protocol`].

#![forbid(unsafe_code)]

use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::time::Duration;

pub use ripple_protocol::*;
use serde::de::DeserializeOwned;
use serde_json::Value;

/// The default named pipe opened by a tiling ripple instance.
pub const DEFAULT_PIPE: &str = "ripple";

/// The named pipe opened by `ripple --dry-run`.
pub const DRY_RUN_PIPE: &str = "ripple-dry-run";

/// Windows' error code when every instance of a named pipe is busy.
const ERROR_PIPE_BUSY: i32 = 231;

/// Windows' error code when no pipe with that name exists.
const ERROR_FILE_NOT_FOUND: i32 = 2;

/// How many times to retry opening a busy pipe before giving up.
const BUSY_RETRIES: usize = 20;

/// How long to wait between busy-pipe retries.
const BUSY_RETRY_DELAY: Duration = Duration::from_millis(25);

/// The Windows device path for the named pipe `name`.
#[must_use]
pub fn pipe_path(name: &str) -> String { format!(r"\\.\pipe\{name}") }

/// Errors returned by [`RippleClient`], [`Subscription`] and [`WindowManagementSession`].
#[derive(Debug)]
pub enum ClientError {
    /// No ripple instance is listening on the configured pipe.
    ServiceUnavailable,
    /// An I/O error while opening, writing to, or reading from the pipe.
    Io(io::Error),
    /// ripple closed the pipe before sending a reply line.
    EmptyResponse,
    /// Failed to serialize the request to JSON.
    Encode(serde_json::Error),
    /// Failed to deserialize a reply or event from JSON.
    Decode {
        /// What was being decoded (for example `"response"` or `"event"`).
        kind: &'static str,
        /// The JSON parser error.
        source: serde_json::Error,
    },
    /// ripple rejected a subscription request.
    SubscriptionRejected(Value),
    /// ripple returned an error payload for the request.
    Server(Value),
    /// ripple returned a response shape this client does not recognize.
    UnknownResponse,
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ServiceUnavailable => write!(f, "ripple is not listening on its pipe"),
            Self::Io(error) => write!(f, "pipe I/O failed: {error}"),
            Self::EmptyResponse => write!(f, "ripple closed the pipe without answering"),
            Self::Encode(error) => write!(f, "failed to encode request: {error}"),
            Self::Decode { kind, source } => write!(f, "failed to decode {kind}: {source}"),
            Self::SubscriptionRejected(error) => {
                write!(f, "ripple rejected the subscription: {error}")
            }
            Self::Server(error) => write!(f, "ripple returned an error: {error}"),
            Self::UnknownResponse => write!(f, "ripple returned an unknown response shape"),
        }
    }
}

impl std::error::Error for ClientError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Encode(error) | Self::Decode { source: error, .. } => Some(error),
            Self::ServiceUnavailable
            | Self::EmptyResponse
            | Self::SubscriptionRejected(_)
            | Self::Server(_)
            | Self::UnknownResponse => None,
        }
    }
}

/// Opens a duplex connection to the named pipe, retrying briefly if all instances are busy.
fn open_pipe(name: &str) -> Result<File, ClientError> {
    let path = pipe_path(name);
    for attempt in 0..BUSY_RETRIES {
        match OpenOptions::new().read(true).write(true).open(&path) {
            Ok(file) => return Ok(file),
            Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
                if attempt + 1 == BUSY_RETRIES {
                    return Err(ClientError::Io(error));
                }
                std::thread::sleep(BUSY_RETRY_DELAY);
            }
            Err(error) if error.raw_os_error() == Some(ERROR_FILE_NOT_FOUND) => {
                return Err(ClientError::ServiceUnavailable);
            }
            Err(error) => return Err(ClientError::Io(error)),
        }
    }
    Err(ClientError::ServiceUnavailable)
}

/// Writes one serialized request line and reads one reply line on an open pipe connection.
fn exchange_line(
    writer: &mut File,
    reader: &mut BufReader<File>,
    request: &RippleRequest,
) -> Result<String, ClientError> {
    let line = serde_json::to_string(request).map_err(ClientError::Encode)?;
    writeln!(writer, "{line}").map_err(ClientError::Io)?;
    writer.flush().map_err(ClientError::Io)?;
    let mut reply = String::new();
    let read = reader.read_line(&mut reply).map_err(ClientError::Io)?;
    if read == 0 {
        return Err(ClientError::EmptyResponse);
    }
    Ok(reply)
}

/// A handle for sending synchronous requests to a running ripple instance over its named pipe.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RippleClient {
    pipe: String,
}

impl Default for RippleClient {
    fn default() -> Self { Self::connect() }
}

impl RippleClient {
    /// Creates a client targeting the default ripple pipe (`\\.\pipe\ripple`).
    ///
    /// Connections are opened per request (or held open by [`Subscription`] and
    /// [`WindowManagementSession`]), so callers can create a client before ripple starts.
    #[must_use]
    pub fn connect() -> Self { Self::for_pipe(DEFAULT_PIPE) }

    /// Creates a client targeting `ripple --dry-run` (`\\.\pipe\ripple-dry-run`).
    #[must_use]
    pub fn dry_run() -> Self { Self::for_pipe(DRY_RUN_PIPE) }

    /// Creates a client targeting a specific pipe name (`\\.\pipe\<name>`).
    #[must_use]
    pub fn for_pipe(name: impl Into<String>) -> Self { Self { pipe: name.into() } }

    /// The name of the pipe this client talks to.
    #[must_use]
    pub fn pipe_name(&self) -> &str { &self.pipe }

    /// Returns whether ripple is currently accepting connections on this pipe.
    #[must_use]
    pub fn is_available(&self) -> bool { open_pipe(&self.pipe).is_ok() }

    /// Sends one request and decodes the raw JSON response envelope.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError`] when the pipe is unavailable, I/O fails, or JSON encoding or
    /// decoding fails.
    pub fn send_request(&self, request: &RippleRequest) -> Result<JsonRippleResponse, ClientError> {
        self.send_typed_request(request)
    }

    /// Sends one request and decodes its reply payload into `T`.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError`] when the pipe is unavailable, I/O fails, or JSON encoding or
    /// decoding fails.
    pub fn send_typed_request<T: DeserializeOwned>(
        &self,
        request: &RippleRequest,
    ) -> Result<RippleResponse<T>, ClientError> {
        let mut writer = open_pipe(&self.pipe)?;
        let read_handle = writer.try_clone().map_err(ClientError::Io)?;
        let mut reader = BufReader::new(read_handle);
        let reply = exchange_line(&mut writer, &mut reader, request)?;
        serde_json::from_str(&reply)
            .map_err(|source| ClientError::Decode { kind: "response", source })
    }

    /// Lists virtual workspaces for a space, or the active space when `None`.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError`] if the request fails or ripple reports an error.
    pub fn get_workspaces(&self, space_id: Option<u64>) -> Result<Vec<WorkspaceData>, ClientError> {
        self.request(&RippleRequest::GetWorkspaces { space_id })
    }

    /// Lists virtual workspaces for the display identified by `display_id`.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError`] if the request fails or ripple reports an error.
    pub fn get_workspaces_for_display(
        &self,
        display_id: impl Into<String>,
    ) -> Result<Vec<WorkspaceData>, ClientError> {
        self.request(&RippleRequest::GetWorkspacesForDisplay { display_id: display_id.into() })
    }

    /// Lists managed windows for a space, or the active space when `None`.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError`] if the request fails or ripple reports an error.
    pub fn get_windows(&self, space_id: Option<u64>) -> Result<Vec<WindowData>, ClientError> {
        self.request(&RippleRequest::GetWindows { space_id })
    }

    /// Lists managed windows for the display identified by `display_id`.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError`] if the request fails or ripple reports an error.
    pub fn get_windows_for_display(
        &self,
        display_id: impl Into<String>,
    ) -> Result<Vec<WindowData>, ClientError> {
        self.request(&RippleRequest::GetWindowsForDisplay { display_id: display_id.into() })
    }

    /// Lists connected displays.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError`] if the request fails or ripple reports an error.
    pub fn get_displays(&self) -> Result<Vec<DisplayData>, ClientError> {
        self.request(&RippleRequest::GetDisplays)
    }

    /// Returns information about a managed window.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError`] if the request fails or ripple reports an error.
    pub fn get_window_info(&self, window_id: WindowId) -> Result<WindowData, ClientError> {
        self.request(&RippleRequest::GetWindowInfo { window_id })
    }

    /// Returns layout state for a space, or the active space when `None`.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError`] if the request fails or ripple reports an error.
    pub fn get_layout_state(&self, space_id: Option<u64>) -> Result<LayoutStateData, ClientError> {
        self.get_workspace_layout_state(space_id, None)
    }

    /// Returns layout state for an optional space and workspace index.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError`] if the request fails or ripple reports an error.
    pub fn get_workspace_layout_state(
        &self,
        space_id: Option<u64>,
        workspace_id: Option<usize>,
    ) -> Result<LayoutStateData, ClientError> {
        self.request(&RippleRequest::GetLayoutState { space_id, workspace_id })
    }

    /// Returns layout state for a display and optional workspace index.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError`] if the request fails or ripple reports an error.
    pub fn get_workspace_layout_state_for_display(
        &self,
        display_id: impl Into<String>,
        workspace_id: Option<usize>,
    ) -> Result<LayoutStateData, ClientError> {
        self.request(&RippleRequest::GetLayoutStateForDisplay {
            display_id: display_id.into(),
            workspace_id,
        })
    }

    /// Returns layout modes for workspaces on a space.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError`] if the request fails or ripple reports an error.
    pub fn get_workspace_layouts(
        &self,
        space_id: Option<u64>,
        workspace_id: Option<usize>,
    ) -> Result<Vec<WorkspaceLayoutData>, ClientError> {
        self.request(&RippleRequest::GetWorkspaceLayouts { space_id, workspace_id })
    }

    /// Returns layout modes for workspaces on a display.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError`] if the request fails or ripple reports an error.
    pub fn get_workspace_layouts_for_display(
        &self,
        display_id: impl Into<String>,
        workspace_id: Option<usize>,
    ) -> Result<Vec<WorkspaceLayoutData>, ClientError> {
        self.request(&RippleRequest::GetWorkspaceLayoutsForDisplay {
            display_id: display_id.into(),
            workspace_id,
        })
    }

    /// Lists applications with windows managed by ripple.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError`] if the request fails or ripple reports an error.
    pub fn get_applications(&self) -> Result<Vec<ApplicationData>, ClientError> {
        self.request(&RippleRequest::GetApplications)
    }

    /// Returns the active binding mode response.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError`] if the request fails or ripple reports an error.
    pub fn get_binding_mode(&self) -> Result<Value, ClientError> {
        self.request(&RippleRequest::GetBindingMode)
    }

    /// Fetches bounded frame timings and workspace counters.
    ///
    /// # Errors
    ///
    /// Returns a client error if the manager is unreachable or lacks metrics support.
    pub fn get_metrics(&self) -> Result<Value, ClientError> {
        self.request(&RippleRequest::GetMetrics)
    }

    /// Returns the current configuration as JSON.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError`] if the request fails or ripple reports an error.
    pub fn get_config(&self) -> Result<Value, ClientError> {
        self.request(&RippleRequest::GetConfig)
    }

    /// Returns the editable settings source and its revision.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError`] if the request fails or ripple reports an error.
    pub fn get_settings_source(&self) -> Result<Value, ClientError> {
        self.request(&RippleRequest::GetSettingsSource)
    }

    /// Replaces the editable settings source if ripple is still at `expected_revision`.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError`] if the request fails or ripple rejects the update.
    pub fn apply_settings_source(
        &self,
        expected_revision: u64,
        source: Value,
    ) -> Result<Value, ClientError> {
        self.request(&RippleRequest::ApplySettingsSource { expected_revision, source })
    }

    /// Reloads the configuration file and returns the resulting settings source.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError`] if the request fails or ripple reports an error.
    pub fn reload_settings_source(&self) -> Result<Value, ClientError> {
        self.request(&RippleRequest::ReloadSettingsSource)
    }

    /// Executes a typed ripple command.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError`] if the request fails or ripple reports an error.
    pub fn execute(&self, command: RippleCommand) -> Result<Value, ClientError> {
        self.request(&RippleRequest::ExecuteCommand { command })
    }

    /// Registers a program to run whenever events of `event` occur.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError`] if the request fails or ripple rejects the subscription.
    pub fn subscribe_cli(
        &self,
        event: EventKind,
        command: impl Into<String>,
        args: Vec<String>,
    ) -> Result<Value, ClientError> {
        self.request(&RippleRequest::SubscribeCli {
            event,
            command: command.into(),
            args,
        })
    }

    /// Removes CLI event subscriptions for `event`.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError`] if the request fails or ripple reports an error.
    pub fn unsubscribe_cli(&self, event: EventKind) -> Result<Value, ClientError> {
        self.request(&RippleRequest::UnsubscribeCli { event })
    }

    /// Lists active CLI event subscriptions.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError`] if the request fails or ripple reports an error.
    pub fn list_cli_subscriptions(&self) -> Result<Value, ClientError> {
        self.request(&RippleRequest::ListCliSubscriptions)
    }

    /// Subscribes to `event` and returns a streaming [`Subscription`] handle.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError`] if the pipe cannot be opened or ripple rejects the subscription.
    pub fn subscribe(&self, event: EventKind) -> Result<Subscription, ClientError> {
        let mut writer = open_pipe(&self.pipe)?;
        let read_handle = writer.try_clone().map_err(ClientError::Io)?;
        let mut reader = BufReader::new(read_handle);
        let reply = exchange_line(&mut writer, &mut reader, &RippleRequest::Subscribe { event })?;
        match serde_json::from_str::<JsonRippleResponse>(&reply)
            .map_err(|source| ClientError::Decode { kind: "response", source })?
        {
            RippleResponse::Success { .. } => Ok(Subscription { _writer: writer, reader }),
            RippleResponse::Error { error } => Err(ClientError::SubscriptionRejected(error)),
            _ => Err(ClientError::UnknownResponse),
        }
    }

    /// Opens a persistent connection for claiming windows from ripple.
    ///
    /// Claims end when explicitly released or when the returned session is dropped (including
    /// process exit).
    ///
    /// # Errors
    ///
    /// Returns [`ClientError`] if ripple's pipe cannot be opened.
    pub fn window_management_session(&self) -> Result<WindowManagementSession, ClientError> {
        let writer = open_pipe(&self.pipe)?;
        let read_handle = writer.try_clone().map_err(ClientError::Io)?;
        Ok(WindowManagementSession {
            writer,
            reader: BufReader::new(read_handle),
        })
    }

    fn request<T: DeserializeOwned>(&self, request: &RippleRequest) -> Result<T, ClientError> {
        match self.send_typed_request(request)? {
            RippleResponse::Success { data } => Ok(data),
            RippleResponse::Error { error } => Err(ClientError::Server(error)),
            _ => Err(ClientError::UnknownResponse),
        }
    }
}

/// An open event subscription stream from ripple.
///
/// Dropping it closes the pipe connection and unsubscribes from further events.
#[derive(Debug)]
pub struct Subscription {
    _writer: File,
    reader: BufReader<File>,
}

impl Subscription {
    /// Waits for the next raw JSON event line. Returns `Ok(None)` when ripple closes the stream.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError::Io`] on a pipe read error.
    pub fn recv_raw(&mut self) -> Result<Option<String>, ClientError> {
        loop {
            let mut line = String::new();
            let read = self.reader.read_line(&mut line).map_err(ClientError::Io)?;
            if read == 0 {
                return Ok(None);
            }
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                return Ok(Some(trimmed.to_owned()));
            }
        }
    }

    /// Waits for the next typed [`RippleEvent`]. Returns `Ok(None)` when ripple closes the stream.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError::Io`] on a read failure or [`ClientError::Decode`] if the line is
    /// not a valid event.
    pub fn recv(&mut self) -> Result<Option<RippleEvent>, ClientError> {
        let Some(line) = self.recv_raw()? else {
            return Ok(None);
        };
        serde_json::from_str(&line)
            .map(Some)
            .map_err(|source| ClientError::Decode { kind: "event", source })
    }
}

impl Iterator for Subscription {
    type Item = Result<RippleEvent, ClientError>;

    fn next(&mut self) -> Option<Self::Item> {
        match self.recv() {
            Ok(Some(event)) => Some(Ok(event)),
            Ok(None) => None,
            Err(error) => Some(Err(error)),
        }
    }
}

/// A persistent named-pipe connection that owns window claims.
///
/// Dropping this handle closes the pipe, which tells ripple to release every window claimed on
/// this session.
#[derive(Debug)]
pub struct WindowManagementSession {
    writer: File,
    reader: BufReader<File>,
}

impl WindowManagementSession {
    /// Excludes `window_id` from ripple's layout management until it is released.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError`] if the request fails or ripple rejects the claim.
    pub fn claim_window(&mut self, window_id: WindowId) -> Result<(), ClientError> {
        self.claim_window_with_flags(window_id, WindowClaimFlags::empty())
    }

    /// Claims `window_id`, or updates the flags of a claim this session already holds.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError`] if the request fails or ripple rejects the claim.
    pub fn claim_window_with_flags(
        &mut self,
        window_id: WindowId,
        flags: WindowClaimFlags,
    ) -> Result<(), ClientError> {
        self.request(&RippleRequest::ClaimWindow { window_id, flags })
    }

    /// Returns a claimed window to ripple's management. Releasing an unclaimed window succeeds.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError`] if the request fails or ripple rejects the release.
    pub fn release_window(&mut self, window_id: WindowId) -> Result<(), ClientError> {
        self.request(&RippleRequest::ReleaseWindow { window_id })
    }

    fn request(&mut self, request: &RippleRequest) -> Result<(), ClientError> {
        let reply = exchange_line(&mut self.writer, &mut self.reader, request)?;
        match serde_json::from_str::<JsonRippleResponse>(&reply)
            .map_err(|source| ClientError::Decode { kind: "response", source })?
        {
            RippleResponse::Success { .. } => Ok(()),
            RippleResponse::Error { error } => Err(ClientError::Server(error)),
            _ => Err(ClientError::UnknownResponse),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::time::Instant;

    use ripple_win32::pipe::{Incoming, PipeMessage, PipeServer};
    use serde_json::json;

    use super::*;

    fn unique(tag: &str) -> String { format!("ripple-client-test-{tag}-{}", std::process::id()) }

    struct Harness {
        server: PipeServer,
        pending: VecDeque<PipeMessage>,
    }

    impl Harness {
        fn start(name: &str) -> Self {
            Self {
                server: PipeServer::start(name, 1).unwrap(),
                pending: VecDeque::new(),
            }
        }

        fn next_message(&mut self) -> PipeMessage {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                if let Some(message) = self.pending.pop_front() {
                    return message;
                }
                self.pending.extend(self.server.take());
                if let Some(message) = self.pending.pop_front() {
                    return message;
                }
                assert!(Instant::now() < deadline, "timed out waiting for pipe message");
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        fn next_request(&mut self) -> Incoming {
            loop {
                match self.next_message() {
                    PipeMessage::Request(incoming) => return incoming,
                    PipeMessage::Disconnected(_) => {}
                }
            }
        }
    }

    #[test]
    fn unavailable_pipe_reports_service_unavailable() {
        let client = RippleClient::for_pipe(unique("missing"));
        assert!(!client.is_available());
        let err = client.get_displays().unwrap_err();
        assert!(matches!(err, ClientError::ServiceUnavailable));
    }

    #[test]
    fn typed_queries_and_commands_round_trip_over_the_pipe() {
        let name = unique("query");
        let mut harness = Harness::start(&name);
        let client = RippleClient::for_pipe(&name);
        assert!(client.is_available());

        let worker = std::thread::spawn(move || {
            let displays = client.get_displays().unwrap();
            let result = client.execute(RippleCommand::Reactor(ReactorCommand::Debug)).unwrap();
            (displays, result)
        });

        let req1 = harness.next_request();
        assert_eq!(
            serde_json::from_str::<RippleRequest>(&req1.line).unwrap(),
            RippleRequest::GetDisplays
        );
        req1.reply(json!({ "data": [] }).to_string());

        let req2 = harness.next_request();
        assert_eq!(
            serde_json::from_str::<RippleRequest>(&req2.line).unwrap(),
            RippleRequest::ExecuteCommand {
                command: RippleCommand::Reactor(ReactorCommand::Debug),
            }
        );
        req2.reply(json!({ "data": null }).to_string());

        let (displays, result) = worker.join().unwrap();
        assert_eq!(displays.len(), 0);
        assert_eq!(result, Value::Null);
    }

    #[test]
    fn subscription_streams_typed_events_until_closed() {
        let name = unique("sub");
        let mut harness = Harness::start(&name);
        let client = RippleClient::for_pipe(&name);

        let worker = std::thread::spawn(move || {
            let sub = client.subscribe(EventKind::All).unwrap();
            sub.collect::<Result<Vec<_>, _>>().unwrap()
        });

        let req = harness.next_request();
        assert_eq!(
            serde_json::from_str::<RippleRequest>(&req.line).unwrap(),
            RippleRequest::Subscribe { event: EventKind::All }
        );
        let stream = req.stream(json!({ "data": { "subscribed": "*" } }).to_string());
        let event = RippleEvent::ConfigChanged { revision: 3 };
        stream.send(serde_json::to_string(&event).unwrap()).unwrap();
        drop(stream);

        let received = worker.join().unwrap();
        assert_eq!(received, vec![event]);
    }

    #[test]
    fn window_management_session_keeps_one_connection_and_disconnects_on_drop() {
        let name = unique("claims");
        let mut harness = Harness::start(&name);
        let client = RippleClient::for_pipe(&name);
        let id = WindowId { pid: 42, idx: 7 };

        let worker = std::thread::spawn(move || {
            let mut session = client.window_management_session().unwrap();
            session
                .claim_window_with_flags(id, WindowClaimFlags::SUPPRESS_FOCUS_FOLLOWS_MOUSE)
                .unwrap();
            session.release_window(id).unwrap();
        });

        let claim = harness.next_request();
        let conn = claim.connection;
        assert_eq!(
            serde_json::from_str::<RippleRequest>(&claim.line).unwrap(),
            RippleRequest::ClaimWindow {
                window_id: id,
                flags: WindowClaimFlags::SUPPRESS_FOCUS_FOLLOWS_MOUSE,
            }
        );
        claim.reply(json!({ "data": null }).to_string());

        let release = harness.next_request();
        assert_eq!(release.connection, conn);
        assert_eq!(
            serde_json::from_str::<RippleRequest>(&release.line).unwrap(),
            RippleRequest::ReleaseWindow { window_id: id }
        );
        release.reply(json!({ "data": null }).to_string());

        worker.join().unwrap();
        let PipeMessage::Disconnected(closed) = harness.next_message() else {
            panic!("expected disconnect after session drop");
        };
        assert_eq!(closed, conn);
    }
}
