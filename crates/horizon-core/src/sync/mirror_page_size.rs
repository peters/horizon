//! Page size that an away device requests for one mirrored browser panel.
//!
//! The page of a mirrored panel has one size, on the home, for all devices. The
//! device in use sets it: a focus or a click in the panel claims the size, and
//! the device then asks the home for the size of its own panel. A device that
//! loses the size to another device releases its claim and does not ask again
//! until the person uses the panel again, so two devices never trade requests.
//!
//! This module holds the decision only. The user interface gives it the size of
//! the panel and the size that the home published, and sends the request that
//! [`MirrorPageSizeState::drive`] returns.

use std::num::NonZeroU64;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    BrowserPanelMeta, BrowserViewportControl, MAX_BROWSER_VIEWPORT_HEIGHT, MAX_BROWSER_VIEWPORT_WIDTH,
    MIN_BROWSER_VIEWPORT_HEIGHT, MIN_BROWSER_VIEWPORT_WIDTH,
};

/// A page size in CSS pixels: width, then height.
pub type PageSize = (u32, u32);

/// The size of the **Phone** choice.
pub const PHONE_PAGE_SIZE: PageSize = (390, 844);
/// The size of the **Desktop** choice.
pub const DESKTOP_PAGE_SIZE: PageSize = (1_280, 800);
/// The smallest page that **Fit this panel** requests. A page narrower than
/// this is a layout that no site is made for.
pub const MIN_FIT_PAGE_SIZE: PageSize = (320, 120);
/// A page at most this wide is named a phone size.
const PHONE_WIDTH_LIMIT: u32 = 600;
/// The home rounds a size and a browser window can differ by some pixels, so
/// two sizes this near are the same size.
const SAME_SIZE_TOLERANCE: u32 = 8;
/// A new panel size must hold this long before the device requests it, so a
/// drag of the panel border gives one request and not one for each frame.
pub const PAGE_SIZE_DEBOUNCE: Duration = Duration::from_millis(300);
/// The home must publish a requested size in this time. The time is longer
/// than the life of a browser action in the outbox.
pub const PAGE_SIZE_SETTLE: Duration = Duration::from_secs(6);
/// The picture of a page that covers less of the panel than this does not fit it.
const FITTING_COVERAGE: f64 = 0.8;

/// Page size choice of one mirrored browser panel on this device.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MirrorPageSize {
    #[default]
    FitPanel,
    Phone,
    Desktop,
}

impl MirrorPageSize {
    pub const ALL: [Self; 3] = [Self::FitPanel, Self::Phone, Self::Desktop];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::FitPanel => "Fit this panel",
            Self::Phone => "Phone",
            Self::Desktop => "Desktop",
        }
    }

    /// One line that says which size the choice gives.
    #[must_use]
    pub const fn hint(self) -> &'static str {
        match self {
            Self::FitPanel => "The page takes the size of this panel when you click it or give it focus",
            Self::Phone => "A narrow page, 390 \u{d7} 844, as on a phone",
            Self::Desktop => "A wide page, 1280 \u{d7} 800, also in a small panel",
        }
    }

    /// The words on the button that takes the size back for this choice.
    #[must_use]
    pub const fn takeover_label(self) -> &'static str {
        match self {
            Self::FitPanel => "Fit this panel",
            Self::Phone => "Use Phone size",
            Self::Desktop => "Use Desktop size",
        }
    }

    /// The size to request for a panel whose content area is `panel`.
    #[must_use]
    pub fn target(self, panel: PageSize) -> PageSize {
        match self {
            Self::FitPanel => fit_page_size(panel),
            Self::Phone => PHONE_PAGE_SIZE,
            Self::Desktop => DESKTOP_PAGE_SIZE,
        }
    }
}

/// The page size for a panel content area of `panel` CSS pixels. An area larger
/// than the protocol permits keeps its shape, so the picture still fills the panel.
#[must_use]
pub fn fit_page_size(panel: PageSize) -> PageSize {
    let (width, height) = (u64::from(panel.0.max(1)), u64::from(panel.1.max(1)));
    let (max_width, max_height) = (
        u64::from(MAX_BROWSER_VIEWPORT_WIDTH),
        u64::from(MAX_BROWSER_VIEWPORT_HEIGHT),
    );
    let (width, height) = if width <= max_width && height <= max_height {
        (width, height)
    } else if width * max_height >= height * max_width {
        // The width is the side that does not fit.
        (max_width, (height * max_width + width / 2) / width)
    } else {
        ((width * max_height + height / 2) / height, max_height)
    };
    let axis = |value: u64, min: u32, max: u32| u32::try_from(value).unwrap_or(max).clamp(min, max);
    (
        axis(
            width,
            MIN_FIT_PAGE_SIZE.0.max(MIN_BROWSER_VIEWPORT_WIDTH),
            MAX_BROWSER_VIEWPORT_WIDTH,
        ),
        axis(
            height,
            MIN_FIT_PAGE_SIZE.1.max(MIN_BROWSER_VIEWPORT_HEIGHT),
            MAX_BROWSER_VIEWPORT_HEIGHT,
        ),
    )
}

