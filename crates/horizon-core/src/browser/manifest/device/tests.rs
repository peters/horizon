use super::*;

#[test]
fn native_metadata_round_trip_is_bounded_and_ignores_clipboard_text() {
    let native = NativeSessionMetadata {
        session_id: "session-1".into(),
        run_id: Some("run-1".into()),
        model: "iPhone synthetic".into(),
        os: "iOS 18.6".into(),
        form: "phone".into(),
        provider: "BrowserStack".into(),
        lane: 2,
        lanes: 2,
        app: "com.example.app".into(),
        build_sha256: "a".repeat(64),
        recipe: Some("home".into()),
        step: Some("open".into()),
        recipes: vec![NativeRecipeResult {
            recipe: "start".into(),
            passed: false,
            blocked: false,
        }],
    };
    assert_eq!(
        NativeSessionMetadata::from_wire_text(&native.wire_text().unwrap()),
        Some(native.clone())
    );
    for text in [
        "clipboard",
        "horizon-native-session-v2:{}",
        "horizon-native-session-v1:{}",
    ] {
        assert!(NativeSessionMetadata::from_wire_text(text).is_none());
    }
    for field in ["model", "app", "build_sha256", "lane", "recipes"] {
        let mut value = serde_json::to_value(&native).unwrap();
        value[field] = match field {
            "lane" => serde_json::json!(0),
            "recipes" => serde_json::json!(vec![native.recipes[0].clone(); 129]),
            "build_sha256" => serde_json::json!("not-a-hash"),
            _ => serde_json::json!("hidden\nlabel\u{202e}"),
        };
        assert!(
            NativeSessionMetadata::from_wire_text(&format!("{}{}", NativeSessionMetadata::PREFIX, value)).is_none(),
            "{field}"
        );
    }
    assert!(NativeSessionMetadata::from_wire_text(&"x".repeat(65 * 1024)).is_none());
    let old: DeviceServerDetails = serde_json::from_str(r#"{"name":"desktop","desktop_size":[1,1]}"#).unwrap();
    assert!(old.native_session.is_none());
    let mut blocked = native.clone();
    blocked.recipes[0].passed = false;
    blocked.recipes[0].blocked = true;
    assert_eq!(
        NativeSessionMetadata::from_wire_text(&blocked.wire_text().unwrap()),
        Some(blocked.clone())
    );
    blocked.recipes[0].passed = true;
    assert!(blocked.wire_text().is_none());
    let mut legacy = serde_json::to_value(&native).unwrap();
    legacy["recipes"][0].as_object_mut().unwrap().remove("blocked");
    assert_eq!(serde_json::from_value::<NativeSessionMetadata>(legacy).unwrap(), native);
    let mut large = native;
    large.recipes = (0..128)
        .map(|n| NativeRecipeResult {
            recipe: format!("recipe-{n}-{}", "x".repeat(100)),
            passed: true,
            blocked: false,
        })
        .collect();
    assert!(large.wire_text().unwrap().len() > 8192);
}

#[test]
fn public_video_input_has_a_bounded_action_contract() {
    for action in ["start", "status", "stop"] {
        let input = serde_json::json!({"operation":"video", "panel_id":"panel", "action":action});
        assert!(matches!(
            serde_json::from_value::<DevicePanelInput>(input)
                .unwrap()
                .into_operation(),
            Operation::Video { .. }
        ));
    }
    for field in ["path", "endpoint", "command"] {
        let mut input = serde_json::json!({"operation":"video", "panel_id":"panel", "action":"start"});
        input[field] = "arbitrary".into();
        assert!(serde_json::from_value::<DevicePanelInput>(input).is_err());
    }
    let schema = serde_json::to_string(&schemars::schema_for!(DevicePanelInput)).unwrap();
    assert!(schema.contains("VideoAction"));
}

#[test]
fn create_accepts_an_ssh_route_and_older_requests_without_one() {
    let older: Operation =
        serde_json::from_value(serde_json::json!({"operation":"create","endpoint":"127.0.0.1:5900"})).unwrap();
    assert!(matches!(older, Operation::Create { ssh: None, .. }));
    let routed: Operation = serde_json::from_value(serde_json::json!({
        "operation":"create","endpoint":"127.0.0.1:5901",
        "ssh":{"host":"lab","user":"deploy","port":2222}
    }))
    .unwrap();
    let Operation::Create { ssh: Some(route), .. } = routed else {
        panic!("expected a routed create")
    };
    assert_eq!(route.host, "lab");
    assert_eq!(route.user.as_deref(), Some("deploy"));
    assert_eq!(route.port, Some(2222));
    assert!(
        serde_json::from_value::<Operation>(serde_json::json!({
            "operation":"create","endpoint":"127.0.0.1:5901","ssh":{"host":"lab","identity_file":"~/.ssh/id"}
        }))
        .is_err(),
        "credentials and key paths are not part of the route"
    );
    assert!(
        serde_json::from_value::<Operation>(serde_json::json!({
            "operation":"create","endpoint":"127.0.0.1:5901","ssh":{"user":"deploy"}
        }))
        .is_err(),
        "a route without a host is rejected at the schema, not defaulted"
    );
    let schema = serde_json::to_value(schemars::schema_for!(SshRoute)).unwrap();
    assert_eq!(schema["required"], serde_json::json!(["host"]));
}

#[test]
fn ssh_routes_are_trimmed_and_option_like_or_broken_labels_are_refused() {
    let mut route = SshRoute {
        host: "  lab.example  ".into(),
        user: Some(" deploy ".into()),
        port: Some(2222),
    };
    route.normalize().unwrap();
    assert_eq!(
        (route.host.as_str(), route.user.as_deref()),
        ("lab.example", Some("deploy"))
    );
    for host in [
        "lab",
        "lab-01.example.ts.net",
        "192.0.2.10",
        "fd7a:115c::1",
        "under_score",
    ] {
        let mut route = SshRoute {
            host: host.into(),
            ..Default::default()
        };
        assert!(route.normalize().is_ok(), "{host}");
    }
    // `%h` and `%r` reach shell-executed ProxyCommand and Match exec lines.
    for (host, user, port, field) in [
        ("  ", None, None, "ssh.host cannot be empty"),
        ("-oProxyCommand=id", None, None, "ssh.host may only"),
        ("lab example", None, None, "ssh.host may only"),
        ("lab\u{7}", None, None, "ssh.host may only"),
        ("lab;id", None, None, "ssh.host may only"),
        ("lab$(id)", None, None, "ssh.host may only"),
        ("lab`id`", None, None, "ssh.host may only"),
        ("lab>out", None, None, "ssh.host may only"),
        ("lab|id", None, None, "ssh.host may only"),
        ("lab%h", None, None, "ssh.host may only"),
        ("user@lab", None, None, "ssh.host may only"),
        ("lab/", None, None, "ssh.host may only"),
        ("lab", Some("-l root"), None, "ssh.user may only"),
        ("lab", Some("deploy;id"), None, "ssh.user may only"),
        ("lab", Some("a:b"), None, "ssh.user may only"),
        ("lab", Some(" "), None, "ssh.user cannot be empty"),
        ("lab", None, Some(0), "ssh.port must be nonzero"),
    ] {
        let mut route = SshRoute {
            host: host.into(),
            user: user.map(str::to_owned),
            port,
        };
        let error = route.normalize().unwrap_err();
        assert!(error.starts_with(field), "{host:?} {user:?} {port:?}: {error}");
    }
    let long_host = "h".repeat(SshRoute::MAX_HOST_CHARS);
    let long_user = "u".repeat(SshRoute::MAX_USER_CHARS);
    let mut longest = SshRoute {
        host: format!(" {long_host} "),
        user: Some(long_user.clone()),
        port: None,
    };
    assert!(longest.normalize().is_ok(), "bounds are inclusive after trimming");
    for (host, user, field) in [
        (format!("{long_host}h"), None, "ssh.host must be at most 253"),
        (
            "lab".to_owned(),
            Some(format!("{long_user}u")),
            "ssh.user must be at most 64",
        ),
    ] {
        let mut route = SshRoute { host, user, port: None };
        let error = route.normalize().unwrap_err();
        assert!(error.starts_with(field), "{error}");
    }
    for (host, user, port, field) in [
        ("lab\u{7}", None, None, "ssh.host may only"),
        ("lab", Some("deploy;id"), None, "ssh.user may only"),
    ] {
        let mut route = SshRoute {
            host: host.into(),
            user: user.map(str::to_owned),
            port,
        };
        let error = route.normalize().unwrap_err();
        assert!(error.starts_with(field), "{host:?} {user:?} {port:?}: {error}");
    }
}

#[test]
fn older_diagnostics_do_not_imply_a_texture_upload_time() {
    let diagnostics: Diagnostics = serde_json::from_value(serde_json::json!({
        "observed_at_millis":0,"connection_generation":1,"presentation":"displayed",
        "sampling_paused":false,"decoded_frame_sequence":1,
        "last_decoded_age_millis":10,"last_displayed_age_millis":0
    }))
    .unwrap();
    assert!(diagnostics.last_uploaded_age_millis.is_none());
    assert!(diagnostics.host.is_none());
}

#[test]
fn reception_evidence_is_additive_and_round_trips_without_display() {
    let legacy = r#"{"panel_id":"viewer","endpoint":"127.0.0.1:5900","visible":false,"owned_by_caller":true,"connection":"connected","connection_error":null,"image_received":false,"image_displayed":false,"frame_sequence":0}"#;
    let mut panel: PanelState = serde_json::from_str(legacy).unwrap();
    assert_eq!(panel.image.received_frame_sequence, 0);
    panel.image.received_frame_sequence = 7;
    let encoded = serde_json::to_value(panel).unwrap();
    assert_eq!(encoded["received_frame_sequence"], 7);
    let decoded: PanelState = serde_json::from_value(encoded).unwrap();
    assert_eq!(decoded.image.received_frame_sequence, 7);
    assert_eq!(decoded.image.frame_sequence, 0);
    assert!(!decoded.image.image_received && !decoded.image.image_displayed);
}

#[test]
fn a_typed_connection_failure_is_additive_and_names_no_key_to_accept() {
    let legacy = r#"{"panel_id":"viewer","endpoint":"127.0.0.1:5900","visible":true,"owned_by_caller":true,"connection":"disconnected","connection_error":"ssh: refused","image_received":false,"image_displayed":false,"frame_sequence":0}"#;
    let panel: PanelState = serde_json::from_str(legacy).unwrap();
    assert!(panel.connection_failure.is_none(), "an older host sends no typed cause");
    assert!(
        !serde_json::to_value(&panel)
            .unwrap()
            .as_object()
            .unwrap()
            .contains_key("connection_failure"),
        "an untyped failure adds no field"
    );

    let failure = ConnectionFailure {
        code: ConnectionFailureCode::HostNotTrusted,
        ssh_host_key: Some(SshHostKeyFailure {
            host: "lab".into(),
            port: Some(2222),
            observed: Some(ObservedSshHostKey {
                key_type: "ssh-ed25519".into(),
                sha256: "SHA256:ZCf2G4oj6NBiKuZG8dQbSNWd7S0CvUOHYAOPJf5m6o8".into(),
            }),
        }),
        action: "[lab]:2222 is not in known_hosts".into(),
    };
    let encoded = serde_json::to_value(&failure).unwrap();
    assert_eq!(encoded["code"], "host_not_trusted");
    assert_eq!(encoded["ssh_host_key"]["host"], "lab");
    assert_eq!(encoded["ssh_host_key"]["port"], 2222);
    assert_eq!(encoded["ssh_host_key"]["observed"]["key_type"], "ssh-ed25519");
    let decoded: ConnectionFailure = serde_json::from_value(encoded).unwrap();
    assert_eq!(decoded, failure);
    let changed = serde_json::to_value(ConnectionFailure {
        code: ConnectionFailureCode::HostKeyChanged,
        ssh_host_key: None,
        action: String::new(),
    })
    .unwrap();
    assert_eq!(changed["code"], "host_key_changed");
}

#[test]
fn queue_is_host_bound_single_claim_and_result_is_identity_bound() {
    let root = tempfile::tempdir().unwrap();
    let identity = AgentIdentity::new("horizon:agent", Some("host-a"));
    assert!(!has_pending_at(root.path(), "host-a").unwrap());
    let request = enqueue_at(root.path(), identity, Operation::List, Duration::from_secs(5)).unwrap();
    assert!(has_pending_at(root.path(), "host-a").unwrap());
    assert!(!has_pending_at(root.path(), "host-b").unwrap());
    assert!(claim_at(root.path(), "host-b").unwrap().is_empty());
    assert!(has_pending_at(root.path(), "host-a").unwrap());
    assert_eq!(claim_at(root.path(), "host-a").unwrap().len(), 1);
    assert!(!has_pending_at(root.path(), "host-a").unwrap());
    assert!(claim_at(root.path(), "host-a").unwrap().is_empty());
    complete_at(root.path(), &request, Outcome::Panels { panels: vec![] }).unwrap();
    let mut foreign = request.clone();
    foreign.actor = "horizon:other".into();
    assert!(take_result_at(root.path(), &foreign).is_err());
    assert!(take_result_at(root.path(), &request).unwrap().is_some());
    assert!(take_result_at(root.path(), &request).unwrap().is_none());
}

#[test]
fn unbound_callers_and_queue_overflow_are_rejected() {
    let root = tempfile::tempdir().unwrap();
    for identity in [
        AgentIdentity::new("outside", Some("host-a")),
        AgentIdentity::new("horizon:agent", None),
    ] {
        assert!(enqueue_at(root.path(), identity, Operation::List, Duration::ZERO).is_err());
    }
    let identity = AgentIdentity::new("horizon:agent", Some("host-a"));
    for _ in 0..MAX_PENDING_REQUESTS {
        enqueue_at(root.path(), identity, Operation::List, Duration::ZERO).unwrap();
    }
    assert_eq!(
        enqueue_at(root.path(), identity, Operation::List, Duration::ZERO)
            .unwrap_err()
            .kind(),
        io::ErrorKind::WouldBlock
    );
}
#[test]
fn endpoint_only_requests_remain_valid_and_identity_ips_are_typed() {
    let legacy: Operation = serde_json::from_str(r#"{"operation":"create","endpoint":"127.0.0.1:5900"}"#).unwrap();
    assert!(matches!(legacy, Operation::Create { identity: None, .. }));
    let input = r#"{"operation":"create","endpoint":"127.0.0.1:5900","identity":{"hostname":"lab-host","ip_addresses":["192.0.2.1","2001:db8::1"]}}"#;
    let request: Operation = serde_json::from_str(input).unwrap();
    let encoded = serde_json::to_value(request).unwrap();
    assert_eq!(encoded["identity"]["hostname"], "lab-host");
    assert_eq!(encoded["identity"]["ip_addresses"][1], "2001:db8::1");
    assert!(serde_json::from_str::<Operation>(&input.replace("192.0.2.1", "not-an-ip")).is_err());
}

#[test]
fn browser_screenshot_pending_check_is_host_bound() {
    use browserctl_control::manifest::screenshot;

    let root = tempfile::tempdir().unwrap();
    let identity = AgentIdentity::new("horizon:agent", Some("host-a"));
    assert!(!has_pending_browser_screenshot_at(root.path(), "host-a").unwrap());
    let request = screenshot::enqueue_at(
        root.path(),
        identity,
        screenshot::Operation::BrowserScreenshot {
            input: screenshot::ScreenshotInput {
                panel_id: "panel-1".into(),
                copy_to_clipboard: false,
            },
        },
        Duration::from_secs(5),
    )
    .unwrap();
    assert!(has_pending_browser_screenshot_at(root.path(), "host-a").unwrap());
    assert!(!has_pending_browser_screenshot_at(root.path(), "host-b").unwrap());
    assert_eq!(screenshot::claim_at(root.path(), "host-a").unwrap().len(), 1);
    assert!(!has_pending_browser_screenshot_at(root.path(), "host-a").unwrap());
    screenshot::complete_at(
        root.path(),
        &request,
        screenshot::Outcome::failed("browser_unavailable", "test"),
    )
    .unwrap();
    assert!(screenshot::take_result_at(root.path(), &request).unwrap().is_some());
}
