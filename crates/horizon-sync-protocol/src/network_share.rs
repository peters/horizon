use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use crate::sanitize::ensure;
use crate::{
    MAX_LABEL_CHARS, NetworkShareOffer, NetworkStreamClose, NetworkStreamData, NetworkStreamOpen, NetworkStreamOutcome,
    NetworkStreamResult, NetworkStreamWindow, ProtocolValidationError, sanitize_label,
};

pub const MAX_NETWORK_SHARE_CIDRS: usize = 8;
pub const MAX_NETWORK_SHARE_STREAMS: usize = 16;
pub const MAX_NETWORK_STREAM_DATA_BYTES: usize = 32_768;
pub const NETWORK_STREAM_INITIAL_WINDOW_BYTES: u32 = 262_144;
pub const MAX_NETWORK_STREAM_HOST_BYTES: usize = 253;
pub const NETWORK_STREAM_CONNECT_TIMEOUT_MS: u64 = 10_000;
pub const MIN_NETWORK_SHARE_IPV4_PREFIX: u8 = 16;
pub const MIN_NETWORK_SHARE_IPV6_PREFIX: u8 = 48;

type VResult<T = ()> = Result<T, ProtocolValidationError>;
use ProtocolValidationError as VErr;

/// A validated private IPv4 or IPv6 CIDR range allowed in [`NetworkShareOffer`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NetworkCidr {
    V4 { network: Ipv4Addr, prefix: u8 },
    V6 { network: Ipv6Addr, prefix: u8 },
}

impl NetworkCidr {
    /// Returns `true` when `ip` lies inside this CIDR range.
    #[must_use]
    pub fn contains(&self, ip: IpAddr) -> bool {
        match (*self, ip) {
            (Self::V4 { network, prefix }, IpAddr::V4(addr)) => {
                (u32::from(addr) & ipv4_mask(prefix)) == u32::from(network)
            }
            (Self::V6 { network, prefix }, IpAddr::V6(addr)) => {
                (u128::from(addr) & ipv6_mask(prefix)) == u128::from(network)
            }
            _ => false,
        }
    }
}

impl fmt::Display for NetworkCidr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::V4 { network, prefix } => write!(f, "{network}/{prefix}"),
            Self::V6 { network, prefix } => write!(f, "{network}/{prefix}"),
        }
    }
}

const fn ipv4_mask(prefix: u8) -> u32 {
    if prefix == 0 { 0 } else { u32::MAX << (32 - prefix) }
}

const fn ipv6_mask(prefix: u8) -> u128 {
    if prefix == 0 { 0 } else { u128::MAX << (128 - prefix) }
}

const fn is_allowed_private_ipv4(network: Ipv4Addr) -> bool {
    let [a, b, _, _] = network.octets();
    a == 10 || (a == 172 && matches!(b, 16..=31)) || (a == 192 && b == 168) || (a == 169 && b == 254)
}

const fn is_allowed_private_ipv6(network: Ipv6Addr) -> bool {
    (network.segments()[0] & 0xfe00) == 0xfc00
}

/// Parse one private IPv4 (`/16`..=`/32`) or IPv6 (`/48`..=`/128`) CIDR range.
///
/// Allowed parent ranges are `10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`,
/// `169.254.0.0/16`, and `fc00::/7`. CGNAT (`100.64.0.0/10`), loopback,
/// link-local IPv6, multicast, and public ranges are refused.
///
/// # Errors
/// Returns [`ProtocolValidationError::InvalidPayload`] when `raw` is not a valid allowed private CIDR.
pub fn parse_private_cidr(raw: &str) -> Result<NetworkCidr, ProtocolValidationError> {
    let (ip_str, prefix_str) = raw
        .split_once('/')
        .ok_or(VErr::InvalidPayload("network_share_offer.cidrs"))?;
    ensure(
        !prefix_str.is_empty() && prefix_str.bytes().all(|b| b.is_ascii_digit()),
        VErr::InvalidPayload("network_share_offer.cidrs"),
    )?;
    let prefix: u8 = prefix_str
        .parse()
        .map_err(|_| VErr::InvalidPayload("network_share_offer.cidrs"))?;
    let ip: IpAddr = ip_str
        .parse()
        .map_err(|_| VErr::InvalidPayload("network_share_offer.cidrs"))?;
    match ip {
        IpAddr::V4(v4) => {
            ensure(
                (MIN_NETWORK_SHARE_IPV4_PREFIX..=32).contains(&prefix),
                VErr::InvalidPayload("network_share_offer.cidrs"),
            )?;
            let network = Ipv4Addr::from(u32::from(v4) & ipv4_mask(prefix));
            ensure(
                is_allowed_private_ipv4(network),
                VErr::InvalidPayload("network_share_offer.cidrs"),
            )?;
            Ok(NetworkCidr::V4 { network, prefix })
        }
        IpAddr::V6(v6) => {
            ensure(
                (MIN_NETWORK_SHARE_IPV6_PREFIX..=128).contains(&prefix),
                VErr::InvalidPayload("network_share_offer.cidrs"),
            )?;
            let network = Ipv6Addr::from(u128::from(v6) & ipv6_mask(prefix));
            ensure(
                is_allowed_private_ipv6(network),
                VErr::InvalidPayload("network_share_offer.cidrs"),
            )?;
            Ok(NetworkCidr::V6 { network, prefix })
        }
    }
}

