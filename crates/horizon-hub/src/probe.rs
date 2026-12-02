use std::fmt::Write as _;
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::time::{Duration, Instant};

use horizon_sync_protocol::{MAX_LABEL_CHARS, PROTOCOL_VERSION, sanitize_label, validate_sync_id};

use crate::server::SharedHub;
use crate::{DEFAULT_HOME_NAME, SYNC_PROBE_PATH, SYNC_PROBE_VERSION};

const PROBE_REQ_PREFIX: &[u8] = b"GET /sync/probe";
const MAX_PROBE_REQ_BYTES: usize = 4_096;
const PEEK_POLL_STEP: Duration = Duration::from_millis(2);

pub(crate) fn try_serve_probe(stream: &mut TcpStream, shared: &SharedHub, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    if !peek_matches_probe(stream, deadline) {
        return false;
    }
    serve_probe_http(stream, shared, deadline);
    true
}

fn peek_matches_probe(stream: &TcpStream, deadline: Instant) -> bool {
    let mut buf = [0u8; PROBE_REQ_PREFIX.len() + 1];
    let mut last_len = 0usize;
    loop {
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            return false;
        }
        let _ = stream.set_read_timeout(Some(rem));
        let n = match stream.peek(&mut buf) {
            Ok(0) => return false,
            Ok(n) => n,
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(_) => return false,
        };
        let prefix_len = n.min(PROBE_REQ_PREFIX.len());
        if buf[..prefix_len] != PROBE_REQ_PREFIX[..prefix_len] {
            return false;
        }
        if n > PROBE_REQ_PREFIX.len() {
            return matches!(buf[PROBE_REQ_PREFIX.len()], b' ' | b'?');
        }
        if n == last_len {
            std::thread::sleep(rem.min(PEEK_POLL_STEP));
        }
        last_len = n;
    }
}

fn serve_probe_http(stream: &mut TcpStream, shared: &SharedHub, deadline: Instant) {
    let mut req_buf = [0u8; MAX_PROBE_REQ_BYTES];
    let mut total = 0usize;
    let header_end = loop {
        let rem = deadline.saturating_duration_since(Instant::now());
        if total >= MAX_PROBE_REQ_BYTES || rem.is_zero() {
            let _ = write_http_response(
                stream,
                "400 Bad Request",
                "text/plain; charset=utf-8",
                b"bad probe request",
            );
            return;
        }
        let _ = stream.set_read_timeout(Some(rem));
        match stream.read(&mut req_buf[total..]) {
            Ok(0) => return,
            Ok(n) => {
                let scan_from = total.saturating_sub(3);
                total = total.saturating_add(n);
                if let Some(rel) = req_buf[scan_from..total].windows(4).position(|w| w == b"\r\n\r\n") {
                    break scan_from + rel + 4;
                }
            }
            Err(err) if err.kind() == ErrorKind::Interrupted => {}
            Err(_) => return,
        }
    };
    let line_end = req_buf[..header_end].windows(2).position(|w| w == b"\r\n").unwrap_or(0);
    let valid = std::str::from_utf8(&req_buf[..line_end]).is_ok_and(is_valid_probe_request_line);
    if !valid {
        let _ = write_http_response(
            stream,
            "400 Bad Request",
            "text/plain; charset=utf-8",
            b"bad probe request",
        );
        return;
    }
    let body = build_probe_json(shared);
    let rem = deadline.saturating_duration_since(Instant::now());
    if !rem.is_zero() {
        let _ = stream.set_write_timeout(Some(rem));
        let _ = write_http_response(stream, "200 OK", "application/json", body.as_bytes());
    }
}

fn is_valid_probe_request_line(line: &str) -> bool {
    let mut parts = line.split_whitespace();
    let Some(method) = parts.next() else {
        return false;
    };
    let Some(target) = parts.next() else {
        return false;
    };
    let Some(version) = parts.next() else {
        return false;
    };
    method == "GET"
        && target.split('?').next() == Some(SYNC_PROBE_PATH)
        && matches!(version, "HTTP/1.0" | "HTTP/1.1")
        && parts.next().is_none()
}

fn build_probe_json(shared: &SharedHub) -> String {
    let (cfg_home_name, online_node) = {
        let st = shared.lock();
        (
            st.config.home_name.clone(),
            st.store.primary_online_node().ok().flatten(),
        )
    };
    format_probe_json(&cfg_home_name, online_node.as_ref())
}

fn format_probe_json(cfg_home_name: &str, online_node: Option<&(String, String)>) -> String {
    let configured = sanitize_label(cfg_home_name, MAX_LABEL_CHARS);
    let (raw_node_id, online_name) = online_node.map_or_else(
        || ("", String::new()),
        |(nid, name)| (nid.as_str(), sanitize_label(name, MAX_LABEL_CHARS)),
    );
    let home_name = if !configured.is_empty() {
        configured
    } else if !online_name.is_empty() {
        online_name
    } else {
        DEFAULT_HOME_NAME.to_string()
    };
    let node_id = if validate_sync_id(raw_node_id, "probe.node_id").is_ok() {
        raw_node_id
    } else {
        ""
    };
    let esc_name = escape_json_str(&home_name);
    let esc_node = escape_json_str(node_id);
    format!(
        r#"{{"horizon_sync_probe":{SYNC_PROBE_VERSION},"protocol_version":{PROTOCOL_VERSION},"home_name":"{esc_name}","node_id":"{esc_node}"}}"#
    )
}

fn escape_json_str(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

fn write_http_response(stream: &mut TcpStream, status: &str, content_type: &str, body: &[u8]) -> std::io::Result<()> {
    let len = body.len();
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nCache-Control: no-store\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()?;
    let _ = stream.shutdown(Shutdown::Write);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{escape_json_str, format_probe_json, is_valid_probe_request_line};

    #[test]
    fn request_line_accepts_only_get_sync_probe_http1() {
        assert!(is_valid_probe_request_line("GET /sync/probe HTTP/1.1"));
        assert!(is_valid_probe_request_line("GET /sync/probe?v=2 HTTP/1.0"));
        assert!(!is_valid_probe_request_line("POST /sync/probe HTTP/1.1"));
        assert!(!is_valid_probe_request_line("GET /sync HTTP/1.1"));
        assert!(!is_valid_probe_request_line("GET /sync/probe/extra HTTP/1.1"));
        assert!(!is_valid_probe_request_line("GET /sync/probe HTTP/2.0"));
        assert!(!is_valid_probe_request_line("GET /sync/probe HTTP/1.1 extra"));
    }

    #[test]
    fn format_probe_json_sanitizes_and_escapes_without_leaking_fields() {
        let fallback = format_probe_json("", None);
        assert_eq!(
            fallback,
            r#"{"horizon_sync_probe":1,"protocol_version":2,"home_name":"Horizon Home","node_id":""}"#
        );

        let online = (String::from("studio-node"), String::from("Studio \"Lab\" \\ Box\n"));
        let from_node = format_probe_json("   ", Some(&online));
        assert_eq!(
            from_node,
            r#"{"horizon_sync_probe":1,"protocol_version":2,"home_name":"Studio \"Lab\" \\ Box","node_id":"studio-node"}"#
        );

        let configured = format_probe_json("Ålesund\tHome\x07", Some(&online));
        assert_eq!(
            configured,
            r#"{"horizon_sync_probe":1,"protocol_version":2,"home_name":"Ålesund Home","node_id":"studio-node"}"#
        );
        assert_eq!(escape_json_str("a\"b\\c\x01"), "a\\\"b\\\\c\\u0001");
    }
}
