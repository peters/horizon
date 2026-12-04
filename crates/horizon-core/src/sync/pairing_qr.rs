//! Pure QR Code matrix generation and terminal text-block rendering for Device Sync pairing links.

use std::fmt;

use qrcodegen::{QrCode, QrCodeEcc, QrSegment, Version};
use thiserror::Error;
use zeroize::Zeroizing;

use super::pairing_link::MAX_PAIRING_LINK_LEN;

/// ISO/IEC 18004 standard quiet zone around a QR Code symbol (4 modules on each side).
pub const PAIRING_QR_QUIET_ZONE_MODULES: usize = 4;

/// Errors returned when encoding a pairing link into a [`PairingQrMatrix`].
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum PairingQrError {
    #[error("pairing QR payload must not be empty")]
    EmptyPayload,
    #[error("pairing QR payload exceeds maximum length of {MAX_PAIRING_LINK_LEN} bytes")]
    PayloadTooLong,
    #[error("pairing QR payload could not be encoded")]
    EncodeFailed,
}

/// Pure boolean QR Code symbol matrix for a Device Sync pairing link.
///
/// The matrix encodes the link at error correction level M. Dark modules are
/// stored in a `Zeroizing` buffer and redacted from `Debug` output because the
/// QR code carries the same single-use pairing secret as the pairing code.
#[derive(Clone, PartialEq, Eq)]
pub struct PairingQrMatrix {
    size: usize,
    modules: Zeroizing<Vec<u8>>,
}

impl fmt::Debug for PairingQrMatrix {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PairingQrMatrix")
            .field("size", &self.size)
            .field("quiet_zone", &PAIRING_QR_QUIET_ZONE_MODULES)
            .field("modules", &"[REDACTED]")
            .finish()
    }
}

impl PairingQrMatrix {
    /// Encode `payload` (a `horizon://pair?...` link up to [`MAX_PAIRING_LINK_LEN`] bytes)
    /// into a QR Code matrix at error correction level M.
    ///
    /// # Errors
    /// Returns [`PairingQrError`] when `payload` is empty, exceeds
    /// [`MAX_PAIRING_LINK_LEN`] bytes, or cannot be encoded.
    pub fn encode(payload: &str) -> Result<Self, PairingQrError> {
        if payload.is_empty() {
            return Err(PairingQrError::EmptyPayload);
        }
        if payload.len() > MAX_PAIRING_LINK_LEN {
            return Err(PairingQrError::PayloadTooLong);
        }
        let segments = QrSegment::make_segments(payload);
        let qr =
            QrCode::encode_segments_advanced(&segments, QrCodeEcc::Medium, Version::MIN, Version::MAX, None, false)
                .map_err(|_| PairingQrError::EncodeFailed)?;
        let raw_size = qr.size();
        let size = usize::try_from(raw_size).map_err(|_| PairingQrError::EncodeFailed)?;
        let cell_count = size.checked_mul(size).ok_or(PairingQrError::EncodeFailed)?;
        let mut modules = Zeroizing::new(Vec::with_capacity(cell_count));
        for y in 0..raw_size {
            for x in 0..raw_size {
                modules.push(u8::from(qr.get_module(x, y)));
            }
        }
        Ok(Self { size, modules })
    }

    /// Width and height of the QR symbol in modules, excluding the quiet zone.
    #[must_use]
    pub const fn module_size(&self) -> usize {
        self.size
    }

    /// Width of the quiet zone border in modules on each side (`4`).
    #[must_use]
    pub const fn quiet_zone(&self) -> usize {
        PAIRING_QR_QUIET_ZONE_MODULES
    }

    /// Total width and height in modules, including the 4-module quiet zone on each side.
    #[must_use]
    pub const fn total_size(&self) -> usize {
        self.size + PAIRING_QR_QUIET_ZONE_MODULES * 2
    }

    /// Returns `true` when the module at `(x, y)` inside the symbol (`0..module_size()`) is dark.
    #[must_use]
    pub fn is_dark(&self, x: usize, y: usize) -> bool {
        if x >= self.size || y >= self.size {
            return false;
        }
        self.modules
            .get(y.saturating_mul(self.size).saturating_add(x))
            .is_some_and(|&bit| bit != 0)
    }

