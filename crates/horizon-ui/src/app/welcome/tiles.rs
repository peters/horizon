//! The four starts of the first page, and every word of them.
//!
//! Each tile names one live workflow that a person can start on an empty
//! Horizon board, explains what it gives them, and names the action that starts
//! it.

/// One of the four tiles of the first start page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::app) enum WelcomeTile {
    /// Run agents side by side on this computer.
    Agents,
    /// Open a project folder in a dedicated workspace.
    Folder,
    /// Connect an SSH host, remote tmux session, or VNC desktop.
    Machine,
    /// Open a browser panel on the canvas.
    Browser,
}

impl WelcomeTile {
    /// Every tile, in the order of the page.
    pub(in crate::app) const ALL: [Self; 4] = [Self::Agents, Self::Folder, Self::Machine, Self::Browser];
    /// Tiles shown on an empty home board (Full access), in page order.
    pub(in crate::app) const HOME: [Self; 3] = [Self::Agents, Self::Folder, Self::Browser];

    /// The title of the tile.
    pub(in crate::app) const fn title(self) -> &'static str {
        match self {
            Self::Agents => "Run agents side by side",
            Self::Folder => "Open a project folder",
            Self::Machine => "Connect another machine",
            Self::Browser => "A browser that stays signed in",
        }
    }

    /// What the title gives the person.
    pub(in crate::app) const fn sentence(self) -> &'static str {
        match self {
            Self::Agents => {
                "Each agent has its own panel on the canvas. The sidebar shows which one waits for you, so you do not \
                 watch them."
            }
            Self::Folder => {
                "Give a workspace its own folder so every terminal and agent in it starts in the right repository."
            }
            Self::Machine => {
                "Open an SSH terminal, attach a remote tmux session, or view a remote desktop over VNC from one board."
            }
            Self::Browser => {
                "Open a browser panel on the canvas so you and your agents use the same signed-in pages side by side."
            }
        }
    }

    /// The press that starts the tile, as the last line of the tile says it.
    pub(in crate::app) const fn action(self) -> &'static str {
        match self {
            Self::Agents => "Start with one agent",
            Self::Folder => "Choose a folder",
            Self::Machine => "Open Remote Hosts",
            Self::Browser => "Open a browser",
        }
    }

    /// What a screen reader hears for this tile: every word that it shows.
    pub(in crate::app) fn spoken(self) -> String {
        format!("{}. {}. {}.", self.title(), self.sentence(), self.action())
    }
}

#[cfg(test)]
mod tests {
    use super::WelcomeTile;

    #[test]
    fn every_tile_says_what_it_gives_and_what_the_press_starts() {
        assert_eq!(WelcomeTile::ALL.len(), 4, "four tiles fill one row of the wide page");
        for tile in WelcomeTile::ALL {
            let spoken = tile.spoken();
            assert!(spoken.starts_with(tile.title()), "{spoken}");
            assert!(spoken.contains(tile.sentence()), "{spoken}");
            assert!(spoken.ends_with(&format!("{}.", tile.action())), "{spoken}");
            assert!(!tile.title().is_empty() && !tile.action().is_empty());
        }
    }

    #[test]
    fn the_four_titles_name_the_four_starts() {
        let titles: Vec<&str> = WelcomeTile::ALL.iter().map(|tile| tile.title()).collect();
        assert_eq!(
            titles,
            vec![
                "Run agents side by side",
                "Open a project folder",
                "Connect another machine",
                "A browser that stays signed in",
            ]
        );
    }
}
