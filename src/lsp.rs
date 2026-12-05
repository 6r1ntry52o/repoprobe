use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::collections::VecDeque;
use std::io::{BufRead, Read, Write};
use std::time::Duration;

pub fn encode_message(value: &Value) -> Result<Vec<u8>> {
    let body = serde_json::to_vec(value)?;
    Ok([
        format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes(),
        body,
    ]
    .concat())
}

#[derive(Default)]
pub struct FramingBuffer {
    bytes: Vec<u8>,
    messages: VecDeque<Value>,
}

impl FramingBuffer {
    pub fn push(&mut self, bytes: &[u8]) -> Result<()> {
        self.bytes.extend_from_slice(bytes);
        while let Some(header_end) = self.bytes.windows(4).position(|part| part == b"\r\n\r\n") {
            let header =
                std::str::from_utf8(&self.bytes[..header_end]).context("invalid LSP header")?;
            let mut length = None;
            for line in header.split("\r\n") {
                if let Some(value) = line
                    .strip_prefix("Content-Length:")
                    .or_else(|| line.strip_prefix("content-length:"))
                {
                    length = Some(
                        value
                            .trim()
                            .parse::<usize>()
                            .context("invalid Content-Length")?,
                    );
                }
            }
            let length = length.context("LSP message has no Content-Length")?;
            let body_start = header_end + 4;
            if self.bytes.len() < body_start + length {
                break;
            }
            let body = self.bytes[body_start..body_start + length].to_vec();
            self.bytes.drain(..body_start + length);
            self.messages
                .push_back(serde_json::from_slice(&body).context("invalid LSP JSON")?);
        }
        Ok(())
    }

    pub fn pop(&mut self) -> Option<Value> {
        self.messages.pop_front()
    }
}

pub fn read_message<R: Read>(reader: &mut R) -> Result<Value> {
    let mut header = Vec::new();
    loop {
        let mut byte = [0];
        if reader.read_exact(&mut byte).is_err() {
            bail!("clangd closed its output");
        }
        header.push(byte[0]);
        if header.ends_with(b"\r\n\r\n") {
            break;
        }
        if header.len() > 8192 {
            bail!("clangd sent an oversized LSP header");
        }
    }
    let mut framing = FramingBuffer::default();
    framing.push(&header)?;
    let text = std::str::from_utf8(&header).context("invalid LSP header")?;
    let length = text
        .lines()
        .find_map(|line| line.strip_prefix("Content-Length:"))
        .context("LSP message has no Content-Length")?
        .trim()
        .parse::<usize>()?;
    let mut body = vec![0; length];
    reader.read_exact(&mut body).context("truncated LSP body")?;
    framing.push(&body)?;
    framing.pop().context("missing LSP message")
}

