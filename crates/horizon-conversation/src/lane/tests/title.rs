use super::*;

#[test]
fn replan_without_title_keeps_earlier_title_without_restoring_old_marks_next_waits_or_fresh() {
    let doc = doc_with_blocks(vec![
        person_block(1, "Start"),
        agent_block(
            2,
            "[lane buoy-parser] waits | title: Tide parser | plan: old a; old b | 1 done: old note | 2 done | next: old next | waits: old waits",
        ),
        agent_block(3, "[lane buoy-parser] working | plan: new a; new b; new c | 1 working"),
        person_block(4, "One more detail"),
    ]);
    let summary = derive_lane_summary(&doc).expect("replan summary");
    assert_eq!(summary.title.as_deref(), Some("Tide parser"));
    assert_eq!(summary.state, LaneState::Working);
    assert_eq!(summary.next, None);
    assert_eq!(summary.waits, None);
    assert!(!summary.fresh);
    assert_eq!(summary.steps.len(), 3);
    assert_step(&summary, 0, Some(LaneMark::Working), None);
    assert_step(&summary, 1, None, None);
    assert_step(&summary, 2, None, None);
}

#[test]
fn replan_with_new_title_or_newer_title_stops_at_plan_without_scanning_older_blocks() {
    let replan_with_title = doc_with_blocks(vec![
        agent_block(1, "[lane buoy-parser] working | title: Ancient | plan: p0"),
        agent_block(2, "[lane buoy-parser] working | title: Updated | plan: p1; p2"),
    ]);
    LANE_ROW_PARAGRAPH_PARSES.with(|parses| parses.set(0));
    let summary = derive_lane_summary(&replan_with_title).expect("replan with title");
    assert_eq!(summary.title.as_deref(), Some("Updated"));
    assert_eq!(
        LANE_ROW_PARAGRAPH_PARSES.with(std::cell::Cell::get),
        1,
        "when the plan line already has a title, older blocks are not parsed"
    );

    let newer_title = doc_with_blocks(vec![
        agent_block(1, "[lane buoy-parser] working | title: Ancient | plan: p0"),
        agent_block(2, "[lane buoy-parser] working | plan: p1; p2"),
        agent_block(3, "[lane buoy-parser] working | title: Latest | 1 done"),
    ]);
    LANE_ROW_PARAGRAPH_PARSES.with(|parses| parses.set(0));
    let summary2 = derive_lane_summary(&newer_title).expect("newer line gives title");
    assert_eq!(summary2.title.as_deref(), Some("Latest"));
    assert_eq!(
        LANE_ROW_PARAGRAPH_PARSES.with(std::cell::Cell::get),
        2,
        "when a newer collected line already has a title, older blocks before the plan are not parsed"
    );
}

#[test]
fn replan_skips_other_slug_between_and_takes_nearest_title_of_same_slug() {
    let doc = doc_with_blocks(vec![
        agent_block(1, "[lane buoy-parser] working | title: First title | plan: p0"),
        agent_block(2, "[lane buoy-parser] working | title: Second title | 1 done"),
        agent_block(3, "[lane harbour-docs] needs_you | title: Other slug title | plan: doc"),
        agent_block(4, "[lane buoy-parser] working | plan: new a; new b"),
    ]);
    let summary = derive_lane_summary(&doc).expect("summary across other slug");
    assert_eq!(summary.slug, "buoy-parser");
    assert_eq!(summary.title.as_deref(), Some("Second title"));
    assert_eq!(summary.steps.len(), 2);
    assert_step(&summary, 0, None, None);
    assert_step(&summary, 1, None, None);
}

#[test]
fn replan_does_not_take_title_from_above_conversation_cleared() {
    let kept_source = doc_with_blocks(vec![agent_block(
        1,
        "[lane buoy-parser] working | title: Kept title | plan: kept",
    )]);
    let mut kept = KeptLanes::default();
    kept.absorb(&kept_source, &(0..5));

    let doc = doc_with_blocks(vec![
        agent_block(10, "[lane buoy-parser] working | title: Before clear | plan: old"),
        divider_block(20, CONVERSATION_CLEARED_LABEL),
        agent_block(30, "[lane buoy-parser] working | plan: fresh a; fresh b"),
    ]);
    let summary = derive_lane_after(&doc, &kept, 0, None).expect("summary after clear");
    assert_eq!(summary.title, None);
    assert_eq!(summary.steps.len(), 2);
}

#[test]
fn replan_takes_title_only_from_kept_lane_and_respects_session_start() {
    let above_doc = doc_with_blocks(vec![agent_block(
        5,
        "[lane buoy-parser] waits | title: Kept tide title | plan: old a; old b | 1 done | 2 done | next: old next | waits: old waits",
    )]);
    let mut kept = KeptLanes::default();
    kept.absorb(&above_doc, &(0..10));

    let tail = doc_with_blocks(vec![agent_block(
        50,
        "[lane buoy-parser] working | plan: new a; new b | 1 working",
    )]);
    let from_kept = derive_lane_after(&tail, &kept, 0, Some(BlockId::new(20))).expect("title from kept");
    assert_eq!(from_kept.title.as_deref(), Some("Kept tide title"));
    assert_eq!(from_kept.next, None);
    assert_eq!(from_kept.waits, None);
    assert!(from_kept.fresh);
    assert_eq!(from_kept.steps.len(), 2);
    assert_step(&from_kept, 0, Some(LaneMark::Working), None);
    assert_step(&from_kept, 1, None, None);

    let before_start = derive_lane_after(&tail, &kept, 10, None).expect("kept before session_start ignored");
    assert_eq!(before_start.title, None);
}

