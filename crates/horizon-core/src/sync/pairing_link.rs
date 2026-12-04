use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr};

use horizon_sync_protocol::{
    ProtocolValidationError, SHORT_PAIRING_CODE_CHARS, format_short_pairing_code, normalize_pairing_code,
};
use thiserror::Error;
use zeroize::Zeroizing;

const PAIRING_SCHEME_PREFIX: &str = "horizon://";
pub const MAX_PAIRING_LINK_LEN: usize = 512;
const MAX_DNS_HOST_LEN: usize = 253;
const MAX_DNS_LABEL_LEN: usize = 63;

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum PairingLinkError {
    #[error("pairing input must not be empty")]
    EmptyInput,
    #[error("pairing link exceeds maximum length of {MAX_PAIRING_LINK_LEN} bytes")]
    InputTooLong,
    #[error("pairing link must not contain whitespace or control characters")]
    ControlOrWhitespace,
    #[error("pairing link must use the horizon://pair scheme")]
    InvalidScheme,
    #[error("pairing link must not include userinfo credentials")]
    UnexpectedUserinfo,
    #[error("pairing link authority must be 'pair' with no extra path")]
    InvalidTarget,
    #[error("pairing link must not include a URL fragment")]
    UnexpectedFragment,
    #[error("pairing link is missing query parameters")]
    MissingQuery,
    #[error("pairing link query parameters are malformed")]
    MalformedQuery,
    #[error("pairing link contains an unknown query parameter")]
    UnknownParam,
    #[error("pairing link contains duplicate '{0}' query parameter")]
    DuplicateParam(&'static str),
    #[error("pairing link is missing '{0}' query parameter")]
    MissingParam(&'static str),
    #[error("pairing link 'home' parameter has an invalid host")]
    InvalidHost,
    #[error("pairing link 'home' parameter has an invalid port")]
    InvalidPort,
    #[error(transparent)]
    InvalidCode(#[from] ProtocolValidationError),
}

#[derive(Clone, PartialEq, Eq)]
pub struct PairingLink {
    pub host: String,
    pub port: Option<u16>,
    pub code: Zeroizing<String>,
}

impl PairingLink {
    /// Construct and validate a [`PairingLink`], normalizing the host and formatting `code` as `XXXX-XXXX`.
    ///
    /// # Errors
    /// Returns [`PairingLinkError`] if `host`, `port`, or `code` is invalid.
    pub fn new(host: &str, port: Option<u16>, code: &str) -> Result<Self, PairingLinkError> {
        if port == Some(0) {
            return Err(PairingLinkError::InvalidPort);
        }
        if has_forbidden_controls_or_spaces(host) {
            return Err(PairingLinkError::ControlOrWhitespace);
        }
        if host.contains('@') {
            return Err(PairingLinkError::UnexpectedUserinfo);
        }
        let normalized_host = normalize_host_only(host)?;
        let formatted_code = Zeroizing::new(normalize_link_short_code(code)?);
        Ok(Self {
            host: normalized_host,
            port,
            code: formatted_code,
        })
    }

    /// Parse a `horizon://pair?home=<host>[:<port>]&code=<XXXX-XXXX>` URI.
    ///
    /// # Errors
    /// Returns [`PairingLinkError`] if scheme, authority, path, fragment, userinfo, query parameters,
    /// host/port, or short pairing code validation fails.
    pub fn parse(input: &str) -> Result<Self, PairingLinkError> {
        if has_non_whitespace_controls(input) {
            return Err(PairingLinkError::ControlOrWhitespace);
        }
        let trimmed = input.trim_ascii();
        if trimmed.is_empty() {
            return Err(PairingLinkError::EmptyInput);
        }
        if trimmed.len() > MAX_PAIRING_LINK_LEN {
            return Err(PairingLinkError::InputTooLong);
        }
        if has_forbidden_controls_or_spaces(trimmed) {
            return Err(PairingLinkError::ControlOrWhitespace);
        }
        let Some(prefix) = trimmed.get(..PAIRING_SCHEME_PREFIX.len()) else {
            return Err(PairingLinkError::InvalidScheme);
        };
        if !prefix.eq_ignore_ascii_case(PAIRING_SCHEME_PREFIX) {
            return Err(PairingLinkError::InvalidScheme);
        }
        if trimmed.contains('#') {
            return Err(PairingLinkError::UnexpectedFragment);
        }
        let rest = &trimmed[PAIRING_SCHEME_PREFIX.len()..];
        let (target, query) = rest.split_once('?').ok_or(PairingLinkError::MissingQuery)?;
        if target.contains('@') {
            return Err(PairingLinkError::UnexpectedUserinfo);
        }
        if !target.eq_ignore_ascii_case("pair") {
            return Err(PairingLinkError::InvalidTarget);
        }
        let (home_raw, code_raw) = parse_exact_pair_query(query)?;
        let (host, port) = parse_home_endpoint(&home_raw)?;
        let code = Zeroizing::new(normalize_link_short_code(&code_raw)?);
        Ok(Self { host, port, code })
    }

    /// Canonical `XXXX-XXXX` display pairing code.
    #[must_use]
    pub fn canonical_code(&self) -> &str {
        &self.code
    }

    /// Canonical 8-character uppercase pairing code without hyphens (`XXXXXXXX`).
    #[must_use]
    pub fn normalized_code(&self) -> Zeroizing<String> {
        Zeroizing::new(normalize_pairing_code(&self.code).unwrap_or_else(|_| {
            self.code
                .bytes()
                .filter(|&b| b != b'-')
                .map(|b| char::from(b.to_ascii_uppercase()))
                .collect()
        }))
    }

    /// Build the `ws://<host>:<port>/sync` hub URL for this pairing link.
    #[must_use]
    pub fn ws_hub_url(&self, default_port: u16) -> String {
        let port = self.port.unwrap_or(default_port);
        format!("ws://{}:{port}/sync", self.uri_host())
    }

    fn uri_host(&self) -> String {
        if self.host.contains(':') && !self.host.starts_with('[') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        }
    }
}

impl fmt::Debug for PairingLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PairingLink")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("code", &"[REDACTED]")
            .finish()
    }
}

