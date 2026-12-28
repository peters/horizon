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

#[test]
fn create_accepts_ssh_and_identity_as_objects_or_json_strings() {
    let as_objects: DevicePanelInput = serde_json::from_value(serde_json::json!({
        "operation": "create",
        "endpoint": "127.0.0.1:5900",
        "ssh": { "host": "lab", "user": "deploy", "port": 2222 },
        "identity": {
            "machine_name": "lab-box",
            "hostname": "lab-host",
            "ip_addresses": ["192.0.2.1", "2001:db8::1"],
            "tailscale_name": "lab.example.ts.net"
        }
    }))
    .unwrap();

    let as_strings: DevicePanelInput = serde_json::from_value(serde_json::json!({
        "operation": "create",
        "endpoint": "127.0.0.1:5900",
        "ssh": r#"{"host":"lab","user":"deploy","port":2222}"#,
        "identity": r#"{"machine_name":"lab-box","hostname":"lab-host","ip_addresses":["192.0.2.1","2001:db8::1"],"tailscale_name":"lab.example.ts.net"}"#
    }))
    .unwrap();

    let Operation::Create {
        endpoint: obj_ep,
        identity: obj_id,
        ssh: obj_ssh,
    } = as_objects.into_operation()
    else {
        panic!("expected Create from object inputs");
    };
    let Operation::Create {
        endpoint: str_ep,
        identity: str_id,
        ssh: str_ssh,
    } = as_strings.into_operation()
    else {
        panic!("expected Create from JSON-string inputs");
    };
    assert_eq!(obj_ep, str_ep);
    assert_eq!(obj_id, str_id);
    assert_eq!(obj_ssh, str_ssh);

    let explicit_null: DevicePanelInput = serde_json::from_value(serde_json::json!({
        "operation": "create",
        "endpoint": "127.0.0.1:5900",
        "ssh": null,
        "identity": null
    }))
    .unwrap();
    assert!(matches!(
        explicit_null.into_operation(),
        Operation::Create {
            ssh: None,
            identity: None,
            ..
        }
    ));
}

#[test]
fn create_refuses_invalid_ssh_and_identity_json_strings() {
    for bad_string in ["not-json", "123", "true", "null", "[]", r#""{\"host\":\"lab\"}""#] {
        assert!(
            serde_json::from_value::<DevicePanelInput>(serde_json::json!({
                "operation": "create",
                "endpoint": "127.0.0.1:5900",
                "ssh": bad_string
            }))
            .is_err(),
            "ssh should reject {bad_string}"
        );
        assert!(
            serde_json::from_value::<DevicePanelInput>(serde_json::json!({
                "operation": "create",
                "endpoint": "127.0.0.1:5900",
                "identity": bad_string
            }))
            .is_err(),
            "identity should reject {bad_string}"
        );
    }

    assert!(
        serde_json::from_value::<DevicePanelInput>(serde_json::json!({
            "operation": "create",
            "endpoint": "127.0.0.1:5900",
            "ssh": r#"{"host":"lab","identity_file":"~/.ssh/id"}"#
        }))
        .is_err()
    );
    assert!(
        serde_json::from_value::<DevicePanelInput>(serde_json::json!({
            "operation": "create",
            "endpoint": "127.0.0.1:5900",
            "identity": r#"{"hostname":"lab","unknown_key":"x"}"#
        }))
        .is_err()
    );
    assert!(
        serde_json::from_value::<DevicePanelInput>(serde_json::json!({
            "operation": "create",
            "endpoint": "127.0.0.1:5900",
            "identity": r#"{"ip_addresses":["not-an-ip"]}"#
        }))
        .is_err()
    );

    let bad_label: DevicePanelInput = serde_json::from_value(serde_json::json!({
        "operation": "create",
        "endpoint": "127.0.0.1:5900",
        "ssh": r#"{"host":"-oProxyCommand=id","user":"deploy"}"#
    }))
    .unwrap();
    let Operation::Create {
        ssh: Some(mut route), ..
    } = bad_label.into_operation()
    else {
        panic!("expected Create with ssh route");
    };
    assert!(route.normalize().is_err());
}

