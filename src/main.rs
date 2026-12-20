use std::env;
use std::process::{Command, ExitCode, Stdio};
use std::time::Instant;

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, PartialEq)]
struct Config {
    name: String,
    runs: usize,
    warmup: usize,
    moving_window: usize,
    json: bool,
    command: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
enum ParseOutcome {
    Run(Config),
    Help,
    Version,
}

#[derive(Debug, Clone, PartialEq)]
struct Summary {
    min_ms: f64,
    max_ms: f64,
    mean_ms: f64,
    p50_ms: f64,
    p95_ms: f64,
    stddev_ms: f64,
    moving_avg_ms: f64,
}

fn usage() -> &'static str {
    "pulse-runner - time a command repeatedly and emit pulse-guardrail-ready metrics

USAGE:
    pulse-runner [OPTIONS] -- <COMMAND> [ARGS...]

OPTIONS:
    --name <PREFIX>        Prefix for emitted metric ids (default: run)
    --runs <N>             Measured runs after warmup (default: 5, min: 1)
    --warmup <N>           Warmup runs discarded from results (default: 1)
    --moving-window <N>    Trailing window for moving average (default: 3, min: 1)
    --json                 Print a JSON object compatible with pulse-guardrail --metrics
    -h, --help             Print this help
    -V, --version          Print the version

METRICS:
    <name>_samples_ms       Raw measured durations in milliseconds (array)
    <name>_min_ms           Minimum measured duration
    <name>_max_ms           Maximum measured duration
    <name>_mean_ms          Arithmetic mean
    <name>_p50_ms           Median (50th percentile)
    <name>_p95_ms           Nearest-rank 95th percentile
    <name>_stddev_ms        Sample standard deviation (0 for one sample)
    <name>_moving_avg_ms    Mean of the last <moving-window> measured runs

EXIT CODES:
    0   benchmark completed
    2   invalid arguments or usage error
    3   target command failed to start or exited non-zero

EXAMPLES:
    pulse-runner --name build --runs 5 --warmup 1 -- cargo build --quiet
    pulse-runner --name test --runs 10 --warmup 2 --json -- cargo test --quiet > metrics.json
    python ../pulse-guardrail/harness/run_check.py --metrics metrics.json --config thresholds.json
"
}

fn parse_args(args: Vec<String>) -> Result<ParseOutcome, String> {
    let mut name = String::from("run");
    let mut runs = 5usize;
    let mut warmup = 1usize;
    let mut moving_window = 3usize;
    let mut json = false;
    let mut command: Vec<String> = Vec::new();
    let mut index = 0;

    while index < args.len() {
        let arg = &args[index];
        if arg == "--help" || arg == "-h" {
            return Ok(ParseOutcome::Help);
        }
        if arg == "--version" || arg == "-V" {
            return Ok(ParseOutcome::Version);
        }
        if arg == "--" {
            command = args[index + 1..].to_vec();
            if command.is_empty() {
                return Err("missing target command after '--'".to_string());
            }
            break;
        }

        match arg.as_str() {
            "--json" => {
                json = true;
                index += 1;
            }
            "--name" | "--runs" | "--warmup" | "--moving-window" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| format!("missing value for {arg}"))?;
                match arg.as_str() {
                    "--name" => name = value.clone(),
                    "--runs" => {
                        runs = parse_usize(value, "--runs")?;
                    }
                    "--warmup" => {
                        warmup = parse_usize(value, "--warmup")?;
                    }
                    "--moving-window" => {
                        moving_window = parse_usize(value, "--moving-window")?;
                    }
                    _ => unreachable!(),
                }
                index += 2;
            }
            other => {
                return Err(format!(
                    "unexpected argument before '--': {other} (use --help for usage)"
                ));
            }
        }
    }

    if command.is_empty() {
        return Err("missing target command; pass it after '--'".to_string());
    }
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    {
        return Err("--name must contain only ASCII letters, digits, '.', '_' or '-'".to_string());
    }
    if runs == 0 {
        return Err("--runs must be at least 1".to_string());
    }
    if moving_window == 0 {
        return Err("--moving-window must be at least 1".to_string());
    }

    Ok(ParseOutcome::Run(Config {
        name,
        runs,
        warmup,
        moving_window,
        json,
        command,
    }))
}

fn parse_usize(value: &str, flag: &str) -> Result<usize, String> {
    value
        .parse::<usize>()
        .map_err(|_| format!("{flag} expects a non-negative integer, got '{value}'"))
}