fn same_size(a: PageSize, b: PageSize) -> bool {
    a.0.abs_diff(b.0) <= SAME_SIZE_TOLERANCE && a.1.abs_diff(b.1) <= SAME_SIZE_TOLERANCE
}

/// Whether the picture of a `page` fills most of a panel content area of
/// `panel` without a large change of scale.
#[must_use]
pub fn page_fits_panel(page: PageSize, panel: PageSize) -> bool {
    let (page_w, page_h) = (f64::from(page.0.max(1)), f64::from(page.1.max(1)));
    let (panel_w, panel_h) = (f64::from(panel.0.max(1)), f64::from(panel.1.max(1)));
    let scale = (panel_w / page_w).min(panel_h / page_h);
    let coverage = (page_w * scale * page_h * scale) / (panel_w * panel_h);
    coverage >= FITTING_COVERAGE && (FITTING_COVERAGE..=1.0 / FITTING_COVERAGE).contains(&scale)
}

/// What a resize request does on the home of a mirrored panel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HomePageControl {
    /// An older home, or an older hub between: the home takes a resize, and
    /// the size in the panel meta can be an old size.
    #[default]
    Unreported,
    /// The home takes a resize and publishes the size of the page.
    Resizable,
    /// The home keeps the size of this panel: a resize changes nothing.
    Fixed,
}

/// What the home published about the page size of a mirrored panel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HomePageSize {
    /// The size of the page on the home. `None` before the home published
    /// one, and for a home that does not report its size.
    pub size: Option<PageSize>,
    pub control: HomePageControl,
    /// RAM-only identifier of the home publisher run (`None` when offline,
    /// before a connected home sends its first `NodePublish`, or when the home
    /// or hub predates `run_id`).
    pub run_id: Option<NonZeroU64>,
}

impl HomePageSize {
    #[must_use]
    pub fn from_meta(meta: Option<&BrowserPanelMeta>) -> Self {
        let Some(meta) = meta else {
            return Self::default();
        };
        let control = match BrowserViewportControl::try_from(meta.viewport_control) {
            Ok(BrowserViewportControl::Resizable) => HomePageControl::Resizable,
            Ok(BrowserViewportControl::Fixed) => HomePageControl::Fixed,
            Ok(BrowserViewportControl::Unspecified) | Err(_) => HomePageControl::Unreported,
        };
        let published = meta.viewport_width > 0 && meta.viewport_height > 0;
        Self {
            size: (published && control != HomePageControl::Unreported)
                .then_some((meta.viewport_width, meta.viewport_height)),
            control,
            run_id: None,
        }
    }
}

/// The facts of one frame that the decision needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageSizeInputs {
    /// The content area of the panel on this device in CSS pixels.
    pub panel: Option<PageSize>,
    pub home: HomePageSize,
    /// Whether this device has the role that can send a resize.
    pub can_resize: bool,
}

/// What the user interface does after [`MirrorPageSizeState::drive`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PageSizeStep {
    /// The size to request from the home now.
    pub request: Option<PageSize>,
    /// Call `drive` again after this time, also when nothing else changes.
    pub recheck: Option<Duration>,
}

/// The state of the page size that the view menu and the panel show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MirrorPageSizeStatus {
    /// The home published no page size for the panel yet.
    NotPublished,
    /// The home takes a resize and does not report the size of the page.
    Unreported {
        /// This device requested the size of its choice.
        requested: bool,
    },
    /// The home keeps the size of this panel.
    Fixed { home: Option<PageSize> },
    /// This device has read-only access.
    ReadOnly { home: Option<PageSize> },
    /// The page has the size of the choice of this device.
    Applied { home: PageSize },
    /// This device requested a size and the home did not publish it yet.
    Waiting { target: PageSize },
    /// The page has a size that this device did not set.
    SetElsewhere {
        home: PageSize,
        /// The last request of this device changed nothing on the home.
        home_kept_it: bool,
    },
}

impl MirrorPageSizeStatus {
    /// Whether a choice in the menu can change the size.
    #[must_use]
    pub const fn can_choose(self) -> bool {
        matches!(
            self,
            Self::Unreported { .. } | Self::Applied { .. } | Self::Waiting { .. } | Self::SetElsewhere { .. }
        )
    }

    /// Whether the choice of this device is in effect or on its way.
    #[must_use]
    pub const fn choice_in_effect(self) -> bool {
        matches!(
            self,
            Self::Unreported { requested: true } | Self::Applied { .. } | Self::Waiting { .. }
        )
    }

