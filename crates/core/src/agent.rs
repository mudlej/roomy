//! The guest agent: a helper program inside the guest that roomy can ask to
//! do things only the guest can do. roomy uses it to correct the guest's
//! clock after a pause or a restore, and to restart a Windows guest.
//!
//! Two rules from the lab runs shape this client:
//! - a request is only sent when the agent is known to be listening, so no
//!   stale "set the time to ..." command can sit in a queue and run later;
//! - the connection stays open for the VM's lifetime and late replies are
//!   read and discarded, because an agent whose reply is never collected can
//!   block and hold up the guest's shutdown.

use crate::qemu::ids;
use crate::qmp::Qmp;
use serde_json::{Value, json};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClockSync {
    /// The guest's clock now matches this computer's.
    Synced,
    /// No agent is running in the guest; its clock catches up on its own schedule.
    AgentNotRunning,
    /// The agent accepted the request but has not answered yet.
    NoAnswer,
    Failed(String),
}

/// In the agent's error when only its last step failed: copying the clock, already set, to the
/// guest's hardware clock with Linux's `hwclock`. FreeBSD's agent fails there every time.
const HARDWARE_CLOCK_STEP: &str = "set hardware clock to system time";

/// The most of a reply roomy reads, and the most late agent data one drain discards.
const MAX_REPLY_BYTES: usize = 64 * 1024;
const MAX_DRAIN_BYTES: usize = 16 * 1024;
/// The longest draining late agent data may take.
const DRAIN_TIME: Duration = Duration::from_millis(50);

pub struct Agent {
    socket: PathBuf,
    stream: Option<UnixStream>,
    next_id: u64,
}

impl Agent {
    pub fn new(socket: PathBuf) -> Agent {
        Agent { socket, stream: None, next_id: 0 }
    }

    /// Sets the guest's clock to this computer's current time.
    pub fn sync_clock(&mut self, qmp: &mut Qmp) -> ClockSync {
        if !agent_is_listening(qmp) {
            return ClockSync::AgentNotRunning;
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        // An explicit time is essential: without it the agent reads the
        // guest's hardware clock, which took 10 seconds and failed in the lab.
        let request = json!({ "execute": "guest-set-time", "arguments": { "time": now as u64 } });
        match self.ask(&request, Duration::from_secs(3)) {
            Ok(Some(reply)) if reply.get("return").is_some() => ClockSync::Synced,
            Ok(Some(reply)) => {
                let why = refusal(&reply);
                if why.contains(HARDWARE_CLOCK_STEP) { ClockSync::Synced } else { ClockSync::Failed(why.to_owned()) }
            }
            Ok(None) => ClockSync::NoAnswer,
            Err(why) => ClockSync::Failed(why),
        }
    }

    pub fn restart_guest(&mut self, qmp: &mut Qmp) -> Result<(), String> {
        if !agent_is_listening(qmp) {
            return Err("the guest's helpers are not running (see Guest Setup). Until they are, restart the guest \
                        from inside it"
                .to_owned());
        }
        let request = json!({ "execute": "guest-shutdown", "arguments": { "mode": "reboot" } });
        // The agent answers only when it refuses.
        match self.ask(&request, Duration::from_secs(2))? {
            Some(reply) if reply.get("error").is_some() => Err(refusal(&reply).to_owned()),
            _ => Ok(()),
        }
    }

    /// Sends one request and waits up to `limit` for the answer. `Ok(None)` when none came in time.
    fn ask(&mut self, request: &Value, limit: Duration) -> Result<Option<Value>, String> {
        let deadline = Instant::now() + limit;
        self.drain_late_replies(deadline.min(Instant::now() + DRAIN_TIME));
        self.next_id += 1;
        let id = self.next_id;
        let mut request = request.clone();
        request["id"] = json!(id);
        let request = format!("{request}\n");
        let mut stream = match self.stream.take() {
            Some(stream) => stream,
            None => match UnixStream::connect(&self.socket) {
                Ok(stream) => stream,
                Err(e) => return Err(format!("cannot reach the agent channel: {e}")),
            },
        };
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("the agent channel timed out before the request could be sent".to_owned());
        }
        let outcome = (|| -> Result<Option<Value>, String> {
            stream
                .set_write_timeout(Some(remaining))
                .map_err(|e| format!("cannot configure the agent channel: {e}"))?;
            stream.write_all(request.as_bytes()).map_err(|e| format!("cannot write to the agent channel: {e}"))?;
            loop {
                match read_line(&mut stream, deadline) {
                    Ok(Some(line)) => {
                        let reply: Value = serde_json::from_str(&line)
                            .map_err(|_| format!("unexpected answer from the agent: {}", line.trim()))?;
                        if reply.get("id").and_then(Value::as_u64) == Some(id) {
                            return Ok(Some(reply));
                        }
                    }
                    Ok(None) => return Ok(None),
                    Err(e) => return Err(format!("agent channel error: {e}")),
                }
            }
        })();
        if outcome.is_ok() {
            self.stream = Some(stream);
        }
        outcome
    }

