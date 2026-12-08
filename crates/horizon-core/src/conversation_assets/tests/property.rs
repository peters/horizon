#![cfg(unix)]

use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::path::{Component, Path, PathBuf};

use horizon_conversation::AssetRef;
use tempfile::TempDir;

use super::super::{
    AssetResolveError, ConversationAssetRoots, ImageLoadFailure, MAX_SYMLINK_HOPS, map_resolve_error, resolve_asset,
};
use super::make_png;

struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn gen_range(&mut self, upper: usize) -> usize {
        usize::try_from(self.next_u64() % (upper as u64)).expect("range fits usize")
    }
}

#[derive(Clone, Debug)]
enum ModelNode {
    Dir(BTreeMap<String, ModelNode>),
    File,
    Symlink(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ModelOutcome {
    Ok(PathBuf),
    Missing,
    Refused,
}

fn model_lookup<'a>(root: &'a ModelNode, stack: &[String], name: &str) -> Option<&'a ModelNode> {
    let mut cur = root;
    for seg in stack {
        match cur {
            ModelNode::Dir(entries) => cur = entries.get(seg)?,
            _ => return None,
        }
    }
    match cur {
        ModelNode::Dir(entries) => entries.get(name),
        _ => None,
    }
}

fn model_remaining_escapes(start_depth: usize, pending: &VecDeque<String>) -> bool {
    let mut depth = start_depth;
    for seg in pending {
        match seg.as_str() {
            "." => {}
            ".." => {
                if depth == 0 {
                    return true;
                }
                depth -= 1;
            }
            _ => depth += 1,
        }
    }
    false
}

/// Independent pure-memory model of the confined walk that knows ONLY the tree inside `root`.
fn model_resolve(root: &ModelNode, raw: &str) -> ModelOutcome {
    let mut pending: VecDeque<String> = VecDeque::new();
    for comp in Path::new(raw).components() {
        match comp {
            Component::CurDir => pending.push_back(".".to_owned()),
            Component::ParentDir => pending.push_back("..".to_owned()),
            Component::Normal(s) => pending.push_back(s.to_string_lossy().into_owned()),
            Component::RootDir | Component::Prefix(_) => return ModelOutcome::Refused,
        }
    }
    let mut stack: Vec<String> = Vec::new();
    let mut hops: usize = 0;

    while let Some(seg) = pending.pop_front() {
        match seg.as_str() {
            "." => {}
            ".." => {
                if stack.pop().is_none() {
                    return ModelOutcome::Refused;
                }
            }
            name => match model_lookup(root, &stack, name) {
                None => {
                    if model_remaining_escapes(stack.len() + 1, &pending) {
                        return ModelOutcome::Refused;
                    }
                    return ModelOutcome::Missing;
                }
                Some(ModelNode::Dir(_)) => {
                    if pending.is_empty() {
                        return ModelOutcome::Refused;
                    }
                    stack.push(name.to_owned());
                }
                Some(ModelNode::File) => {
                    if !pending.is_empty() {
                        return ModelOutcome::Refused;
                    }
                    let mut rel = PathBuf::new();
                    for s in &stack {
                        rel.push(s);
                    }
                    rel.push(name);
                    return ModelOutcome::Ok(rel);
                }
                Some(ModelNode::Symlink(target)) => {
                    if hops >= MAX_SYMLINK_HOPS || target.is_empty() || Path::new(target).is_absolute() {
                        return ModelOutcome::Refused;
                    }
                    hops += 1;
                    let mut expanded = Vec::new();
                    for c in Path::new(target).components() {
                        match c {
                            Component::CurDir => expanded.push(".".to_owned()),
                            Component::ParentDir => expanded.push("..".to_owned()),
                            Component::Normal(s) => expanded.push(s.to_string_lossy().into_owned()),
                            Component::RootDir | Component::Prefix(_) => return ModelOutcome::Refused,
                        }
                    }
                    for item in expanded.into_iter().rev() {
                        pending.push_front(item);
                    }
                }
            },
        }
    }

    ModelOutcome::Refused
}

fn materialize_tree(base: &Path, node: &ModelNode, png: &[u8]) {
    if let ModelNode::Dir(entries) = node {
        fs::create_dir_all(base).expect("mkdir");
        for (name, child) in entries {
            let path = base.join(name);
            match child {
                ModelNode::Dir(_) => materialize_tree(&path, child, png),
                ModelNode::File => fs::write(&path, png).expect("write file"),
                ModelNode::Symlink(target) => std::os::unix::fs::symlink(target, &path).expect("symlink"),
            }
        }
    }
}

