//! Pure query matching and ranking for discovered local Git checkouts.

use std::path::Path;

use super::checkouts::Checkout;
use super::guard::own_home;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum MatchRank {
    ExactName,
    NamePrefix,
    RepoPrefix,
    WordInName,
    Path,
}

/// Match and rank `checkouts` against `query`.
///
/// Every whitespace-separated word in `query` must appear (case-insensitively)
/// in the folder name, `owner/repo` of the `origin` remote, or the
/// home-abbreviated path. Results are ranked by:
/// 1. exact folder name
/// 2. folder name prefix
/// 3. remote `repo` (or `owner/repo`) prefix
/// 4. query word inside folder name
/// 5. path / remote match
///
/// Ties are broken by folder name, then path.
#[must_use]
pub fn match_checkouts<'a>(query: &str, checkouts: &'a [Checkout]) -> Vec<&'a Checkout> {
    let home = own_home();
    match_checkouts_for_home(query, checkouts, home.as_deref())
}

/// As [`match_checkouts`], with `home` passed explicitly for deterministic
/// abbreviation without reading environment variables.
#[must_use]
pub fn match_checkouts_for_home<'a>(query: &str, checkouts: &'a [Checkout], home: Option<&Path>) -> Vec<&'a Checkout> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    let query_lower = words.join(" ");

    let mut ranked: Vec<(MatchRank, String, &'a Checkout)> = checkouts
        .iter()
        .filter_map(|checkout| {
            let name_lower = checkout.name.to_lowercase();
            if words.is_empty() {
                return Some((MatchRank::Path, name_lower, checkout));
            }

            let owner_repo_lower = checkout
                .remote
                .as_ref()
                .map(|remote| remote.owner_repo().to_lowercase());
            let repo_lower = checkout.remote.as_ref().map(|remote| remote.repo.to_lowercase());
            let path_lower = abbreviate_with_home(&checkout.path, home).to_lowercase();

            let all_match = words.iter().all(|word| {
                name_lower.contains(word)
                    || owner_repo_lower.as_deref().is_some_and(|or| or.contains(word))
                    || path_lower.contains(word)
            });
            if !all_match {
                return None;
            }

            let rank = if name_lower == query_lower {
                MatchRank::ExactName
            } else if name_lower.starts_with(&query_lower) {
                MatchRank::NamePrefix
            } else if repo_lower.as_deref().is_some_and(|repo| repo.starts_with(&query_lower))
                || owner_repo_lower
                    .as_deref()
                    .is_some_and(|or| or.starts_with(&query_lower))
            {
                MatchRank::RepoPrefix
            } else if words.iter().any(|word| name_lower.contains(word)) {
                MatchRank::WordInName
            } else {
                MatchRank::Path
            };

            Some((rank, name_lower, checkout))
        })
        .collect();

    ranked.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.name.cmp(&b.2.name))
            .then_with(|| a.2.path.cmp(&b.2.path))
    });

    ranked.into_iter().map(|(_, _, checkout)| checkout).collect()
}

fn abbreviate_with_home(path: &Path, home: Option<&Path>) -> String {
    if let Some(home) = home
        && let Ok(relative) = path.strip_prefix(home)
    {
        if relative.as_os_str().is_empty() {
            return "~".to_string();
        }
        return format!("~/{}", relative.display());
    }
    path.display().to_string()
}

#[cfg(test)]
mod tests {
    use super::match_checkouts_for_home;
    use crate::dir_search::{Checkout, RemoteName};
    use std::path::{Path, PathBuf};

    fn checkout(path: &str, name: &str, remote: Option<(&str, &str)>) -> Checkout {
        Checkout {
            path: PathBuf::from(path),
            name: name.to_string(),
            remote: remote.map(|(owner, repo)| RemoteName {
                host: "github.com".to_string(),
                owner: owner.to_string(),
                repo: repo.to_string(),
            }),
            branch: Some("main".to_string()),
        }
    }

    #[test]
    fn ranks_exact_name_prefix_repo_prefix_word_in_name_and_path() {
        let home = Path::new("/home/dev");
        let items = vec![
            checkout("/home/dev/park/other", "other", None),
            checkout("/home/dev/code/my-park-app", "my-park-app", None),
            checkout("/home/dev/code/frontend", "frontend", Some(("acme", "parking-web"))),
            checkout("/home/dev/code/parking", "parking", None),
            checkout("/home/dev/code/park", "park", None),
        ];

        let matched = match_checkouts_for_home("park", &items, Some(home));
        let names: Vec<&str> = matched.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["park", "parking", "frontend", "my-park-app", "other"]);
    }

    #[test]
    fn matches_multi_word_queries_across_name_remote_and_path() {
        let home = Path::new("/home/dev");
        let items = vec![
            checkout("/home/dev/work/web", "web", Some(("acme", "parking-web"))),
            checkout("/home/dev/work/api", "api", Some(("acme", "parking-api"))),
            checkout("/home/dev/personal/web", "web", Some(("other", "site"))),
        ];

        let matched = match_checkouts_for_home("acme web", &items, Some(home));
        assert_eq!(matched.len(), 1);
        assert_eq!(matched[0].path, PathBuf::from("/home/dev/work/web"));
    }

    #[test]
    fn matches_owner_repo_and_case_insensitively() {
        let home = Path::new("/home/dev");
        let items = vec![
            checkout("/home/dev/src/client", "client", Some(("Acme", "Parking-Web"))),
            checkout("/home/dev/src/other", "other", Some(("Beta", "Tool"))),
        ];

        let matched = match_checkouts_for_home("ACME/PARKING", &items, Some(home));
        assert_eq!(matched.len(), 1);
        assert_eq!(matched[0].name, "client");
    }

    #[test]
    fn matches_home_abbreviated_tilde_path_and_breaks_ties_by_name() {
        let home = Path::new("/home/dev");
        let items = vec![
            checkout("/home/dev/projects/zebra", "zebra", None),
            checkout("/home/dev/projects/alpha", "alpha", None),
        ];

        let matched = match_checkouts_for_home("~/projects", &items, Some(home));
        let names: Vec<&str> = matched.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["alpha", "zebra"]);

        let all = match_checkouts_for_home("   ", &items, Some(home));
        let all_names: Vec<&str> = all.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(all_names, vec!["alpha", "zebra"]);
    }
}