    /// Reads and drops what the agent sent since the last request, within a byte and time budget.
    pub fn discard_late_replies(&mut self) {
        self.drain_late_replies(Instant::now() + DRAIN_TIME);
    }

    fn drain_late_replies(&mut self, deadline: Instant) {
        let Some(mut stream) = self.stream.take() else { return };
        let clean = stream.set_nonblocking(true).is_ok() && {
            let mut left = MAX_DRAIN_BYTES;
            let mut sink = [0u8; 4096];
            let mut quiet = false;
            while left > 0 && Instant::now() < deadline {
                let want = left.min(sink.len());
                match stream.read(&mut sink[..want]) {
                    Ok(0) => break,
                    Ok(n) => left -= n,
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {
                        quiet = true;
                        break;
                    }
                    Err(_) => break,
                }
            }
            quiet
        };
        if clean && stream.set_nonblocking(false).is_ok() {
            self.stream = Some(stream);
        }
    }
}

fn refusal(reply: &Value) -> &str {
    reply["error"]["desc"].as_str().unwrap_or("the agent refused")
}

/// Whether the guest's agent has its end of the channel open, according to QEMU.
pub fn agent_is_listening(qmp: &mut Qmp) -> bool {
    qmp.execute("query-chardev", None).ok().is_some_and(|chardevs| {
        chardevs
            .as_array()
            .is_some_and(|list| list.iter().any(|c| c["label"] == ids::AGENT_CHARDEV && c["frontend-open"] == true))
    })
}

/// Reads one line, waiting until `deadline`. `Ok(None)` means nothing arrived in time.
fn read_line(stream: &mut UnixStream, deadline: Instant) -> std::io::Result<Option<String>> {
    let mut line = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(None);
        }
        stream.set_read_timeout(Some(remaining))?;
        match stream.read(&mut byte) {
            Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
            Ok(_) if byte[0] == b'\n' => return Ok(Some(String::from_utf8_lossy(&line).into_owned())),
            Ok(_) => {
                if line.len() >= MAX_REPLY_BYTES {
                    return Err(std::io::Error::new(
                        ErrorKind::InvalidData,
                        "the agent sent a reply longer than Roomy accepts",
                    ));
                }
                line.push(byte[0]);
            }
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => return Ok(None),
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;
    use std::thread;

    #[test]
    fn a_late_reply_to_a_timed_out_request_is_not_taken_for_the_next_one() {
        let dir = TempDir::new("agent-id");
        let path = dir.join("agent.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut writer = stream.try_clone().unwrap();
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let first: Value = serde_json::from_str(&line).unwrap();
            let first_id = first["id"].as_u64().unwrap();
            thread::sleep(Duration::from_millis(200));
            writeln!(writer, r#"{{"return": {{"clock": "late"}}, "id": {first_id}}}"#).unwrap();
            writer.flush().unwrap();
            line.clear();
            reader.read_line(&mut line).unwrap();
            let second: Value = serde_json::from_str(&line).unwrap();
            let second_id = second["id"].as_u64().unwrap();
            writeln!(writer, r#"{{"return": {{"restart": "sent"}}, "id": {second_id}}}"#).unwrap();
            writer.flush().unwrap();
        });
        let mut agent = Agent::new(path);
        let timeout = agent.ask(&json!({ "execute": "guest-set-time" }), Duration::from_millis(100)).unwrap();
        assert_eq!(timeout, None);
        let reply = agent
            .ask(&json!({ "execute": "guest-shutdown", "arguments": { "mode": "reboot" } }), Duration::from_secs(2))
            .unwrap()
            .unwrap();
        assert_eq!(reply["return"]["restart"], "sent");
        assert_eq!(reply["id"], 2);
        server.join().unwrap();
    }

    #[test]
    fn a_flooding_agent_is_disconnected_by_the_drain_budget() {
        let (client, mut peer) = UnixStream::pair().unwrap();
        peer.set_nonblocking(true).unwrap();
        let filler = [b'x'; 4096];
        while peer.write(&filler).is_ok() {}
        let mut agent = Agent { socket: PathBuf::new(), stream: Some(client), next_id: 0 };
        let started = Instant::now();
        agent.discard_late_replies();
        assert!(started.elapsed() < Duration::from_secs(1), "the drain took too long");
        assert!(agent.stream.is_none(), "a flooding agent is disconnected");
    }

    #[test]
    fn the_exchange_deadline_covers_the_write() {
        let dir = TempDir::new("agent-write");
        let path = dir.join("agent.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let server = thread::spawn(move || {
            let (_stream, _) = listener.accept().unwrap();
            thread::sleep(Duration::from_millis(400));
        });
        let mut agent = Agent::new(path);
        let huge = json!({
            "execute": "guest-set-time",
            "arguments": { "padding": "x".repeat(2 * 1024 * 1024) },
        });
        let started = Instant::now();
        let error = agent.ask(&huge, Duration::from_millis(150)).unwrap_err();
        assert!(error.contains("cannot write to the agent channel"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(1), "the write outlived the deadline");
        server.join().unwrap();
    }
}
