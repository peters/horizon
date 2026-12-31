use prost::Message as _;

use horizon_sync_protocol::{
    BoardSummary, EnvelopePayload, HomeHealth, MAX_HOME_CPU_CORES, MAX_HOME_LOAD_AVG_X100,
    MAX_MACHINE_TIMESTAMP_FUTURE_SKEW_MS, MAX_SYNC_NODES, NodeHealth, NodePublish, NodeSummary, Ping, Pong,
    SyncEnvelope, decode_and_sanitize_envelope, encode_envelope, sanitize_home_health,
};

fn roundtrip(payload: EnvelopePayload) -> EnvelopePayload {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
    decode_and_sanitize_envelope(&bytes)
        .expect("decode and sanitize")
        .payload
        .expect("payload")
}

fn sample_health(sampled_at_ms: u64) -> HomeHealth {
    HomeHealth {
        cpu_percent: 34,
        cpu_cores: 16,
        load_avg_1m_x100: 245,
        memory_used_bytes: 12 * 1_024 * 1_024 * 1_024,
        memory_total_bytes: 32 * 1_024 * 1_024 * 1_024,
        disk_avail_bytes: 180 * 1_024 * 1_024 * 1_024,
        disk_total_bytes: 512 * 1_024 * 1_024 * 1_024,
        uptime_secs: 86_400,
        sampled_at_ms,
    }
}

#[test]
fn home_health_roundtrips_across_ping_pong_node_publish_and_board_summary() {
    let health = sample_health(1_700_000_000_000);

    let EnvelopePayload::Ping(decoded_heartbeat) = roundtrip(EnvelopePayload::Ping(Ping {
        seq: 11,
        sent_at_ms: 1_700_000_000_100,
        node_health: Some(health),
    })) else {
        panic!("expected Ping");
    };
    assert_eq!(decoded_heartbeat.seq, 11);
    assert_eq!(decoded_heartbeat.node_health, Some(health));

    let EnvelopePayload::Pong(decoded_reply) = roundtrip(EnvelopePayload::Pong(Pong {
        seq: 11,
        sent_at_ms: 1_700_000_000_100,
        node_health: vec![NodeHealth {
            node_id: "home-a".into(),
            health: Some(health),
        }],
    })) else {
        panic!("expected Pong");
    };
    assert_eq!(decoded_reply.node_health.len(), 1);
    assert_eq!(decoded_reply.node_health[0].node_id, "home-a");
    assert_eq!(decoded_reply.node_health[0].health, Some(health));

    let EnvelopePayload::NodePublish(clean_pub) = roundtrip(EnvelopePayload::NodePublish(NodePublish {
        node_id: "home-a".into(),
        catalog_rev: 2,
        health: Some(health),
        ..Default::default()
    })) else {
        panic!("expected NodePublish");
    };
    assert_eq!(clean_pub.health, Some(health));

    let EnvelopePayload::BoardSummary(clean_board) = roundtrip(EnvelopePayload::BoardSummary(BoardSummary {
        store_id: "store-health".into(),
        board_rev: 5,
        nodes: vec![
            NodeSummary {
                node_id: "home-a".into(),
                display_name: "Home A".into(),
                online: true,
                health: Some(health),
                run_id: 0x5150_a11ce,
                ..Default::default()
            },
            NodeSummary {
                node_id: "home-b".into(),
                display_name: "Home B".into(),
                online: false,
                health: Some(health),
                run_id: 0xdead_beef,
                ..Default::default()
            },
        ],
        ..Default::default()
    })) else {
        panic!("expected BoardSummary");
    };
    assert_eq!(clean_board.nodes[0].health, Some(health));
    assert_eq!(clean_board.nodes[0].run_id, 0x5150_a11ce);
    assert_eq!(
        clean_board.nodes[1].health, None,
        "offline NodeSummary must strip stale health"
    );
    assert_eq!(
        clean_board.nodes[1].run_id, 0,
        "offline NodeSummary must strip RAM-only run_id"
    );
}

#[test]
fn sanitize_home_health_clamps_bounds_future_timestamps_and_drops_empty_snapshots() {
    let now_ms = 2_000_000_000_000;
    assert_eq!(sanitize_home_health(None, now_ms), None);

    // All-zero capacity/uptime snapshot is dropped even when cpu_percent or sampled_at_ms is non-zero.
    let all_zero = HomeHealth {
        cpu_percent: 42,
        cpu_cores: 0,
        load_avg_1m_x100: 150,
        memory_used_bytes: 99,
        memory_total_bytes: 0,
        disk_avail_bytes: 99,
        disk_total_bytes: 0,
        uptime_secs: 0,
        sampled_at_ms: now_ms,
    };
    assert_eq!(sanitize_home_health(Some(all_zero), now_ms), None);

    // Out-of-bounds fields clamp cleanly without failing frame decoding.
    let oversized = HomeHealth {
        cpu_percent: 999,
        cpu_cores: MAX_HOME_CPU_CORES + 500,
        load_avg_1m_x100: MAX_HOME_LOAD_AVG_X100 + 5_000,
        memory_used_bytes: 64_000,
        memory_total_bytes: 32_000,
        disk_avail_bytes: 900_000,
        disk_total_bytes: 500_000,
        uptime_secs: 120,
        sampled_at_ms: now_ms + MAX_MACHINE_TIMESTAMP_FUTURE_SKEW_MS + 1,
    };
    let clamped = sanitize_home_health(Some(oversized), now_ms).expect("non-empty health kept");
    assert_eq!(clamped.cpu_percent, 100);
    assert_eq!(clamped.cpu_cores, MAX_HOME_CPU_CORES);
    assert_eq!(clamped.load_avg_1m_x100, MAX_HOME_LOAD_AVG_X100);
    assert_eq!(clamped.memory_used_bytes, 32_000);
    assert_eq!(clamped.memory_total_bytes, 32_000);
    assert_eq!(clamped.disk_avail_bytes, 500_000);
    assert_eq!(clamped.disk_total_bytes, 500_000);
    assert_eq!(clamped.uptime_secs, 120);
    assert_eq!(clamped.sampled_at_ms, 0, "future skew > 5 min must clamp to 0");

    // Skew within 5 min is preserved.
    let allowed_skew = HomeHealth {
        sampled_at_ms: now_ms + MAX_MACHINE_TIMESTAMP_FUTURE_SKEW_MS,
        ..oversized
    };
    let kept_ts = sanitize_home_health(Some(allowed_skew), now_ms).expect("kept");
    assert_eq!(kept_ts.sampled_at_ms, now_ms + MAX_MACHINE_TIMESTAMP_FUTURE_SKEW_MS);
}

