//! ripple's named pipe, `\\.\pipe\ripple`. A program such as `ripple-cli` opens it like a file,
//! with nothing but its standard library, and writes requests, one line of JSON each; ripple
//! answers each with a line. After a subscription, the connection carries events, one line each,
//! until either side closes it.
//!
//! A thread waits for connections, and each connection gets a thread of its own that reads its
//! requests and hands them to the loop's thread, waking it with a signal. Only this user's own
//! programs (and the system and administrators) can write to the pipe, and other machines can't
//! connect at all.

use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::windows::io::FromRawHandle;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;

use windows::Win32::Foundation::{ERROR_PIPE_CONNECTED, HANDLE};
use windows::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
    PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows::core::PCWSTR;

use crate::events::Signaller;

/// The longest request ripple reads, in bytes; a longer one closes the connection.
const MAX_REQUEST: u64 = 1 << 20;

/// The path of the pipe called `name`.
#[must_use]
pub fn path(name: &str) -> String { format!(r"\\.\pipe\{name}") }

/// What a connection's thread waits for after handing over a request.
#[derive(Debug)]
enum Reply {
    /// One line back, then the next request.
    Line(String),
    /// One line back, then each line sent here, until the sender is dropped or the program
    /// closes the connection.
    Stream(String, mpsc::Receiver<String>),
}

/// A request a program sent, waiting for ripple's answer.
#[derive(Debug)]
pub struct Incoming {
    /// Which connection sent this request; every request on one open pipe shares this id.
    pub connection: u64,
    /// The request, a line of JSON without its line break.
    pub line: String,
    reply: mpsc::Sender<Reply>,
}

/// Something the pipe heard from a client.
#[derive(Debug)]
pub enum PipeMessage {
    /// A request waiting for an answer.
    Request(Incoming),
    /// The client closed its connection.
    Disconnected(u64),
}

impl Incoming {
    /// Answers the request with one line.
    pub fn reply(self, line: String) { let _ = self.reply.send(Reply::Line(line)); }

    /// Answers the request with one line, then keeps the connection open for the lines sent on
    /// the returned sender. Sending fails once the program has gone.
    #[must_use]
    pub fn stream(self, line: String) -> mpsc::Sender<String> {
        let (sender, lines) = mpsc::channel();
        let _ = self.reply.send(Reply::Stream(line, lines));
        sender
    }
}

/// Makes an instance of the pipe for the next connection. The first one fails when another
/// program already has a pipe by that name.
fn create(path: &str, first: bool) -> Option<HANDLE> {
    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    let mut open = PIPE_ACCESS_DUPLEX;
    if first {
        open |= FILE_FLAG_FIRST_PIPE_INSTANCE;
    }
    // SAFETY: the name is null-terminated and outlives the call; no security attributes means
    // the default, which lets only this user's programs write.
    let handle = unsafe {
        CreateNamedPipeW(
            PCWSTR(wide.as_ptr()),
            open,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            64 * 1024,
            64 * 1024,
            0,
            None,
        )
    };
    (!handle.is_invalid()).then_some(handle)
}

/// What the waiting thread passes each connection's thread.
#[derive(Clone, Debug)]
struct Wake {
    pending: Arc<AtomicBool>,
    signaller: Signaller,
    code: u32,
}

impl Wake {
    fn post(&self) -> bool {
        if self.pending.swap(true, Ordering::AcqRel) || self.signaller.signal(self.code) {
            return true;
        }
        self.pending.store(false, Ordering::Release);
        false
    }
}

#[derive(Clone)]
struct Inbox {
    sender: mpsc::Sender<PipeMessage>,
    wake: Wake,
}

impl Inbox {
    fn send(&self, message: PipeMessage) -> bool {
        self.sender.send(message).is_ok() && self.wake.post()
    }
}

/// Waits for connections, giving each a thread, until `stop` is set.
fn accept(mut next: HANDLE, path: &str, stop: &AtomicBool, inbox: &Inbox) {
    let next_id = AtomicU64::new(1);
    loop {
        // SAFETY: a pipe this thread made; waits until a program connects.
        let connected = unsafe { ConnectNamedPipe(next, None) };
        let connected = connected.as_ref().map_or_else(
            |error| error.code() == ERROR_PIPE_CONNECTED.to_hresult(),
            |()| true,
        );
        // SAFETY: the handle is this thread's own, and the file takes it over and closes it.
        let file = unsafe { File::from_raw_handle(next.0) };
        if stop.load(Ordering::Acquire) {
            return;
        }
        if connected {
            let inbox = inbox.clone();
            let connection = next_id.fetch_add(1, Ordering::Relaxed);
            let _ = std::thread::Builder::new()
                .name("ripple-pipe-client".to_owned())
                .spawn(move || serve(file, connection, &inbox));
        }
        let Some(handle) = create(path, false) else {
            tracing::warn!("the pipe stopped taking connections");
            return;
        };
        next = handle;
    }
}

