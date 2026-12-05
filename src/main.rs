//! pulse — live Linux system monitor with a compact terminal dashboard.
//! Reads kernel counters from /proc; it never fabricates telemetry.

use std::fs;
use std::io::{self, Write};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Default)]
struct Counters {
    cpu_total: u64,
    cpu_idle: u64,
    disk_bytes: u64,
    net_bytes: u64,
    memory_total_kib: u64,
    memory_available_kib: u64,
}

impl Counters {
    fn read() -> io::Result<Self> {
        #[cfg(target_os = "linux")]
        {
            let (cpu_total, cpu_idle) = read_cpu()?;
            let (memory_total_kib, memory_available_kib) = read_memory()?;
            Ok(Self {
                cpu_total,
                cpu_idle,
                disk_bytes: read_disk_bytes()?,
                net_bytes: read_network_bytes()?,
                memory_total_kib,
                memory_available_kib,
            })
        }
        #[cfg(not(target_os = "linux"))]
        {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "pulse currently reads Linux /proc counters",
            ))
        }
    }

    fn cpu_percent_since(self, previous: Self) -> u32 {
        let total = self.cpu_total.saturating_sub(previous.cpu_total);
        let idle = self.cpu_idle.saturating_sub(previous.cpu_idle).min(total);
        if total == 0 {
            0
        } else {
            (((total - idle) as f64 / total as f64) * 100.0).round() as u32
        }
    }

    fn memory_percent(self) -> u32 {
        if self.memory_total_kib == 0 {
            return 0;
        }
        let used = self
            .memory_total_kib
            .saturating_sub(self.memory_available_kib.min(self.memory_total_kib));
        ((used as f64 / self.memory_total_kib as f64) * 100.0).round() as u32
    }
}

#[cfg(target_os = "linux")]
fn read_cpu() -> io::Result<(u64, u64)> {
    let stat = fs::read_to_string("/proc/stat")?;
    let line = stat
        .lines()
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing aggregate CPU line"))?;
    let mut fields = line.split_whitespace();
    if fields.next() != Some("cpu") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "malformed aggregate CPU line",
        ));
    }
    let values: Vec<u64> = fields
        .map(|field| {
            field
                .parse::<u64>()
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid CPU counter"))
        })
        .collect::<io::Result<_>>()?;
    if values.len() < 4 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "incomplete aggregate CPU counters",
        ));
    }
    let total = values
        .iter()
        .take(8)
        .copied()
        .fold(0u64, u64::saturating_add);
    let idle = values[3].saturating_add(values.get(4).copied().unwrap_or(0));
    Ok((total, idle))
}

#[cfg(target_os = "linux")]
fn read_memory() -> io::Result<(u64, u64)> {
    let contents = fs::read_to_string("/proc/meminfo")?;
    let mut total = None;
    let mut available = None;
    let mut fallback = 0u64;
    for line in contents.lines() {
        let Some((name, rest)) = line.split_once(':') else {
            continue;
        };
        if matches!(
            name,
            "MemTotal" | "MemAvailable" | "MemFree" | "Buffers" | "Cached" | "SReclaimable"
        ) {
            let value = rest
                .split_whitespace()
                .next()
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "missing memory counter")
                })?
                .parse::<u64>()
                .map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidData, "invalid memory counter")
                })?;
            match name {
                "MemTotal" => total = Some(value),
                "MemAvailable" => available = Some(value),
                "MemFree" | "Buffers" | "Cached" | "SReclaimable" => {
                    fallback = fallback.saturating_add(value);
                }
                _ => unreachable!(),
            }
        }
    }
    let total = total.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "MemTotal missing from /proc/meminfo",
        )
    })?;
    Ok((total, available.unwrap_or(fallback)))
}

#[cfg(target_os = "linux")]
fn should_count_disk_device(name: &str, is_partition: bool, has_slaves: bool) -> bool {
    !is_partition
        && !has_slaves
        && !name.starts_with("loop")
        && !name.starts_with("ram")
        && !name.starts_with("zram")
}

#[cfg(target_os = "linux")]
fn read_disk_bytes() -> io::Result<u64> {
    let contents = fs::read_to_string("/proc/diskstats")?;
    let mut sectors = 0u64;
    for line in contents.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 10 {
            continue;
        }
        let name = fields[2];
        let device_id = format!("{}:{}", fields[0], fields[1]);
        let sysfs_device = format!("/sys/dev/block/{device_id}");
        let is_partition = fs::metadata(format!("{sysfs_device}/partition")).is_ok();
        // Device-mapper, RAID, and other stacked block devices report the
        // same I/O as their underlying devices. Count only leaf devices so
        // aggregate throughput is not double-counted.
        let has_slaves = match fs::read_dir(format!("{sysfs_device}/slaves")) {
            Ok(mut entries) => match entries.next() {
                Some(entry) => {
                    entry?;
                    true
                }
                None => false,
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            Err(error) => return Err(error),
        };
        if !should_count_disk_device(name, is_partition, has_slaves) {
            continue;
        }
        let read = fields[5]
            .parse::<u64>()
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid disk read counter"))?;
        let written = fields[9].parse::<u64>().map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "invalid disk write counter")
        })?;
        sectors = sectors.saturating_add(read).saturating_add(written);
    }
    Ok(sectors.saturating_mul(512))
}