impl fmt::Display for PairingLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let host = self.uri_host();
        let code = self.code.as_str();
        match self.port {
            Some(port) => write!(f, "horizon://pair?home={host}:{port}&code={code}"),
            None => write!(f, "horizon://pair?home={host}&code={code}"),
        }
    }
}

/// Format a [`PairingLink`] as `horizon://pair?home=<host>[:<port>]&code=<XXXX-XXXX>`,
/// automatically bracketing IPv6 host literals.
#[must_use]
pub fn format_pairing_link(link: &PairingLink) -> String {
    link.to_string()
}

/// Parse a `horizon://pair?home=<host>[:<port>]&code=<XXXX-XXXX>` URI.
///
/// # Errors
/// Returns [`PairingLinkError`] if the URI or its host/port/code components are invalid.
pub fn parse_pairing_link(input: &str) -> Result<PairingLink, PairingLinkError> {
    PairingLink::parse(input)
}

#[derive(Clone, PartialEq, Eq)]
pub enum ParsedPairingInput {
    Link(PairingLink),
    Code(Zeroizing<String>),
}

impl fmt::Debug for ParsedPairingInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Link(link) => f.debug_tuple("Link").field(link).finish(),
            Self::Code(_) => f.write_str("Code([REDACTED])"),
        }
    }
}

