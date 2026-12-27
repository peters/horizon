use horizon_sync_protocol::{HomeHealth, MAX_HOME_LOAD_AVG_X100};

use super::sampler::{clamp_cpu_percent, clamp_load_avg_x100, resolve_memory_bytes};
use super::{
    GIB_BYTES, HomeHealthEvaluation, HomeHealthLevel, HomeHealthSampler, HomeResourcePressure, evaluate_home_health,
    format_bytes_human, format_load_avg, format_uptime_short,
};

fn base_healthy() -> HomeHealth {
    HomeHealth {
        cpu_percent: 18,
        cpu_cores: 8,
        load_avg_1m_x100: 140,
        memory_used_bytes: 6 * GIB_BYTES,
        memory_total_bytes: 32 * GIB_BYTES,
        disk_avail_bytes: 120 * GIB_BYTES,
        disk_total_bytes: 512 * GIB_BYTES,
        uptime_secs: 86_400,
        sampled_at_ms: 1_700_000_000_000,
    }
}

#[test]
fn evaluate_home_health_healthy_baseline() {
    let eval = HomeHealthEvaluation::evaluate(&base_healthy());
    assert_eq!(eval.level, HomeHealthLevel::Healthy);
    assert_eq!(eval.badge, "Healthy");
    assert_eq!(eval.headline, "Home is healthy");
    assert_eq!(eval.cpu, HomeResourcePressure::Normal);
    assert_eq!(eval.memory, HomeResourcePressure::Normal);
    assert_eq!(eval.disk, HomeResourcePressure::Normal);
    assert_eq!(eval.cpu_percent, 18);
    assert_eq!(eval.memory_percent, Some(19));
    assert_eq!(eval.disk_used_percent, Some(77));
    assert_eq!(eval.disk_free_percent, Some(23));
}

#[test]
fn evaluate_home_health_cpu_thresholds_and_load_average_rules() {
    let mut high_cpu = base_healthy();
    high_cpu.cpu_percent = 80;
    let eval = evaluate_home_health(&high_cpu);
    assert_eq!(eval.cpu, HomeResourcePressure::Elevated);
    assert_eq!(
        (eval.level, eval.badge, eval.headline),
        (HomeHealthLevel::Busy, "High load", "Home is under heavy load")
    );

    let mut high_load = base_healthy();
    high_load.cpu_percent = 40;
    high_load.cpu_cores = 8;
    high_load.load_avg_1m_x100 = 8 * 115;
    let eval = evaluate_home_health(&high_load);
    assert_eq!(eval.cpu, HomeResourcePressure::Elevated);
    assert_eq!((eval.level, eval.badge), (HomeHealthLevel::Busy, "High load"));

    // Load >= 1.75x cores without cpu_percent >= 85 stays Elevated rather than Critical.
    let mut load_without_high_cpu = base_healthy();
    load_without_high_cpu.cpu_percent = 84;
    load_without_high_cpu.cpu_cores = 8;
    load_without_high_cpu.load_avg_1m_x100 = 8 * 175;
    let eval = evaluate_home_health(&load_without_high_cpu);
    assert_eq!(eval.cpu, HomeResourcePressure::Elevated);
    assert_eq!(eval.level, HomeHealthLevel::Busy);

    // Load >= 1.75x cores paired with cpu_percent >= 85 becomes Critical.
    let mut load_and_cpu = load_without_high_cpu;
    load_and_cpu.cpu_percent = 85;
    let eval = evaluate_home_health(&load_and_cpu);
    assert_eq!(eval.cpu, HomeResourcePressure::Critical);
    assert_eq!(
        (eval.level, eval.badge, eval.headline),
        (HomeHealthLevel::Overloaded, "Overloaded", "Home is overloaded")
    );

    // cpu_percent >= 95 is Critical even when load or core count is unknown.
    let mut pegged_cpu = base_healthy();
    pegged_cpu.cpu_percent = 95;
    pegged_cpu.cpu_cores = 0;
    pegged_cpu.load_avg_1m_x100 = 0;
    let eval = evaluate_home_health(&pegged_cpu);
    assert_eq!(eval.cpu, HomeResourcePressure::Critical);
    assert_eq!((eval.level, eval.badge), (HomeHealthLevel::Overloaded, "Overloaded"));
}