/// Returns `true` when `host` is either a non-IP DNS name (resolved by the device)
/// or an IP literal inside at least one of `cidrs`.
#[must_use]
pub fn host_allowed_by_cidrs(host: &str, cidrs: &[NetworkCidr]) -> bool {
    match host.parse::<IpAddr>() {
        Ok(ip) => cidrs.iter().any(|cidr| cidr.contains(ip)),
        Err(_) => true,
    }
}

/// Validate a target host for [`NetworkStreamOpen`]: an IP literal or DNS hostname of `1..=253` ASCII bytes.
///
/// # Errors
/// Returns [`ProtocolValidationError`] when `host` is empty, oversized, or syntactically invalid.
pub fn validate_network_stream_host(host: &str) -> Result<(), ProtocolValidationError> {
    ensure(!host.is_empty(), VErr::InvalidPayload("network_stream_open.host"))?;
    ensure(
        host.len() <= MAX_NETWORK_STREAM_HOST_BYTES,
        VErr::FieldTooLong("network_stream_open.host", MAX_NETWORK_STREAM_HOST_BYTES),
    )?;
    ensure(
        host.bytes().all(|b| b.is_ascii_graphic()),
        VErr::InvalidPayload("network_stream_open.host"),
    )?;
    if host.parse::<IpAddr>().is_ok() {
        return Ok(());
    }
    let trimmed = host.strip_suffix('.').unwrap_or(host);
    ensure(!trimmed.is_empty(), VErr::InvalidPayload("network_stream_open.host"))?;
    let mut last_label = "";
    for label in trimmed.split('.') {
        let bytes = label.as_bytes();
        let valid_label = (1..=63).contains(&bytes.len())
            && bytes[0] != b'-'
            && bytes[bytes.len() - 1] != b'-'
            && bytes
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
        ensure(valid_label, VErr::InvalidPayload("network_stream_open.host"))?;
        last_label = label;
    }
    ensure(
        !last_label.bytes().all(|b| b.is_ascii_digit()),
        VErr::InvalidPayload("network_stream_open.host"),
    )?;
    Ok(())
}

pub(crate) fn sanitize_network_share_offer(mut offer: NetworkShareOffer) -> VResult<NetworkShareOffer> {
    offer.label = sanitize_label(&offer.label, MAX_LABEL_CHARS);
    ensure(
        offer.cidrs.len() <= MAX_NETWORK_SHARE_CIDRS,
        VErr::CountExceeded("network_share_offer.cidrs", offer.cidrs.len(), MAX_NETWORK_SHARE_CIDRS),
    )?;
    if offer.active {
        ensure(
            !offer.cidrs.is_empty(),
            VErr::InvalidPayload("network_share_offer.cidrs"),
        )?;
        let mut clean = Vec::with_capacity(offer.cidrs.len());
        for raw in &offer.cidrs {
            let cidr = parse_private_cidr(raw)?;
            let text = cidr.to_string();
            if !clean.contains(&text) {
                clean.push(text);
            }
        }
        offer.cidrs = clean;
    } else {
        offer.cidrs.clear();
    }
    Ok(offer)
}

pub(crate) fn sanitize_network_stream_open(open: NetworkStreamOpen) -> VResult<NetworkStreamOpen> {
    ensure(
        open.stream_id > 0,
        VErr::InvalidPayload("network_stream_open.stream_id"),
    )?;
    validate_network_stream_host(&open.host)?;
    ensure(
        (1..=u32::from(u16::MAX)).contains(&open.port),
        VErr::InvalidPayload("network_stream_open.port"),
    )?;
    Ok(open)
}

pub(crate) fn sanitize_network_stream_result(mut result: NetworkStreamResult) -> VResult<NetworkStreamResult> {
    ensure(
        result.stream_id > 0,
        VErr::InvalidPayload("network_stream_result.stream_id"),
    )?;
    result.outcome = NetworkStreamOutcome::try_from(result.outcome).map_or(0, |v| v as i32);
    Ok(result)
}