/// Parse user-supplied pairing input as either a `horizon://pair?...` [`PairingLink`] or a normalized code.
///
/// # Errors
/// Returns [`PairingLinkError`] if `input` is empty, uses a non-`horizon://` URI scheme, or fails link/code validation.
pub fn parse_pairing_input(input: &str) -> Result<ParsedPairingInput, PairingLinkError> {
    if has_non_whitespace_controls(input) {
        return Err(PairingLinkError::ControlOrWhitespace);
    }
    let trimmed = input.trim_ascii();
    if trimmed.is_empty() {
        return Err(PairingLinkError::EmptyInput);
    }
    if trimmed.len() > MAX_PAIRING_LINK_LEN {
        return Err(PairingLinkError::InputTooLong);
    }
    if trimmed
        .get(..PAIRING_SCHEME_PREFIX.len())
        .is_some_and(|p| p.eq_ignore_ascii_case(PAIRING_SCHEME_PREFIX))
    {
        return PairingLink::parse(trimmed).map(ParsedPairingInput::Link);
    }
    if trimmed
        .bytes()
        .any(|b| matches!(b, b':' | b'/' | b'?' | b'\\' | b'@' | b'#'))
    {
        return Err(PairingLinkError::InvalidScheme);
    }
    normalize_pairing_code(trimmed)
        .map(|code| ParsedPairingInput::Code(Zeroizing::new(code)))
        .map_err(PairingLinkError::InvalidCode)
}

fn parse_exact_pair_query(query: &str) -> Result<(String, Zeroizing<String>), PairingLinkError> {
    if query.is_empty() {
        return Err(PairingLinkError::MissingQuery);
    }
    let (mut home, mut code) = (None, None);
    for pair in query.split('&') {
        if pair.is_empty() {
            return Err(PairingLinkError::MalformedQuery);
        }
        let (key, raw_val) = pair.split_once('=').ok_or(PairingLinkError::MalformedQuery)?;
        let decoded = Zeroizing::new(percent_decode_strict(raw_val)?);
        if has_forbidden_controls_or_spaces(&decoded) {
            return Err(PairingLinkError::ControlOrWhitespace);
        }
        match key {
            "home" => {
                if home.is_some() {
                    return Err(PairingLinkError::DuplicateParam("home"));
                }
                home = Some(decoded.to_string());
            }
            "code" => {
                if code.is_some() {
                    return Err(PairingLinkError::DuplicateParam("code"));
                }
                code = Some(decoded);
            }
            _ => return Err(PairingLinkError::UnknownParam),
        }
    }
    let home_val = home.ok_or(PairingLinkError::MissingParam("home"))?;
    let code_val = code.ok_or(PairingLinkError::MissingParam("code"))?;
    Ok((home_val, code_val))
}

fn percent_decode_strict(raw: &str) -> Result<String, PairingLinkError> {
    if !raw.contains('%') {
        return Ok(raw.to_string());
    }
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0usize;
    while idx < bytes.len() {
        if bytes[idx] == b'%' {
            let Some(&hi) = bytes.get(idx + 1) else {
                return Err(PairingLinkError::MalformedQuery);
            };
            let Some(&lo) = bytes.get(idx + 2) else {
                return Err(PairingLinkError::MalformedQuery);
            };
            let decoded = (hex_nibble(hi)? << 4) | hex_nibble(lo)?;
            out.push(decoded);
            idx += 3;
        } else {
            out.push(bytes[idx]);
            idx += 1;
        }
    }
    String::from_utf8(out).map_err(|_| PairingLinkError::MalformedQuery)
}

fn hex_nibble(byte: u8) -> Result<u8, PairingLinkError> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        _ => Err(PairingLinkError::MalformedQuery),
    }
}

pub(crate) fn parse_home_endpoint(home: &str) -> Result<(String, Option<u16>), PairingLinkError> {
    if home.is_empty() {
        return Err(PairingLinkError::InvalidHost);
    }
    if home.contains('@') {
        return Err(PairingLinkError::UnexpectedUserinfo);
    }
    if home.bytes().any(|b| matches!(b, b'/' | b'\\' | b'?' | b'#')) {
        return Err(PairingLinkError::InvalidHost);
    }
    if let Some(rest) = home.strip_prefix('[') {
        let (ipv6_raw, tail) = rest.split_once(']').ok_or(PairingLinkError::InvalidHost)?;
        let ipv6: Ipv6Addr = ipv6_raw.parse().map_err(|_| PairingLinkError::InvalidHost)?;
        let port = if tail.is_empty() {
            None
        } else if let Some(port_raw) = tail.strip_prefix(':') {
            Some(parse_nonzero_port(port_raw)?)
        } else {
            return Err(PairingLinkError::InvalidHost);
        };
        return Ok((format!("[{ipv6}]"), port));
    }
    if home.contains('[') || home.contains(']') {
        return Err(PairingLinkError::InvalidHost);
    }
    let mut parts = home.split(':');
    let host_raw = parts.next().unwrap_or("");
    let port_opt = match (parts.next(), parts.next()) {
        (None, None) => None,
        (Some(port_raw), None) => Some(parse_nonzero_port(port_raw)?),
        _ => return Err(PairingLinkError::InvalidHost),
    };
    let host = validate_host_or_ipv4(host_raw)?;
    Ok((host, port_opt))
}