fn summarize(samples: &[f64], moving_window: usize) -> Option<Summary> {
    if samples.is_empty() {
        return None;
    }

    let mut sorted = samples.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));

    let count = sorted.len();
    let min_ms = sorted[0];
    let max_ms = sorted[count - 1];
    let mean_ms = samples.iter().sum::<f64>() / count as f64;
    let p50_ms = if count % 2 == 1 {
        sorted[count / 2]
    } else {
        (sorted[count / 2 - 1] + sorted[count / 2]) / 2.0
    };

    // Nearest-rank percentile: rank = ceil(p * n), clamped to 1..=n.
    let rank = (0.95 * count as f64).ceil() as usize;
    let p95_index = rank.saturating_sub(1).min(count - 1);
    let p95_ms = sorted[p95_index];

    let stddev_ms = if count > 1 {
        let variance = samples
            .iter()
            .map(|value| (value - mean_ms).powi(2))
            .sum::<f64>()
            / (count - 1) as f64;
        variance.sqrt()
    } else {
        0.0
    };

    let window = moving_window.max(1).min(count);
    let tail = &samples[count - window..];
    let moving_avg_ms = tail.iter().sum::<f64>() / window as f64;

    Some(Summary {
        min_ms,
        max_ms,
        mean_ms,
        p50_ms,
        p95_ms,
        stddev_ms,
        moving_avg_ms,
    })
}