/// Reads one connection's requests and writes ripple's answers, until it closes.
fn serve(file: File, connection: u64, inbox: &Inbox) {
    let Ok(read) = file.try_clone() else {
        let _ = inbox.send(PipeMessage::Disconnected(connection));
        return;
    };
    let mut requests = BufReader::new(read);
    let mut out = file;
    loop {
        let mut line = String::new();
        match (&mut requests).take(MAX_REQUEST).read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        if !line.ends_with('\n') && u64::try_from(line.len()).is_ok_and(|len| len >= MAX_REQUEST) {
            break;
        }
        let line = line.trim().to_owned();
        if line.is_empty() {
            continue;
        }
        let (reply, answer) = mpsc::channel();
        if !inbox.send(PipeMessage::Request(Incoming { connection, line, reply })) {
            break;
        }
        match answer.recv() {
            Ok(Reply::Line(text)) => {
                if writeln!(out, "{text}").is_err() || out.flush().is_err() {
                    break;
                }
            }
            Ok(Reply::Stream(text, lines)) => {
                for text in std::iter::once(text).chain(lines) {
                    if writeln!(out, "{text}").is_err() || out.flush().is_err() {
                        break;
                    }
                }
                break;
            }
            Err(_) => break,
        }
    }
    let _ = inbox.send(PipeMessage::Disconnected(connection));
}

/// The pipe, open for as long as this lives.
#[derive(Debug)]
pub struct PipeServer {
    path: String,
    stop: Arc<AtomicBool>,
    inbox: mpsc::Receiver<PipeMessage>,
    wake: Wake,
    handle: Option<JoinHandle<()>>,
}

impl PipeServer {
    /// Opens the pipe called `name`. Each request wakes the thread calling this, which should
    /// run [`crate::events::run`], with [`crate::events::Event::Signal`] of `code`; then
    /// [`Self::take`] has it. `None` when another program has the name, or the thread won't
    /// start.
    #[must_use]
    pub fn start(name: &str, code: u32) -> Option<Self> {
        let path = path(name);
        let first = create(&path, true)?;
        let (sender, inbox) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let wake = Wake {
            pending: Arc::new(AtomicBool::new(false)),
            signaller: Signaller::for_this_thread(),
            code,
        };
        let waiting = Inbox { sender, wake: wake.clone() };
        let handle = std::thread::Builder::new()
            .name("ripple-pipe".to_owned())
            .spawn({
                let (path, stop) = (path.clone(), Arc::clone(&stop));
                // The handle crosses as a number; only the new thread uses it.
                let first = first.0.addr();
                move || {
                    let first = HANDLE(std::ptr::with_exposed_provenance_mut(first));
                    accept(first, &path, &stop, &waiting);
                }
            })
            .ok()?;
        Some(Self {
            path,
            stop,
            inbox,
            wake,
            handle: Some(handle),
        })
    }

    /// The messages waiting from clients: requests and closed connections.
    pub fn take(&self) -> Vec<PipeMessage> { self.take_batch(usize::MAX) }

    /// Drains at most one batch, posting remaining work behind pending frames and input.
    /// Clear the flag before draining so concurrent senders cannot miss the next wake.
    pub fn take_batch(&self, limit: usize) -> Vec<PipeMessage> {
        self.wake.pending.store(false, Ordering::Release);
        let limit = limit.max(1);
        let mut messages: Vec<_> = self.inbox.try_iter().take(limit).collect();
        if messages.len() == limit && !self.wake.post() {
            // Do not strand already queued clients if the Windows message queue is full.
            messages.extend(self.inbox.try_iter());
        }
        messages
    }
}

