//! The computer's CPU use, load average and free memory, read from /proc for
//! the top bar.
use serde::Serialize;
use std::{
    fs,
    path::PathBuf,
    sync::{Mutex, OnceLock},
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct Sys {
    /// Percent of CPU time in use since the previous reading.
    cpu: u8,
    /// 1, 5 and 15 minute load averages.
    load: [f32; 3],
    /// CPUs counted in /proc/stat, so the display can tell when the load is high.
    cores: u16,
    /// Free and total RAM, in MiB. Free is MemAvailable: what programs can
    /// still get without swapping, as `free` reports it.
    mem: [u32; 2],
    /// Free and total swap, in MiB.
    swap: [u32; 2],
    /// Free and usable space in MiB on the fullest disk the home folder or a
    /// session's folder is on.
    #[serde(skip_serializing_if = "Option::is_none")]
    disk: Option<[u32; 2]>,
}

/// Busy and total CPU time from the `cpu` line of /proc/stat, in clock ticks.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Times {
    busy: u64,
    total: u64,
}

struct Last {
    at: Instant,
    times: Times,
    cpu: u8,
    cores: u16,
}

/// Serial and Wi-Fi connections each gather frames and share these readings,
/// so a figure is measured over at least this long.
const WINDOW: Duration = Duration::from_secs(1);
/// The very first figure compares two readings this far apart.
const FIRST_GAP: Duration = Duration::from_millis(200);

pub(crate) fn sample() -> Option<Sys> {
    let load = parse_loadavg(&fs::read_to_string("/proc/loadavg").ok()?)?;
    let (mem, swap) = parse_meminfo(&fs::read_to_string("/proc/meminfo").ok()?)?;
    let (cpu, cores) = cpu()?;
    Some(Sys {
        cpu,
        load,
        cores,
        mem,
        swap,
        disk: disk(),
    })
}

/// Session folders, as last gathered, whose disks the top bar watches.
static FOLDERS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
pub(crate) fn watch_folders(mut dirs: Vec<PathBuf>) {
    dirs.sort();
    dirs.dedup();
    *FOLDERS.lock().unwrap() = dirs;
}

fn disk() -> Option<[u32; 2]> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let folders = FOLDERS.lock().unwrap().clone();
    let spaces: Vec<_> = home
        .into_iter()
        .chain(folders)
        .filter_map(|d| crate::resources::disk_space(&d))
        .collect();
    fullest(&spaces)
}

/// The disk with the smallest share free, as free and usable MiB.
fn fullest(spaces: &[crate::resources::Space]) -> Option<[u32; 2]> {
    let s = spaces
        .iter()
        .min_by_key(|s| (s.free as u128 * 1_000_000 / s.usable as u128, s.fs))?;
    let mib = |b: u64| (b / (1024 * 1024)).min(u32::MAX as u64) as u32;
    Some([mib(s.free), mib(s.usable)])
}

/// CPU use since the previous reading, and the number of CPUs.
fn cpu() -> Option<(u8, u16)> {
    static LAST: OnceLock<Mutex<Option<Last>>> = OnceLock::new();
    let mut last = LAST.get_or_init(Default::default).lock().unwrap();
    if let Some(l) = last.as_ref().filter(|l| l.at.elapsed() < WINDOW) {
        return Some((l.cpu, l.cores));
    }
    let read = || parse_stat(&fs::read_to_string("/proc/stat").ok()?);
    let (now, cores) = read()?;
    let (prev, now) = match last.as_ref() {
        Some(l) => (l.times, now),
        None => {
            thread::sleep(FIRST_GAP);
            (now, read()?.0)
        }
    };
    let cpu = percent(prev, now);
    *last = Some(Last {
        at: Instant::now(),
        times: now,
        cpu,
        cores,
    });
    Some((cpu, cores))
}

fn parse_stat(text: &str) -> Option<(Times, u16)> {
    // user nice system idle iowait irq softirq steal; guest time is already in user.
    let fields = text
        .lines()
        .next()?
        .strip_prefix("cpu ")?
        .split_whitespace()
        .take(8)
        .map(|f| f.parse::<u64>().ok())
        .collect::<Option<Vec<_>>>()?;
    if fields.len() < 5 {
        return None;
    }
    let total: u64 = fields.iter().sum();
    let idle = fields[3] + fields[4];
    let cores = text
        .lines()
        .filter(|l| {
            l.strip_prefix("cpu")
                .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
        })
        .count();
    Some((
        Times {
            busy: total - idle,
            total,
        },
        cores.min(u16::MAX as usize) as u16,
    ))
}