    /// The words that name a size that this device did not set.
    #[must_use]
    pub fn elsewhere_text(self) -> Option<String> {
        let Self::SetElsewhere { home, home_kept_it } = self else {
            return None;
        };
        let size = format!("{} \u{d7} {}", home.0, home.1);
        Some(if home_kept_it {
            format!("The home did not change the page size. It stays at {size}.")
        } else if home.0 <= PHONE_WIDTH_LIMIT {
            format!("Phone size ({size}), set on another device")
        } else {
            format!("Page size {size}, set on another device")
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Requested {
    size: PageSize,
    at: Instant,
    /// The home published this size after the request.
    confirmed: bool,
    /// The `HomePageSize::run_id` on which this request was sent or confirmed.
    run_id: Option<NonZeroU64>,
}

/// Page size choice and claim of one mirrored browser panel. They last as long
/// as the panel is open on this device.
#[derive(Clone, Copy, Debug, Default)]
pub struct MirrorPageSizeState {
    choice: MirrorPageSize,
    /// This device decides the page size until another device takes it.
    claimed: bool,
    /// The person just used the panel: request without the debounce.
    prompt: bool,
    /// The size that the panel wants and the time it first wanted it.
    wanted: Option<(PageSize, Instant)>,
    requested: Option<Requested>,
    home_kept_it: bool,
}

impl MirrorPageSizeState {
    #[must_use]
    pub const fn choice(&self) -> MirrorPageSize {
        self.choice
    }

    /// The person chose a size in the menu. A choice also claims the size.
    pub fn choose(&mut self, choice: MirrorPageSize) {
        self.choice = choice;
        self.engage();
    }

    /// The person gave the panel focus or clicked in it: this device decides
    /// the page size from now on.
    pub fn engage(&mut self) {
        self.claimed = true;
        self.prompt = true;
        self.home_kept_it = false;
    }

    /// The request that `drive` returned did not leave this device.
    pub fn request_failed(&mut self) {
        self.release();
    }

    /// Clear any partial resize debounce while the home is unreachable.
    pub fn note_home_online(&mut self, online: bool) {
        if !online {
            self.wanted = None;
        }
    }

    fn release(&mut self) {
        self.claimed = false;
        self.prompt = false;
        self.wanted = None;
        self.requested = None;
    }

    fn waiting_for_home_run(&self, home: HomePageSize) -> bool {
        let Some(requested) = self.requested else {
            return false;
        };
        let Some(prev_run) = requested.run_id else {
            return false;
        };
        match home.run_id {
            None => true,
            Some(cur_run) => cur_run != prev_run && home.size.is_none(),
        }
    }

    /// Decide what to request from the home at `now`.
    pub fn drive(&mut self, inputs: PageSizeInputs, now: Instant) -> PageSizeStep {
        if !inputs.can_resize || inputs.home.control == HomePageControl::Fixed {
            self.release();
            return PageSizeStep::default();
        }
        let reported = inputs.home.control == HomePageControl::Resizable;
        let mut step = PageSizeStep::default();
        if reported {
            step.recheck = self.settle(inputs.home, now);
        }
        if !self.claimed || (reported && self.waiting_for_home_run(inputs.home)) {
            return step;
        }
        let Some(panel) = inputs.panel else {
            return step;
        };
        let target = self.choice.target(panel);
        if !reported && self.prompt {
            // No size to compare with: each use of the panel requests again.
            self.requested = None;
        }
        if self.requested.is_some_and(|requested| requested.size == target) {
            self.prompt = false;
            self.wanted = None;
            return step;
        }
        if reported && self.requested.is_none() && inputs.home.size.is_some_and(|home| same_size(home, target)) {
            // The page already has the size. Hold the claim without a request.
            self.requested = Some(Requested {
                size: target,
                at: now,
                confirmed: true,
                run_id: inputs.home.run_id,
            });
            self.prompt = false;
            self.wanted = None;
            return step;
        }
        let since = match self.wanted {
            Some((size, since)) if size == target => since,
            _ => {
                self.wanted = Some((target, now));
                now
            }
        };
        let waited = now.saturating_duration_since(since);
        if self.prompt || waited >= PAGE_SIZE_DEBOUNCE {
            self.prompt = false;
            self.wanted = None;
            // A home that does not report its size gives nothing to wait for.
            self.requested = Some(Requested {
                size: target,
                at: now,
                confirmed: !reported,
                run_id: inputs.home.run_id,
            });
            step.request = Some(target);
            step.recheck = reported.then_some(PAGE_SIZE_SETTLE);
        } else {
            let debounce = PAGE_SIZE_DEBOUNCE.saturating_sub(waited);
            step.recheck = Some(step.recheck.map_or(debounce, |settle| settle.min(debounce)));
        }
        step
    }

    /// Compare the size on the home with the request of this device. Returns
    /// the time until the wait for the home ends.
    fn settle(&mut self, home: HomePageSize, now: Instant) -> Option<Duration> {
        let requested = self.requested.as_mut()?;
        let waited = now.saturating_duration_since(requested.at);
        if !requested.confirmed {
            if (requested.run_id.is_none() || home.run_id == requested.run_id)
                && home.size.is_some_and(|size| same_size(size, requested.size))
            {
                requested.confirmed = true;
                if home.run_id.is_some() {
                    requested.run_id = home.run_id;
                }
                return None;
            }
            if let (Some(req_run), Some(cur_run)) = (requested.run_id, home.run_id)
                && cur_run != req_run
                && let Some(size) = home.size
            {
                if same_size(size, requested.size) {
                    requested.confirmed = true;
                    requested.run_id = Some(cur_run);
                } else if same_size(size, crate::browser::DEFAULT_VIEWPORT) {
                    self.requested = None;
                    self.wanted = None;
                    self.prompt = true;
                    self.home_kept_it = false;
                } else {
                    self.release();
                }
                return None;
            }
            if waited >= PAGE_SIZE_SETTLE {
                self.release();
                self.home_kept_it = true;
                return None;
            }
            return Some(PAGE_SIZE_SETTLE.saturating_sub(waited));
        }

        match (requested.run_id, home.run_id) {
            // Connected node has not sent its first `NodePublish` yet, so the
            // hub's `BoardSummary` still carries SQLite's stale viewport.
            (Some(_), None) => {}
            // The home restarted into a new publisher run (`cur_run != prev_run`).
            (Some(prev_run), Some(cur_run)) if cur_run != prev_run => {
                let size = home.size?;
                if same_size(size, requested.size) {
                    requested.run_id = Some(cur_run);
                } else if same_size(size, crate::browser::DEFAULT_VIEWPORT) {
                    self.requested = None;
                    self.wanted = None;
                    self.prompt = true;
                    self.home_kept_it = false;
                } else {
                    self.release();
                }
            }
            // Same home run (or legacy peer without `run_id`).
            _ => {
                let size = home.size?;
                if same_size(size, requested.size) {
                    if home.run_id.is_some() {
                        requested.run_id = home.run_id;
                    }
                } else {
                    // Another device set a size after ours. Do not take it back.
                    self.release();
                }
            }
        }
        None
    }

    /// The state to show for the same inputs that `drive` got.
    #[must_use]
    pub fn status(&self, inputs: PageSizeInputs) -> MirrorPageSizeStatus {
        let home = inputs.home;
        if home.control == HomePageControl::Fixed {
            return MirrorPageSizeStatus::Fixed { home: home.size };
        }
        if !inputs.can_resize {
            return MirrorPageSizeStatus::ReadOnly { home: home.size };
        }
        if home.control == HomePageControl::Unreported {
            return MirrorPageSizeStatus::Unreported {
                requested: self.claimed && self.requested.is_some(),
            };
        }
        let Some(home) = home.size else {
            return MirrorPageSizeStatus::NotPublished;
        };
        if let Some(requested) = self.requested.filter(|requested| !requested.confirmed) {
            return MirrorPageSizeStatus::Waiting { target: requested.size };
        }
        let target = inputs.panel.map(|panel| self.choice.target(panel));
        if self.claimed && self.wanted.is_some() {
            return MirrorPageSizeStatus::Waiting {
                target: target.unwrap_or(home),
            };
        }
        if target.is_some_and(|target| same_size(home, target)) {
            return MirrorPageSizeStatus::Applied { home };
        }
        if self.claimed && self.requested.is_some_and(|requested| same_size(home, requested.size)) {
            // The panel changed and the debounce did not start a request yet.
            return MirrorPageSizeStatus::Applied { home };
        }
        MirrorPageSizeStatus::SetElsewhere {
            home,
            home_kept_it: self.home_kept_it,
        }
    }

    /// Whether the panel shows the line that offers the size of this device:
    /// the page has a size from elsewhere and its picture does not fit the panel.
    #[must_use]
    pub fn offers_takeover(&self, inputs: PageSizeInputs) -> bool {
        match (self.status(inputs), inputs.panel) {
            (MirrorPageSizeStatus::SetElsewhere { home, .. }, Some(panel)) => {
                self.choice != MirrorPageSize::FitPanel || !page_fits_panel(home, panel)
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use horizon_sync_protocol::{BrowserPanelMeta, BrowserViewportControl};

    use super::{
        DESKTOP_PAGE_SIZE, HomePageControl, HomePageSize, MirrorPageSize, MirrorPageSizeState, MirrorPageSizeStatus,
        PAGE_SIZE_DEBOUNCE, PAGE_SIZE_SETTLE, PHONE_PAGE_SIZE, PageSize, PageSizeInputs, fit_page_size,
        page_fits_panel,
    };

    const PANEL: PageSize = (1_400, 820);

    fn inputs(panel: PageSize, home: PageSize) -> PageSizeInputs {
        inputs_with_run(panel, Some(home), None)
    }

    fn inputs_with_run(panel: PageSize, home: Option<PageSize>, run_id: Option<u64>) -> PageSizeInputs {
        PageSizeInputs {
            panel: Some(panel),
            home: HomePageSize {
                size: home,
                control: HomePageControl::Resizable,
                run_id: run_id.and_then(std::num::NonZeroU64::new),
            },
            can_resize: true,
        }
    }

    #[test]
    fn fit_keeps_the_panel_size_inside_the_protocol_bounds_and_keeps_its_shape() {
        assert_eq!(fit_page_size((1_400, 820)), (1_400, 820));
        assert_eq!(
            fit_page_size((100, 50)),
            (320, 120),
            "a tiny panel gets the smallest page"
        );
        assert_eq!(
            fit_page_size((3_840, 1_600)),
            (1_920, 800),
            "a large panel is scaled, not cut"
        );
        assert_eq!(fit_page_size((1_000, 3_000)), (400, 1_200));
        assert_eq!(MirrorPageSize::Phone.target(PANEL), PHONE_PAGE_SIZE);
        assert_eq!(MirrorPageSize::Desktop.target((500, 400)), DESKTOP_PAGE_SIZE);
        assert_eq!(MirrorPageSize::default(), MirrorPageSize::FitPanel);
    }

    #[test]
    fn a_device_that_the_person_did_not_use_requests_nothing() {
        let mut state = MirrorPageSizeState::default();
        let now = Instant::now();
        let facts = inputs(PANEL, PHONE_PAGE_SIZE);
        for step in 0..20 {
            let step = state.drive(facts, now + Duration::from_secs(step));
            assert_eq!(step.request, None);
            assert_eq!(step.recheck, None, "an idle panel schedules no repaint");
        }
        assert_eq!(
            state.status(facts),
            MirrorPageSizeStatus::SetElsewhere {
                home: PHONE_PAGE_SIZE,
                home_kept_it: false
            }
        );
        assert!(state.offers_takeover(facts));
    }

    #[test]
    fn a_focus_or_click_requests_the_panel_size_once_and_the_home_confirms_it() {
        let mut state = MirrorPageSizeState::default();
        let now = Instant::now();
        state.engage();
        let step = state.drive(inputs(PANEL, PHONE_PAGE_SIZE), now);
        assert_eq!(step.request, Some(PANEL), "the first request has no debounce");
        assert_eq!(
            state.status(inputs(PANEL, PHONE_PAGE_SIZE)),
            MirrorPageSizeStatus::Waiting { target: PANEL }
        );
        assert!(!state.offers_takeover(inputs(PANEL, PHONE_PAGE_SIZE)));
        let later = now + Duration::from_millis(400);
        assert_eq!(state.drive(inputs(PANEL, PHONE_PAGE_SIZE), later).request, None);
        let confirmed = inputs(PANEL, (1_398, 822));
        let step = state.drive(confirmed, later);
        assert_eq!((step.request, step.recheck), (None, None));
        assert_eq!(
            state.status(confirmed),
            MirrorPageSizeStatus::Applied { home: (1_398, 822) }
        );
        state.engage();
        assert_eq!(
            state.drive(confirmed, later).request,
            None,
            "a click in a page of the right size sends nothing"
        );
    }

    #[test]
    fn a_resize_of_the_panel_gives_one_request_after_the_size_holds() {
        let mut state = MirrorPageSizeState::default();
        let start = Instant::now();
        state.engage();
        assert_eq!(state.drive(inputs(PANEL, PANEL), start).request, None);
        let mut requests = Vec::new();
        let mut now = start;
        for width in (1_000..1_400).step_by(20) {
            now += Duration::from_millis(16);
            requests.extend(state.drive(inputs((width, 820), PANEL), now).request);
        }
        assert_eq!(requests, [], "no request while the size still changes");
        let held = inputs((1_380, 820), PANEL);
        let step = state.drive(held, now + Duration::from_millis(100));
        assert_eq!(step.request, None);
        assert!(step.recheck.is_some_and(|wait| wait <= PAGE_SIZE_DEBOUNCE));
        let step = state.drive(held, now + PAGE_SIZE_DEBOUNCE);
        assert_eq!(step.request, Some((1_380, 820)));
        assert_eq!(state.drive(held, now + PAGE_SIZE_DEBOUNCE).request, None);
    }

    #[test]
    fn a_size_that_another_device_takes_back_ends_the_claim_until_the_next_use() {
        let mut state = MirrorPageSizeState::default();
        let now = Instant::now();
        state.engage();
        assert_eq!(state.drive(inputs(PANEL, PHONE_PAGE_SIZE), now).request, Some(PANEL));
        assert_eq!(state.drive(inputs(PANEL, PANEL), now).request, None);
        let taken = inputs(PANEL, PHONE_PAGE_SIZE);
        for second in 1..30 {
            let step = state.drive(taken, now + Duration::from_secs(second));
            assert_eq!(step.request, None, "this device does not fight for the size");
            assert_eq!(step.recheck, None);
        }
        assert_eq!(
            state.status(taken).elsewhere_text().as_deref(),
            Some("Phone size (390 \u{d7} 844), set on another device")
        );
        // A panel resize without a new use does not claim the size again.
        assert_eq!(
            state
                .drive(inputs((900, 700), PHONE_PAGE_SIZE), now + Duration::from_secs(40))
                .request,
            None
        );
        state.engage();
        assert_eq!(
            state.drive(taken, now + Duration::from_secs(41)).request,
            Some(PANEL),
            "the next focus or click takes the size again"
        );
    }

    #[test]
    fn a_home_that_does_not_follow_a_request_is_asked_once_and_named() {
        let mut state = MirrorPageSizeState::default();
        let now = Instant::now();
        let kept = inputs(PANEL, (1_280, 720));
        state.engage();
        assert_eq!(state.drive(kept, now).request, Some(PANEL));
        let step = state.drive(kept, now + Duration::from_secs(1));
        assert_eq!(step.request, None);
        assert!(step.recheck.is_some(), "the wait for the home has an end");
        let step = state.drive(kept, now + PAGE_SIZE_SETTLE);
        assert_eq!((step.request, step.recheck), (None, None));
        assert_eq!(
            state.status(kept),
            MirrorPageSizeStatus::SetElsewhere {
                home: (1_280, 720),
                home_kept_it: true
            }
        );
        assert_eq!(
            state.status(kept).elsewhere_text().as_deref(),
            Some("The home did not change the page size. It stays at 1280 \u{d7} 720.")
        );
        assert_eq!(state.drive(kept, now + Duration::from_secs(60)).request, None);
    }

    #[test]
    fn a_read_only_device_and_a_fixed_page_never_request_a_size() {
        let now = Instant::now();
        let mut read_only = inputs(PANEL, PHONE_PAGE_SIZE);
        read_only.can_resize = false;
        let mut state = MirrorPageSizeState::default();
        state.choose(MirrorPageSize::Desktop);
        assert_eq!(state.drive(read_only, now), super::PageSizeStep::default());
        assert_eq!(
            state.status(read_only),
            MirrorPageSizeStatus::ReadOnly {
                home: Some(PHONE_PAGE_SIZE)
            }
        );
        assert!(!state.status(read_only).can_choose());
        assert!(!state.offers_takeover(read_only));

        let mut fixed = inputs(PANEL, PHONE_PAGE_SIZE);
        fixed.home.control = HomePageControl::Fixed;
        let mut state = MirrorPageSizeState::default();
        state.engage();
        assert_eq!(state.drive(fixed, now), super::PageSizeStep::default());
        assert_eq!(
            state.status(fixed),
            MirrorPageSizeStatus::Fixed {
                home: Some(PHONE_PAGE_SIZE)
            }
        );

        let unpublished = PageSizeInputs {
            panel: Some(PANEL),
            home: HomePageSize {
                size: None,
                control: HomePageControl::Resizable,
                run_id: None,
            },
            can_resize: true,
        };
        assert_eq!(
            MirrorPageSizeState::default().status(unpublished),
            MirrorPageSizeStatus::NotPublished
        );
    }

    #[test]
    fn a_choice_in_the_menu_claims_the_size_and_requests_the_fixed_size() {
        let mut state = MirrorPageSizeState::default();
        let now = Instant::now();
        state.choose(MirrorPageSize::Desktop);
        assert_eq!(state.choice(), MirrorPageSize::Desktop);
        assert_eq!(
            state.drive(inputs((600, 500), PHONE_PAGE_SIZE), now).request,
            Some(DESKTOP_PAGE_SIZE)
        );
        let applied = inputs((600, 500), DESKTOP_PAGE_SIZE);
        assert_eq!(state.drive(applied, now).request, None);
        assert!(state.status(applied).choice_in_effect());
        // A fixed size does not follow the panel.
        assert_eq!(
            state
                .drive(inputs((900, 700), DESKTOP_PAGE_SIZE), now + Duration::from_secs(2))
                .request,
            None
        );
        state.request_failed();
        assert_eq!(
            state
                .drive(inputs((900, 700), PHONE_PAGE_SIZE), now + Duration::from_secs(3))
                .request,
            None,
            "a request that did not leave this device ends the claim"
        );
    }

    #[test]
    fn the_takeover_line_shows_only_for_a_page_that_does_not_fit_the_panel() {
        assert!(page_fits_panel((1_280, 720), (1_300, 700)));
        assert!(!page_fits_panel(PHONE_PAGE_SIZE, PANEL));
        assert!(
            !page_fits_panel((640, 360), (1_920, 1_080)),
            "a much smaller page is not a fit"
        );
        let state = MirrorPageSizeState::default();
        assert!(!state.offers_takeover(inputs((1_300, 700), (1_280, 720))));
        assert!(state.offers_takeover(inputs(PANEL, PHONE_PAGE_SIZE)));
        assert_eq!(
            state
                .status(inputs((1_300, 700), (1_280, 720)))
                .elsewhere_text()
                .as_deref(),
            Some("Page size 1280 \u{d7} 720, set on another device")
        );
    }

    #[test]
    fn a_home_that_does_not_report_its_size_gets_one_request_for_each_use() {
        let unreported = |panel| PageSizeInputs {
            panel: Some(panel),
            home: HomePageSize::default(),
            can_resize: true,
        };
        let mut state = MirrorPageSizeState::default();
        let now = Instant::now();
        assert_eq!(state.drive(unreported(PANEL), now), super::PageSizeStep::default());
        assert_eq!(
            state.status(unreported(PANEL)),
            MirrorPageSizeStatus::Unreported { requested: false }
        );
        assert!(!state.offers_takeover(unreported(PANEL)), "no size to name");

        state.engage();
        let step = state.drive(unreported(PANEL), now);
        assert_eq!((step.request, step.recheck), (Some(PANEL), None), "nothing to wait for");
        assert!(state.status(unreported(PANEL)).choice_in_effect());
        for second in 1..30 {
            let step = state.drive(unreported(PANEL), now + Duration::from_secs(second));
            assert_eq!(step, super::PageSizeStep::default(), "no request without a use");
        }
        state.engage();
        assert_eq!(
            state.drive(unreported(PANEL), now + Duration::from_secs(31)).request,
            Some(PANEL),
            "the next use requests the size again, because another device can have changed it"
        );
        let resized = unreported((900, 700));
        let later = now + Duration::from_secs(40);
        assert_eq!(state.drive(resized, later).request, None);
        assert_eq!(
            state.drive(resized, later + PAGE_SIZE_DEBOUNCE).request,
            Some((900, 700))
        );
    }

    #[test]
    fn the_home_page_size_comes_from_the_panel_meta() {
        assert_eq!(HomePageSize::from_meta(None), HomePageSize::default());
        let old_home = BrowserPanelMeta {
            viewport_width: 1_280,
            viewport_height: 800,
            ..BrowserPanelMeta::default()
        };
        assert_eq!(
            HomePageSize::from_meta(Some(&old_home)),
            HomePageSize {
                size: None,
                control: HomePageControl::Unreported,
                run_id: None,
            },
            "the size of a home that does not report its control can be an old size"
        );
        let no_frame = BrowserPanelMeta {
            viewport_control: BrowserViewportControl::Resizable as i32,
            ..BrowserPanelMeta::default()
        };
        assert_eq!(HomePageSize::from_meta(Some(&no_frame)).size, None);
        let fixed = BrowserPanelMeta {
            viewport_width: 390,
            viewport_height: 844,
            viewport_control: BrowserViewportControl::Fixed as i32,
            ..BrowserPanelMeta::default()
        };
        assert_eq!(
            HomePageSize::from_meta(Some(&fixed)),
            HomePageSize {
                size: Some(PHONE_PAGE_SIZE),
                control: HomePageControl::Fixed,
                run_id: None,
            }
        );
        let unknown = BrowserPanelMeta {
            viewport_control: 77,
            ..fixed
        };
        assert_eq!(
            HomePageSize::from_meta(Some(&unknown)).control,
            HomePageControl::Unreported
        );
    }

    #[test]
    fn a_claimed_page_size_survives_a_home_restart_and_leaves_unclaimed_devices_idle() {
        assert_eq!(crate::browser::DEFAULT_VIEWPORT, DESKTOP_PAGE_SIZE);
        let now = Instant::now();
        let mut active = MirrorPageSizeState::default();
        active.engage();
        assert_eq!(
            active
                .drive(inputs_with_run(PANEL, Some(DESKTOP_PAGE_SIZE), Some(1)), now)
                .request,
            Some(PANEL)
        );
        assert_eq!(
            active
                .drive(
                    inputs_with_run(PANEL, Some(PANEL), Some(1)),
                    now + Duration::from_secs(1)
                )
                .request,
            None
        );

        // Home restarts into run 2. On `Hello`, the hub first broadcasts SQLite's stale `PANEL`
        // viewport with `run_id == None`, then `run 2` with `None` before frame 1, and then
        // `run 2` at `DEFAULT_VIEWPORT` (`1280 × 800`). The stale summary must not fool `settle`.
        active.note_home_online(false);
        active.note_home_online(true);
        assert_eq!(
            active
                .drive(inputs_with_run(PANEL, Some(PANEL), None), now + Duration::from_secs(3))
                .request,
            None,
            "pre-publish stale SQLite summary with run_id=None must not confirm the restarted session"
        );
        assert_eq!(
            active
                .drive(inputs_with_run(PANEL, None, Some(2)), now + Duration::from_secs(4))
                .request,
            None
        );
        assert_eq!(
            active
                .drive(
                    inputs_with_run(PANEL, Some(DESKTOP_PAGE_SIZE), Some(2)),
                    now + Duration::from_secs(5),
                )
                .request,
            Some(PANEL),
            "restarted home on run 2 at default startup viewport receives the claiming device size again"
        );
        assert_eq!(
            active
                .drive(
                    inputs_with_run(PANEL, Some(PANEL), Some(2)),
                    now + Duration::from_secs(6)
                )
                .request,
            None
        );

        // Publisher reconnect within the same home process (run 2 -> None -> run 2) keeps the claim quietly.
        active.note_home_online(false);
        active.note_home_online(true);
        assert_eq!(
            active
                .drive(inputs_with_run(PANEL, Some(PANEL), None), now + Duration::from_secs(7))
                .request,
            None
        );
        assert_eq!(
            active
                .drive(
                    inputs_with_run(PANEL, Some(PANEL), Some(2)),
                    now + Duration::from_secs(8)
                )
                .request,
            None
        );
        assert_eq!(
            active.status(inputs_with_run(PANEL, Some(PANEL), Some(2))),
            MirrorPageSizeStatus::Applied { home: PANEL }
        );

        // An unclaimed secondary device still requests nothing after a home restart.
        let mut passive = MirrorPageSizeState::default();
        passive.note_home_online(false);
        passive.note_home_online(true);
        assert_eq!(
            passive
                .drive(
                    inputs_with_run((900, 700), Some(DESKTOP_PAGE_SIZE), Some(2)),
                    now + Duration::from_secs(9),
                )
                .request,
            None
        );
    }

    #[test]
    fn a_reconnect_releases_a_claimed_page_size_when_another_device_changed_it() {
        let now = Instant::now();
        let mut device_a = MirrorPageSizeState::default();
        device_a.engage();
        assert_eq!(
            device_a
                .drive(inputs_with_run(PANEL, Some(DESKTOP_PAGE_SIZE), Some(10)), now)
                .request,
            Some(PANEL)
        );
        assert_eq!(
            device_a
                .drive(
                    inputs_with_run(PANEL, Some(PANEL), Some(10)),
                    now + Duration::from_secs(1),
                )
                .request,
            None
        );

        // Device A drops offline while the home stays up on run 10 and device B chooses Desktop (1280 × 800).
        device_a.note_home_online(false);
        device_a.note_home_online(true);
        let desktop_by_b = inputs_with_run(PANEL, Some(DESKTOP_PAGE_SIZE), Some(10));
        let step = device_a.drive(desktop_by_b, now + Duration::from_secs(3));
        assert_eq!(
            (step.request, step.recheck),
            (None, None),
            "same-run Desktop choice from another device across an offline gap must release the claim"
        );
        assert_eq!(
            device_a.status(desktop_by_b),
            MirrorPageSizeStatus::SetElsewhere {
                home: DESKTOP_PAGE_SIZE,
                home_kept_it: false
            }
        );

        // Re-claim on run 10, then home restarts into run 11 and device B resizes to (960, 640) first.
        device_a.engage();
        assert_eq!(
            device_a.drive(desktop_by_b, now + Duration::from_secs(4)).request,
            Some(PANEL)
        );
        assert_eq!(
            device_a
                .drive(
                    inputs_with_run(PANEL, Some(PANEL), Some(10)),
                    now + Duration::from_secs(5),
                )
                .request,
            None
        );
        device_a.note_home_online(false);
        device_a.note_home_online(true);
        assert_eq!(
            device_a
                .drive(
                    inputs_with_run((1_150, 780), None, Some(11)),
                    now + Duration::from_secs(6),
                )
                .request,
            None
        );
        assert_eq!(
            device_a
                .drive(
                    inputs_with_run((1_150, 780), Some((960, 640)), Some(11)),
                    now + Duration::from_secs(7),
                )
                .request,
            None,
            "non-default size on a restarted home releases the claim instead of overriding the other device"
        );
    }
}