fn normalize_host_only(host: &str) -> Result<String, PairingLinkError> {
    if host.is_empty() || host.bytes().any(|b| matches!(b, b'/' | b'\\' | b'?' | b'#')) {
        return Err(PairingLinkError::InvalidHost);
    }
    if let Some(inner) = host.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        let ipv6: Ipv6Addr = inner.parse().map_err(|_| PairingLinkError::InvalidHost)?;
        return Ok(format!("[{ipv6}]"));
    }
    if host.contains(':') {
        let ipv6: Ipv6Addr = host.parse().map_err(|_| PairingLinkError::InvalidHost)?;
        return Ok(format!("[{ipv6}]"));
    }
    validate_host_or_ipv4(host)
}

fn validate_host_or_ipv4(raw: &str) -> Result<String, PairingLinkError> {
    if !(1..=MAX_DNS_HOST_LEN).contains(&raw.len()) || !raw.is_ascii() {
        return Err(PairingLinkError::InvalidHost);
    }
    let last_label = raw.rsplit('.').next().unwrap_or("");
    if !last_label.is_empty() && last_label.bytes().all(|b| b.is_ascii_digit()) {
        let ipv4: Ipv4Addr = raw.parse().map_err(|_| PairingLinkError::InvalidHost)?;
        return Ok(ipv4.to_string());
    }
    for label in raw.split('.') {
        let valid_len = (1..=MAX_DNS_LABEL_LEN).contains(&label.len());
        let valid_edges = !label.starts_with('-') && !label.ends_with('-');
        let valid_chars = label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
        if !valid_len || !valid_edges || !valid_chars {
            return Err(PairingLinkError::InvalidHost);
        }
    }
    Ok(raw.to_ascii_lowercase())
}

fn parse_nonzero_port(raw: &str) -> Result<u16, PairingLinkError> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(PairingLinkError::InvalidPort);
    }
    let port: u16 = raw.parse().map_err(|_| PairingLinkError::InvalidPort)?;
    if port == 0 {
        return Err(PairingLinkError::InvalidPort);
    }
    Ok(port)
}

fn normalize_link_short_code(raw: &str) -> Result<String, PairingLinkError> {
    if has_forbidden_controls_or_spaces(raw) {
        return Err(PairingLinkError::ControlOrWhitespace);
    }
    let canonical = normalize_pairing_code(raw)?;
    if canonical.len() != SHORT_PAIRING_CODE_CHARS {
        return Err(PairingLinkError::InvalidCode(
            ProtocolValidationError::InvalidPairingCode("pairing link requires an 8-character short pairing code"),
        ));
    }
    format_short_pairing_code(&canonical).map_err(PairingLinkError::InvalidCode)
}

pub(crate) fn has_non_whitespace_controls(s: &str) -> bool {
    s.chars()
        .any(|c| (c.is_control() && !c.is_ascii_whitespace()) || is_bidi_control(c))
}

pub(crate) fn has_forbidden_controls_or_spaces(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_whitespace() || c.is_control() || is_bidi_control(c))
}