fn parse_loadavg(text: &str) -> Option<[f32; 3]> {
    let mut values = text
        .split_whitespace()
        .map(|v| v.parse::<f32>().ok().filter(|v| v.is_finite() && *v >= 0.0));
    Some([values.next()??, values.next()??, values.next()??])
}

fn parse_meminfo(text: &str) -> Option<([u32; 2], [u32; 2])> {
    let mib = |key: &str| -> Option<u32> {
        let line = text
            .lines()
            .find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))?;
        let kib: u64 = line.trim().strip_suffix("kB")?.trim().parse().ok()?;
        Some((kib / 1024).min(u32::MAX.into()) as u32)
    };
    Some((
        [mib("MemAvailable")?, mib("MemTotal")?],
        [mib("SwapFree")?, mib("SwapTotal")?],
    ))
}

/// Busy share of the CPU time between two readings, rounded to a whole percent.
fn percent(prev: Times, now: Times) -> u8 {
    // Counters can step back when a CPU goes offline.
    let total = now.total.saturating_sub(prev.total);
    if total == 0 {
        return 0;
    }
    let busy = now.busy.saturating_sub(prev.busy).min(total);
    ((busy * 100 + total / 2) / total) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_cpu_times_and_counts_cores() {
        let stat = "cpu  100 0 50 800 50 0 0 0 30 0\n\
                    cpu0 50 0 25 400 25 0 0 0 15 0\n\
                    cpu1 50 0 25 400 25 0 0 0 15 0\n\
                    intr 12345\nctxt 678\n";
        assert_eq!(
            parse_stat(stat),
            Some((
                Times {
                    busy: 150,
                    total: 1000
                },
                2
            ))
        );
        assert_eq!(parse_stat("intr 1\n"), None);
        assert_eq!(parse_stat("cpu  1 2 x 4 5\n"), None);
    }

    #[test]
    fn reads_load_averages() {
        assert_eq!(
            parse_loadavg("1.42 1.10 0.95 3/1234 56789\n"),
            Some([1.42, 1.10, 0.95])
        );
        assert_eq!(parse_loadavg("1.42 1.10\n"), None);
        assert_eq!(parse_loadavg("1.42 nan 0.95 1/2 3\n"), None);
    }

    #[test]
    fn reads_free_memory_and_swap() {
        let meminfo = "MemTotal:       64218920 kB\n\
                       MemFree:         1000000 kB\n\
                       MemAvailable:    3547240 kB\n\
                       SwapCached:       500000 kB\n\
                       SwapTotal:      67108860 kB\n\
                       SwapFree:       25879956 kB\n";
        assert_eq!(
            parse_meminfo(meminfo),
            Some(([3464, 62713], [25273, 65535]))
        );
        let no_swap = "MemTotal: 2048 kB\nMemAvailable: 1024 kB\nSwapTotal: 0 kB\nSwapFree: 0 kB\n";
        assert_eq!(parse_meminfo(no_swap), Some(([1, 2], [0, 0])));
        assert_eq!(parse_meminfo("MemTotal: 2048 kB\n"), None);
    }

    #[test]
    fn percent_is_the_busy_share_between_readings() {
        let t = |busy, total| Times { busy, total };
        assert_eq!(percent(t(150, 1000), t(400, 1500)), 50);
        assert_eq!(percent(t(0, 0), t(1, 3)), 33);
        assert_eq!(percent(t(0, 0), t(2, 3)), 67);
        assert_eq!(percent(t(5, 10), t(5, 10)), 0);
        assert_eq!(percent(t(500, 1000), t(400, 900)), 0);
    }

    #[test]
    fn the_fullest_disk_is_shown() {
        use crate::resources::Space;
        let gib: u64 = 1024 * 1024 * 1024;
        let space = |fs, free, usable| Space {
            fs,
            free: free * gib,
            usable: usable * gib,
        };
        // A small disk 5% free beats a big one with more free space.
        assert_eq!(
            fullest(&[space(1, 100, 1000), space(2, 5, 100)]),
            Some([5 * 1024, 100 * 1024])
        );
        assert_eq!(fullest(&[]), None);
    }

    #[test]
    fn samples_this_computer() {
        let s = sample().expect("/proc is readable");
        assert!(s.cpu <= 100 && s.cores > 0);
        assert!(s.mem[0] <= s.mem[1] && s.mem[1] > 0 && s.swap[0] <= s.swap[1]);
        let again = sample().unwrap();
        assert_eq!(again.cores, s.cores);
    }
}