fn run_once(command: &[String]) -> Result<f64, String> {
    let mut child = Command::new(&command[0]);
    child
        .args(&command[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    let start = Instant::now();
    let status = child
        .status()
        .map_err(|error| format!("failed to run '{}': {error}", command[0]))?;
    let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;

    if !status.success() {
        return Err(format!(
            "target command '{}' failed with {status}",
            command[0]
        ));
    }
    Ok(elapsed_ms)
}

fn json_escape(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    for character in input.chars() {
        match character {
            '\\' => output.push_str("\\\\"),
            '"' => output.push_str("\\\""),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            c if c.is_control() => output.push_str(&format!("\\u{:04x}", c as u32)),
            c => output.push(c),
        }
    }
    output
}

fn format_table(headers: &[&str], rows: &[Vec<String>]) -> String {
    let widths: Vec<usize> = headers
        .iter()
        .enumerate()
        .map(|(column, header)| {
            rows.iter()
                .map(|row| row[column].chars().count())
                .chain(std::iter::once(header.chars().count()))
                .max()
                .unwrap_or(0)
        })
        .collect();

    let separator = format!(
        "+{}+",
        widths
            .iter()
            .map(|width| "-".repeat(width + 2))
            .collect::<Vec<_>>()
            .join("+")
    );
    let render = |cells: &[String]| {
        format!(
            "| {} |",
            cells
                .iter()
                .enumerate()
                .map(|(column, cell)| format!("{cell:<width$}", width = widths[column]))
                .collect::<Vec<_>>()
                .join(" | ")
        )
    };

    let mut lines = vec![
        separator.clone(),
        render(&headers.iter().map(|h| h.to_string()).collect::<Vec<_>>()),
        separator.clone(),
    ];
    lines.extend(rows.iter().map(|row| render(row)));
    lines.push(separator);
    lines.join("\n")
}

fn render_human(config: &Config, samples: &[f64], summary: &Summary) -> String {
    let rows = vec![
        vec!["samples".to_string(), samples.len().to_string()],
        vec!["min".to_string(), format!("{:.3}", summary.min_ms)],
        vec!["max".to_string(), format!("{:.3}", summary.max_ms)],
        vec!["mean".to_string(), format!("{:.3}", summary.mean_ms)],
        vec!["p50 (median)".to_string(), format!("{:.3}", summary.p50_ms)],
        vec![
            "p95 (nearest rank)".to_string(),
            format!("{:.3}", summary.p95_ms),
        ],
        vec![
            "sample stddev".to_string(),
            format!("{:.3}", summary.stddev_ms),
        ],
        vec![
            format!("moving avg (last {})", config.moving_window),
            format!("{:.3}", summary.moving_avg_ms),
        ],
    ];
    format!(
        "pulse-runner: {} ({} measured runs, {} warmup discarded, moving window {})\n{}\nUse --json to emit pulse-guardrail-compatible metrics.",
        config.name,
        config.runs,
        config.warmup,
        config.moving_window,
        format_table(&["Metric", "Value (ms)"], &rows)
    )
}

fn render_json(config: &Config, samples: &[f64], summary: &Summary) -> String {
    let prefix = &config.name;
    let source = format!(
        "pulse-runner {}: {} measured runs ({} warmup discarded, {}-run moving window)",
        config.name, config.runs, config.warmup, config.moving_window
    );
    let sample_values = samples
        .iter()
        .map(|value| format!("{value:.6}"))
        .collect::<Vec<_>>()
        .join(", ");
    let scalar_metrics = [
        (format!("{prefix}_min_ms"), summary.min_ms),
        (format!("{prefix}_max_ms"), summary.max_ms),
        (format!("{prefix}_mean_ms"), summary.mean_ms),
        (format!("{prefix}_p50_ms"), summary.p50_ms),
        (format!("{prefix}_p95_ms"), summary.p95_ms),
        (format!("{prefix}_stddev_ms"), summary.stddev_ms),
        (format!("{prefix}_moving_avg_ms"), summary.moving_avg_ms),
    ];

    let mut lines = vec![
        "{".to_string(),
        format!("  \"source\": \"{}\",", json_escape(&source)),
        format!(
            "  \"runner\": {{\"name\": \"{}\", \"runs\": {}, \"warmup\": {}, \"moving_window\": {}}},",
            json_escape(&config.name),
            config.runs,
            config.warmup,
            config.moving_window
        ),
        "  \"metrics\": {".to_string(),
        format!("    \"{prefix}_samples_ms\": [{sample_values}],"),
    ];
    for (index, (key, value)) in scalar_metrics.iter().enumerate() {
        let comma = if index + 1 == scalar_metrics.len() {
            ""
        } else {
            ","
        };
        lines.push(format!("    \"{key}\": {value:.6}{comma}"));
    }
    lines.push("  }".to_string());
    lines.push("}".to_string());
    lines.join("\n")
}

fn execute(config: &Config) -> Result<(Vec<f64>, Summary), String> {
    for warmup_index in 0..config.warmup {
        run_once(&config.command)
            .map_err(|error| format!("warmup run {} failed: {error}", warmup_index + 1))?;
    }

    let mut samples = Vec::with_capacity(config.runs);
    for run_index in 0..config.runs {
        let elapsed = run_once(&config.command)
            .map_err(|error| format!("measured run {} failed: {error}", run_index + 1))?;
        samples.push(elapsed);
    }
    let summary = summarize(&samples, config.moving_window)
        .ok_or_else(|| "no measured samples were collected".to_string())?;
    Ok((samples, summary))
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    match parse_args(args) {
        Ok(ParseOutcome::Help) => {
            println!("{}", usage());
            ExitCode::SUCCESS
        }
        Ok(ParseOutcome::Version) => {
            println!("pulse-runner {VERSION}");
            ExitCode::SUCCESS
        }
        Ok(ParseOutcome::Run(config)) => match execute(&config) {
            Ok((samples, summary)) => {
                if config.json {
                    println!("{}", render_json(&config, &samples, &summary));
                } else {
                    println!("{}", render_human(&config, &samples, &summary));
                }
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("pulse-runner: error: {error}");
                ExitCode::from(3)
            }
        },
        Err(error) => {
            eprintln!("pulse-runner: error: {error}");
            eprintln!();
            eprintln!("{}", usage());
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarize_ten_values() {
        let samples: Vec<f64> = (1..=10).map(|value| value as f64 * 10.0).collect();
        let summary = summarize(&samples, 3).expect("summary");
        assert!((summary.min_ms - 10.0).abs() < 1e-9);
        assert!((summary.max_ms - 100.0).abs() < 1e-9);
        assert!((summary.mean_ms - 55.0).abs() < 1e-9);
        assert!((summary.p50_ms - 55.0).abs() < 1e-9);
        assert!((summary.p95_ms - 100.0).abs() < 1e-9);
        assert!((summary.stddev_ms - 30.27650354097434).abs() < 1e-9);
        assert!((summary.moving_avg_ms - 90.0).abs() < 1e-9);
    }

    #[test]
    fn summarize_uses_even_median_and_nearest_rank_p95() {
        let even = vec![10.0, 20.0, 30.0, 40.0];
        let summary = summarize(&even, 2).expect("summary");
        assert!((summary.p50_ms - 25.0).abs() < 1e-9);
        assert!((summary.p95_ms - 40.0).abs() < 1e-9);
        assert!((summary.moving_avg_ms - 35.0).abs() < 1e-9);

        let twenty: Vec<f64> = (1..=20).map(|value| value as f64).collect();
        let summary_twenty = summarize(&twenty, 5).expect("summary");
        assert!((summary_twenty.p95_ms - 19.0).abs() < 1e-9);
        assert!((summary_twenty.p50_ms - 10.5).abs() < 1e-9);
    }

    #[test]
    fn summarize_single_sample_and_large_window() {
        let summary = summarize(&[12.5], 4).expect("summary");
        assert_eq!(summary.min_ms, 12.5);
        assert_eq!(summary.max_ms, 12.5);
        assert_eq!(summary.mean_ms, 12.5);
        assert_eq!(summary.p50_ms, 12.5);
        assert_eq!(summary.p95_ms, 12.5);
        assert_eq!(summary.stddev_ms, 0.0);
        assert_eq!(summary.moving_avg_ms, 12.5);
        assert!(summarize(&[], 3).is_none());
    }

    #[test]
    fn parse_args_reads_options_and_command() {
        let args = vec![
            "--name".to_string(),
            "build".to_string(),
            "--runs".to_string(),
            "7".to_string(),
            "--warmup".to_string(),
            "2".to_string(),
            "--moving-window".to_string(),
            "4".to_string(),
            "--json".to_string(),
            "--".to_string(),
            "cargo".to_string(),
            "build".to_string(),
        ];
        let parsed = parse_args(args).expect("parse");
        assert_eq!(
            parsed,
            ParseOutcome::Run(Config {
                name: "build".to_string(),
                runs: 7,
                warmup: 2,
                moving_window: 4,
                json: true,
                command: vec!["cargo".to_string(), "build".to_string()],
            })
        );
    }

    #[test]
    fn parse_args_rejects_bad_input() {
        assert!(parse_args(vec!["--".to_string()]).is_err());
        assert!(parse_args(vec![
            "--runs".to_string(),
            "0".to_string(),
            "--".to_string(),
            "x".to_string()
        ])
        .is_err());
        assert!(parse_args(vec!["--runs".to_string()]).is_err());
        assert!(parse_args(vec![
            "--name".to_string(),
            "bad name".to_string(),
            "--".to_string(),
            "x".to_string()
        ])
        .is_err());
        assert!(parse_args(vec![
            "--moving-window".to_string(),
            "0".to_string(),
            "--".to_string(),
            "x".to_string()
        ])
        .is_err());
        assert!(parse_args(vec!["--unknown".to_string()]).is_err());
        assert!(parse_args(vec!["command".to_string()]).is_err());
    }

    #[test]
    fn parse_args_help_and_version_short_circuit() {
        assert_eq!(
            parse_args(vec!["--help".to_string()]).unwrap(),
            ParseOutcome::Help
        );
        assert_eq!(
            parse_args(vec!["-V".to_string()]).unwrap(),
            ParseOutcome::Version
        );
        assert_eq!(
            parse_args(vec!["--name".to_string(), "run".to_string()]).unwrap_err(),
            "missing target command; pass it after '--'"
        );
    }

    #[test]
    fn json_escape_handles_special_characters() {
        assert_eq!(json_escape("a\"b\\c\nd"), "a\\\"b\\\\c\\nd");
        assert_eq!(json_escape("plain"), "plain");
    }

    #[test]
    fn render_json_contains_raw_samples_and_summary_metrics() {
        let config = Config {
            name: "demo".to_string(),
            runs: 2,
            warmup: 1,
            moving_window: 2,
            json: true,
            command: vec!["x".to_string()],
        };
        let summary = summarize(&[10.0, 20.0], 2).expect("summary");
        let rendered = render_json(&config, &[10.0, 20.0], &summary);
        assert!(rendered.starts_with("{\n"));
        assert!(rendered.contains("\"demo_samples_ms\": [10.000000, 20.000000]"));
        assert!(rendered.contains("\"demo_p50_ms\": 15.000000"));
        assert!(rendered.contains("\"demo_moving_avg_ms\": 15.000000"));
        assert!(rendered.contains("\"moving_window\": 2"));
    }

    #[test]
    fn render_human_includes_metric_names() {
        let config = Config {
            name: "demo".to_string(),
            runs: 2,
            warmup: 0,
            moving_window: 2,
            json: false,
            command: vec!["x".to_string()],
        };
        let summary = summarize(&[10.0, 20.0], 2).expect("summary");
        let rendered = render_human(&config, &[10.0, 20.0], &summary);
        assert!(rendered.contains("pulse-runner: demo"));
        assert!(rendered.contains("p95 (nearest rank)"));
        assert!(rendered.contains("moving avg (last 2)"));
    }
}
