//! What Horizon does when Claude Code clears its conversation in a panel.

mod mark;

pub(crate) use self::mark::ClearMark;

#[cfg(test)]
mod tests;