pub(crate) fn sanitize_network_stream_data(data: NetworkStreamData) -> VResult<NetworkStreamData> {
    ensure(
        data.stream_id > 0,
        VErr::InvalidPayload("network_stream_data.stream_id"),
    )?;
    ensure(!data.data.is_empty(), VErr::InvalidPayload("network_stream_data.data"))?;
    ensure(
        data.data.len() <= MAX_NETWORK_STREAM_DATA_BYTES,
        VErr::FieldTooLong("network_stream_data.data", MAX_NETWORK_STREAM_DATA_BYTES),
    )?;
    Ok(data)
}

pub(crate) fn sanitize_network_stream_window(window: NetworkStreamWindow) -> VResult<NetworkStreamWindow> {
    ensure(
        window.stream_id > 0,
        VErr::InvalidPayload("network_stream_window.stream_id"),
    )?;
    ensure(
        (1..=NETWORK_STREAM_INITIAL_WINDOW_BYTES).contains(&window.credit_bytes),
        VErr::InvalidPayload("network_stream_window.credit_bytes"),
    )?;
    Ok(window)
}

pub(crate) fn sanitize_network_stream_close(close: NetworkStreamClose) -> VResult<NetworkStreamClose> {
    ensure(
        close.stream_id > 0,
        VErr::InvalidPayload("network_stream_close.stream_id"),
    )?;
    Ok(close)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        CAPABILITY_NETWORK_SHARE_V1, EnvelopePayload, SyncEnvelope, decode_and_sanitize_envelope, encode_envelope,
        validate_sync_id,
    };

    fn roundtrip(payload: EnvelopePayload) -> Result<EnvelopePayload, crate::WireCodecError> {
        let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) })?;
        Ok(decode_and_sanitize_envelope(&bytes)?.payload.expect("payload"))
    }

    #[test]
    fn sync_network_share_capability_and_messages_roundtrip() {
        assert!(validate_sync_id(CAPABILITY_NETWORK_SHARE_V1, "capability").is_ok());
        assert_eq!(CAPABILITY_NETWORK_SHARE_V1, "network-share-v1");

        let offer = roundtrip(EnvelopePayload::NetworkShareOffer(NetworkShareOffer {
            active: true,
            label: "  Friend\x07 LAN\n".into(),
            cidrs: vec![
                "192.168.1.42/24".into(),
                "192.168.1.0/24".into(),
                "fd12:3456:789a::1/64".into(),
            ],
        }))
        .expect("valid offer");
        assert_eq!(
            offer,
            EnvelopePayload::NetworkShareOffer(NetworkShareOffer {
                active: true,
                label: "Friend LAN".into(),
                cidrs: vec!["192.168.1.0/24".into(), "fd12:3456:789a::/64".into()],
            })
        );

        let inactive = roundtrip(EnvelopePayload::NetworkShareOffer(NetworkShareOffer {
            active: false,
            label: String::new(),
            cidrs: vec!["not-checked-when-inactive".into()],
        }))
        .expect("inactive offer");
        assert_eq!(
            inactive,
            EnvelopePayload::NetworkShareOffer(NetworkShareOffer {
                active: false,
                label: String::new(),
                cidrs: Vec::new(),
            })
        );

        let open = EnvelopePayload::NetworkStreamOpen(NetworkStreamOpen {
            stream_id: 7,
            host: "printer.local".into(),
            port: 8080,
        });
        assert_eq!(roundtrip(open.clone()).expect("open"), open);

        let res = EnvelopePayload::NetworkStreamResult(NetworkStreamResult {
            stream_id: 7,
            outcome: NetworkStreamOutcome::Opened as i32,
        });
        assert_eq!(roundtrip(res.clone()).expect("result"), res);

        let unknown_res = roundtrip(EnvelopePayload::NetworkStreamResult(NetworkStreamResult {
            stream_id: 7,
            outcome: 99,
        }))
        .expect("unknown outcome maps to unspecified");
        assert_eq!(
            unknown_res,
            EnvelopePayload::NetworkStreamResult(NetworkStreamResult {
                stream_id: 7,
                outcome: NetworkStreamOutcome::Unspecified as i32,
            })
        );

        let data = EnvelopePayload::NetworkStreamData(NetworkStreamData {
            stream_id: 7,
            data: vec![0xab; MAX_NETWORK_STREAM_DATA_BYTES],
        });
        assert_eq!(roundtrip(data.clone()).expect("data"), data);

        let win = EnvelopePayload::NetworkStreamWindow(NetworkStreamWindow {
            stream_id: 7,
            credit_bytes: NETWORK_STREAM_INITIAL_WINDOW_BYTES,
        });
        assert_eq!(roundtrip(win.clone()).expect("window"), win);

        let close = EnvelopePayload::NetworkStreamClose(NetworkStreamClose { stream_id: 7 });
        assert_eq!(roundtrip(close.clone()).expect("close"), close);
    }

    #[test]
    fn sync_network_share_cidr_scope_rules() {
        for valid in [
            "10.0.0.0/16",
            "10.20.30.40/24",
            "172.16.0.0/16",
            "172.31.255.0/24",
            "192.168.0.0/16",
            "192.168.1.0/24",
            "169.254.0.0/16",
            "169.254.10.0/24",
            "fc00::/48",
            "fd00:1234:5678::/48",
            "fd00:1234:5678::1/128",
        ] {
            assert!(parse_private_cidr(valid).is_ok(), "expected valid CIDR: {valid}");
        }

        for invalid in [
            "",
            "192.168.1.0",
            "192.168.1.0/15",
            "10.0.0.0/8",
            "172.16.0.0/12",
            "172.15.0.0/16",
            "172.32.0.0/16",
            "100.64.0.0/16",
            "100.100.100.0/24",
            "127.0.0.0/16",
            "127.0.0.1/32",
            "0.0.0.0/16",
            "8.8.8.0/24",
            "224.0.0.0/16",
            "192.168.1.0/33",
            "192.168.1.0/+24",
            "fc00::/7",
            "fd00::/47",
            "fe80::/64",
            "::1/128",
            "2001:db8::/48",
            "::ffff:192.168.1.0/120",
            "fd00::/129",
        ] {
            assert!(parse_private_cidr(invalid).is_err(), "expected invalid CIDR: {invalid}");
        }

        let cidrs = vec![
            parse_private_cidr("192.168.1.0/24").expect("v4"),
            parse_private_cidr("fd12:3456:789a::/48").expect("v6"),
        ];
        assert!(host_allowed_by_cidrs("192.168.1.55", &cidrs));
        assert!(!host_allowed_by_cidrs("192.168.2.55", &cidrs));
        assert!(!host_allowed_by_cidrs("127.0.0.1", &cidrs));
        assert!(host_allowed_by_cidrs("fd12:3456:789a:1::5", &cidrs));
        assert!(!host_allowed_by_cidrs("fd12:3456:789b::1", &cidrs));
        assert!(!host_allowed_by_cidrs("::ffff:192.168.1.55", &cidrs));
        assert!(host_allowed_by_cidrs("service.lan", &cidrs));
    }

    #[test]
    fn sync_network_share_validation_rejects_bad_messages() {
        let bad_offers = [
            NetworkShareOffer {
                active: true,
                label: String::new(),
                cidrs: Vec::new(),
            },
            NetworkShareOffer {
                active: true,
                label: String::new(),
                cidrs: (0..=MAX_NETWORK_SHARE_CIDRS)
                    .map(|i| format!("192.168.{i}.0/24"))
                    .collect(),
            },
            NetworkShareOffer {
                active: true,
                label: String::new(),
                cidrs: vec!["100.64.1.0/24".into()],
            },
        ];
        for offer in bad_offers {
            assert!(roundtrip(EnvelopePayload::NetworkShareOffer(offer)).is_err());
        }
        let bad_opens = [
            (0, "192.168.1.1", 80),
            (1, "", 80),
            (1, "bad host", 80),
            (1, "-bad.local", 80),
            (1, "a..b", 80),
            (1, "192.168.1.999", 80),
            (1, "2130706433", 80),
            (1, "192.168.1.1", 0),
            (1, "192.168.1.1", 65_536),
        ];
        for (stream_id, host, port) in bad_opens {
            assert!(
                roundtrip(EnvelopePayload::NetworkStreamOpen(NetworkStreamOpen {
                    stream_id,
                    host: host.into(),
                    port,
                }))
                .is_err()
            );
        }
        assert!(
            roundtrip(EnvelopePayload::NetworkStreamOpen(NetworkStreamOpen {
                stream_id: 1,
                host: "a".repeat(MAX_NETWORK_STREAM_HOST_BYTES + 1),
                port: 80,
            }))
            .is_err()
        );
        for bad in [
            EnvelopePayload::NetworkStreamData(NetworkStreamData {
                stream_id: 1,
                data: Vec::new(),
            }),
            EnvelopePayload::NetworkStreamData(NetworkStreamData {
                stream_id: 1,
                data: vec![0; MAX_NETWORK_STREAM_DATA_BYTES + 1],
            }),
            EnvelopePayload::NetworkStreamWindow(NetworkStreamWindow {
                stream_id: 1,
                credit_bytes: 0,
            }),
            EnvelopePayload::NetworkStreamWindow(NetworkStreamWindow {
                stream_id: 1,
                credit_bytes: NETWORK_STREAM_INITIAL_WINDOW_BYTES + 1,
            }),
            EnvelopePayload::NetworkStreamClose(NetworkStreamClose { stream_id: 0 }),
        ] {
            assert!(roundtrip(bad).is_err());
        }
    }
}
