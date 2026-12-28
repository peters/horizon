use std::io::Cursor;

use horizon_sync_protocol::{MAX_STORY_FILM_BYTES, MAX_STORY_FILM_GIF_BYTES};

use super::super::film_media::{
    FilmInspectError, FilmKind, FilmMetadata, inspect_film_bytes, inspect_film_reader, sniff_film_kind,
};

fn mp4_box(kind: [u8; 4], payload: &[u8]) -> Vec<u8> {
    let size = u32::try_from(8 + payload.len()).expect("box size");
    let mut out = Vec::with_capacity(8 + payload.len());
    out.extend_from_slice(&size.to_be_bytes());
    out.extend_from_slice(&kind);
    out.extend_from_slice(payload);
    out
}

fn mvhd_v0(timescale: u32, duration: u32) -> Vec<u8> {
    let mut p = vec![0u8; 96];
    p[12..16].copy_from_slice(&timescale.to_be_bytes());
    p[16..20].copy_from_slice(&duration.to_be_bytes());
    mp4_box(*b"mvhd", &p)
}

fn mvhd_v1(timescale: u32, duration: u64) -> Vec<u8> {
    let mut p = vec![0u8; 108];
    p[0] = 1;
    p[20..24].copy_from_slice(&timescale.to_be_bytes());
    p[24..32].copy_from_slice(&duration.to_be_bytes());
    mp4_box(*b"mvhd", &p)
}

fn tkhd_v0(width: u32, height: u32, rotated_90: bool) -> Vec<u8> {
    let mut p = vec![0u8; 84];
    if rotated_90 {
        // 90-degree rotation matrix: a=0, b=1.0, c=-1.0, d=0 in 16.16 fixed point.
        p[44..48].copy_from_slice(&0x0001_0000_i32.to_be_bytes());
        p[52..56].copy_from_slice(&(-0x0001_0000_i32).to_be_bytes());
    } else {
        p[40..44].copy_from_slice(&0x0001_0000_i32.to_be_bytes());
        p[56..60].copy_from_slice(&0x0001_0000_i32.to_be_bytes());
    }
    p[76..80].copy_from_slice(&(width << 16).to_be_bytes());
    p[80..84].copy_from_slice(&(height << 16).to_be_bytes());
    mp4_box(*b"tkhd", &p)
}

fn tkhd_v1(width: u32, height: u32) -> Vec<u8> {
    let mut p = vec![0u8; 96];
    p[0] = 1;
    p[52..56].copy_from_slice(&0x0001_0000_i32.to_be_bytes());
    p[68..72].copy_from_slice(&0x0001_0000_i32.to_be_bytes());
    p[88..92].copy_from_slice(&(width << 16).to_be_bytes());
    p[92..96].copy_from_slice(&(height << 16).to_be_bytes());
    mp4_box(*b"tkhd", &p)
}

pub(crate) fn synthetic_mp4(width: u32, height: u32, timescale: u32, duration: u32) -> Vec<u8> {
    let ftyp = mp4_box(*b"ftyp", b"isom\x00\x00\x02\x00isommp41");
    let mvhd = mvhd_v0(timescale, duration);
    let audio_trak = mp4_box(*b"trak", &tkhd_v0(0, 0, false));
    let video_trak = mp4_box(*b"trak", &tkhd_v0(width, height, false));
    let mut moov_payload = Vec::new();
    moov_payload.extend_from_slice(&mvhd);
    moov_payload.extend_from_slice(&audio_trak);
    moov_payload.extend_from_slice(&video_trak);
    let moov = mp4_box(*b"moov", &moov_payload);
    let mdat = mp4_box(*b"mdat", &[0x11; 32]);
    [ftyp, moov, mdat].concat()
}

pub(crate) fn synthetic_gif(width: u16, height: u16, frame_delays_cs: &[u16]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"GIF89a");
    out.extend_from_slice(&width.to_le_bytes());
    out.extend_from_slice(&height.to_le_bytes());
    out.push(0x80); // Global color table: 2 entries (6 bytes).
    out.push(0x00);
    out.push(0x00);
    out.extend_from_slice(&[0x00, 0x00, 0x00, 0xFF, 0xFF, 0xFF]);
    for &delay in frame_delays_cs {
        // Graphic Control Extension.
        out.extend_from_slice(&[0x21, 0xF9, 0x04, 0x00]);
        out.extend_from_slice(&delay.to_le_bytes());
        out.extend_from_slice(&[0x00, 0x00]);
        // Image Descriptor.
        out.push(0x2C);
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&width.to_le_bytes());
        out.extend_from_slice(&height.to_le_bytes());
        out.push(0x00);
        // LZW min code size + one 2-byte sub-block + terminator.
        out.extend_from_slice(&[0x02, 0x02, 0x4C, 0x01, 0x00]);
    }
    out.push(0x3B);
    out
}