#[test]
fn pong_node_health_drops_invalid_ids_deduplicates_and_caps_at_max_sync_nodes() {
    let valid = sample_health(1_700_000_000_000);
    let mut different = valid;
    different.cpu_percent = 91;

    let mut entries = vec![
        NodeHealth {
            node_id: "invalid space".into(),
            health: Some(valid),
        },
        NodeHealth {
            node_id: "-leading-dash".into(),
            health: Some(valid),
        },
        NodeHealth {
            node_id: "empty-health".into(),
            health: Some(HomeHealth::default()),
        },
        NodeHealth {
            node_id: "none-health".into(),
            health: None,
        },
        NodeHealth {
            node_id: "node-00".into(),
            health: Some(valid),
        },
        NodeHealth {
            node_id: "node-00".into(),
            health: Some(different),
        },
    ];
    for idx in 1..40 {
        entries.push(NodeHealth {
            node_id: format!("node-{idx:02}"),
            health: Some(valid),
        });
    }

    let EnvelopePayload::Pong(clean) = roundtrip(EnvelopePayload::Pong(Pong {
        seq: 5,
        sent_at_ms: 99,
        node_health: entries,
    })) else {
        panic!("expected Pong");
    };
    assert_eq!(clean.seq, 5);
    assert_eq!(clean.sent_at_ms, 99);
    assert_eq!(clean.node_health.len(), MAX_SYNC_NODES);
    assert_eq!(clean.node_health[0].node_id, "node-00");
    assert_eq!(clean.node_health[0].health, Some(valid));
    assert_eq!(clean.node_health[31].node_id, "node-31");
}

#[test]
fn additive_health_fields_are_backward_and_forward_compatible_with_legacy_peers() {
    #[derive(prost::Message)]
    struct LegacyPing {
        #[prost(uint64, tag = "1")]
        seq: u64,
        #[prost(uint64, tag = "2")]
        sent_at_ms: u64,
    }

    #[derive(prost::Message)]
    struct LegacyPong {
        #[prost(uint64, tag = "1")]
        seq: u64,
        #[prost(uint64, tag = "2")]
        sent_at_ms: u64,
    }

    #[derive(prost::Message)]
    struct LegacyNodeSummary {
        #[prost(string, tag = "1")]
        node_id: String,
        #[prost(string, tag = "2")]
        display_name: String,
        #[prost(bool, tag = "4")]
        online: bool,
    }

    let health = sample_health(1_700_000_000_000);
    let modern_heartbeat = Ping {
        seq: 3,
        sent_at_ms: 77,
        node_health: Some(health),
    };
    let legacy_heartbeat =
        LegacyPing::decode(modern_heartbeat.encode_to_vec().as_slice()).expect("old peer decodes Ping");
    assert_eq!((legacy_heartbeat.seq, legacy_heartbeat.sent_at_ms), (3, 77));
    let decoded_from_old =
        Ping::decode(legacy_heartbeat.encode_to_vec().as_slice()).expect("new peer decodes legacy Ping");
    assert_eq!(decoded_from_old.node_health, None);

    let modern_reply = Pong {
        seq: 3,
        sent_at_ms: 77,
        node_health: vec![NodeHealth {
            node_id: "home-a".into(),
            health: Some(health),
        }],
    };
    let legacy_reply = LegacyPong::decode(modern_reply.encode_to_vec().as_slice()).expect("old peer decodes Pong");
    assert_eq!((legacy_reply.seq, legacy_reply.sent_at_ms), (3, 77));
    let pong_from_old = Pong::decode(legacy_reply.encode_to_vec().as_slice()).expect("new peer decodes legacy Pong");
    assert!(pong_from_old.node_health.is_empty());

    let new_node = NodeSummary {
        node_id: "home-a".into(),
        display_name: "Home A".into(),
        online: true,
        health: Some(health),
        run_id: 99,
        ..Default::default()
    };
    let old_node = LegacyNodeSummary::decode(new_node.encode_to_vec().as_slice()).expect("old peer decodes node");
    assert_eq!((old_node.node_id.as_str(), old_node.online), ("home-a", true));
    let node_from_old =
        NodeSummary::decode(old_node.encode_to_vec().as_slice()).expect("new peer decodes legacy NodeSummary");
    assert_eq!((node_from_old.health, node_from_old.run_id), (None, 0));
}
