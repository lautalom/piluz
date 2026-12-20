//! A minimal blocking HTTP/1.1 client for loopback Zulip servers.
//!
//! `zfixture` needs the raw JSON the server sent, which the typed `zapi` client does not keep,
//! and it may not pull in extra crates. The guard in `guard.rs` limits this client to plain
//! HTTP on loopback, so there is no TLS to handle. The container insists on proxy headers, so
//! every request carries `X-Forwarded-Proto: https` (the compose file trusts the Docker gateway).

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use serde_json::Value;

use crate::FixtureError;
use crate::guard::RealmTarget;

const TIMEOUT: Duration = Duration::from_secs(120);
const BOUNDARY: &str = "----zfixture-boundary-7d1c9e";

pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
}

impl Response {
    /// Parses the body as JSON and fails on a non-2xx status or `"result": "error"`.
    pub fn json(&self, what: &str) -> Result<Value, FixtureError> {
        let value: Value = serde_json::from_slice(&self.body).map_err(|_| {
            FixtureError::Http(format!("{what}: HTTP {} with a non-JSON body", self.status))
        })?;
        let ok = (200..300).contains(&self.status) && value["result"] != "error";
        if ok {
            Ok(value)
        } else {
            // The server message never echoes credentials.
            let msg = value["msg"].as_str().unwrap_or("");
            Err(FixtureError::Http(format!(
                "{what}: HTTP {} {msg}",
                self.status
            )))
        }
    }
}

pub struct Client {
    target: RealmTarget,
}

pub enum Body<'a> {
    None,
    Form(&'a [(&'a str, String)]),
    File { name: &'a str, bytes: &'a [u8] },
}

impl Client {
    pub fn new(target: RealmTarget) -> Self {
        Self { target }
    }

    pub fn request(
        &self,
        method: &str,
        path: &str,
        query: &[(&str, String)],
        auth: Option<(&str, &str)>,
        body: Body<'_>,
    ) -> Result<Response, FixtureError> {
        let mut target = format!("{}/api/v1/{path}", self.target.base_path);
        if !query.is_empty() {
            target.push('?');
            target.push_str(&encode_pairs(query));
        }
        let (content_type, payload): (Option<String>, Vec<u8>) = match body {
            Body::None => (None, Vec::new()),
            Body::Form(fields) => (
                Some("application/x-www-form-urlencoded".to_owned()),
                encode_pairs(fields).into_bytes(),
            ),
            Body::File { name, bytes } => {
                // The server only builds an inline image preview when the part says it is an image.
                let part_type = if name.ends_with(".png") {
                    "image/png"
                } else {
                    "application/octet-stream"
                };
                let mut data = format!(
                    "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: {part_type}\r\n\r\n"
                )
                .into_bytes();
                data.extend_from_slice(bytes);
                data.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
                (
                    Some(format!("multipart/form-data; boundary={BOUNDARY}")),
                    data,
                )
            }
        };
        let mut head = format!(
            "{method} {target} HTTP/1.1\r\nHost: {}\r\nUser-Agent: zfixture\r\nAccept: application/json\r\nConnection: close\r\nX-Forwarded-Proto: https\r\nContent-Length: {}\r\n",
            self.target.host_header,
            payload.len()
        );
        if let Some(ct) = content_type {
            head.push_str(&format!("Content-Type: {ct}\r\n"));
        }
        if let Some((user, key)) = auth {
            head.push_str(&format!(
                "Authorization: Basic {}\r\n",
                base64(format!("{user}:{key}").as_bytes())
            ));
        }
        head.push_str("\r\n");

        let mut stream = TcpStream::connect(self.target.connect_addr())
            .map_err(|e| FixtureError::Http(format!("connect: {e}")))?;
        stream.set_read_timeout(Some(TIMEOUT))?;
        stream.set_write_timeout(Some(TIMEOUT))?;
        stream.write_all(head.as_bytes())?;
        stream.write_all(&payload)?;
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw)?;
        parse_response(&raw)
    }
}

fn parse_response(raw: &[u8]) -> Result<Response, FixtureError> {
    let split = find(raw, b"\r\n\r\n")
        .ok_or_else(|| FixtureError::Http("truncated HTTP response".to_owned()))?;
    let head = String::from_utf8_lossy(&raw[..split]).into_owned();
    let body = &raw[split + 4..];
    let mut lines = head.lines();
    let status = lines
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| FixtureError::Http("malformed status line".to_owned()))?;
    let chunked = lines.any(|l| {
        let l = l.to_ascii_lowercase();
        l.starts_with("transfer-encoding:") && l.contains("chunked")
    });
    let body = if chunked {
        dechunk(body)?
    } else {
        body.to_vec()
    };
    Ok(Response { status, body })
}

fn dechunk(mut data: &[u8]) -> Result<Vec<u8>, FixtureError> {
    let bad = || FixtureError::Http("malformed chunked body".to_owned());
    let mut out = Vec::new();
    loop {
        let eol = find(data, b"\r\n").ok_or_else(bad)?;
        let size_text = String::from_utf8_lossy(&data[..eol]).into_owned();
        let size_hex = size_text.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_hex, 16).map_err(|_| bad())?;
        data = &data[eol + 2..];
        if size == 0 {
            return Ok(out);
        }
        if data.len() < size + 2 {
            return Err(bad());
        }
        out.extend_from_slice(&data[..size]);
        data = &data[size + 2..];
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn encode_pairs(pairs: &[(&str, String)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", percent_encode(k), percent_encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in input.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(char::from(TABLE[((n >> (18 - 6 * i)) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_rfc4648_vectors() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foob"), "Zm9vYg==");
    }

    #[test]
    fn parses_chunked_and_plain_bodies() -> Result<(), FixtureError> {
        let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nWiki\r\n5\r\npedia\r\n0\r\n\r\n";
        assert_eq!(parse_response(chunked)?.body, b"Wikipedia");
        let plain = b"HTTP/1.1 400 Bad\r\nContent-Length: 2\r\n\r\n{}";
        let r = parse_response(plain)?;
        assert_eq!((r.status, r.body.as_slice()), (400, &b"{}"[..]));
        Ok(())
    }

    #[test]
    fn percent_encodes_reserved_bytes() {
        assert_eq!(percent_encode("a b&c=é"), "a%20b%26c%3D%C3%A9");
    }
}
