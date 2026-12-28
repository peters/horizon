use super::*;

#[test]
fn no_implicit_control_or_network_access() {
    let parse_args = |args: &[&str]| parse(args.iter().map(ToString::to_string));
    let defaults = parse_args(&[]).expect("options").expect("start");
    assert!(!defaults.control && !defaults.tailnet);
    let explicit = parse_args(&["--tailnet", "--control"])
        .expect("options")
        .expect("start");
    assert!(explicit.control && explicit.tailnet);
    assert!(parse_args(&["--control", "--control"]).is_err());
    assert!(parse_args(&["--listen", "0.0.0.0"]).is_err());
    assert!(parse_args(&["--help"]).expect("help").is_none());
    let root = private_root().expect("private root");
    assert_eq!(
        root.path().metadata().expect("private directory").permissions().mode() & 0o077,
        0
    );
    let cfg = config(root.path(), false).expect("config");
    assert!(cfg.desktop_only && cfg.tailnet_ips.as_ref().is_some_and(Vec::is_empty));
    assert!(!cfg.allow_panel_file_fetch);
    assert_ne!(cfg.node_id, config(root.path(), false).expect("fresh config").node_id);
}
