//! Render one page in a short-lived copy of Horizon. Read only the request on
//! stdin. Do not initialize the desktop, settings, logging or agent hooks here.

use std::io::{self, Read, Write};

use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::Pdf;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings};
use horizon_core::sync::MAX_PANEL_FILE_BYTES;
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

use super::MAX_SIDE;

pub(super) fn run() -> ! {
    let ok = limits().is_some() && render(io::stdin().lock(), io::stdout().lock()).is_some();
    std::process::exit(i32::from(!ok));
}

fn limits() -> Option<()> {
    let memory = 640_u64 * 1024 * 1024;
    // macOS rejects RLIMIT_AS below the mappings already present at launch, including the shared cache.
    #[cfg(target_os = "macos")]
    let memory = memory.checked_add(u64::try_from(memory_stats::memory_stats()?.virtual_mem).ok()?)?;
    for (resource, cap) in [(Resource::Core, 0), (Resource::Cpu, 5), (Resource::As, memory)] {
        let old = getrlimit(resource);
        let limit = old.current.unwrap_or(cap).min(cap);
        setrlimit(
            resource,
            Rlimit {
                current: Some(limit),
                maximum: Some(limit),
            },
        )
        .ok()?;
    }
    Some(())
}

fn render(mut input: impl Read, mut output: impl Write) -> Option<()> {
    let mut index = [0; 4];
    let mut side = [0; 2];
    input.read_exact(&mut index).ok()?;
    input.read_exact(&mut side).ok()?;
    let side = u16::from_le_bytes(side);
    if !(1..=MAX_SIDE).contains(&side) {
        return None;
    }
    let mut bytes = vec![];
    let len = input.take(MAX_PANEL_FILE_BYTES + 1).read_to_end(&mut bytes).ok()?;
    if len as u64 > MAX_PANEL_FILE_BYTES || !bytes.starts_with(b"%PDF-") {
        return None;
    }
    let pdf = Pdf::new(bytes).ok()?;
    let count = u32::try_from(pdf.pages().len()).ok()?;
    let page = pdf.pages().get(u32::from_le_bytes(index) as usize)?;
    let (w, h) = page.render_dimensions();
    if ![w, h].into_iter().all(|n| n.is_finite() && n > 0.0) {
        return None;
    }
    let scale = f32::from(side) / w.max(h);
    if !scale.is_finite() || w.min(h) * scale < 1.0 {
        return None;
    }
    let pixmap = hayro::render(
        page,
        &RenderCache::new(),
        &InterpreterSettings::default(),
        &RenderSettings::default(),
        &PixmapSettings {
            x_scale: scale,
            y_scale: scale,
            bg_color: WHITE,
        },
    );
    output.write_all(&count.to_le_bytes()).ok()?;
    output.write_all(&pixmap.width().to_le_bytes()).ok()?;
    output.write_all(&pixmap.height().to_le_bytes()).ok()?;
    output.write_all(pixmap.data_as_u8_slice()).ok()?;
    output.flush().ok()
}
