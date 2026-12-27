use tracing_subscriber::layer::SubscriberExt as _;

/// Whether `target` records at trace level under the filters built from `configured`.
fn traces(configured: Option<&str>, target: &str) -> bool {
    let subscriber = tracing_subscriber::registry()
        .with(super::log_filter(configured))
        .with(tracing_subscriber::filter::filter_fn(super::recordable));
    tracing::subscriber::with_default(subscriber, || match target {
        "ureq_proto::util" => tracing::enabled!(target: "ureq_proto::util", tracing::Level::TRACE),
        "ureq_proto" => tracing::enabled!(target: "ureq_proto", tracing::Level::TRACE),
        _ => tracing::enabled!(target: "horizon_core", tracing::Level::TRACE),
    })
}

#[test]
fn raw_http_is_never_logged_whatever_rust_log_says() {
    for configured in [
        None,
        Some("trace"),
        Some("ureq_proto=trace"),
        Some("ureq_proto::util=trace"),
        Some("trace,ureq_proto=trace,ureq_proto::util=trace"),
        Some("not a filter ["),
    ] {
        for target in ["ureq_proto", "ureq_proto::util"] {
            assert!(!traces(configured, target), "{configured:?} {target}");
        }
    }
    assert!(traces(Some("trace"), "horizon_core"), "other targets keep their level");
    assert!(!traces(None, "horizon_core"), "the default stays at info");
}