pub(crate) fn is_bidi_control(c: char) -> bool {
    matches!(
        c,
        '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairing_link_roundtrips_hostname_host_port_ipv4_and_ipv6_with_normalization() {
        let host_only =
            PairingLink::parse("horizon://pair?home=Studio-Box.Tailnet.TS.Net&code=abcd2345").expect("parse hostname");
        assert_eq!(host_only.host, "studio-box.tailnet.ts.net");
        assert_eq!(host_only.port, None);
        assert_eq!(host_only.code.as_str(), "ABCD-2345");
        assert_eq!(host_only.canonical_code(), "ABCD-2345");
        assert_eq!(host_only.normalized_code().as_str(), "ABCD2345");
        assert_eq!(
            host_only.to_string(),
            "horizon://pair?home=studio-box.tailnet.ts.net&code=ABCD-2345"
        );
        assert_eq!(host_only.ws_hub_url(8787), "ws://studio-box.tailnet.ts.net:8787/sync");
        assert_eq!(PairingLink::parse(&host_only.to_string()), Ok(host_only.clone()));

        let host_port = PairingLink::parse("HORIZON://PAIR?code=abcd-2345&home=studio-box.tailnet.ts.net:9443")
            .expect("parse host:port");
        assert_eq!(host_port.host, "studio-box.tailnet.ts.net");
        assert_eq!(host_port.port, Some(9443));
        assert_eq!(host_port.code.as_str(), "ABCD-2345");
        assert_eq!(
            host_port.to_string(),
            "horizon://pair?home=studio-box.tailnet.ts.net:9443&code=ABCD-2345"
        );
        assert_eq!(host_port.ws_hub_url(8787), "ws://studio-box.tailnet.ts.net:9443/sync");
        assert_eq!(PairingLink::parse(&host_port.to_string()), Ok(host_port));

        let ipv4 = PairingLink::parse("horizon://pair?home=100.64.0.1:8787&code=23456789").expect("parse ipv4");
        assert_eq!(ipv4.host, "100.64.0.1");
        assert_eq!(ipv4.port, Some(8787));
        assert_eq!(ipv4.code.as_str(), "2345-6789");
        assert_eq!(ipv4.ws_hub_url(9000), "ws://100.64.0.1:8787/sync");
        assert_eq!(PairingLink::parse(&ipv4.to_string()), Ok(ipv4));

        let ipv6_no_port =
            parse_pairing_link("horizon://pair?home=[fd7a:115c:a1e0::1]&code=wxyz6789").expect("parse ipv6 no port");
        assert_eq!(ipv6_no_port.host, "[fd7a:115c:a1e0::1]");
        assert_eq!(ipv6_no_port.port, None);
        assert_eq!(
            format_pairing_link(&ipv6_no_port),
            "horizon://pair?home=[fd7a:115c:a1e0::1]&code=WXYZ-6789"
        );
        assert_eq!(ipv6_no_port.ws_hub_url(8787), "ws://[fd7a:115c:a1e0::1]:8787/sync");

        let ipv6 =
            PairingLink::parse("horizon://pair?home=[FD7A:115C:A1E0::1]:8787&code=wxyz-6789").expect("parse ipv6");
        assert_eq!(ipv6.host, "[fd7a:115c:a1e0::1]");
        assert_eq!(ipv6.port, Some(8787));
        assert_eq!(ipv6.code.as_str(), "WXYZ-6789");
        assert_eq!(
            format_pairing_link(&ipv6),
            "horizon://pair?home=[fd7a:115c:a1e0::1]:8787&code=WXYZ-6789"
        );
        assert_eq!(ipv6.ws_hub_url(8787), "ws://[fd7a:115c:a1e0::1]:8787/sync");
        assert_eq!(PairingLink::parse(&ipv6.to_string()), Ok(ipv6.clone()));
        assert_eq!(PairingLink::new("fd7a:115c:a1e0::1", Some(8787), "wxyz6789"), Ok(ipv6));
        let manual_unbracketed = PairingLink {
            host: "fd7a:115c:a1e0::1".into(),
            port: Some(8787),
            code: Zeroizing::new("WXYZ-6789".into()),
        };
        assert_eq!(
            format_pairing_link(&manual_unbracketed),
            "horizon://pair?home=[fd7a:115c:a1e0::1]:8787&code=WXYZ-6789"
        );
        assert!(!format!("{host_only:?}").contains("ABCD"));
    }

    #[test]
    fn parse_pairing_input_dispatches_links_and_codes_and_rejects_hostile_urls() {
        let parsed_link = parse_pairing_input("  horizon://pair?home=100.64.0.1&code=abcd2345\n").expect("link");
        assert_eq!(
            parsed_link,
            ParsedPairingInput::Link(PairingLink::new("100.64.0.1", None, "ABCD-2345").expect("expected link"))
        );
        assert!(!format!("{parsed_link:?}").contains("ABCD"));

        let parsed_code = parse_pairing_input("  abcd-2345 ").expect("short code");
        assert_eq!(parsed_code, ParsedPairingInput::Code(Zeroizing::new("ABCD2345".into())));
        assert!(!format!("{parsed_code:?}").contains("ABCD"));

        let legacy_code = parse_pairing_input("pair_0123456789abcdef").expect("legacy code");
        assert_eq!(
            legacy_code,
            ParsedPairingInput::Code(Zeroizing::new("pair_0123456789abcdef".into()))
        );

        let hostile_inputs = [
            "",
            "   ",
            "http://pair?home=100.64.0.1&code=ABCD-2345",
            "https://evil.example/pair?home=100.64.0.1&code=ABCD-2345",
            "ws://100.64.0.1:8787/sync",
            "javascript:alert(1)//0123456789abcdef",
            "file:///etc/passwd",
            "horizon:/pair?home=100.64.0.1&code=ABCD-2345",
            "horizon://evil?home=100.64.0.1&code=ABCD-2345",
            "horizon://user@pair?home=100.64.0.1&code=ABCD-2345",
            "horizon://pair/?home=100.64.0.1&code=ABCD-2345",
            "horizon://pair/subpath?home=100.64.0.1&code=ABCD-2345",
            "horizon://pair?home=100.64.0.1&code=ABCD-2345#frag",
            "horizon://pair?home=user@100.64.0.1&code=ABCD-2345",
            "horizon://pair?home=user%40100.64.0.1&code=ABCD-2345",
            "horizon://pair?home=100.64.0.1%20&code=ABCD-2345",
            "horizon://pair?home=100.64.0.1%00&code=ABCD-2345",
            "horizon://pair?home=100.64.0.1/path&code=ABCD-2345",
            "horizon://pair?home=100.64.0.1:0&code=ABCD-2345",
            "horizon://pair?home=100.64.0.1:70000&code=ABCD-2345",
            "horizon://pair?home=999.999.999.999&code=ABCD-2345",
            "horizon://pair?home=fd7a:115c:a1e0::1&code=ABCD-2345",
            "horizon://pair?home=fd7a:115c:a1e0::1:8787&code=ABCD-2345",
            "horizon://pair?home=[fd7a:115c:a1e0::1]:0&code=ABCD-2345",
            "horizon://pair?home=100.64.0.1&home=10.0.0.1&code=ABCD-2345",
            "horizon://pair?home=100.64.0.1&code=ABCD-2345&code=2345-6789",
            "horizon://pair?home=100.64.0.1&code=ABCD-2345&extra=1",
            "horizon://pair?home=100.64.0.1",
            "horizon://pair?code=ABCD-2345",
            "horizon://pair?home=100.64.0.1&code=0BCD-2345",
            "horizon://pair?home=100.64.0.1&code=1BCD-2345",
            "horizon://pair?home=100.64.0.1&code=IBCD-2345",
            "horizon://pair?home=100.64.0.1&code=OBCD-2345",
            "horizon://pair?home=100.64.0.1&code=pair_0123456789abcdef",
            "horizon://pair?home=100.64.0.1&code=ABCD-2345\u{202e}",
        ];
        for bad in hostile_inputs {
            assert!(
                PairingLink::parse(bad).is_err(),
                "expected PairingLink::parse error for {bad:?}"
            );
            assert!(
                parse_pairing_input(bad).is_err(),
                "expected parse_pairing_input error for {bad:?}"
            );
        }
    }
}
