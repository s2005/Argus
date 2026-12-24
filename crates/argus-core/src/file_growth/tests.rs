use super::*;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};

fn at(seconds: u64) -> Duration {
    Duration::from_secs(seconds)
}

fn detector(size: u64, growth: u64) -> Detector {
    Detector::new(Limits {
        max_size_bytes: size,
        max_growth_bytes: growth,
    })
}

#[test]
fn alerts_on_large_file_even_on_first_observation() {
    let mut d = detector(100, 0);
    assert!(d.observe(at(0), 100).size_alert);
    assert!(!d.observe(at(1), 120).size_alert);
}

#[test]
fn rapid_growth_alerts_before_size_limit() {
    let mut d = detector(1000, 100);
    assert!(!d.observe(at(0), 10).growth_alert);
    let o = d.observe(at(30), 110);
    assert_eq!(o.growth_bytes, 100);
    assert!(o.growth_alert);
    assert!(!o.size_alert);
    assert!(!d.observe(at(40), 200).growth_alert);
}

#[test]
fn slow_growth_over_more_than_a_minute_is_not_a_rapid_growth_alert() {
    let mut d = detector(0, 100);
    for i in 0..=20 {
        assert!(!d.observe(at(i * 30), i * 20).growth_alert);
    }
}

#[test]
fn growth_alert_rearms_after_quiet_window() {
    let mut d = detector(0, 100);
    d.observe(at(0), 0);
    assert!(d.observe(at(10), 100).growth_alert);
    assert!(!d.observe(at(20), 110).growth_alert);
    assert!(!d.observe(at(81), 110).growth_alert);
    assert!(d.observe(at(90), 210).growth_alert);
}

#[test]
fn shrinking_and_replacement_reset_growth_baseline() {
    let mut d = detector(100, 50);
    assert!(d.observe(at(0), 500).size_alert);
    assert!(!d.observe(at(10), 1).growth_alert);
    let o = d.observe(at(20), 100);
    assert!(o.size_alert && o.growth_alert);
    d.reset();
    let o = d.observe(at(21), 40);
    assert_eq!(o.growth_bytes, 0);
    assert!(!o.size_alert && !o.growth_alert);
}

#[test]
fn disabled_thresholds_never_alert() {
    let mut d = detector(0, 0);
    d.observe(at(0), 0);
    let o = d.observe(at(1), u64::MAX);
    assert!(!o.size_alert && !o.growth_alert);
}

#[test]
fn repeated_python_errors_are_detected_with_a_small_real_file() {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "argus-growth-test-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&dir).unwrap();
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(dir.clone());
    let path = dir.join("python-errors.log");
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&path)
        .unwrap();
    let mut d = detector(1024, 512);
    d.observe(at(0), 0);
    let mut alerts = 0;
    for i in 1..=64 {
        file.write_all(b"RuntimeError: repeated test error\n")
            .unwrap();
        file.flush().unwrap();
        let o = d.observe(
            Duration::from_millis(i * 100),
            file.metadata().unwrap().len(),
        );
        alerts += usize::from(o.size_alert || o.growth_alert);
    }
    assert_eq!(alerts, 2);
    assert!(file.metadata().unwrap().len() < 4096);
}

#[test]
fn event_bursts_keep_at_most_sixty_one_samples_per_file() {
    let mut d = detector(0, 100000);
    for i in 0..=120000 {
        d.observe(Duration::from_millis(i), i);
        assert!(d.samples.len() <= 61);
    }
}

#[test]
fn truncation_above_size_limit_does_not_repeat_the_size_alert() {
    let mut d = detector(100, 0);
    assert!(d.observe(at(0), 500).size_alert);
    assert!(!d.observe(at(1), 200).size_alert);
    assert!(!d.observe(at(2), 99).size_alert);
    assert!(d.observe(at(3), 100).size_alert);
}

#[test]
fn backwards_time_drops_old_growth_samples() {
    let mut d = detector(0, 100);
    d.observe(at(100), 0);
    let o = d.observe(at(99), 1000);
    assert_eq!(o.growth_bytes, 0);
    assert!(!o.growth_alert);
}