pub fn write_message<W: Write>(writer: &mut W, value: &Value) -> Result<()> {
    writer.write_all(&encode_message(value)?)?;
    writer.flush()?;
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProgressAction {
    Waiting,
    Continue,
    Finished,
}

#[derive(Debug, Default)]
pub struct IndexProgress {
    active: bool,
    began: bool,
    generation: u64,
    end_generation: u64,
    pub percentage: Option<u64>,
    pub done: Option<u64>,
    pub total: Option<u64>,
    pub message: String,
    last_kind: Option<&'static str>,
}

impl IndexProgress {
    pub fn apply(&mut self, value: &Value) {
        self.last_kind = None;
        if value.get("token").and_then(Value::as_str).or_else(|| {
            value
                .get("params")
                .and_then(|params| params.get("token"))
                .and_then(Value::as_str)
        }) != Some("backgroundIndexProgress")
        {
            return;
        }
        let params = value.get("params").and_then(|params| params.get("value"));
        let Some(params) = params.or_else(|| value.get("value")) else {
            return;
        };
        match params.get("kind").and_then(Value::as_str) {
            Some("begin") => {
                self.last_kind = Some("begin");
                self.active = true;
                self.began = true;
                self.generation += 1;
                self.message = params
                    .get("title")
                    .or_else(|| params.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("indexing")
                    .to_string();
                self.update_counts(params);
            }
            Some("report") => {
                self.last_kind = Some("report");
                self.message = params
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("indexing")
                    .to_string();
                self.update_counts(params);
            }
            Some("end") => {
                self.last_kind = Some("end");
                self.active = false;
                self.end_generation = self.generation;
            }
            _ => {}
        }
    }

    fn update_counts(&mut self, params: &Value) {
        self.percentage = params.get("percentage").and_then(Value::as_u64);
        if let Some(message) = params.get("message").and_then(Value::as_str)
            && let Some((done, total)) = message.split_once('/')
            && let (Ok(done), Ok(total)) = (done.trim().parse(), total.trim().parse())
        {
            self.done = Some(done);
            self.total = Some(total);
            self.percentage = done.saturating_mul(100).checked_div(total);
        }
    }

    pub fn action(&self, since_open: Duration, since_end: Option<Duration>) -> ProgressAction {
        if self.began {
            if self.active {
                ProgressAction::Continue
            } else if self.end_generation == self.generation
                && since_end.is_some_and(|elapsed| elapsed >= Duration::from_secs(3))
            {
                ProgressAction::Finished
            } else {
                ProgressAction::Waiting
            }
        } else if since_open >= Duration::from_secs(120) {
            ProgressAction::Finished
        } else {
            ProgressAction::Waiting
        }
    }

    pub fn timed_out(&self) -> bool {
        !self.began
    }

    pub fn last_kind(&self) -> Option<&'static str> {
        self.last_kind
    }
}

pub fn read_available<R: BufRead>(reader: &mut R) -> Result<Option<Value>> {
    if reader.fill_buf()?.is_empty() {
        Ok(None)
    } else {
        Ok(Some(read_message(reader)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn framing_handles_split_and_joined_messages() {
        let first = json!({"id": 1, "text": "日本語"});
        let second = json!({"id": 2});
        let bytes = [
            encode_message(&first).unwrap(),
            encode_message(&second).unwrap(),
        ]
        .concat();
        let mut parser = FramingBuffer::default();
        for byte in &bytes[..7] {
            parser.push(std::slice::from_ref(byte)).unwrap();
        }
        parser.push(&bytes[7..]).unwrap();
        assert_eq!(parser.pop(), Some(first));
        assert_eq!(parser.pop(), Some(second));
        assert!(parser.pop().is_none());
    }

    #[test]
    fn progress_requires_a_quiet_period_after_end() {
        let mut progress = IndexProgress::default();
        progress.apply(&json!({"token":"backgroundIndexProgress","value":{"kind":"begin"}}));
        progress.apply(&json!({"token":"backgroundIndexProgress","value":{"kind":"end"}}));
        assert_eq!(
            progress.action(Duration::from_secs(1), Some(Duration::from_secs(2))),
            ProgressAction::Waiting
        );
        progress.apply(&json!({"token":"backgroundIndexProgress","value":{"kind":"begin"}}));
        progress.apply(&json!({"token":"backgroundIndexProgress","value":{"kind":"end"}}));
        assert_eq!(
            progress.action(Duration::from_secs(4), Some(Duration::from_secs(3))),
            ProgressAction::Finished
        );
    }

    #[test]
    fn progress_times_out_without_begin() {
        let progress = IndexProgress::default();
        assert_eq!(
            progress.action(Duration::from_secs(120), None),
            ProgressAction::Finished
        );
        assert!(progress.timed_out());
    }

    #[test]
    fn progress_ignores_other_tokens() {
        let mut progress = IndexProgress::default();
        progress.apply(&json!({"token":"other","value":{"kind":"end"}}));
        assert_eq!(progress.last_kind(), None);
    }
}