    /// Returns `true` when the cell at `(x, y)` inside `0..total_size()` is dark.
    ///
    /// Every cell inside the 4-module quiet zone returns `false` (light).
    #[must_use]
    pub fn is_dark_with_quiet_zone(&self, x: usize, y: usize) -> bool {
        let qz = PAIRING_QR_QUIET_ZONE_MODULES;
        let Some(mx) = x.checked_sub(qz) else {
            return false;
        };
        let Some(my) = y.checked_sub(qz) else {
            return false;
        };
        self.is_dark(mx, my)
    }

    /// Render the QR code (with its 4-module quiet zone) as compact UTF-8 half-block
    /// lines (`█`, `▀`, `▄`, ` `) without ANSI escape sequences.
    ///
    /// Each line is prefixed with `indent` and ends with `\n`.
    #[must_use]
    pub fn to_terminal_blocks(&self, indent: &str) -> String {
        self.render_terminal_blocks(indent, false)
    }

    /// Render the QR code (with its 4-module quiet zone) as compact UTF-8 half-block
    /// lines wrapped in fixed 256-color black-on-white ANSI SGR (`38;5;16;48;5;231`),
    /// keeping dark modules on a white background in both dark and light terminal themes.
    ///
    /// Each line is prefixed with `indent` (outside the colored region) and ends with `\n`.
    #[must_use]
    pub fn to_ansi_terminal_blocks(&self, indent: &str) -> String {
        self.render_terminal_blocks(indent, true)
    }

