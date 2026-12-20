[![CI](https://github.com/notrlck/pulse-runner/actions/workflows/ci.yml/badge.svg)](https://github.com/notrlck/pulse-runner/actions/workflows/ci.yml)

# pulse-runner

A small, dependency-free command benchmarker written in Rust. Run a command several times, discard warmup iterations, and get stable timing statistics as either a human-readable table or JSON that feeds directly into [`pulse-guardrail`](https://github.com/notrlck/pulse-guardrail) `--metrics`.

- **Zero runtime dependencies.** Standard library only; no shell, no crates, no network.
- **Direct execution.** The target command is spawned directly (`Command::new`) and its stdio is suppressed, so timing output is never mixed with target output.
- **Pulse-compatible.** `--json` emits a `metrics` object accepted by `pulse-guardrail --metrics`, including the raw sample array.

## Quick Start

```bash
# Human-readable table (5 measured runs, 1 warmup discarded)
cargo run --release -- --name build --runs 5 --warmup 1 -- cargo build --quiet

# JSON for pulse-guardrail
cargo run --release -- --name test --runs 10 --warmup 2 --json -- cargo test --quiet > metrics.json
```

Or build once and run the binary directly:

```bash
cargo build --release
target/release/pulse-runner --name demo --runs 5 --warmup 1 --json -- rustc --version
```

## CLI

```text
pulse-runner [OPTIONS] -- <COMMAND> [ARGS...]

--name <PREFIX>        Prefix for emitted metric ids (default: run)
--runs <N>             Measured runs after warmup (default: 5, min: 1)
--warmup <N>           Warmup runs discarded from results (default: 1)
--moving-window <N>    Trailing window for moving average (default: 3, min: 1)
--json                 Print a JSON object compatible with pulse-guardrail --metrics
-h, --help             Print help
-V, --version          Print version
```

The target command must follow `--`. Each measured run starts after all warmup runs finish. Target stdin, stdout, and stderr are redirected to null and timing uses a monotonic clock around the full spawn-and-wait cycle. If any warmup or measured target run fails to start or exits non-zero, the benchmark aborts without printing partial results.

### Exit Codes

| Code | Meaning |
| --- | --- |
| `0` | Benchmark completed and metrics were printed |
| `2` | Invalid arguments or usage error |
| `3` | Target command failed to start, or exited non-zero |

## Metrics

For a prefix `--name <name>`:

| Metric id | Definition |
| --- | --- |
| `<name>_samples_ms` | All measured durations in milliseconds, in run order (JSON array) |
| `<name>_min_ms` | Minimum measured duration |
| `<name>_max_ms` | Maximum measured duration |
| `<name>_mean_ms` | Arithmetic mean |
| `<name>_p50_ms` | Median (for even counts, mean of the two middle samples) |
| `<name>_p95_ms` | Nearest-rank 95th percentile: sort ascending, take rank `ceil(0.95 * n)` clamped to `1..n` |
| `<name>_stddev_ms` | Sample standard deviation (`n - 1` denominator; `0` for one sample) |
| `<name>_moving_avg_ms` | Mean of the last `min(moving-window, n)` measured runs |

## JSON Output

`--json` prints a valid JSON object with metadata plus a `metrics` object. All values under `metrics` are numbers or arrays of numbers, matching the `pulse-guardrail --metrics` input schema:

```json
{
  "source": "pulse-runner demo: 5 measured runs (1 warmup discarded, 3-run moving window)",
  "runner": {"name": "demo", "runs": 5, "warmup": 1, "moving_window": 3},
  "metrics": {
    "demo_samples_ms": [248.120000, 251.480000, 249.930000, 252.010000, 250.340000],
    "demo_min_ms": 248.120000,
    "demo_max_ms": 252.010000,
    "demo_mean_ms": 250.376000,
    "demo_p50_ms": 250.340000,
    "demo_p95_ms": 252.010000,
    "demo_stddev_ms": 1.531058,
    "demo_moving_avg_ms": 250.760000
  }
}
```

The values above are illustrative; real timings vary by machine and load.

## Chaining With pulse-guardrail

[`examples/thresholds.example.json`](examples/thresholds.example.json) defines gates for the `demo` prefix emitted by:

```bash
pulse-runner --name demo --runs 5 --warmup 1 --json -- <command> > metrics.json
```

Then gate the result with `pulse-guardrail`:

```bash
python ../pulse-guardrail/harness/run_check.py \
  --config examples/thresholds.example.json \
  --metrics metrics.json
```

`pulse-guardrail` reads `metrics` by id, ignores extra keys, and prints an explicit `PASS` / `HOLD` / `FAIL` verdict with exit codes `0` / `2` / `1`. The example config gates `demo_p50_ms`, `demo_p95_ms`, and the raw `demo_samples_ms` array (which pulse-guardrail aggregates as the median and checks for sample noise). Adjust baselines and thresholds to your own command.

## Development

Run checks locally with a stable Rust toolchain:

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
```

The GitHub Actions workflow runs formatting, Clippy, unit tests, integration tests, and CLI smoke checks on Ubuntu, Windows, and macOS.

## Repository Layout

```text
pulse-runner/
├── README.md
├── Cargo.toml / Cargo.lock
├── src/
│   └── main.rs                     # CLI, timing loop, statistics, JSON/table output, unit tests
├── tests/
│   └── cli.rs                      # Integration tests spawning the built binary
├── examples/
│   └── thresholds.example.json     # pulse-guardrail threshold config for --name demo
├── .github/
│   └── workflows/
│       └── ci.yml                  # Format, Clippy, tests, CLI smoke on 3 OSes
├── LICENSE
└── .gitignore
```

## Design Principles

- **Measure the real command boundary** — spawn and wait are timed directly, with no shell wrapper in between.
- **Fail visibly** — a failing target command aborts the run with exit code `3` instead of reporting misleading timings.
- **Small, inspectable statistics** — definitions are explicit and covered by unit tests.
- **Composable output** — JSON maps cleanly into `pulse-guardrail` without glue code.