#[test]
fn published_device_panel_schema_has_flat_root_properties_and_typed_nested_objects() {
    let schema = serde_json::to_value(schemars::schema_for!(DevicePanelInput)).unwrap();
    assert_eq!(schema["type"], "object");
    assert!(schema.get("$ref").is_none(), "root schema must not be a bare $ref");
    assert_eq!(schema["required"], serde_json::json!(["operation"]));

    let props = schema["properties"].as_object().expect("root properties object");
    let op = props["operation"].as_object().expect("operation property");
    assert_eq!(op["type"], "string");
    let op_enum = op["enum"].as_array().expect("operation enum");
    for expected in [
        "create",
        "desktop",
        "managed_desktop",
        "list",
        "inspect",
        "screenshot",
        "video",
        "visibility",
        "reveal",
        "reconnect",
        "close",
    ] {
        assert!(
            op_enum.iter().any(|v| v.as_str() == Some(expected)),
            "missing operation {expected}"
        );
    }

    for expected_prop in [
        "endpoint",
        "identity",
        "ssh",
        "panel_id",
        "copy_to_clipboard",
        "action",
        "visible",
    ] {
        assert!(
            props.contains_key(expected_prop),
            "missing root property {expected_prop}"
        );
    }

    assert_eq!(props["target_id"]["type"], "string");
    assert_eq!(props["target_id"]["minLength"], 1);
    assert_eq!(props["target_id"]["maxLength"], 48);
    assert_eq!(props["target_id"]["pattern"], "^[a-z0-9][a-z0-9_-]{0,47}$");
    assert_eq!(props["request_control"]["type"], "boolean");

    let defs = schema["$defs"].as_object().expect("$defs object");
    for (prop_name, def_name) in [("ssh", "SshRoute"), ("identity", "DeviceIdentity")] {
        let prop = props[prop_name].as_object().expect("nested object property");
        let is_direct_object = prop.get("type").and_then(serde_json::Value::as_str) == Some("object");
        let is_ref_to_object = prop.get("$ref").and_then(serde_json::Value::as_str).is_some_and(|r| {
            r == format!("#/$defs/{def_name}")
                && defs
                    .get(def_name)
                    .and_then(|d| d.get("type"))
                    .and_then(serde_json::Value::as_str)
                    == Some("object")
        });
        assert!(
            is_direct_object || is_ref_to_object,
            "property {prop_name} should be an object or $ref to an object, got: {prop:?}"
        );
    }
}

#[test]
fn panel_state_mirror_is_additive_and_omits_absent_fields() {
    let legacy = r#"{"panel_id":"viewer","endpoint":"127.0.0.1:5900","visible":true,"owned_by_caller":true,"connection":"connected","connection_error":null,"image_received":true,"image_displayed":true,"frame_sequence":1}"#;
    let mut panel: PanelState = serde_json::from_str(legacy).expect("legacy panel state");
    assert!(panel.mirror.is_none());
    let without_mirror = serde_json::to_value(&panel).expect("serialize without mirror");
    assert!(
        !without_mirror.as_object().expect("object").contains_key("mirror"),
        "absent mirror must be omitted"
    );

    panel.mirror = Some(DeviceMirror {
        watchers: 1,
        picture_format: "H.264".into(),
        reason: None,
    });
    let h264_json = serde_json::to_value(&panel).expect("serialize h264 mirror");
    let h264_mirror = h264_json["mirror"].as_object().expect("mirror object");
    assert_eq!(h264_mirror["watchers"], 1);
    assert_eq!(h264_mirror["picture_format"], "H.264");
    assert!(!h264_mirror.contains_key("reason"), "H.264 mirror must omit reason");
    let decoded_h264: PanelState = serde_json::from_value(h264_json).expect("round-trip h264");
    assert_eq!(decoded_h264.mirror, panel.mirror);

    panel.mirror = Some(DeviceMirror {
        watchers: 2,
        picture_format: "JPEG".into(),
        reason: Some("This home is set to JPEG".into()),
    });
    let jpeg_json = serde_json::to_value(&panel).expect("serialize jpeg mirror");
    let jpeg_mirror = jpeg_json["mirror"].as_object().expect("mirror object");
    assert_eq!(jpeg_mirror["watchers"], 2);
    assert_eq!(jpeg_mirror["picture_format"], "JPEG");
    assert_eq!(jpeg_mirror["reason"], "This home is set to JPEG");
    let decoded_jpeg: PanelState = serde_json::from_value(jpeg_json).expect("round-trip jpeg");
    assert_eq!(decoded_jpeg.mirror, panel.mirror);

    let schema = serde_json::to_value(schemars::schema_for!(PanelState)).expect("PanelState schema");
    let props = schema["properties"].as_object().expect("PanelState properties");
    assert!(props.contains_key("mirror"), "PanelState schema must include mirror");
}