    fn render_terminal_blocks(&self, indent: &str, ansi_dark_on_light: bool) -> String {
        const ANSI_BLACK_ON_WHITE: &str = "\x1b[38;5;16;48;5;231m";
        const ANSI_RESET: &str = "\x1b[0m";

        let total = self.total_size();
        let rows = total.div_ceil(2);
        let extra_per_row = if ansi_dark_on_light {
            ANSI_BLACK_ON_WHITE.len() + ANSI_RESET.len()
        } else {
            0
        };
        let mut out = String::with_capacity(rows * (indent.len() + total * 3 + extra_per_row + 1));
        for row_pair in 0..rows {
            let y_top = row_pair * 2;
            let y_bot = y_top + 1;
            out.push_str(indent);
            if ansi_dark_on_light {
                out.push_str(ANSI_BLACK_ON_WHITE);
            }
            for x in 0..total {
                let top = self.is_dark_with_quiet_zone(x, y_top);
                let bot = y_bot < total && self.is_dark_with_quiet_zone(x, y_bot);
                let ch = match (top, bot) {
                    (true, true) => '█',
                    (true, false) => '▀',
                    (false, true) => '▄',
                    (false, false) => ' ',
                };
                out.push(ch);
            }
            if ansi_dark_on_light {
                out.push_str(ANSI_RESET);
            }
            out.push('\n');
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::{PairingLink, format_pairing_link};

    fn decode_matrix(matrix: &PairingQrMatrix) -> (rqrr::MetaData, String) {
        let scale = 4usize;
        let side = matrix.total_size() * scale;
        let mut prepared = rqrr::PreparedImage::prepare_from_greyscale(side, side, |x, y| {
            if matrix.is_dark_with_quiet_zone(x / scale, y / scale) {
                0u8
            } else {
                255u8
            }
        });
        let grids = prepared.detect_grids();
        assert_eq!(grids.len(), 1, "expected exactly one QR grid");
        grids[0].decode().expect("decode QR matrix")
    }

    fn decode_terminal_blocks(rendered: &str, indent: &str, strip_ansi: bool) -> String {
        let mut rows: Vec<Vec<bool>> = Vec::new();
        for line in rendered.lines() {
            let mut body = line.strip_prefix(indent).expect("expected indent");
            if strip_ansi {
                body = body
                    .strip_prefix("\x1b[38;5;16;48;5;231m")
                    .expect("expected black-on-white SGR prefix")
                    .strip_suffix("\x1b[0m")
                    .expect("expected SGR reset suffix");
            }
            let mut top_row = Vec::new();
            let mut bot_row = Vec::new();
            for ch in body.chars() {
                match ch {
                    '█' => {
                        top_row.push(true);
                        bot_row.push(true);
                    }
                    '▀' => {
                        top_row.push(true);
                        bot_row.push(false);
                    }
                    '▄' => {
                        top_row.push(false);
                        bot_row.push(true);
                    }
                    ' ' => {
                        top_row.push(false);
                        bot_row.push(false);
                    }
                    other => panic!("unexpected terminal QR character: {other:?}"),
                }
            }
            rows.push(top_row);
            rows.push(bot_row);
        }
        let height = rows.len();
        let width = rows.first().map_or(0, Vec::len);
        assert!(width > 0 && height > 0);
        let scale = 4usize;
        let mut prepared = rqrr::PreparedImage::prepare_from_greyscale(width * scale, height * scale, |x, y| {
            if rows[y / scale][x / scale] { 0u8 } else { 255u8 }
        });
        let grids = prepared.detect_grids();
        assert_eq!(grids.len(), 1, "expected exactly one QR grid in terminal blocks");
        let (_meta, decoded) = grids[0].decode().expect("decode terminal block QR");
        decoded
    }

    #[test]
    fn pairing_qr_decodes_exact_link_at_ecc_medium_with_four_module_quiet_zone() {
        let link = PairingLink::new("home.example", None, "K7QF-29MX").expect("valid pairing link");
        let link_text = format_pairing_link(&link);
        let matrix = PairingQrMatrix::encode(&link_text).expect("encode pairing QR");

        assert_eq!(matrix.quiet_zone(), 4);
        assert_eq!(matrix.total_size(), matrix.module_size() + 8);
        assert!(!format!("{matrix:?}").contains("K7QF"));

        // Verify the 4-module quiet zone around all four edges is strictly light.
        let total = matrix.total_size();
        for i in 0..total {
            for border in 0..PAIRING_QR_QUIET_ZONE_MODULES {
                assert!(!matrix.is_dark_with_quiet_zone(i, border));
                assert!(!matrix.is_dark_with_quiet_zone(i, total - 1 - border));
                assert!(!matrix.is_dark_with_quiet_zone(border, i));
                assert!(!matrix.is_dark_with_quiet_zone(total - 1 - border, i));
            }
        }

        let (meta, decoded) = decode_matrix(&matrix);
        assert_eq!(decoded, link_text);
        // ISO/IEC 18004 format info: ECC level 0 corresponds to level M.
        assert_eq!(meta.ecc_level, 0, "expected QR error correction level M");

        // Verify both plain and ANSI terminal block renderings decode back to the exact link.
        let plain = matrix.to_terminal_blocks("  ");
        assert!(!plain.contains('\x1b'));
        assert_eq!(decode_terminal_blocks(&plain, "  ", false), link_text);

        let ansi = matrix.to_ansi_terminal_blocks("  ");
        assert!(ansi.contains("\x1b[38;5;16;48;5;231m"));
        assert_eq!(decode_terminal_blocks(&ansi, "  ", true), link_text);
    }

    #[test]
    fn pairing_qr_fits_512_byte_limit_and_rejects_empty_or_oversized_payloads() {
        assert_eq!(PairingQrMatrix::encode(""), Err(PairingQrError::EmptyPayload));

        let prefix = "horizon://pair?home=";
        let suffix = "&code=K7QF-29MX";
        let host_len = MAX_PAIRING_LINK_LEN - prefix.len() - suffix.len();
        let max_payload = format!("{prefix}{}{suffix}", "a".repeat(host_len));
        assert_eq!(max_payload.len(), MAX_PAIRING_LINK_LEN);

        let matrix = PairingQrMatrix::encode(&max_payload).expect("512-byte link must fit");
        let (meta, decoded) = decode_matrix(&matrix);
        assert_eq!(decoded, max_payload);
        assert_eq!(meta.ecc_level, 0, "512-byte payload must keep error correction level M");

        let oversized = format!("{max_payload}x");
        assert_eq!(oversized.len(), MAX_PAIRING_LINK_LEN + 1);
        assert_eq!(PairingQrMatrix::encode(&oversized), Err(PairingQrError::PayloadTooLong));
    }

    #[test]
    fn pairing_qr_roundtrips_ipv6_host_with_custom_port() {
        let link = PairingLink::new("fd7a:115c:a1e0::1", Some(9443), "WXYZ-6789").expect("ipv6 link");
        let link_text = format_pairing_link(&link);
        let matrix = PairingQrMatrix::encode(&link_text).expect("encode ipv6 pairing link");
        let (meta, decoded) = decode_matrix(&matrix);
        assert_eq!(decoded, link_text);
        assert_eq!(meta.ecc_level, 0);
    }
}