#[test]
fn replan_title_search_respects_scan_limit() {
    let max_scan = u64::try_from(LANE_MAX_SCAN_BLOCKS).expect("max scan fits u64");

    // Title at the 4,096th scanned block is inside the limit.
    let mut at_limit = Vec::with_capacity(LANE_MAX_SCAN_BLOCKS);
    at_limit.push(agent_block(
        1,
        "[lane buoy-parser] working | title: Inside limit | plan: old",
    ));
    at_limit.extend((2..max_scan).map(|idx| agent_block(idx, "Plain tide status update.")));
    at_limit.push(agent_block(max_scan, "[lane buoy-parser] working | plan: new a; new b"));
    assert_eq!(at_limit.len(), LANE_MAX_SCAN_BLOCKS);
    let inside = derive_lane_summary(&doc_with_blocks(at_limit)).expect("at scan limit");
    assert_eq!(inside.title.as_deref(), Some("Inside limit"));

    // Title at the 4,097th block is beyond the limit and not returned.
    let mut beyond_limit = Vec::with_capacity(LANE_MAX_SCAN_BLOCKS + 1);
    beyond_limit.push(agent_block(
        0,
        "[lane buoy-parser] working | title: Beyond limit | plan: old",
    ));
    beyond_limit.extend((1..max_scan).map(|idx| agent_block(idx, "Plain tide status update.")));
    beyond_limit.push(agent_block(max_scan, "[lane buoy-parser] working | plan: new a; new b"));
    assert_eq!(beyond_limit.len(), LANE_MAX_SCAN_BLOCKS + 1);
    let outside = derive_lane_summary(&doc_with_blocks(beyond_limit)).expect("beyond scan limit");
    assert_eq!(outside.title, None);
}

#[test]
fn empty_title_field_on_replan_parses_as_none_and_keeps_earlier_title() {
    let doc = doc_with_blocks(vec![
        agent_block(1, "[lane buoy-parser] working | title: Kept title | plan: old"),
        agent_block(2, "[lane buoy-parser] working | title:   | plan: new a; new b"),
    ]);
    let summary = derive_lane_summary(&doc).expect("replan with empty title field");
    assert_eq!(summary.title.as_deref(), Some("Kept title"));
}

#[test]
fn scan_limit_keeps_reading_kept_lane_without_plan_but_not_for_replan_title() {
    let max_scan = u64::try_from(LANE_MAX_SCAN_BLOCKS).expect("max scan fits u64");
    let above_doc = doc_with_blocks(vec![agent_block(
        1,
        "[lane buoy-parser] working | title: Kept tide title | plan: read; compare",
    )]);
    let mut kept = KeptLanes::default();
    kept.absorb(&above_doc, &(0..5));

    // Mark-only line after hitting LANE_MAX_SCAN_BLOCKS still reads the kept plan.
    let mut mark_only = Vec::with_capacity(LANE_MAX_SCAN_BLOCKS + 1);
    mark_only.extend((10..10 + max_scan).map(|idx| agent_block(idx, "Plain tide status update.")));
    mark_only.push(agent_block(10 + max_scan, "[lane buoy-parser] working | 1 done"));
    let from_mark = derive_lane_after(&doc_with_blocks(mark_only), &kept, 0, None).expect("kept plan for mark");
    assert_eq!(from_mark.title.as_deref(), Some("Kept tide title"));
    assert_eq!(from_mark.steps.len(), 2);
    assert_step(&from_mark, 0, Some(LaneMark::Done), None);
    assert_step(&from_mark, 1, None, None);

    // No lane line in the scanned window after hitting LANE_MAX_SCAN_BLOCKS still reads the kept lane.
    let plain_only: Vec<Block> = (10..=10 + max_scan)
        .map(|idx| agent_block(idx, "Plain tide status update."))
        .collect();
    let from_kept_only = derive_lane_after(&doc_with_blocks(plain_only), &kept, 0, None).expect("kept lane");
    assert_eq!(from_kept_only.title.as_deref(), Some("Kept tide title"));
    assert_eq!(from_kept_only.steps.len(), 2);

    // Replan without a title after hitting LANE_MAX_SCAN_BLOCKS does not read the kept title.
    let mut replan = Vec::with_capacity(LANE_MAX_SCAN_BLOCKS + 1);
    replan.extend((10..10 + max_scan).map(|idx| agent_block(idx, "Plain tide status update.")));
    replan.push(agent_block(
        10 + max_scan,
        "[lane buoy-parser] working | plan: new a; new b",
    ));
    let from_replan = derive_lane_after(&doc_with_blocks(replan), &kept, 0, None).expect("replan summary");
    assert_eq!(from_replan.title, None);
    assert_eq!(from_replan.steps.len(), 2);
}

#[test]
fn fresh_stays_true_when_person_message_is_between_old_title_and_new_plan() {
    let doc = doc_with_blocks(vec![
        agent_block(
            1,
            "[lane buoy-parser] working | title: Tide parser | plan: old a; old b",
        ),
        person_block(2, "Switch to the shorter plan"),
        agent_block(3, "[lane buoy-parser] working | plan: new a; new b | 1 working"),
    ]);
    let summary = derive_lane_summary(&doc).expect("replan summary");
    assert_eq!(summary.title.as_deref(), Some("Tide parser"));
    assert!(
        summary.fresh,
        "person message between old title and new plan must not mark the new plan stale"
    );
    assert_eq!(summary.steps.len(), 2);
    assert_step(&summary, 0, Some(LaneMark::Working), None);
}
