# pulse

**A zero-dependency Linux system monitor written in Rust.**

Reads live kernel counters from `/proc`; it does not generate synthetic CPU, memory, disk, or network values.

- CPU utilization from aggregate `/proc/stat` deltas
- RAM utilization from `MemTotal` and `MemAvailable` in `/proc/meminfo`
- Aggregate physical-disk read/write throughput from `/proc/diskstats`
- Aggregate network receive/transmit throughput from `/proc/net/dev` (loopback excluded)
- One-second sampling interval, ANSI terminal dashboard, no external crates

## Requirements

- Linux with mounted `/proc` and `/sys`
- Rust stable toolchain

Other operating systems compile, but the monitor exits with an explicit unsupported-platform message because this release uses Linux kernel interfaces.

## Run

```sh
cargo run --release
```

Or install directly from Git:

```sh
cargo install --git https://github.com/vantacorehq/pulse
pulse
```

Press `Ctrl-C` to exit.

## Metrics and accounting

- CPU is calculated from changes in aggregate CPU ticks; guest ticks are not double-counted.
- RAM is used memory divided by total memory, using the kernel's `MemAvailable` estimate.
- Disk throughput sums read and written sectors for whole devices and excludes loop, RAM, zram, and partition entries.
- Network throughput sums received and transmitted bytes across non-loopback interfaces.
- Rates are sampled deltas, not lifetime totals. The first visible sample appears after the initial interval.
- Containers may expose restricted or namespaced counters; results reflect what the current process can read.

## Validation

```sh
cargo fmt --all -- --check
cargo check --all-targets
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
```

## License

MIT
