//! Pure folder-browsing model for the "New workspace on home" picker.
//!
//! Derives the remote folder listing request, sectioned rows, Tab completion,
//! and Enter/footer submit path from the query text, the last validated
//! [`FolderListing`], and the home node's home folder. Performs zero I/O and
//! never touches the local filesystem or local environment variables.

use std::collections::HashSet;

use crate::sync::{FolderListing, FolderListingEntry};

/// Maximum number of recent rows shown when the search field is empty.
pub const MAX_HOME_RECENT_ROWS: usize = 8;

/// Dim notice shown after the rows when the home truncated its folder list.
pub const HOME_TRUNCATED_NOTICE: &str = "More folders exist. Type to narrow the list.";

const SECTION_RECENT: &str = "RECENT";
const SECTION_FOLDERS: &str = "FOLDERS";

/// The folder listing request derived from the current picker query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HomeBrowseRequest {
    /// Absolute path on the home, or empty to request the home's home folder.
    /// Never contains an unexpanded `~`.
    pub path: String,
    /// Request dot-prefixed folders only when the active filter starts with `.`.
    pub show_hidden: bool,
}

/// Visual and behavioral role of a row in the home workspace picker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HomeBrowseRowKind {
    Recent,
    Parent,
    Folder { is_git_repo: bool },
}

/// One selectable row produced by [`build_home_browse_view`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HomeBrowseRow {
    /// Absolute path on the home (untrusted display/wire string, never used on the local FS).
    pub path: String,
    /// Short display name (folder basename or `".."`).
    pub name: String,
    /// `~`-abbreviated display path using the home's `home` folder.
    pub display_path: String,
    pub kind: HomeBrowseRowKind,
}

/// One titled or untitled section of rows in the home workspace picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HomeBrowseSection {
    pub label: Option<&'static str>,
    pub rows: Vec<HomeBrowseRow>,
}

/// Complete pure view derived from the query text and the latest home listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HomeBrowseView {
    pub request: HomeBrowseRequest,
    pub filter: String,
    pub is_path_mode: bool,
    pub sections: Vec<HomeBrowseSection>,
    pub truncated: bool,
}

/// Result of resolving what path to send to the home when confirming the picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HomeSubmitPath {
    /// Send this expanded absolute path to the home. Always starts with `/`.
    Path(String),
    /// Empty query with no selected row: use the home's default folder.
    DefaultFolder,
    /// Query starts with `~` or `~/`, but the home's `home` folder is not known yet.
    UnexpandedTilde,
    /// The text is not an absolute path and no row is selected (for example `myproj` or `~name`).
    /// Nothing is sent to the home.
    NotAbsolute,
}