fn build_random_tree(rng: &mut Rng, outside_abs: &Path) -> ModelNode {
    let dir_names = ["d0", "d1"];
    let file_names = ["f0.png", "f1.png"];
    let link_names = ["l0", "l1", "l2"];

    let mut root_entries = BTreeMap::new();
    for &fname in &file_names {
        if rng.gen_range(3) != 0 {
            root_entries.insert(fname.to_owned(), ModelNode::File);
        }
    }

    let targets_at_depth = |depth: usize, rng: &mut Rng| -> String {
        match rng.gen_range(9) {
            0 => "f0.png".to_owned(),
            1 => "d0/f0.png".to_owned(),
            2 => "../f0.png".to_owned(),
            3 => "../../outside/secret.png".to_owned(),
            4 => "../outside".to_owned(),
            5 => outside_abs.join("secret.png").to_string_lossy().into_owned(),
            6 => "l1".to_owned(),
            7 => "missing_inside.png".to_owned(),
            _ => {
                if depth > 0 {
                    "../d0".to_owned()
                } else {
                    "d1".to_owned()
                }
            }
        }
    };

    for &lname in &link_names {
        root_entries.insert(lname.to_owned(), ModelNode::Symlink(targets_at_depth(0, rng)));
    }

    for &dname in &dir_names {
        let mut sub = BTreeMap::new();
        for &fname in &file_names {
            if rng.gen_range(2) == 0 {
                sub.insert(fname.to_owned(), ModelNode::File);
            }
        }
        for &lname in &link_names {
            sub.insert(lname.to_owned(), ModelNode::Symlink(targets_at_depth(1, rng)));
        }
        root_entries.insert(dname.to_owned(), ModelNode::Dir(sub));
    }

    ModelNode::Dir(root_entries)
}

#[test]
fn property_random_trees_match_confined_model_and_preserve_no_oracle() {
    let mut rng = Rng(0x5EED_CAFE_1234_5678);
    let png = make_png(4, 4);

    let queries = [
        "f0.png",
        "f1.png",
        "l0",
        "l1",
        "l2",
        "l0/f0.png",
        "l0/secret.png",
        "l0/../secret.png",
        "l0/../f0.png",
        "d0/f0.png",
        "d0/l0",
        "d0/l1/f0.png",
        "d0/l2/../f0.png",
        "d1/l0",
        "d1/../f0.png",
        "d1/../../outside/secret.png",
        "../outside/secret.png",
        "missing/f0.png",
        "missing/../../outside/secret.png",
        "d0",
    ];

    for seed_idx in 0..24 {
        let tmp = TempDir::new().expect("tempdir");
        let root_dir = tmp.path().join("root");
        let outside_dir = tmp.path().join("outside");
        fs::create_dir_all(&root_dir).expect("mkdir root");
        fs::create_dir_all(&outside_dir).expect("mkdir outside");

        let model = build_random_tree(&mut rng, &outside_dir);
        materialize_tree(&root_dir, &model, &png);

        let canon_root = fs::canonicalize(&root_dir).expect("canon root");
        let roots = ConversationAssetRoots::for_panel(Some(root_dir));
        let outside_secret = outside_dir.join("secret.png");
        let outside_f0 = outside_dir.join("f0.png");

        // Pass 1: outside files absent.
        let mut results_absent = Vec::with_capacity(queries.len());
        for &q in &queries {
            results_absent.push(resolve_asset(&AssetRef::new(q), &roots));
        }

        // Pass 2: outside files present.
        fs::write(&outside_secret, &png).expect("write outside secret");
        fs::write(&outside_f0, &png).expect("write outside f0");
        let mut results_present = Vec::with_capacity(queries.len());
        for &q in &queries {
            results_present.push(resolve_asset(&AssetRef::new(q), &roots));
        }

        for (idx, &q) in queries.iter().enumerate() {
            let res_a = &results_absent[idx];
            let res_p = &results_present[idx];
            assert_eq!(
                res_a, res_p,
                "tree {seed_idx} query {q:?}: result changed when outside files appeared"
            );

            match model_resolve(&model, q) {
                ModelOutcome::Ok(rel) => {
                    let resolved = res_a.as_ref().unwrap_or_else(|e| {
                        panic!("tree {seed_idx} query {q:?}: model expected Ok({rel:?}), got Err({e:?})")
                    });
                    assert_eq!(resolved.canonical_path, canon_root.join(rel));
                }
                ModelOutcome::Missing => {
                    assert_eq!(
                        res_a,
                        &Err(AssetResolveError::Missing),
                        "tree {seed_idx} query {q:?}: model expected Missing"
                    );
                }
                ModelOutcome::Refused => {
                    let err = res_a.as_ref().expect_err("model expected Refused");
                    assert_eq!(
                        map_resolve_error(*err),
                        ImageLoadFailure::Refused,
                        "tree {seed_idx} query {q:?}: expected Refused, got {err:?}"
                    );
                }
            }
        }
    }
}