impl Drop for PipeServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // Connecting wakes the waiting thread, which sees `stop` and ends.
        let _ = std::fs::OpenOptions::new().read(true).write(true).open(&self.path);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::BufRead;
    use std::time::{Duration, Instant};

    use super::*;

    /// A pipe name no other test or ripple uses.
    fn unique(tag: &str) -> String { format!("ripple-test-{tag}-{}", std::process::id()) }

    /// Waits for the next message.
    fn next_message(server: &PipeServer) -> PipeMessage {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(message) = server.take().into_iter().next() {
                return message;
            }
            assert!(Instant::now() < deadline, "no message came");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Waits for the next request.
    fn next(server: &PipeServer) -> Incoming {
        let PipeMessage::Request(incoming) = next_message(server) else {
            panic!("expected a request, got disconnect");
        };
        incoming
    }

    fn connect(name: &str) -> (File, BufReader<File>) {
        let file = std::fs::OpenOptions::new().read(true).write(true).open(path(name)).unwrap();
        let read = BufReader::new(file.try_clone().unwrap());
        (file, read)
    }

    fn read_line(read: &mut BufReader<File>) -> String {
        let mut line = String::new();
        read.read_line(&mut line).unwrap();
        line.trim_end().to_owned()
    }

    #[test]
    fn bursts_yield_to_other_messages_and_keep_fifo_order() {
        let server = PipeServer::start(&unique("burst"), 7).unwrap();
        let (sender, receiver) = mpsc::channel();
        let inbox = Inbox {
            sender,
            wake: server.wake.clone(),
        };
        let mut server = server;
        server.inbox = receiver;
        for n in 0..23 {
            assert!(inbox.send(PipeMessage::Disconnected(n)));
        }
        let mut seen = Vec::new();
        let mut batches = Vec::new();
        let mut before_input = None;
        assert!(server.wake.signaller.signal(42));
        crate::events::run(|event| {
            if event == crate::events::Event::Signal(7) {
                let batch = server.take_batch(8);
                batches.push(batch.len());
                for msg in batch {
                    if let PipeMessage::Disconnected(id) = msg {
                        seen.push(id);
                    }
                }
                if seen.len() == 23 {
                    return crate::events::Flow::Quit;
                }
            } else if event == crate::events::Event::Signal(42) {
                before_input = Some(seen.len());
            }
            crate::events::Flow::Continue
        });
        assert_eq!(before_input, Some(8));
        assert_eq!(batches, [8, 8, 7]);
        assert_eq!(seen, (0..23).collect::<Vec<_>>());
    }

    #[test]
    fn each_request_gets_its_answer() {
        let name = unique("answers");
        let server = PipeServer::start(&name, 1).unwrap();
        let client = std::thread::spawn({
            let name = name.clone();
            move || {
                let (mut out, mut read) = connect(&name);
                writeln!(out, "{{\"ask\":1}}").unwrap();
                let first = read_line(&mut read);
                writeln!(out, "  {{\"ask\":2}}  ").unwrap();
                (first, read_line(&mut read))
            }
        });
        let first = next(&server);
        let connection = first.connection;
        assert_eq!(first.line, r#"{"ask":1}"#);
        first.reply("one".to_owned());
        let second = next(&server);
        assert_eq!(second.connection, connection);
        assert_eq!(second.line, r#"{"ask":2}"#);
        second.reply("two".to_owned());
        assert_eq!(client.join().unwrap(), ("one".to_owned(), "two".to_owned()));
        let PipeMessage::Disconnected(closed) = next_message(&server) else {
            panic!("expected disconnect after client closed");
        };
        assert_eq!(closed, connection);
    }

    #[test]
    fn a_stream_carries_lines_until_ripple_lets_go() {
        let name = unique("stream");
        let server = PipeServer::start(&name, 1).unwrap();
        let client = std::thread::spawn({
            let name = name.clone();
            move || {
                let (mut out, read) = connect(&name);
                writeln!(out, "subscribe").unwrap();
                read.lines().map(Result::unwrap).collect::<Vec<_>>()
            }
        });
        let events = next(&server).stream("ok".to_owned());
        events.send("first".to_owned()).unwrap();
        events.send("second".to_owned()).unwrap();
        drop(events);
        assert_eq!(client.join().unwrap(), ["ok", "first", "second"]);
    }

    #[test]
    fn a_second_pipe_by_the_same_name_is_refused_and_stopping_frees_it() {
        let name = unique("only");
        let server = PipeServer::start(&name, 1).unwrap();
        assert!(PipeServer::start(&name, 1).is_none());
        drop(server);
        assert!(PipeServer::start(&name, 1).is_some());
    }
}