#[derive(Debug)]
enum ParsedQuery<'a> {
    Empty,
    BareName { filter: &'a str },
    Path { dir_to_list: String, filter: &'a str },
}

/// Derive the [`HomeBrowseRequest`] for `query` using the home's `known_home`.
///
/// Never produces a request path containing `~`.
#[must_use]
pub fn home_browse_request(query: &str, known_home: Option<&str>) -> HomeBrowseRequest {
    let parsed = parse_query(query, known_home);
    request_from_parsed(&parsed)
}

/// Build the full [`HomeBrowseView`] from the query text, the last validated
/// [`FolderListing`], remembered recent paths from the home folder listing,
/// and the home's `known_home`.
#[must_use]
pub fn build_home_browse_view(
    query: &str,
    listing: Option<&FolderListing>,
    home_recent: &[String],
    known_home: Option<&str>,
) -> HomeBrowseView {
    let effective_home = known_home
        .filter(|h| !h.is_empty())
        .or_else(|| listing.map(|l| l.home.as_str()).filter(|h| !h.is_empty()));
    let parsed = parse_query(query, effective_home);
    let request = request_from_parsed(&parsed);

    match parsed {
        ParsedQuery::Empty => build_empty_view(request, listing, home_recent, effective_home),
        ParsedQuery::BareName { filter } => build_bare_name_view(request, filter, listing, home_recent, effective_home),
        ParsedQuery::Path { filter, .. } => build_path_view(request, filter, listing, effective_home),
    }
}

fn build_empty_view(
    request: HomeBrowseRequest,
    listing: Option<&FolderListing>,
    home_recent: &[String],
    effective_home: Option<&str>,
) -> HomeBrowseView {
    let recent_source = listing
        .filter(|l| !l.recent.is_empty())
        .map_or(home_recent, |l| l.recent.as_slice());
    let mut shown = HashSet::new();
    let mut recent_rows = Vec::new();
    for path in recent_source {
        if recent_rows.len() >= MAX_HOME_RECENT_ROWS {
            break;
        }
        let normalized = strip_trailing_slash(path);
        if !shown.insert(normalized.to_string()) {
            continue;
        }
        recent_rows.push(recent_row(normalized, effective_home));
    }

    let (folder_rows, truncated) = match listing {
        Some(listing) if listing_matches_home(listing, effective_home) => {
            let rows = listing
                .entries
                .iter()
                .filter_map(|entry| {
                    let full = join_home_path(&listing.path, &entry.name);
                    if shown.contains(&full) {
                        return None;
                    }
                    Some(folder_row(full, &entry.name, entry.is_git_repo, effective_home))
                })
                .collect();
            (rows, listing.truncated)
        }
        _ => (Vec::new(), false),
    };

    HomeBrowseView {
        request,
        filter: String::new(),
        is_path_mode: false,
        sections: titled_sections(recent_rows, folder_rows),
        truncated,
    }
}

fn build_bare_name_view(
    request: HomeBrowseRequest,
    filter: &str,
    listing: Option<&FolderListing>,
    home_recent: &[String],
    effective_home: Option<&str>,
) -> HomeBrowseView {
    let recent_source = listing
        .filter(|l| !l.recent.is_empty())
        .map_or(home_recent, |l| l.recent.as_slice());
    let filter_lower = filter.to_lowercase();
    let words: Vec<&str> = filter_lower.split_whitespace().collect();

    let mut shown = HashSet::new();
    let mut recent_rows = Vec::new();
    for path in recent_source {
        if recent_rows.len() >= MAX_HOME_RECENT_ROWS {
            break;
        }
        let normalized = strip_trailing_slash(path);
        if !matches_recent_words(normalized, &words, effective_home) {
            continue;
        }
        if !shown.insert(normalized.to_string()) {
            continue;
        }
        recent_rows.push(recent_row(normalized, effective_home));
    }

    let (folder_rows, truncated) = match listing {
        Some(listing) if listing_matches_home(listing, effective_home) => {
            let matched = filter_and_sort_entries(&listing.entries, &filter_lower);
            let rows = matched
                .into_iter()
                .filter_map(|entry| {
                    let full = join_home_path(&listing.path, &entry.name);
                    if shown.contains(&full) {
                        return None;
                    }
                    Some(folder_row(full, &entry.name, entry.is_git_repo, effective_home))
                })
                .collect();
            (rows, listing.truncated)
        }
        _ => (Vec::new(), false),
    };

    HomeBrowseView {
        request,
        filter: filter.to_string(),
        is_path_mode: false,
        sections: titled_sections(recent_rows, folder_rows),
        truncated,
    }
}

fn build_path_view(
    request: HomeBrowseRequest,
    filter: &str,
    listing: Option<&FolderListing>,
    effective_home: Option<&str>,
) -> HomeBrowseView {
    let filter_lower = filter.to_lowercase();
    let mut rows = Vec::new();
    let mut truncated = false;

    if let Some(listing) = listing
        && listing_matches_request(listing, &request.path, effective_home)
    {
        if !listing.parent.is_empty() && (filter_lower.is_empty() || "..".starts_with(&filter_lower)) {
            let parent = strip_trailing_slash(&listing.parent);
            rows.push(HomeBrowseRow {
                path: parent.to_string(),
                name: "..".to_string(),
                display_path: abbreviate_home_path(parent, effective_home),
                kind: HomeBrowseRowKind::Parent,
            });
        }

        let matched: Vec<&FolderListingEntry> = if filter_lower.is_empty() {
            listing.entries.iter().collect()
        } else {
            filter_and_sort_entries(&listing.entries, &filter_lower)
        };
        for entry in matched {
            let full = join_home_path(&listing.path, &entry.name);
            rows.push(folder_row(full, &entry.name, entry.is_git_repo, effective_home));
        }
        truncated = listing.truncated;
    }

    let sections = if rows.is_empty() {
        Vec::new()
    } else {
        vec![HomeBrowseSection { label: None, rows }]
    };

    HomeBrowseView {
        request,
        filter: filter.to_string(),
        is_path_mode: true,
        sections,
        truncated,
    }
}

fn titled_sections(recent_rows: Vec<HomeBrowseRow>, folder_rows: Vec<HomeBrowseRow>) -> Vec<HomeBrowseSection> {
    let mut sections = Vec::new();
    if !recent_rows.is_empty() {
        sections.push(HomeBrowseSection {
            label: Some(SECTION_RECENT),
            rows: recent_rows,
        });
    }
    if !folder_rows.is_empty() {
        sections.push(HomeBrowseSection {
            label: Some(SECTION_FOLDERS),
            rows: folder_rows,
        });
    }
    sections
}

/// Format the field text produced when pressing Tab on a selected row.
///
/// Abbreviates with `known_home` and appends a trailing `/` so the picker
/// immediately lists that folder's children.
#[must_use]
pub fn complete_home_row(row_path: &str, known_home: Option<&str>) -> String {
    let mut display = abbreviate_home_path(row_path, known_home);
    if !display.ends_with('/') {
        display.push('/');
    }
    display
}

/// Resolve the path to send to the home when confirming the picker.
///
/// - When `selected_row` is `Some`, uses that row's absolute path.
/// - When `selected_row` is `None` and `query` is empty, returns [`HomeSubmitPath::DefaultFolder`].
/// - Otherwise expands leading `~` or `~/` with `known_home` (never returning `~`), and returns
///   [`HomeSubmitPath::NotAbsolute`] for any other text that does not start with `/`.
#[must_use]
pub fn resolve_home_submit_path(
    query: &str,
    selected_row: Option<&HomeBrowseRow>,
    known_home: Option<&str>,
) -> HomeSubmitPath {
    if let Some(row) = selected_row {
        return HomeSubmitPath::Path(row.path.clone());
    }
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return HomeSubmitPath::DefaultFolder;
    }
    if trimmed == "~" || trimmed.starts_with("~/") {
        return match expand_home_tilde(trimmed, known_home) {
            Some(expanded) => HomeSubmitPath::Path(strip_trailing_slash(&expanded).to_string()),
            None => HomeSubmitPath::UnexpandedTilde,
        };
    }
    if !trimmed.starts_with('/') {
        return HomeSubmitPath::NotAbsolute;
    }
    HomeSubmitPath::Path(strip_trailing_slash(trimmed).to_string())
}