#[test]
fn evaluate_home_health_memory_thresholds_and_precedence() {
    let mut mem_elevated = base_healthy();
    mem_elevated.memory_total_bytes = 100 * GIB_BYTES;
    mem_elevated.memory_used_bytes = 85 * GIB_BYTES;
    let eval = evaluate_home_health(&mem_elevated);
    assert_eq!(eval.memory, HomeResourcePressure::Elevated);
    assert_eq!(
        (eval.level, eval.badge, eval.headline),
        (HomeHealthLevel::Busy, "Memory high", "Memory use is high")
    );

    // Memory >= 94% -> Critical ("Memory high" / "Memory is nearly full").
    let mut mem_crit_pct = base_healthy();
    mem_crit_pct.memory_total_bytes = 100 * GIB_BYTES;
    mem_crit_pct.memory_used_bytes = 94 * GIB_BYTES;
    let eval = evaluate_home_health(&mem_crit_pct);
    assert_eq!(eval.memory, HomeResourcePressure::Critical);
    assert_eq!(
        (eval.level, eval.badge, eval.headline),
        (HomeHealthLevel::Overloaded, "Memory high", "Memory is nearly full")
    );

    // On >= 8 GiB hosts, < 1 GiB free is Critical even when mem_percent < 94%.
    let mut mem_crit_avail = base_healthy();
    mem_crit_avail.memory_total_bytes = 32 * GIB_BYTES;
    mem_crit_avail.memory_used_bytes = 31 * GIB_BYTES + 256 * 1_024 * 1_024;
    let eval = evaluate_home_health(&mem_crit_avail);
    assert_eq!(eval.memory, HomeResourcePressure::Critical);
    assert_eq!((eval.level, eval.badge), (HomeHealthLevel::Overloaded, "Memory high"));

    // When both CPU and Memory are Critical (and Disk is not Critical), overall badge is "Overloaded".
    let mut cpu_and_mem_crit = mem_crit_pct;
    cpu_and_mem_crit.cpu_percent = 96;
    let eval = evaluate_home_health(&cpu_and_mem_crit);
    assert_eq!((eval.level, eval.badge), (HomeHealthLevel::Overloaded, "Overloaded"));
}

#[test]
fn evaluate_home_health_disk_thresholds_and_precedence() {
    // < 20 GiB free on a 24 GiB disk -> Elevated ("Disk low").
    let mut disk_low_abs = base_healthy();
    disk_low_abs.disk_total_bytes = 24 * GIB_BYTES;
    disk_low_abs.disk_avail_bytes = 19 * GIB_BYTES;
    let eval = evaluate_home_health(&disk_low_abs);
    assert_eq!(eval.disk, HomeResourcePressure::Elevated);
    assert_eq!(
        (eval.level, eval.badge, eval.headline),
        (HomeHealthLevel::Busy, "Disk low", "Disk space is getting low")
    );

    // <= 10% free on >= 32 GiB disk (even with >= 20 GiB free, e.g. 45 GiB free of 500 GiB) -> Elevated.
    let mut disk_low_pct = base_healthy();
    disk_low_pct.disk_total_bytes = 500 * GIB_BYTES;
    disk_low_pct.disk_avail_bytes = 45 * GIB_BYTES;
    let eval = evaluate_home_health(&disk_low_pct);
    assert_eq!(eval.disk, HomeResourcePressure::Elevated);
    assert_eq!((eval.level, eval.badge), (HomeHealthLevel::Busy, "Disk low"));

    // < 5 GiB free -> Critical ("Disk full"), taking precedence even when CPU and Memory are also Critical.
    let mut disk_full = base_healthy();
    disk_full.cpu_percent = 99;
    disk_full.memory_used_bytes = 31 * GIB_BYTES + 512 * 1_024 * 1_024;
    disk_full.disk_avail_bytes = 4 * GIB_BYTES;
    let eval = evaluate_home_health(&disk_full);
    assert_eq!(eval.disk, HomeResourcePressure::Critical);
    assert_eq!(
        (eval.level, eval.badge, eval.headline),
        (HomeHealthLevel::Overloaded, "Disk full", "Disk space is critically low")
    );

    // <= 4% free on >= 32 GiB disk (e.g. 16 GiB free of 500 GiB) -> Critical ("Disk full").
    let mut disk_full_pct = base_healthy();
    disk_full_pct.disk_total_bytes = 500 * GIB_BYTES;
    disk_full_pct.disk_avail_bytes = 16 * GIB_BYTES;
    let eval = evaluate_home_health(&disk_full_pct);
    assert_eq!(eval.disk, HomeResourcePressure::Critical);
    assert_eq!((eval.level, eval.badge), (HomeHealthLevel::Overloaded, "Disk full"));

    // Every badge fits the <= 14 character UI budget.
    for sample in [base_healthy(), disk_low_abs, disk_full, disk_full_pct] {
        let e = evaluate_home_health(&sample);
        assert!(e.badge.chars().count() <= 14, "badge {:?} exceeded 14 chars", e.badge);
    }
}

