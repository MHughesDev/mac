//! A small blocking client for QMP, the QEMU Machine Protocol: one JSON object per line each way.
//!
//! The backend opens a connection per operation and drops it afterwards. QEMU serves one QMP client at a time,
//! so nothing holds the monitor between operations. Replies carry the request's `id`; events in between are skipped.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::error::{Error, Result};

/// Where QMP listens.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QmpEndpoint {
    /// A Unix socket path (Linux and macOS).
    Unix(PathBuf),
    /// A port on 127.0.0.1 (Windows).
    Tcp(u16),
}

enum Conn {
    Tcp(TcpStream),
    #[cfg(unix)]
    Unix(std::os::unix::net::UnixStream),
}

impl Conn {
    fn set_read_timeout(&self, t: Duration) -> std::io::Result<()> {
        match self {
            Conn::Tcp(s) => s.set_read_timeout(Some(t)),
            #[cfg(unix)]
            Conn::Unix(s) => s.set_read_timeout(Some(t)),
        }
    }
    fn try_clone(&self) -> std::io::Result<Conn> {
        Ok(match self {
            Conn::Tcp(s) => Conn::Tcp(s.try_clone()?),
            #[cfg(unix)]
            Conn::Unix(s) => Conn::Unix(s.try_clone()?),
        })
    }
}

impl Read for Conn {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Conn::Tcp(s) => s.read(buf),
            #[cfg(unix)]
            Conn::Unix(s) => s.read(buf),
        }
    }
}

impl Write for Conn {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Conn::Tcp(s) => s.write(buf),
            #[cfg(unix)]
            Conn::Unix(s) => s.write(buf),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Conn::Tcp(s) => s.flush(),
            #[cfg(unix)]
            Conn::Unix(s) => s.flush(),
        }
    }
}

/// One QMP session, past the greeting and capabilities negotiation.
pub struct Qmp {
    reader: BufReader<Conn>,
    writer: Conn,
    next_id: u64,
}

fn qmp_err(message: impl Into<String>) -> Error {
    Error::backend("qemu", message)
}

impl Qmp {
    /// Connects, reads the greeting and enters command mode. `timeout` bounds the connect and each read.
    pub fn connect(endpoint: &QmpEndpoint, timeout: Duration) -> Result<Qmp> {
        let conn = match endpoint {
            QmpEndpoint::Tcp(port) => {
                let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, *port));
                Conn::Tcp(
                    TcpStream::connect_timeout(&addr, timeout)
                        .map_err(|e| qmp_err(format!("QMP at {addr}: {e}")))?,
                )
            }
            #[cfg(unix)]
            QmpEndpoint::Unix(path) => Conn::Unix(
                std::os::unix::net::UnixStream::connect(path)
                    .map_err(|e| qmp_err(format!("QMP at {}: {e}", path.display())))?,
            ),
            #[cfg(not(unix))]
            QmpEndpoint::Unix(path) => {
                return Err(qmp_err(format!(
                    "QMP at {}: Unix sockets are not used on this platform",
                    path.display()
                )))
            }
        };
        conn.set_read_timeout(timeout)
            .map_err(|e| qmp_err(format!("QMP: {e}")))?;
        let writer = conn.try_clone().map_err(|e| qmp_err(format!("QMP: {e}")))?;
        let mut qmp = Qmp {
            reader: BufReader::new(conn),
            writer,
            next_id: 1,
        };
        let greeting = qmp.read_message()?;
        if greeting.get("QMP").is_none() {
            return Err(qmp_err(format!("not a QMP greeting: {greeting}")));
        }
        qmp.execute("qmp_capabilities", None, timeout)?;
        Ok(qmp)
    }

    fn read_message(&mut self) -> Result<Value> {
        let mut line = String::new();
        let n = self
            .reader
            .read_line(&mut line)
            .map_err(|e| qmp_err(format!("QMP read: {e}")))?;
        if n == 0 {
            return Err(qmp_err("QMP connection closed by QEMU"));
        }
        serde_json::from_str(line.trim()).map_err(|e| qmp_err(format!("QMP sent bad JSON: {e}")))
    }

    /// Runs a command and returns its `return` value; a QMP `error` becomes [`Error::Backend`].
    pub fn execute(
        &mut self,
        command: &str,
        arguments: Option<Value>,
        timeout: Duration,
    ) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        let mut msg = json!({"execute": command, "id": id});
        if let Some(args) = arguments {
            msg["arguments"] = args;
        }
        let mut line = msg.to_string();
        line.push('\n');
        self.writer
            .write_all(line.as_bytes())
            .and_then(|()| self.writer.flush())
            .map_err(|e| qmp_err(format!("QMP {command}: {e}")))?;
        self.reader
            .get_ref()
            .set_read_timeout(timeout)
            .map_err(|e| qmp_err(format!("QMP: {e}")))?;
        loop {
            let reply = self.read_message()?;
            if reply.get("id").and_then(Value::as_u64) != Some(id) {
                continue; // an event, or a reply to someone else's request
            }
            if let Some(ret) = reply.get("return") {
                return Ok(ret.clone());
            }
            let err = reply.get("error").cloned().unwrap_or(Value::Null);
            let class = err.get("class").and_then(Value::as_str).unwrap_or("Error");
            let desc = err
                .get("desc")
                .and_then(Value::as_str)
                .unwrap_or("no description");
            return Err(qmp_err(format!("QMP {command} failed ({class}): {desc}")));
        }
    }

    /// Runs a human-monitor (HMP) command line and returns what it printed. HMP reports errors only as text, so
    /// the callers that expect silence (`savevm`, `loadvm`, `delvm`) treat any output as a failure.
    pub fn hmp(&mut self, command_line: &str, timeout: Duration) -> Result<String> {
        let out = self.execute(
            "human-monitor-command",
            Some(json!({"command-line": command_line})),
            timeout,
        )?;
        Ok(out.as_str().unwrap_or_default().to_string())
    }
}