/// Expand leading `~` or `~/` using the home's `known_home`.
///
/// Returns `None` if `input` starts with `~` or `~/` and `known_home` is empty
/// or unavailable. Non-tilde paths are returned unchanged.
#[must_use]
pub fn expand_home_tilde(input: &str, known_home: Option<&str>) -> Option<String> {
    let home = known_home.filter(|h| !h.is_empty()).map(strip_trailing_slash);
    if input == "~" {
        return home.map(str::to_string);
    }
    if let Some(rest) = input.strip_prefix("~/") {
        let home = home?;
        if rest.is_empty() {
            return Some(home.to_string());
        }
        return Some(join_home_path(home, rest));
    }
    Some(input.to_string())
}

/// Abbreviate `path` by replacing `known_home` with `~`.
#[must_use]
pub fn abbreviate_home_path(path: &str, known_home: Option<&str>) -> String {
    let Some(home) = known_home.filter(|h| !h.is_empty()).map(strip_trailing_slash) else {
        return path.to_string();
    };
    let clean_path = strip_trailing_slash(path);
    if clean_path == home {
        return "~".to_string();
    }
    if home == "/" {
        return path.to_string();
    }
    if let Some(rest) = clean_path.strip_prefix(home).and_then(|s| s.strip_prefix('/')) {
        if rest.is_empty() {
            return "~".to_string();
        }
        return format!("~/{rest}");
    }
    path.to_string()
}