#[test]
fn formatting_helpers_produce_clean_deterministic_strings() {
    assert_eq!(format_bytes_human(0), "0 B");
    assert_eq!(format_bytes_human(512), "512 B");
    assert_eq!(format_bytes_human(1_024), "1 KiB");
    assert_eq!(format_bytes_human(1_536), "1.5 KiB");
    assert_eq!(format_bytes_human(512 * 1_024 * 1_024), "512 MiB");
    assert_eq!(format_bytes_human(12 * GIB_BYTES + 512 * 1_024 * 1_024), "12.5 GiB");
    assert_eq!(format_bytes_human(32 * GIB_BYTES), "32 GiB");
    assert_eq!(format_bytes_human(256 * GIB_BYTES + 200 * 1_024 * 1_024), "256 GiB");
    assert_eq!(format_bytes_human(1_536 * GIB_BYTES), "1.5 TiB");

    assert_eq!(format_uptime_short(0), "0s");
    assert_eq!(format_uptime_short(45), "45s");
    assert_eq!(format_uptime_short(60), "1m");
    assert_eq!(format_uptime_short(3_599), "59m");
    assert_eq!(format_uptime_short(3_600), "1h");
    assert_eq!(format_uptime_short(2 * 3_600 + 15 * 60), "2h 15m");
    assert_eq!(format_uptime_short(14 * 86_400), "14d");
    assert_eq!(format_uptime_short(14 * 86_400 + 3 * 3_600 + 25 * 60), "14d 3h");

    assert_eq!(format_load_avg(0), "0.00");
    assert_eq!(format_load_avg(5), "0.05");
    assert_eq!(format_load_avg(245), "2.45");
    assert_eq!(format_load_avg(1_230), "12.30");
    assert_eq!(format_load_avg(MAX_HOME_LOAD_AVG_X100 + 999), "10000.00");
}

#[test]
fn cgroup_memory_and_float_clamping_handle_edge_values() {
    let host_total = 256 * GIB_BYTES;
    let host_used = 180 * GIB_BYTES;
    assert_eq!(
        resolve_memory_bytes(host_used, host_total, None),
        (host_used, host_total)
    );

    let active_cg = sysinfo::CGroupLimits {
        total_memory: 16 * GIB_BYTES,
        free_memory: 2 * GIB_BYTES,
        free_swap: 0,
        rss: 5 * GIB_BYTES,
    };
    assert_eq!(
        resolve_memory_bytes(host_used, host_total, Some(&active_cg)),
        (5 * GIB_BYTES, 16 * GIB_BYTES)
    );

    let unlimited_cg = sysinfo::CGroupLimits {
        total_memory: u64::MAX,
        free_memory: u64::MAX,
        free_swap: 0,
        rss: 5 * GIB_BYTES,
    };
    assert_eq!(
        resolve_memory_bytes(host_used, host_total, Some(&unlimited_cg)),
        (host_used, host_total)
    );

    assert_eq!(clamp_cpu_percent(f32::NAN), 0);
    assert_eq!(clamp_cpu_percent(-5.0), 0);
    assert_eq!(clamp_cpu_percent(42.6), 43);
    assert_eq!(clamp_cpu_percent(180.0), 100);

    assert_eq!(clamp_load_avg_x100(f64::NAN), 0);
    assert_eq!(clamp_load_avg_x100(-1.0), 0);
    assert_eq!(clamp_load_avg_x100(2.454), 245);
    assert_eq!(clamp_load_avg_x100(99_999.0), MAX_HOME_LOAD_AVG_X100);
}

#[test]
fn real_home_health_sampler_reports_live_host_memory_disk_and_cores() {
    let tmp = tempfile::tempdir().expect("tempdir");
    // Child directory need not exist yet: statvfs walks up to the existing parent filesystem.
    let mut sampler = HomeHealthSampler::new(Some(tmp.path().join("nested-home-root")));
    let now_ms = 1_700_000_123_456;
    let health = sampler.sample(now_ms).expect("live host sample");
    assert!(health.cpu_percent <= 100);
    assert!(health.cpu_cores > 0, "expected at least 1 logical CPU core");
    assert!(
        health.memory_total_bytes > 0,
        "expected positive host memory_total_bytes"
    );
    assert!(health.memory_used_bytes <= health.memory_total_bytes);
    assert!(
        health.disk_total_bytes > 0,
        "expected positive disk_total_bytes from statvfs"
    );
    assert!(health.disk_avail_bytes <= health.disk_total_bytes);
    assert_eq!(health.sampled_at_ms, now_ms);
}