#[test]
fn device_mirror_from_home_picture_matches_manifest_mirror() {
    use crate::sync::{HomeJpegReason, HomePanelPicture};

    let h264_pic = HomePanelPicture::h264("dev-1", "Lab PC", 1);
    let h264_manifest = h264_pic.manifest_mirror().expect("manifest mirror h264");
    let h264_device = DeviceMirror::from_home_picture(&h264_pic);
    assert_eq!(h264_device.watchers, h264_manifest.watchers);
    assert_eq!(h264_device.picture_format, h264_manifest.picture_format);
    assert_eq!(h264_device.reason, h264_manifest.reason);

    for reason in [
        HomeJpegReason::NotAllWatchersAsked,
        HomeJpegReason::CodecSetting,
        HomeJpegReason::LibraryLoading,
        HomeJpegReason::LibraryFailed,
        HomeJpegReason::LibraryUnsupported,
        HomeJpegReason::EncoderFailed,
    ] {
        let pic = HomePanelPicture::jpeg("dev-2", "Build Box", 2, reason);
        let manifest_mirror = pic.manifest_mirror().expect("manifest mirror jpeg");
        let device_mirror = DeviceMirror::from_home_picture(&pic);
        assert_eq!(device_mirror.watchers, manifest_mirror.watchers);
        assert_eq!(device_mirror.picture_format, manifest_mirror.picture_format);
        assert_eq!(device_mirror.reason, manifest_mirror.reason);
    }
}

#[test]
fn managed_desktop_round_trips_only_an_alias_and_explicit_control_request() {
    use serde_json::json;

    for (alias, control) in [("lab-1_view".to_owned(), false), ("a".repeat(48), true)] {
        let mut wire = json!({"operation": "managed_desktop", "target_id": alias});
        if control {
            wire["request_control"] = json!(true);
        }
        let input: DevicePanelInput = serde_json::from_value(wire).unwrap();
        let queued = serde_json::to_value(input.into_operation()).unwrap();
        assert_eq!(
            queued,
            json!({"operation": "managed_desktop", "target_id": alias, "request_control": control})
        );
        assert!(matches!(
            serde_json::from_value::<Operation>(queued).unwrap(),
            Operation::ManagedDesktop { target_id, request_control } if target_id.as_str() == alias && request_control == control
        ));
    }
}

#[test]
fn managed_desktop_rejects_bad_aliases_and_route_or_display_overrides() {
    use serde_json::json;

    let invalid = |wire: serde_json::Value| {
        assert!(serde_json::from_value::<DevicePanelInput>(wire.clone()).is_err());
        assert!(serde_json::from_value::<Operation>(wire).is_err());
    };
    invalid(json!({"operation": "managed_desktop"}));
    for alias in [
        "",
        " lab",
        "lab\n",
        "_lab",
        "Lab",
        "lab.invalid",
        "host:22",
        "../lab",
        &"a".repeat(49),
    ] {
        invalid(json!({"operation": "managed_desktop", "target_id": alias}));
    }
    for (field, value) in [
        ("ssh", json!({"host":"lab.invalid"})),
        ("identity", json!({"machine_name":"other"})),
        ("endpoint", json!("127.0.0.1:1")),
        ("command", json!("other")),
        ("display", json!(1)),
        ("panel_id", json!("other")),
        ("request_control", json!("true")),
    ] {
        let mut wire = json!({"operation": "managed_desktop", "target_id": "lab"});
        wire[field] = value;
        invalid(wire);
    }
}

#[test]
fn desktop_requires_an_explicit_route_and_never_accepts_a_command_or_endpoint() {
    let request: DevicePanelInput = serde_json::from_value(serde_json::json!({
        "operation":"desktop", "ssh":{"host":"lab.invalid"}
    }))
    .unwrap();
    assert!(matches!(
        request.into_operation(),
        Operation::Desktop {
            request_control: false,
            ..
        }
    ));
    for invalid in [
        serde_json::json!({"operation":"desktop"}),
        serde_json::json!({"operation":"desktop","ssh":{"host":"lab.invalid","remote_command":"true"}}),
        serde_json::json!({"operation":"desktop","ssh":{"host":"lab.invalid"},"endpoint":"127.0.0.1:1"}),
        serde_json::json!({"operation":"desktop","ssh":{"host":"lab.invalid"},"interact":true}),
        serde_json::json!({"operation":"desktop","ssh":{"host":"lab.invalid"},"target_id":"lab"}),
    ] {
        assert!(serde_json::from_value::<DevicePanelInput>(invalid).is_err());
    }
}
