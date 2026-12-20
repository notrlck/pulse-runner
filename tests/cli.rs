use std::process::{Command, Output};

fn binary() -> &'static str {
    env!("CARGO_BIN_EXE_pulse-runner")
}

fn run(args: &[&str]) -> Output {
    Command::new(binary())
        .args(args)
        .output()
        .expect("run pulse-runner")
}

#[test]
fn json_mode_emits_pulse_guardrail_metrics() {
    let output = run(&[
        "--name",
        "demo",
        "--runs",
        "2",
        "--warmup",
        "1",
        "--moving-window",
        "2",
        "--json",
        "--",
        binary(),
        "--help",
    ]);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.starts_with("{\n"));
    assert!(stdout.contains("\"demo_samples_ms\": ["));
    assert!(stdout.contains("\"demo_min_ms\""));
    assert!(stdout.contains("\"demo_max_ms\""));
    assert!(stdout.contains("\"demo_mean_ms\""));
    assert!(stdout.contains("\"demo_p50_ms\""));
    assert!(stdout.contains("\"demo_p95_ms\""));
    assert!(stdout.contains("\"demo_stddev_ms\""));
    assert!(stdout.contains("\"demo_moving_avg_ms\""));
    assert!(!stdout.contains("USAGE:"));
}

#[test]
fn human_mode_prints_table() {
    let output = run(&[
        "--name",
        "human",
        "--runs",
        "1",
        "--warmup",
        "0",
        "--",
        binary(),
        "--help",
    ]);
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("pulse-runner: human"));
    assert!(stdout.contains("p95 (nearest rank)"));
    assert!(stdout.contains("Use --json"));
}

#[test]
fn usage_error_exits_two() {
    let output = run(&["--runs", "0", "--", binary(), "--help"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("--runs must be at least 1"));
}

#[test]
fn target_failure_exits_three_without_stdout() {
    let output = run(&[
        "--name",
        "broken",
        "--runs",
        "1",
        "--warmup",
        "0",
        "--json",
        "--",
        binary(),
        "--definitely-not-a-real-flag",
    ]);
    assert_eq!(output.status.code(), Some(3));
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("target command"));
}
