//! Exercise the real child entry point with a two-page synthetic document.
use std::io::Write;
use std::process::{Command, Output, Stdio};

fn document() -> Vec<u8> {
    use std::fmt::Write as _;
    let mut pdf = "%PDF-1.6\n".to_owned();
    let mut offsets = String::new();
    for (i, body) in [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Count 2 /Kids [3 0 R 4 0 R] >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 200] /Contents 5 0 R /Resources << >> >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 5 0 R /Resources << >> >>",
        "<< /Length 26 >>\nstream\n1 0 0 rg 0 0 200 200 re f\nendstream",
    ]
    .iter()
    .enumerate()
    {
        writeln!(offsets, "{:010} 00000 n ", pdf.len()).expect("xref entry");
        writeln!(pdf, "{} 0 obj\n{body}\nendobj", i + 1).expect("PDF object");
    }
    let table = pdf.len();
    write!(
        pdf,
        "xref\n0 6\n0000000000 65535 f \n{offsets}trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{table}\n%%EOF\n"
    )
    .expect("trailer");
    pdf.into_bytes()
}

fn run(page: u32, side: u16, bytes: &[u8]) -> Output {
    let dir = tempfile::tempdir().expect("private folder");
    let mut child = Command::new(env!("CARGO_BIN_EXE_horizon"))
        .env_clear()
        .env("HOME", dir.path())
        .arg("--internal-pdf-page")
        .current_dir(dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("page worker");
    let mut input = child.stdin.take().expect("input");
    input.write_all(&page.to_le_bytes()).expect("page");
    input.write_all(&side.to_le_bytes()).expect("size");
    let _ = input.write_all(bytes);
    drop(input);
    let output = child.wait_with_output().expect("page result");
    assert!(dir.path().read_dir().expect("folder").next().is_none());
    output
}

#[test]
fn sync_pdf_page_worker_renders_only_the_requested_page_and_never_opens_settings() {
    let pdf = document();
    for (page, w, h) in [(0, 40_u16, 80_u16), (1, 80, 40)] {
        let out = run(page, 80, &pdf);
        assert!(out.status.success());
        assert_eq!(out.stdout.len(), 8 + 4 * 40 * 80);
        assert_eq!(&out.stdout[..4], &2_u32.to_le_bytes());
        assert_eq!(&out.stdout[4..6], &w.to_le_bytes());
        assert_eq!(&out.stdout[6..8], &h.to_le_bytes());
        assert_eq!(&out.stdout[8..12], &[255, 0, 0, 255]);
    }
    for (page, side, data) in [
        (2, 80, &pdf[..]),
        (0, 0, &pdf),
        (0, u16::MAX, &pdf),
        (0, 80, b"%PDF-1.6\nno document"),
    ] {
        let out = run(page, side, data);
        assert!(!out.status.success());
        assert_eq!(out.stdout, Vec::<u8>::new());
    }
}
