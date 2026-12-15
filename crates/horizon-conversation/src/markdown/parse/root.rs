//! Root nodes of one Markdown conversion, within the space left in the message.

use crate::model::{DocumentLimits, Inline, InlineStyle, Node};

pub(super) struct RootNodes {
    nodes: Vec<Node>,
    limit: usize,
    allow_numbered_tail: bool,
    tail: String,
}

impl RootNodes {
    pub(super) fn new(reply_space: Option<usize>) -> Self {
        Self {
            nodes: Vec::new(),
            limit: reply_space
                .unwrap_or(usize::MAX)
                .min(DocumentLimits::MAX_NODES_PER_CONTAINER),
            allow_numbered_tail: reply_space.is_some(),
            tail: String::new(),
        }
    }

    pub(super) fn push(&mut self, node: Node) {
        if self.nodes.len() < self.limit {
            self.nodes.push(node);
        } else if self.allow_numbered_tail
            && let Some(last) = self.nodes.last()
        {
            // Only a real overflow may turn the last list into literal lines.
            // Stop at the first gap, keeping every earlier complete group.
            let before = self.tail.len();
            let complete = match &node {
                Node::Paragraph(runs) if before > 0 => append_plain(&mut self.tail, "\n\n", runs),
                _ => (before > 0 || append_numbered(&mut self.tail, last)) && append_numbered(&mut self.tail, &node),
            };
            if !complete {
                self.tail.truncate(before);
                self.allow_numbered_tail = false;
            }
        }
    }

    pub(super) fn finish(mut self) -> Vec<Node> {
        if !self.tail.is_empty()
            && let Some(last) = self.nodes.last_mut()
        {
            *last = Node::Paragraph(vec![Inline {
                text: self.tail,
                style: InlineStyle::NONE,
                link: None,
            }]);
        }
        self.nodes
    }
}

// These are already parsed lists. Never send the text through Markdown again.
fn append_numbered(tail: &mut String, node: &Node) -> bool {
    let Node::List {
        ordered: true,
        start,
        items,
    } = node
    else {
        return false;
    };
    for (offset, item) in items.iter().enumerate() {
        let [Node::Paragraph(runs)] = &item.nodes[..] else {
            return false;
        };
        if item.task.is_some() {
            return false;
        }
        let Some(number) = start.checked_add(offset as u64) else {
            return false;
        };
        let separator = if tail.is_empty() { "" } else { "\n" };
        let marker = format!("{separator}{number}. ");
        if !append_plain(tail, &marker, runs) {
            return false;
        }
    }
    !items.is_empty()
}

fn append_plain(tail: &mut String, prefix: &str, runs: &[Inline]) -> bool {
    let [run] = runs else {
        return false;
    };
    if !run.style.is_empty()
        || run.link.is_some()
        || run.text.contains("://")
        || run.text.contains(['\r', '\n'])
        || tail.len() + prefix.len() + run.text.len() > DocumentLimits::MAX_TEXT_BYTES
    {
        return false;
    }
    tail.push_str(prefix);
    tail.push_str(&run.text);
    true
}

#[cfg(test)]
mod tests {
    use crate::markdown::parse::{reply_nodes, to_nodes};
    use crate::model::{DocumentLimits, Node};

    #[test]
    fn stop_before_a_non_plain_group_without_joining_across_it() {
        for gap in [
            "1. **Bold**",
            "1. `Code`",
            "1. [Title](https://example.test/)",
            "1. http://demo-hub:8846/#plan",
            "1. [x] Done",
            "1. Parent\n   - Child",
            "## Heading",
            "A **bold** ending.",
            "See https://example.test/.",
            "[Read](https://example.test/)",
            "A `literal` value.",
        ] {
            let input = format!("1. First\n1. Second\n\n{gap}\n\n1. After");
            let nodes = reply_nodes(&input, 1);
            let [Node::Paragraph(runs)] = &nodes[..] else {
                panic!("expected numbered text before {gap}");
            };
            assert_eq!(runs[0].text, "1. First\n1. Second", "{gap}");
        }
        let rich = "1. [Title](https://example.test/)";
        assert_eq!(reply_nodes(&format!("{rich}\n1. Lost"), 1), reply_nodes(rich, 1));
        let source = "1. One\n1. Two";
        assert_eq!(reply_nodes(source, 0), Vec::<Node>::new());
        assert_eq!(reply_nodes(source, 2).len(), 2);
        let ordinary = to_nodes(source, &DocumentLimits);
        assert!(matches!(&ordinary[..], [Node::List { items, .. }] if items.len() == 2));
    }

    #[test]
    fn plain_endings_only_extend_an_existing_numbered_tail() {
        let first = "1. First";
        let ending = "\n\nLanding.\n\nLast.";
        assert_eq!(reply_nodes(&format!("{first}{ending}"), 1), reply_nodes(first, 1));
        let input = format!("{first}\n1. Second{ending}");
        let nodes = reply_nodes(&input, 1);
        assert!(matches!(&nodes[..], [Node::Paragraph(runs)] if runs[0].text == input));
    }

    #[test]
    fn keep_the_original_list_if_the_complete_tail_cannot_fit() {
        let first = "1. First";
        let mut input = format!("{first}\n1. ");
        input.push_str(&"y".repeat(DocumentLimits::MAX_TEXT_BYTES - input.len()));
        let nodes = reply_nodes(&input, 1);
        assert!(matches!(&nodes[..], [Node::Paragraph(runs)] if runs[0].text == input));
        input.push('ø');
        assert_eq!(reply_nodes(&input, 1), reply_nodes(first, 1));
    }
}