fn parse_query<'a>(query: &'a str, known_home: Option<&str>) -> ParsedQuery<'a> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return ParsedQuery::Empty;
    }
    if trimmed == "~" {
        let dir_to_list = known_home
            .filter(|h| !h.is_empty())
            .map(strip_trailing_slash)
            .map_or_else(String::new, str::to_string);
        return ParsedQuery::Path {
            dir_to_list,
            filter: "",
        };
    }
    if let Some(after_tilde) = trimmed.strip_prefix("~/") {
        let (prefix_rel, filter) = match after_tilde.rfind('/') {
            Some(pos) => (&after_tilde[..pos], &after_tilde[pos + 1..]),
            None => ("", after_tilde),
        };
        let dir_to_list = match known_home.filter(|h| !h.is_empty()).map(strip_trailing_slash) {
            Some(home) if prefix_rel.is_empty() => home.to_string(),
            Some(home) => join_home_path(home, prefix_rel),
            None => String::new(),
        };
        return ParsedQuery::Path { dir_to_list, filter };
    }
    if let Some(after_root) = trimmed.strip_prefix('/') {
        let (dir_part, filter) = match trimmed.rfind('/') {
            Some(0) => ("/", after_root),
            Some(pos) => (&trimmed[..pos], &trimmed[pos + 1..]),
            None => ("/", ""),
        };
        return ParsedQuery::Path {
            dir_to_list: dir_part.to_string(),
            filter,
        };
    }
    ParsedQuery::BareName { filter: trimmed }
}

fn request_from_parsed(parsed: &ParsedQuery<'_>) -> HomeBrowseRequest {
    match parsed {
        ParsedQuery::Empty => HomeBrowseRequest {
            path: String::new(),
            show_hidden: false,
        },
        ParsedQuery::BareName { filter } => HomeBrowseRequest {
            path: String::new(),
            show_hidden: filter.starts_with('.'),
        },
        ParsedQuery::Path { dir_to_list, filter } => HomeBrowseRequest {
            path: dir_to_list.clone(),
            show_hidden: filter.starts_with('.'),
        },
    }
}

fn listing_matches_home(listing: &FolderListing, known_home: Option<&str>) -> bool {
    let home = known_home
        .filter(|h| !h.is_empty())
        .or_else(|| (!listing.home.is_empty()).then_some(listing.home.as_str()));
    home.is_none_or(|h| strip_trailing_slash(&listing.path) == strip_trailing_slash(h))
}

fn listing_matches_request(listing: &FolderListing, request_path: &str, known_home: Option<&str>) -> bool {
    if request_path.is_empty() {
        return listing_matches_home(listing, known_home);
    }
    strip_trailing_slash(&listing.path) == strip_trailing_slash(request_path)
}

