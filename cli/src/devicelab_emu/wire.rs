//! Framing and the message envelope of `devicelab-emu/1`: JSON lines, integer ids, error codes.

use std::io::{self, BufRead};

use serde_json::{json, Map, Value};

/// A message is at most 4 MiB without its newline.
pub const MAX_MESSAGE: usize = 4 * 1024 * 1024;

/// An error answer: a code from the spec's table, a sentence, and optionally facts about it.
#[derive(Debug, Clone)]
pub struct ProtoError {
    pub code: &'static str,
    pub message: String,
    pub details: Option<Value>,
}

pub type PResult<T> = Result<T, ProtoError>;

impl ProtoError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        ProtoError {
            code,
            message: message.into(),
            details: None,
        }
    }
    pub fn bad_params(message: impl Into<String>) -> Self {
        Self::new("bad_params", message)
    }
    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self::new("unauthorized", message)
    }
    pub fn unknown_method(message: impl Into<String>) -> Self {
        Self::new("unknown_method", message)
    }
    pub fn unsupported(message: impl Into<String>) -> Self {
        Self::new("unsupported", message)
    }
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new("not_found", message)
    }
    pub fn failed(message: impl Into<String>) -> Self {
        Self::new("failed", message)
    }
    /// `invalid_state` with `details.state`.
    pub fn invalid_state(state: &str, message: impl Into<String>) -> Self {
        ProtoError {
            code: "invalid_state",
            message: message.into(),
            details: Some(json!({ "state": state })),
        }
    }

    /// The `error` object of a response.
    pub fn to_json(&self) -> Value {
        let mut o = json!({ "code": self.code, "message": self.message });
        if let Some(d) = &self.details {
            o["details"] = d.clone();
        }
        o
    }
}

impl From<macos_emulator_core::Error> for ProtoError {
    fn from(e: macos_emulator_core::Error) -> Self {
        use macos_emulator_core::Error as E;
        match e {
            E::NotFound(_) => ProtoError::not_found(e.to_string()),
            E::InvalidSpec(_) | E::AlreadyExists(_) => ProtoError::bad_params(e.to_string()),
            other => ProtoError::failed(other.to_string()),
        }
    }
}

/// What reading one line gave.
#[derive(Debug, PartialEq, Eq)]
pub enum Line {
    /// A line without its newline; empty lines are skipped by the caller.
    Text(Vec<u8>),
    /// More than [`MAX_MESSAGE`] bytes before a newline: the connection is not to be trusted any more.
    TooLong,
    /// The peer closed the connection (a last line without a newline is dropped).
    Eof,
}

/// Reads one `\n`-terminated line, never holding more than [`MAX_MESSAGE`] + 1 bytes of it.
pub fn read_line<R: BufRead>(r: &mut R) -> io::Result<Line> {
    let mut line: Vec<u8> = Vec::new();
    loop {
        let buf = match r.fill_buf() {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if buf.is_empty() {
            return Ok(Line::Eof);
        }
        match buf.iter().position(|&b| b == b'\n') {
            Some(i) => {
                if line.len() + i > MAX_MESSAGE {
                    return Ok(Line::TooLong);
                }
                line.extend_from_slice(&buf[..i]);
                r.consume(i + 1);
                return Ok(Line::Text(line));
            }
            None => {
                let n = buf.len();
                if line.len() + n > MAX_MESSAGE {
                    return Ok(Line::TooLong);
                }
                line.extend_from_slice(buf);
                r.consume(n);
            }
        }
    }
}

/// A request that passed the envelope checks (the first three of the spec's check order).
#[derive(Debug)]
pub struct Request {
    pub id: i64,
    pub method: String,
    pub params: Map<String, Value>,
}

/// What the envelope checks found.
pub enum Envelope {
    Ok(Request),
    /// Answer with this error; `id` is `None` for a request that could not be read.
    Bad(Option<i64>, ProtoError),
}

/// A JSON integer: not a boolean, not a number with a fraction or exponent.
pub fn as_int(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64(),
        _ => None,
    }
}

/// Checks 1 to 3 of the spec's order: readable, `method` a string, `params` an object.
pub fn parse_request(line: &[u8]) -> Envelope {
    let Ok(Value::Object(mut obj)) = serde_json::from_slice::<Value>(line) else {
        return Envelope::Bad(
            None,
            ProtoError::bad_params("the request is not a JSON object"),
        );
    };
    let Some(id) = obj.get("id").and_then(as_int) else {
        return Envelope::Bad(
            None,
            ProtoError::bad_params("the request has no integer id"),
        );
    };
    let method = match obj.remove("method") {
        Some(Value::String(m)) => m,
        _ => {
            return Envelope::Bad(
                Some(id),
                ProtoError::unknown_method("the request has no method name"),
            )
        }
    };
    let params = match obj.remove("params") {
        None => Map::new(),
        Some(Value::Object(p)) => p,
        Some(_) => {
            return Envelope::Bad(Some(id), ProtoError::bad_params("params must be an object"))
        }
    };
    Envelope::Ok(Request { id, method, params })
}