#[test]
fn valid_mp4_v0_v1_and_rotated_reads_dimensions_and_duration() {
    let mp4 = synthetic_mp4(1280, 720, 1_000, 3_450);
    assert_eq!(sniff_film_kind(&mp4), Some(FilmKind::Mp4));
    assert_eq!(
        inspect_film_bytes(&mp4).expect("mp4 v0"),
        FilmMetadata {
            kind: FilmKind::Mp4,
            total_bytes: mp4.len() as u64,
            width: 1280,
            height: 720,
            duration_ms: 3_450,
        }
    );

    let ftyp = mp4_box(*b"ftyp", b"isom\x00\x00\x02\x00");
    let moov = mp4_box(
        *b"moov",
        &[mvhd_v1(600, 1_500), mp4_box(*b"trak", &tkhd_v1(1920, 1080))].concat(),
    );
    let v1_mp4 = [ftyp.clone(), moov].concat();
    assert_eq!(
        inspect_film_bytes(&v1_mp4).expect("mp4 v1"),
        FilmMetadata {
            kind: FilmKind::Mp4,
            total_bytes: v1_mp4.len() as u64,
            width: 1920,
            height: 1080,
            duration_ms: 2_500,
        }
    );

    let rotated_moov = mp4_box(
        *b"moov",
        &[mvhd_v0(1_000, 1_000), mp4_box(*b"trak", &tkhd_v0(1080, 1920, true))].concat(),
    );
    let rotated = [ftyp, rotated_moov].concat();
    let meta = inspect_film_bytes(&rotated).expect("rotated mp4");
    assert_eq!((meta.width, meta.height), (1920, 1080));
}

#[test]
fn valid_animated_gif_reads_dimensions_and_summed_delays_while_still_gif_is_unsupported() {
    let animated = synthetic_gif(640, 360, &[10, 25, 15]);
    assert_eq!(sniff_film_kind(&animated), Some(FilmKind::Gif));
    assert_eq!(
        inspect_film_bytes(&animated).expect("animated gif"),
        FilmMetadata {
            kind: FilmKind::Gif,
            total_bytes: animated.len() as u64,
            width: 640,
            height: 360,
            duration_ms: 500,
        }
    );

    let still_gif = synthetic_gif(320, 240, &[10]);
    assert_eq!(inspect_film_bytes(&still_gif), Err(FilmInspectError::Unsupported));
}

#[test]
fn size_limits_reject_oversized_mp4_and_gif_without_reading_past_header() {
    let mp4 = synthetic_mp4(640, 360, 1_000, 1_000);
    let mut cursor = Cursor::new(&mp4);
    assert_eq!(
        inspect_film_reader(&mut cursor, MAX_STORY_FILM_BYTES + 1),
        Err(FilmInspectError::TooLarge)
    );

    let gif = synthetic_gif(640, 360, &[10, 10]);
    let mut cursor = Cursor::new(&gif);
    assert_eq!(
        inspect_film_reader(&mut cursor, MAX_STORY_FILM_GIF_BYTES + 1),
        Err(FilmInspectError::TooLarge)
    );
}

#[test]
fn damaged_mp4_and_gif_with_lying_sizes_return_unsupported_without_panic() {
    // 1. MP4 box size lies beyond EOF.
    let mut lying_mp4 = synthetic_mp4(640, 360, 1_000, 1_000);
    let len = lying_mp4.len();
    lying_mp4[len - 40..len - 36].copy_from_slice(&0x7FFF_FFFF_u32.to_be_bytes());
    assert_eq!(inspect_film_bytes(&lying_mp4), Err(FilmInspectError::Unsupported));

    // 2. MP4 box size < 8 (size = 4).
    let mut tiny_box = mp4_box(*b"ftyp", b"isom\x00\x00\x02\x00");
    tiny_box.extend_from_slice(&4u32.to_be_bytes());
    tiny_box.extend_from_slice(b"moov");
    assert_eq!(inspect_film_bytes(&tiny_box), Err(FilmInspectError::Unsupported));

    // 3. MP4 64-bit box size lies with u64::MAX (overflow check).
    let mut huge_ext = mp4_box(*b"ftyp", b"isom\x00\x00\x02\x00");
    huge_ext.extend_from_slice(&1u32.to_be_bytes());
    huge_ext.extend_from_slice(b"mdat");
    huge_ext.extend_from_slice(&u64::MAX.to_be_bytes());
    assert_eq!(inspect_film_bytes(&huge_ext), Err(FilmInspectError::Unsupported));

    // 4. MP4 with zero timescale in mvhd.
    let bad_ts = [
        mp4_box(*b"ftyp", b"isom\x00\x00\x02\x00"),
        mp4_box(
            *b"moov",
            &[mvhd_v0(0, 1_000), mp4_box(*b"trak", &tkhd_v0(640, 360, false))].concat(),
        ),
    ]
    .concat();
    assert_eq!(inspect_film_bytes(&bad_ts), Err(FilmInspectError::Unsupported));

    // 5. MP4 missing moov box.
    assert_eq!(
        inspect_film_bytes(&mp4_box(*b"ftyp", b"isom\x00\x00\x02\x00")),
        Err(FilmInspectError::Unsupported)
    );

    // 6. GIF whose global color table claims 768 bytes when file ends at 20 bytes.
    let mut lying_gct = b"GIF89a".to_vec();
    lying_gct.extend_from_slice(&100u16.to_le_bytes());
    lying_gct.extend_from_slice(&100u16.to_le_bytes());
    lying_gct.extend_from_slice(&[0x87, 0x00, 0x00, 0x3B]);
    assert_eq!(inspect_film_bytes(&lying_gct), Err(FilmInspectError::Unsupported));

    // 7. GIF sub-block claims 250 bytes when only 2 remain.
    let mut lying_sub = synthetic_gif(32, 32, &[10, 10]);
    let idx = lying_sub.len() - 5;
    lying_sub[idx] = 250;
    assert_eq!(inspect_film_bytes(&lying_sub), Err(FilmInspectError::Unsupported));

    // 8. GIF with zero dimensions.
    let zero_gif = synthetic_gif(0, 32, &[10, 10]);
    assert_eq!(inspect_film_bytes(&zero_gif), Err(FilmInspectError::Unsupported));

    // 9. Random non-media bytes (PNG header).
    assert_eq!(
        inspect_film_bytes(b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR"),
        Err(FilmInspectError::Unsupported)
    );
}