fn filter_and_sort_entries<'a>(entries: &'a [FolderListingEntry], filter_lower: &str) -> Vec<&'a FolderListingEntry> {
    let mut matched: Vec<(bool, String, &'a FolderListingEntry)> = entries
        .iter()
        .filter_map(|entry| {
            let name_lower = entry.name.to_lowercase();
            if !name_lower.contains(filter_lower) {
                return None;
            }
            let is_prefix = name_lower.starts_with(filter_lower);
            Some((is_prefix, name_lower, entry))
        })
        .collect();
    matched.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.name.cmp(&b.2.name))
    });
    matched.into_iter().map(|(_, _, entry)| entry).collect()
}

fn matches_recent_words(path: &str, words: &[&str], known_home: Option<&str>) -> bool {
    let name_lower = folder_name_from_path(path).to_lowercase();
    let path_lower = path.to_lowercase();
    let abbrev_lower = abbreviate_home_path(path, known_home).to_lowercase();
    words
        .iter()
        .all(|word| name_lower.contains(word) || path_lower.contains(word) || abbrev_lower.contains(word))
}

fn recent_row(path: &str, known_home: Option<&str>) -> HomeBrowseRow {
    HomeBrowseRow {
        path: path.to_string(),
        name: folder_name_from_path(path).to_string(),
        display_path: abbreviate_home_path(path, known_home),
        kind: HomeBrowseRowKind::Recent,
    }
}

fn folder_row(path: String, name: &str, is_git_repo: bool, known_home: Option<&str>) -> HomeBrowseRow {
    let display_path = abbreviate_home_path(&path, known_home);
    HomeBrowseRow {
        path,
        name: name.to_string(),
        display_path,
        kind: HomeBrowseRowKind::Folder { is_git_repo },
    }
}

fn join_home_path(dir: &str, child: &str) -> String {
    let clean_dir = strip_trailing_slash(dir);
    if clean_dir == "/" {
        format!("/{child}")
    } else {
        format!("{clean_dir}/{child}")
    }
}

fn strip_trailing_slash(path: &str) -> &str {
    if path == "/" {
        return "/";
    }
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() && path.starts_with('/') {
        "/"
    } else {
        trimmed
    }
}