#[cfg(target_os = "linux")]
fn read_network_bytes() -> io::Result<u64> {
    let contents = fs::read_to_string("/proc/net/dev")?;
    let mut total = 0u64;
    for line in contents.lines().skip(2) {
        let Some((interface, counters)) = line.split_once(':') else {
            continue;
        };
        if interface.trim() == "lo" {
            continue;
        }
        let values: Vec<u64> = counters
            .split_whitespace()
            .map(|field| {
                field.parse::<u64>().map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidData, "invalid network counter")
                })
            })
            .collect::<io::Result<_>>()?;
        if values.len() < 9 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "incomplete network counters",
            ));
        }
        total = total.saturating_add(values[0]).saturating_add(values[8]);
    }
    Ok(total)
}

fn rate_per_second(current: u64, previous: u64, elapsed: Duration) -> u64 {
    let seconds = elapsed.as_secs_f64();
    if seconds <= 0.0 {
        0
    } else {
        (current.saturating_sub(previous) as f64 / seconds).min(u64::MAX as f64) as u64
    }
}

fn format_rate(bytes_per_second: u64) -> String {
    const UNITS: [&str; 4] = ["B/s", "KiB/s", "MiB/s", "GiB/s"];
    let mut value = bytes_per_second as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:7.1} {}", UNITS[unit])
}

fn bar_filled(pct: u32, width: usize) -> usize {
    ((u64::from(pct.min(100)) * width as u64) / 100) as usize
}

fn draw_bar(label: &str, pct: u32, color: &str) {
    let width = 30;
    let filled = bar_filled(pct, width);
    let bar = "█".repeat(filled) + &"░".repeat(width - filled);
    println!(
        "  {} {:<4} {}{}\x1b[0m  {:>3}%",
        color,
        label,
        color,
        bar,
        pct.min(100)
    );
}

fn main() -> std::process::ExitCode {
    let mut stdout = io::stdout();
    let mut previous = match Counters::read() {
        Ok(counters) => counters,
        Err(error) => {
            eprintln!("pulse: cannot read system metrics: {error}");
            return std::process::ExitCode::FAILURE;
        }
    };
    let mut previous_at = Instant::now();

    loop {
        thread::sleep(Duration::from_millis(1000));
        let current = match Counters::read() {
            Ok(counters) => counters,
            Err(error) => {
                eprintln!("pulse: metrics unavailable: {error}");
                return std::process::ExitCode::FAILURE;
            }
        };
        let now = Instant::now();
        let elapsed = now.saturating_duration_since(previous_at);
        let cpu = current.cpu_percent_since(previous);
        let memory = current.memory_percent();
        let disk_rate = rate_per_second(current.disk_bytes, previous.disk_bytes, elapsed);
        let network_rate = rate_per_second(current.net_bytes, previous.net_bytes, elapsed);

        print!("\x1b[2J\x1b[H");
        println!("\x1b[1;35m██ PULSE ██\x1b[0m  \x1b[90mLinux kernel telemetry\x1b[0m");
        println!("\x1b[90m────────────────────────────────────────────\x1b[0m");
        draw_bar("CPU", cpu, "\x1b[1;32m");
        draw_bar("RAM", memory, "\x1b[1;36m");
        println!("  DISK  {}", format_rate(disk_rate));
        println!("  NET   {}", format_rate(network_rate));
        println!();
        println!(
            "\x1b[90mSample interval: {:.2}s | Ctrl-C to exit\x1b[0m",
            elapsed.as_secs_f64()
        );
        let _ = stdout.flush();

        previous = current;
        previous_at = now;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_usage_uses_delta_and_clamps_idle() {
        let previous = Counters {
            cpu_total: 100,
            cpu_idle: 70,
            ..Counters::default()
        };
        let current = Counters {
            cpu_total: 200,
            cpu_idle: 120,
            ..Counters::default()
        };
        assert_eq!(current.cpu_percent_since(previous), 50);
    }

    #[test]
    fn memory_usage_is_bounded() {
        let metrics = Counters {
            memory_total_kib: 100,
            memory_available_kib: 150,
            ..Counters::default()
        };
        assert_eq!(metrics.memory_percent(), 0);
        let metrics = Counters {
            memory_total_kib: 100,
            memory_available_kib: 25,
            ..Counters::default()
        };
        assert_eq!(metrics.memory_percent(), 75);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn disk_accounting_excludes_partitions_and_stacked_devices() {
        assert!(should_count_disk_device("sda", false, false));
        assert!(!should_count_disk_device("sda1", true, false));
        assert!(!should_count_disk_device("dm-0", false, true));
        assert!(!should_count_disk_device("loop0", false, false));
        assert!(!should_count_disk_device("zram0", false, false));
    }

    #[test]
    fn rates_and_bars_are_safe() {
        assert_eq!(rate_per_second(200, 100, Duration::from_secs(2)), 50);
        assert_eq!(bar_filled(150, 30), 30);
        assert_eq!(bar_filled(50, 30), 15);
    }

    #[test]
    fn formats_byte_rates() {
        assert_eq!(format_rate(1024), "    1.0 KiB/s");
    }
}