/// The JSON line (with its newline) of a response.
pub fn response_line(id: Option<i64>, result: &PResult<Value>) -> Vec<u8> {
    let id = id.map_or(Value::Null, Value::from);
    let v = match result {
        Ok(r) => json!({ "id": id, "result": r }),
        Err(e) => json!({ "id": id, "error": e.to_json() }),
    };
    let mut bytes = serde_json::to_vec(&v).expect("JSON values serialize");
    // A guest response can grow when re-encoded with the control request id.
    if bytes.len() > MAX_MESSAGE {
        bytes = serde_json::to_vec(
            &json!({"id":id, "error":ProtoError::failed("response too large").to_json()}),
        )
        .expect("JSON values serialize");
    }
    bytes.push(b'\n');
    bytes
}

/// The JSON line (with its newline) of an event.
pub fn event_line(event: &str, data: &Value) -> Vec<u8> {
    let mut bytes = serde_json::to_vec(&json!({ "event": event, "data": data }))
        .expect("JSON values serialize");
    bytes.push(b'\n');
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn lines(input: &[u8]) -> Vec<Line> {
        let mut r = io::BufReader::with_capacity(7, Cursor::new(input.to_vec()));
        let mut out = vec![];
        loop {
            let l = read_line(&mut r).unwrap();
            let end = matches!(l, Line::Eof | Line::TooLong);
            out.push(l);
            if end {
                return out;
            }
        }
    }

    #[test]
    fn oversized_reply_keeps_the_request_id_and_connection_framing() {
        let text = "\0".repeat(1024 * 1024);
        let line = response_line(Some(42), &Ok(json!({"text":text})));
        assert!(line.len() <= MAX_MESSAGE + 1 && line.ends_with(b"\n"));
        let reply: Value = serde_json::from_slice(&line).unwrap();
        assert_eq!(reply["id"], 42);
        assert_eq!(reply["error"]["code"], "failed");
        assert!(reply.get("result").is_none());
    }

    #[test]
    fn splits_lines_whatever_the_read_sizes() {
        assert_eq!(
            lines(b"abc\n\nlonger line here\nz"),
            vec![
                Line::Text(b"abc".to_vec()),
                Line::Text(vec![]),
                Line::Text(b"longer line here".to_vec()),
                Line::Eof
            ]
        );
    }

    #[test]
    fn the_limit_is_four_mib_without_the_newline() {
        let mut ok = vec![b'a'; MAX_MESSAGE];
        ok.push(b'\n');
        assert!(matches!(lines(&ok)[0], Line::Text(ref t) if t.len() == MAX_MESSAGE));
        let mut over = vec![b'a'; MAX_MESSAGE + 1];
        over.push(b'\n');
        assert_eq!(lines(&over)[0], Line::TooLong);
        // Without any newline the reader still stops.
        assert_eq!(lines(&vec![b'a'; MAX_MESSAGE + 5])[0], Line::TooLong);
    }

    #[test]
    fn the_envelope_checks_come_in_the_spec_order() {
        let bad = |s: &str| match parse_request(s.as_bytes()) {
            Envelope::Bad(id, e) => (id, e.code),
            Envelope::Ok(_) => panic!("{s} should be refused"),
        };
        assert_eq!(bad("nope"), (None, "bad_params"));
        assert_eq!(bad("[1]"), (None, "bad_params"));
        assert_eq!(bad(r#"{"method":"list"}"#), (None, "bad_params"));
        assert_eq!(bad(r#"{"id":true,"method":"list"}"#), (None, "bad_params"));
        assert_eq!(bad(r#"{"id":1.5,"method":"list"}"#), (None, "bad_params"));
        assert_eq!(bad(r#"{"id":"1","method":"list"}"#), (None, "bad_params"));
        assert_eq!(bad(r#"{"id":4}"#), (Some(4), "unknown_method"));
        assert_eq!(bad(r#"{"id":4,"method":7}"#), (Some(4), "unknown_method"));
        assert_eq!(
            bad(r#"{"id":4,"method":"list","params":[1]}"#),
            (Some(4), "bad_params")
        );
        match parse_request(br#"{"id":9,"method":"list"}"#) {
            Envelope::Ok(r) => {
                assert_eq!((r.id, r.method.as_str(), r.params.len()), (9, "list", 0))
            }
            Envelope::Bad(..) => panic!(),
        }
    }

    #[test]
    fn responses_and_events_are_single_lines() {
        let e = ProtoError::invalid_state("running", "no");
        let line = response_line(Some(3), &Err(e));
        let v: Value = serde_json::from_slice(&line).unwrap();
        assert_eq!(v["error"]["details"]["state"], "running");
        assert_eq!(*line.last().unwrap(), b'\n');
        assert_eq!(line.iter().filter(|&&b| b == b'\n').count(), 1);
        let v: Value = serde_json::from_slice(&response_line(None, &Ok(json!({})))).unwrap();
        assert!(v["id"].is_null());
        let v: Value = serde_json::from_slice(&event_line("state", &json!({"a": 1}))).unwrap();
        assert!(v.get("id").is_none() && v["event"] == "state");
    }
}