fn folder_name_from_path(path: &str) -> &str {
    let clean = strip_trailing_slash(path);
    if clean == "/" {
        return "/";
    }
    clean.rsplit('/').next().unwrap_or(clean)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::FolderListingEntry;

    fn entry(name: &str, is_git_repo: bool) -> FolderListingEntry {
        FolderListingEntry {
            name: name.to_string(),
            is_git_repo,
        }
    }

    fn home_listing() -> FolderListing {
        FolderListing {
            path: "/home/demo".to_string(),
            parent: String::new(),
            home: "/home/demo".to_string(),
            entries: vec![
                entry("Documents", false),
                entry("github", false),
                entry("parking-web", true),
                entry("work", false),
            ],
            recent: vec![
                "/home/demo/parking-web".to_string(),
                "/home/demo/github/billing-api".to_string(),
            ],
            truncated: false,
        }
    }

    #[test]
    fn empty_field_requests_home_and_builds_recent_and_folders_sections() {
        let listing = home_listing();
        let view = build_home_browse_view("", Some(&listing), &listing.recent, Some("/home/demo"));

        assert_eq!(
            view.request,
            HomeBrowseRequest {
                path: String::new(),
                show_hidden: false,
            }
        );
        assert!(!view.is_path_mode);
        assert!(!view.truncated);
        assert_eq!(view.sections.len(), 2);

        assert_eq!(view.sections[0].label, Some("RECENT"));
        assert_eq!(view.sections[0].rows.len(), 2);
        assert_eq!(view.sections[0].rows[0].name, "parking-web");
        assert_eq!(view.sections[0].rows[0].display_path, "~/parking-web");
        assert_eq!(view.sections[0].rows[0].kind, HomeBrowseRowKind::Recent);
        assert_eq!(view.sections[0].rows[1].name, "billing-api");
        assert_eq!(view.sections[0].rows[1].display_path, "~/github/billing-api");

        // parking-web is deduplicated out of FOLDERS because it is already in RECENT.
        assert_eq!(view.sections[1].label, Some("FOLDERS"));
        let folder_names: Vec<&str> = view.sections[1].rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(folder_names, vec!["Documents", "github", "work"]);
    }

    #[test]
    fn empty_field_caps_recents_at_eight_and_preserves_git_mark() {
        let mut listing = home_listing();
        listing.recent = (1..=12).map(|i| format!("/home/demo/recent-{i}")).collect();
        let view = build_home_browse_view("", Some(&listing), &listing.recent, Some("/home/demo"));

        assert_eq!(view.sections[0].rows.len(), MAX_HOME_RECENT_ROWS);
        let parking = view.sections[1]
            .rows
            .iter()
            .find(|row| row.name == "parking-web")
            .expect("parking-web folder row");
        assert_eq!(parking.kind, HomeBrowseRowKind::Folder { is_git_repo: true });
    }

    #[test]
    fn bare_name_filters_recent_by_words_and_folders_prefix_then_substring() {
        let listing = FolderListing {
            path: "/home/demo".to_string(),
            parent: String::new(),
            home: "/home/demo".to_string(),
            entries: vec![
                entry("my-park-app", false),
                entry("parking-web", true),
                entry("other", false),
                entry("ParkLane", false),
            ],
            recent: vec![
                "/home/demo/github/billing-park".to_string(),
                "/home/demo/notes/alpha".to_string(),
            ],
            truncated: false,
        };

        let view = build_home_browse_view("park", Some(&listing), &listing.recent, Some("/home/demo"));
        assert!(!view.is_path_mode);
        assert_eq!(view.request.path, "");
        assert!(!view.request.show_hidden);
        assert_eq!(view.sections.len(), 2);

        assert_eq!(view.sections[0].label, Some("RECENT"));
        assert_eq!(view.sections[0].rows.len(), 1);
        assert_eq!(view.sections[0].rows[0].path, "/home/demo/github/billing-park");

        assert_eq!(view.sections[1].label, Some("FOLDERS"));
        let folder_names: Vec<&str> = view.sections[1].rows.iter().map(|r| r.name.as_str()).collect();
        // Prefix matches first (case-insensitive alphabetical), then substring match.
        assert_eq!(folder_names, vec!["parking-web", "ParkLane", "my-park-app"]);

        // Multi-word query matches across path and name in RECENT.
        let multi = build_home_browse_view("github billing", Some(&listing), &listing.recent, Some("/home/demo"));
        assert_eq!(multi.sections.len(), 1);
        assert_eq!(multi.sections[0].label, Some("RECENT"));
        assert_eq!(multi.sections[0].rows[0].name, "billing-park");
    }

    #[test]
    fn path_mode_expands_tilde_lists_parent_and_filters_children() {
        let sub_listing = FolderListing {
            path: "/home/demo/github".to_string(),
            parent: "/home/demo".to_string(),
            home: "/home/demo".to_string(),
            entries: vec![
                entry("my-web", false),
                entry("parking-web", true),
                entry("web-tools", true),
            ],
            recent: Vec::new(),
            truncated: false,
        };

        // Trailing slash lists all children with `..` first.
        let view = build_home_browse_view("~/github/", Some(&sub_listing), &[], Some("/home/demo"));
        assert!(view.is_path_mode);
        assert_eq!(
            view.request,
            HomeBrowseRequest {
                path: "/home/demo/github".to_string(),
                show_hidden: false,
            }
        );
        assert_eq!(view.sections.len(), 1);
        assert_eq!(view.sections[0].label, None);
        assert_eq!(view.sections[0].rows[0].name, "..");
        assert_eq!(view.sections[0].rows[0].path, "/home/demo");
        assert_eq!(view.sections[0].rows[0].display_path, "~");
        assert_eq!(view.sections[0].rows[0].kind, HomeBrowseRowKind::Parent);
        let names: Vec<&str> = view.sections[0].rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, vec!["..", "my-web", "parking-web", "web-tools"]);

        // Partial segment filters prefix first then substring, omitting `..` so Tab hits the match.
        let filtered = build_home_browse_view("~/github/web", Some(&sub_listing), &[], Some("/home/demo"));
        assert_eq!(filtered.request.path, "/home/demo/github");
        let names: Vec<&str> = filtered.sections[0].rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, vec!["web-tools", "my-web", "parking-web"]);
    }

    #[test]
    fn hidden_folders_requested_only_when_filter_starts_with_dot() {
        assert!(!home_browse_request("~/github/", Some("/home/demo")).show_hidden);
        assert!(!home_browse_request("~/github/config", Some("/home/demo")).show_hidden);
        assert!(home_browse_request("~/github/.con", Some("/home/demo")).show_hidden);
        assert!(home_browse_request("/home/demo/.", Some("/home/demo")).show_hidden);
        assert!(!home_browse_request("", Some("/home/demo")).show_hidden);
        assert!(home_browse_request(".ssh", Some("/home/demo")).show_hidden);
    }

    #[test]
    fn tilde_never_sent_in_request_even_when_home_unknown() {
        let req = home_browse_request("~/github/park", None);
        assert!(!req.path.contains('~'));
        assert_eq!(req.path, "");

        let req_known = home_browse_request("~/github/park", Some("/home/demo"));
        assert_eq!(req_known.path, "/home/demo/github");
    }

    #[test]
    fn truncated_flag_propagates_to_view() {
        let mut listing = home_listing();
        listing.truncated = true;
        let view = build_home_browse_view("", Some(&listing), &[], Some("/home/demo"));
        assert!(view.truncated);
    }

    #[test]
    fn tab_completion_abbreviates_and_appends_trailing_slash() {
        assert_eq!(complete_home_row("/home/demo/github", Some("/home/demo")), "~/github/");
        assert_eq!(complete_home_row("/home/demo", Some("/home/demo")), "~/");
        assert_eq!(complete_home_row("/srv/work", Some("/home/demo")), "/srv/work/");
        assert_eq!(complete_home_row("/", Some("/home/demo")), "/");
    }

    #[test]
    fn submit_path_expands_tilde_and_never_sends_tilde() {
        let row = HomeBrowseRow {
            path: "/home/demo/parking-web".to_string(),
            name: "parking-web".to_string(),
            display_path: "~/parking-web".to_string(),
            kind: HomeBrowseRowKind::Folder { is_git_repo: true },
        };
        assert_eq!(
            resolve_home_submit_path("park", Some(&row), Some("/home/demo")),
            HomeSubmitPath::Path("/home/demo/parking-web".to_string())
        );
        assert_eq!(
            resolve_home_submit_path("", None, Some("/home/demo")),
            HomeSubmitPath::DefaultFolder
        );
        assert_eq!(
            resolve_home_submit_path("~/github/app/", None, Some("/home/demo")),
            HomeSubmitPath::Path("/home/demo/github/app".to_string())
        );
        assert_eq!(
            resolve_home_submit_path("~", None, Some("/home/demo")),
            HomeSubmitPath::Path("/home/demo".to_string())
        );
        assert_eq!(
            resolve_home_submit_path("~/github/app", None, None),
            HomeSubmitPath::UnexpandedTilde
        );
        assert_eq!(
            resolve_home_submit_path("/srv/app/", None, None),
            HomeSubmitPath::Path("/srv/app".to_string())
        );
    }

    #[test]
    fn submit_text_that_is_not_absolute_sends_nothing() {
        for text in ["myproj", "~name", "~name/app", "github/app", "./app", "../app"] {
            assert_eq!(
                resolve_home_submit_path(text, None, Some("/home/demo")),
                HomeSubmitPath::NotAbsolute,
                "{text}"
            );
        }
    }
}
