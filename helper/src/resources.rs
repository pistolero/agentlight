//! What each session's processes use: CPU, memory, and the size of its folder.
//!
//! A session's processes are its agent processes and everything they started.
//! Agents run commands in ways the process tree alone can't follow (Codex
//! through a shared app-server, OpenCode through a pty daemon, background
//! jobs that detach), so three things place a process, in this order:
//! the nearest agent process above it, the session its environment names,
//! and the session it was last seen in.
use crate::Agent;
use serde::Serialize;
use std::{
    collections::{HashMap, HashSet},
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{Condvar, Mutex, OnceLock},
    thread,
    time::{Duration, Instant},
};

/// Environment variables each agent sets in the commands it runs, naming the
/// session. Claude Code gives its own process ID.
pub(crate) const CLAUDE: &[&str] = &["CLAUDE_PID"];
pub(crate) const CODEX: &[&str] = &["CODEX_THREAD_ID"];
pub(crate) const OPENCODE: &[&str] = &["OPENCODE_SESSION_ID"];
/// Kilo is built on OpenCode and may keep its name for the variable.
pub(crate) const KILO: &[&str] = &["KILO_SESSION_ID", "OPENCODE_SESSION_ID"];
const MARKERS: &[&str] = &[
    "CLAUDE_PID",
    "CODEX_THREAD_ID",
    "OPENCODE_SESSION_ID",
    "KILO_SESSION_ID",
];

/// Where a session's figures come from. Not sent.
#[derive(Clone, Debug, Default)]
pub(crate) struct Source {
    /// The agent's own processes.
    pub(crate) roots: Vec<u32>,
    vars: &'static [&'static str],
    /// Values of `vars` that name this session or one of its subagents.
    ids: Vec<String>,
    pub(crate) dir: PathBuf,
}
impl Source {
    pub(crate) fn new(
        roots: Vec<u32>,
        vars: &'static [&'static str],
        ids: impl IntoIterator<Item = String>,
        dir: &str,
    ) -> Self {
        Source {
            roots,
            vars,
            ids: ids.into_iter().filter(|id| !id.is_empty()).collect(),
            dir: PathBuf::from(dir),
        }
    }
}

/// A session's use of the computer.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct Res {
    /// CPU in percent of one core, so two busy cores are 200.
    pub(crate) c: u32,
    /// Memory in MiB: the processes' proportional share (PSS).
    pub(crate) m: u32,
    /// Size of the session's folder in MiB, once measured.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) d: Option<u32>,
    /// Number of processes.
    pub(crate) n: u32,
    /// Percent free on the folder's disk, sent only when the disk is nearly
    /// full and this is the biggest session folder on it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) f: Option<u8>,
}

type Key = (u32, u64);

#[derive(Clone, Copy, Debug, PartialEq)]
struct Proc {
    parent: u32,
    /// Start time in clock ticks since boot; with the PID it tells a reused
    /// PID apart.
    start: u64,
    /// CPU time in clock ticks, including children it has reaped.
    cpu: u64,
    zombie: bool,
}
impl Proc {
    fn key(&self, pid: u32) -> Key {
        (pid, self.start)
    }
}

fn parse_stat(stat: &str) -> Option<Proc> {
    // The command name may contain spaces, so split after its closing ")".
    let (_, rest) = stat.rsplit_once(") ")?;
    let f: Vec<&str> = rest.split_whitespace().collect();
    let num = |i: usize| f.get(i)?.parse::<u64>().ok();
    Some(Proc {
        parent: f.get(1)?.parse().ok()?,
        start: num(19)?,
        // utime, stime, cutime, cstime
        cpu: num(11)? + num(12)? + num(13)? + num(14)?,
        zombie: f.first() == Some(&"Z"),
    })
}

/// This user's processes. Other users' can't be read in full anyway.
fn scan() -> HashMap<u32, Proc> {
    let me = unsafe { libc::geteuid() };
    let mut procs = HashMap::new();
    for entry in fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|p| p.parse::<u32>().ok())
        else {
            continue;
        };
        if !entry.metadata().is_ok_and(|m| m.uid() == me) {
            continue;
        }
        if let Some(p) = fs::read_to_string(entry.path().join("stat"))
            .ok()
            .and_then(|s| parse_stat(&s))
        {
            procs.insert(pid, p);
        }
    }
    procs
}

/// The session markers in a process's environment.
fn read_markers(pid: u32) -> Vec<(String, String)> {
    let env = fs::read(format!("/proc/{pid}/environ")).unwrap_or_default();
    env.split(|b| *b == 0)
        .filter_map(|v| {
            let (k, v) = std::str::from_utf8(v).ok()?.split_once('=')?;
            (MARKERS.contains(&k) && !v.is_empty()).then(|| (k.to_owned(), v.to_owned()))
        })
        .collect()
}

/// A session as seen by `assign`.
struct Card<'a> {
    id: &'a str,
    kind: &'a str,
    roots: &'a [u32],
    /// When its first agent process started, so a nested agent counts as
    /// newer than the one it runs in.
    start: u64,
}

/// Which sessions each process belongs to. A process run by an OpenCode
/// process with several tabs open belongs to every one of them.
fn assign(
    procs: &HashMap<u32, Proc>,
    cards: &[Card],
    markers: &HashMap<(&str, &str), usize>,
    env: &HashMap<Key, Vec<(String, String)>>,
    remembered: &HashMap<Key, Vec<String>>,
) -> HashMap<u32, Vec<usize>> {
    let mut roots: HashMap<u32, Vec<usize>> = HashMap::new();
    for (i, card) in cards.iter().enumerate() {
        for pid in card.roots {
            roots.entry(*pid).or_default().push(i);
        }
    }
    let by_id: HashMap<&str, usize> = cards.iter().enumerate().map(|(i, c)| (c.id, i)).collect();
    let mut owners: HashMap<u32, Vec<usize>> = HashMap::new();
    for pid in procs.keys() {
        // Resolve the chain from the top down, so each parent is known first.
        let mut chain = vec![];
        let mut current = *pid;
        while !owners.contains_key(&current) && chain.len() < 128 {
            let Some(p) = procs.get(&current) else { break };
            chain.push(current);
            if roots.contains_key(&current) || p.parent == current {
                break;
            }
            current = p.parent;
        }
        for pid in chain.into_iter().rev() {
            let p = procs[&pid];
            let owner = if let Some(cards) = roots.get(&pid) {
                cards.clone()
            } else {
                let named: Vec<usize> = env
                    .get(&p.key(pid))
                    .into_iter()
                    .flatten()
                    .filter_map(|(k, v)| markers.get(&(k.as_str(), v.as_str())).copied())
                    .collect();
                let inherited = owners.get(&p.parent).cloned().unwrap_or_default();
                if let Some(&first) = inherited.first() {
                    // A shared Codex app-server runs every thread's commands:
                    // the thread the command names wins over the tree. A
                    // marker from another kind of agent was inherited from
                    // an agent further out, so the tree wins over it.
                    match named
                        .iter()
                        .find(|n| cards[**n].kind == cards[first].kind && !inherited.contains(n))
                    {
                        Some(n) => vec![*n],
                        None => inherited,
                    }
                } else if let Some(n) = named.iter().max_by_key(|n| cards[**n].start) {
                    vec![*n]
                } else {
                    remembered
                        .get(&p.key(pid))
                        .into_iter()
                        .flatten()
                        .filter_map(|id| by_id.get(id.as_str()).copied())
                        .collect()
                }
            };
            owners.insert(pid, owner);
        }
    }
    owners.retain(|_, o| !o.is_empty());
    owners
}

/// CPU ticks each session used between two readings. A process that exited
/// in between has its time added to its parent's reaped-children time, so
/// what it had used by the previous reading is taken off again.
fn cpu_ticks(
    prev: &Reading,
    procs: &HashMap<u32, Proc>,
    owners: &HashMap<u32, Vec<usize>>,
    cards: usize,
) -> Vec<u64> {
    let mut used = vec![0u64; cards];
    let mut reaped = vec![0u64; cards];
    for (pid, p) in procs {
        let before = prev.get(&p.key(*pid)).map_or(0, |(cpu, _)| *cpu);
        for card in owners.get(pid).into_iter().flatten() {
            used[*card] += p.cpu.saturating_sub(before);
        }
    }
    for (key, (cpu, parent)) in prev {
        if procs.get(&key.0).is_some_and(|p| p.start == key.1) {
            continue;
        }
        if procs.get(&parent.0).is_some_and(|p| p.start == parent.1) {
            for card in owners.get(&parent.0).into_iter().flatten() {
                reaped[*card] += cpu;
            }
        }
    }
    used.iter()
        .zip(reaped)
        .map(|(u, r)| u.saturating_sub(r))
        .collect()
}

/// Proportional memory in KiB, or resident memory where that can't be read.
fn memory_kib(pid: u32) -> u64 {
    if let Ok(text) = fs::read_to_string(format!("/proc/{pid}/smaps_rollup")) {
        if let Some(kib) = text.lines().find_map(|l| {
            l.strip_prefix("Pss:")?
                .trim()
                .strip_suffix("kB")?
                .trim()
                .parse()
                .ok()
        }) {
            return kib;
        }
    }
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(1) as u64;
    fs::read_to_string(format!("/proc/{pid}/statm"))
        .ok()
        .and_then(|s| s.split_whitespace().nth(1)?.parse::<u64>().ok())
        .map_or(0, |pages| pages * page / 1024)
}

/// Each process's CPU ticks and parent at one reading.
type Reading = HashMap<Key, (u64, Key)>;

#[derive(Default)]
struct State {
    /// The previous reading and when it was taken.
    last: Option<(Instant, Reading)>,
    env: HashMap<Key, Vec<(String, String)>>,
    remembered: HashMap<Key, Vec<String>>,
    memory: HashMap<Key, (u64, Instant)>,
    results: Option<(Instant, HashMap<String, Res>)>,
}

/// Serial and Wi-Fi connections each gather frames; figures are measured
/// over at least this long and shared.
const WINDOW: Duration = Duration::from_secs(1);
/// The very first figure compares two readings this far apart.
const FIRST_GAP: Duration = Duration::from_millis(200);
/// Reading proportional memory walks page tables, so it's read less often.
const MEMORY_EVERY: Duration = Duration::from_secs(10);

/// Fill in each session's figures.
pub(crate) fn measure(agents: &mut [Agent]) {
    measure_use(agents);
    warn_full_disks(agents);
}

fn measure_use(agents: &mut [Agent]) {
    static STATE: OnceLock<Mutex<State>> = OnceLock::new();
    let mut state = STATE.get_or_init(Default::default).lock().unwrap();
    if let Some((_, results)) = state
        .results
        .as_ref()
        .filter(|(at, _)| at.elapsed() < WINDOW)
    {
        for a in agents.iter_mut() {
            a.res = results.get(&a.id).cloned().map(|mut r| {
                r.d = folder_size(&a.source.dir);
                r
            });
        }
        return;
    }
    if state.last.is_none() {
        let procs = scan();
        state.last = Some((Instant::now(), snapshot(&procs)));
        thread::sleep(FIRST_GAP);
    }
    let procs = scan();
    let now = Instant::now();
    let state = &mut *state;
    state
        .env
        .retain(|k, _| procs.get(&k.0).is_some_and(|p| p.start == k.1));
    for (pid, p) in &procs {
        if !p.zombie {
            state
                .env
                .entry(p.key(*pid))
                .or_insert_with(|| read_markers(*pid));
        }
    }
    let starts: HashMap<u32, u64> = procs.iter().map(|(pid, p)| (*pid, p.start)).collect();
    let cards: Vec<Card> = agents
        .iter()
        .map(|a| Card {
            id: &a.id,
            kind: &a.kind,
            roots: &a.source.roots,
            start: a
                .source
                .roots
                .iter()
                .filter_map(|r| starts.get(r))
                .min()
                .copied()
                .unwrap_or(0),
        })
        .collect();
    let mut markers = HashMap::new();
    for (i, a) in agents.iter().enumerate() {
        for var in a.source.vars {
            for id in &a.source.ids {
                markers.entry((*var, id.as_str())).or_insert(i);
            }
        }
    }
    let owners = assign(&procs, &cards, &markers, &state.env, &state.remembered);
    let (then, prev) = state.last.take().unwrap_or((now, HashMap::new()));
    let ticks = cpu_ticks(&prev, &procs, &owners, cards.len());
    let seconds = now.duration_since(then).as_secs_f64().max(0.001);
    let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as f64;

    state
        .memory
        .retain(|k, _| procs.get(&k.0).is_some_and(|p| p.start == k.1));
    let mut memory = vec![0u64; cards.len()];
    let mut count = vec![0u32; cards.len()];
    for (pid, owner) in &owners {
        let p = procs[pid];
        if p.zombie {
            continue;
        }
        let entry = state
            .memory
            .entry(p.key(*pid))
            .or_insert((0, now - MEMORY_EVERY));
        if entry.1.elapsed() >= MEMORY_EVERY {
            *entry = (memory_kib(*pid), now);
        }
        for card in owner {
            memory[*card] += entry.0;
            count[*card] += 1;
        }
    }
    state.remembered = owners
        .iter()
        .map(|(pid, owner)| {
            (
                procs[pid].key(*pid),
                owner.iter().map(|c| cards[*c].id.to_owned()).collect(),
            )
        })
        .collect();
    state.last = Some((now, snapshot(&procs)));

    let mut results = HashMap::new();
    for (i, a) in agents.iter_mut().enumerate() {
        if a.source.roots.is_empty() {
            continue;
        }
        let res = Res {
            c: (ticks[i] as f64 / hz / seconds * 100.0)
                .round()
                .min(u32::MAX as f64) as u32,
            m: (memory[i] / 1024).min(u32::MAX as u64) as u32,
            d: None,
            n: count[i],
            f: None,
        };
        results.insert(a.id.clone(), res.clone());
        a.res = Some(Res {
            d: folder_size(&a.source.dir),
            ..res
        });
    }
    state.results = Some((now, results));
}

/// A disk counts as nearly full below this percent free.
const DISK_LOW: u8 = 10;

/// Mark the biggest session folder on each nearly full disk.
fn warn_full_disks(agents: &mut [Agent]) {
    crate::system::watch_folders(
        agents
            .iter()
            .map(|a| a.source.dir.clone())
            .filter(|d| d.is_absolute())
            .collect(),
    );
    let mut folders: HashMap<&Path, (u32, u64, u8)> = HashMap::new();
    for a in agents.iter() {
        let Some(mib) = a.res.as_ref().and_then(|r| r.d) else {
            continue;
        };
        if !folders.contains_key(a.source.dir.as_path()) {
            if let Some((fs, free)) = disk_free(&a.source.dir) {
                folders.insert(&a.source.dir, (mib, fs, free));
            }
        }
    }
    let folders: Vec<(PathBuf, u32, u64, u8)> = folders
        .into_iter()
        .map(|(dir, (mib, fs, free))| (dir.to_owned(), mib, fs, free))
        .collect();
    let warned = disk_warnings(&folders);
    for a in agents.iter_mut() {
        if let (Some(res), Some(free)) = (a.res.as_mut(), warned.get(&a.source.dir)) {
            res.f = Some(*free);
        }
    }
}

/// Which folders to warn about, with their disk's percent free: on each disk
/// below `DISK_LOW` free, the biggest folder, or all that tie for it.
fn disk_warnings(folders: &[(PathBuf, u32, u64, u8)]) -> HashMap<PathBuf, u8> {
    let mut biggest: HashMap<u64, u32> = HashMap::new();
    for (_, mib, fs, free) in folders {
        if *free < DISK_LOW {
            let b = biggest.entry(*fs).or_default();
            *b = (*b).max(*mib);
        }
    }
    folders
        .iter()
        .filter(|(_, mib, fs, free)| *free < DISK_LOW && biggest.get(fs) == Some(mib))
        .map(|(dir, _, _, free)| (dir.clone(), *free))
        .collect()
}

/// The filesystem a folder is on, and the percent of it still free to use,
/// as `df` counts it.
fn disk_free(dir: &Path) -> Option<(u64, u8)> {
    let space = disk_space(dir)?;
    Some((
        space.fs,
        (space.free as u128 * 100 / space.usable as u128) as u8,
    ))
}

/// Free and usable bytes on a filesystem, as `df` counts them: usable is
/// what's used plus what's still free to ordinary users.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Space {
    pub(crate) fs: u64,
    pub(crate) free: u64,
    pub(crate) usable: u64,
}
pub(crate) fn disk_space(dir: &Path) -> Option<Space> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(path.as_ptr(), &mut s) } != 0 {
        return None;
    }
    let block = s.f_frsize as u64;
    let usable = (s.f_blocks - s.f_bfree.min(s.f_blocks) + s.f_bavail) as u64 * block;
    (usable > 0).then_some(Space {
        fs: s.f_fsid as u64,
        free: s.f_bavail as u64 * block,
        usable,
    })
}

fn snapshot(procs: &HashMap<u32, Proc>) -> Reading {
    procs
        .iter()
        .map(|(pid, p)| {
            let parent = (p.parent, procs.get(&p.parent).map_or(0, |pp| pp.start));
            (p.key(*pid), (p.cpu, parent))
        })
        .collect()
}

/// Folders are measured again after this long.
const RESCAN: Duration = Duration::from_secs(300);
/// A folder bigger than this, or slower to walk, isn't measured...
const MAX_ENTRIES: u64 = 2_000_000;
const MAX_WALK: Duration = Duration::from_secs(60);
/// ...and isn't tried again for this long.
const RETRY: Duration = Duration::from_secs(3600);
/// A folder no session has asked about for this long is forgotten.
const FORGET: Duration = Duration::from_secs(600);

struct Folder {
    mib: Option<u32>,
    measured: Option<Instant>,
    failed: Option<Instant>,
    wanted: Instant,
}
type Folders = (Mutex<HashMap<PathBuf, Folder>>, Condvar);

/// The folder's size in MiB from the last walk, and a request to keep it
/// measured. Walks run on their own thread, so this never waits for one.
pub(crate) fn folder_size(dir: &Path) -> Option<u32> {
    if !dir.is_absolute() || dir.parent().is_none() {
        return None;
    }
    static FOLDERS: OnceLock<&'static Folders> = OnceLock::new();
    let folders = *FOLDERS.get_or_init(|| {
        let folders: &'static Folders = Box::leak(Box::default());
        thread::spawn(move || walker(folders));
        folders
    });
    let mut map = folders.0.lock().unwrap();
    let folder = map.entry(dir.to_owned()).or_insert_with(|| {
        folders.1.notify_one();
        Folder {
            mib: None,
            measured: None,
            failed: None,
            wanted: Instant::now(),
        }
    });
    folder.wanted = Instant::now();
    folder.mib
}

fn walker(folders: &'static Folders) {
    // Measuring is background work: idle CPU and disk priority.
    unsafe {
        let tid = libc::syscall(libc::SYS_gettid) as libc::id_t;
        libc::setpriority(libc::PRIO_PROCESS, tid, 19);
        const IOPRIO_WHO_PROCESS: libc::c_long = 1;
        const IOPRIO_CLASS_IDLE: libc::c_long = 3;
        libc::syscall(
            libc::SYS_ioprio_set,
            IOPRIO_WHO_PROCESS,
            tid as libc::c_long,
            IOPRIO_CLASS_IDLE << 13,
        );
    }
    let mut map = folders.0.lock().unwrap();
    loop {
        map.retain(|_, f| f.wanted.elapsed() < FORGET);
        let next = map
            .iter()
            .filter(|(_, f)| f.failed.is_none_or(|t| t.elapsed() >= RETRY))
            .filter(|(_, f)| f.measured.is_none_or(|t| t.elapsed() >= RESCAN))
            .min_by_key(|(_, f)| f.measured)
            .map(|(dir, _)| dir.clone());
        let Some(dir) = next else {
            map = folders
                .1
                .wait_timeout(map, Duration::from_secs(5))
                .unwrap()
                .0;
            continue;
        };
        drop(map);
        let size = walk(&dir, MAX_ENTRIES, Instant::now() + MAX_WALK);
        map = folders.0.lock().unwrap();
        if let Some(f) = map.get_mut(&dir) {
            match size {
                Some(bytes) => {
                    f.mib = Some((bytes / (1024 * 1024)).min(u32::MAX as u64) as u32);
                    f.measured = Some(Instant::now());
                    f.failed = None;
                }
                None => {
                    f.mib = None;
                    f.failed = Some(Instant::now());
                }
            }
        }
    }
}

/// Disk space a folder takes, as `du -sx` counts it: allocated blocks, hard
/// links once, without following symlinks or crossing into other
/// filesystems. None if it's not a folder or is too big to walk.
fn walk(root: &Path, max_entries: u64, deadline: Instant) -> Option<u64> {
    let meta = fs::symlink_metadata(root).ok().filter(|m| m.is_dir())?;
    let dev = meta.dev();
    let mut total = meta.blocks() * 512;
    let mut linked = HashSet::new();
    let mut stack = vec![root.to_path_buf()];
    let mut entries = 0u64;
    while let Some(dir) = stack.pop() {
        let Ok(list) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in list.flatten() {
            entries += 1;
            if entries > max_entries || (entries.is_multiple_of(4096) && Instant::now() > deadline)
            {
                return None;
            }
            // DirEntry::metadata doesn't follow symlinks.
            let Ok(m) = entry.metadata() else { continue };
            if m.dev() != dev {
                continue;
            }
            if !m.is_dir() && m.nlink() > 1 && !linked.insert(m.ino()) {
                continue;
            }
            total += m.blocks() * 512;
            if m.is_dir() {
                stack.push(entry.path());
            }
        }
    }
    Some(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proc(parent: u32, start: u64, cpu: u64) -> Proc {
        Proc {
            parent,
            start,
            cpu,
            zombie: false,
        }
    }
    fn card<'a>(id: &'a str, kind: &'a str, roots: &'a [u32], start: u64) -> Card<'a> {
        Card {
            id,
            kind,
            roots,
            start,
        }
    }
    fn env(pid: u32, start: u64, k: &str, v: &str) -> (Key, Vec<(String, String)>) {
        ((pid, start), vec![(k.into(), v.into())])
    }

    #[test]
    fn reads_process_stat() {
        let stat = "123 (my (odd) name) S 45 123 123 0 -1 4194304 1 2 3 4 10 20 30 40 20 0 1 0 5555 1000 50";
        assert_eq!(parse_stat(stat), Some(proc(45, 5555, 100)));
        let zombie = "9 (sh) Z 1 9 9 0 -1 0 0 0 0 0 1 1 0 0 20 0 1 0 77 0 0";
        assert!(parse_stat(zombie).unwrap().zombie);
        assert_eq!(parse_stat("9 (sh) S 1"), None);
    }

    #[test]
    fn sessions_own_their_tree_but_not_a_nested_agent() {
        // 1 init; 10 claude; 11 bash under it; 12 codex started from that
        // bash; 13 a command codex runs; 20 an unrelated shell.
        let procs = HashMap::from([
            (1, proc(0, 1, 0)),
            (10, proc(1, 100, 0)),
            (11, proc(10, 110, 0)),
            (12, proc(11, 120, 0)),
            (13, proc(12, 130, 0)),
            (20, proc(1, 200, 0)),
        ]);
        let cards = [
            card("claude:10", "claude", &[10], 100),
            card("codex:12", "codex", &[12], 120),
        ];
        let markers = HashMap::from([(("CLAUDE_PID", "10"), 0), (("CODEX_THREAD_ID", "t"), 1)]);
        // Codex's command still carries the outer CLAUDE_PID.
        let env = HashMap::from([env(13, 130, "CLAUDE_PID", "10")]);
        let owners = assign(&procs, &cards, &markers, &env, &HashMap::new());
        assert_eq!(owners[&10], vec![0]);
        assert_eq!(owners[&11], vec![0]);
        assert_eq!(owners[&12], vec![1]);
        assert_eq!(owners[&13], vec![1]);
        assert!(!owners.contains_key(&20) && !owners.contains_key(&1));
    }

    #[test]
    fn detached_processes_are_placed_by_marker_or_memory() {
        // 30 and 31 were reparented to init; 32 is 31's child.
        let procs = HashMap::from([
            (1, proc(0, 1, 0)),
            (10, proc(1, 100, 0)),
            (12, proc(1, 120, 0)),
            (30, proc(1, 300, 0)),
            (31, proc(1, 310, 0)),
            (32, proc(31, 320, 0)),
            (33, proc(1, 330, 0)),
        ]);
        let cards = [
            card("claude:10", "claude", &[10], 100),
            card("codex:12", "codex", &[12], 120),
        ];
        let markers = HashMap::from([(("CLAUDE_PID", "10"), 0), (("CODEX_THREAD_ID", "t"), 1)]);
        // 30 carries both markers: Codex started inside Claude set its own.
        let env = HashMap::from([(
            (30, 300),
            vec![
                ("CLAUDE_PID".into(), "10".into()),
                ("CODEX_THREAD_ID".into(), "t".into()),
            ],
        )]);
        let remembered = HashMap::from([
            ((31, 310), vec!["claude:10".to_string()]),
            // Same PID, but a different process from the one remembered.
            ((33, 1), vec!["claude:10".to_string()]),
        ]);
        let owners = assign(&procs, &cards, &markers, &env, &remembered);
        assert_eq!(owners[&30], vec![1]);
        assert_eq!(owners[&31], vec![0]);
        assert_eq!(owners[&32], vec![0]);
        assert!(!owners.contains_key(&33));
    }

    #[test]
    fn a_shared_codex_server_gives_each_thread_its_commands() {
        // Two Codex terminals; the app-server 40 runs under the first.
        let procs = HashMap::from([
            (1, proc(0, 1, 0)),
            (10, proc(1, 100, 0)),
            (11, proc(1, 110, 0)),
            (40, proc(10, 400, 0)),
            (41, proc(40, 410, 0)),
            (42, proc(40, 420, 0)),
            (43, proc(42, 430, 0)),
        ]);
        let cards = [
            card("codex:10", "codex", &[10], 100),
            card("codex:11", "codex", &[11], 110),
        ];
        let markers = HashMap::from([(("CODEX_THREAD_ID", "a"), 0), (("CODEX_THREAD_ID", "b"), 1)]);
        let env = HashMap::from([
            env(41, 410, "CODEX_THREAD_ID", "a"),
            env(42, 420, "CODEX_THREAD_ID", "b"),
            env(43, 430, "CODEX_THREAD_ID", "b"),
        ]);
        let owners = assign(&procs, &cards, &markers, &env, &HashMap::new());
        assert_eq!(owners[&40], vec![0]);
        assert_eq!(owners[&41], vec![0]);
        assert_eq!(owners[&42], vec![1]);
        assert_eq!(owners[&43], vec![1]);
    }

    #[test]
    fn opencode_tabs_share_their_process_and_split_their_commands() {
        let procs = HashMap::from([
            (1, proc(0, 1, 0)),
            (10, proc(1, 100, 0)),
            (50, proc(1, 500, 0)),
            (51, proc(50, 510, 0)),
            (52, proc(50, 520, 0)),
        ]);
        let cards = [
            card("opencode:a", "opencode", &[10], 100),
            card("opencode:b", "opencode", &[10], 100),
        ];
        let markers = HashMap::from([
            (("OPENCODE_SESSION_ID", "a"), 0),
            (("OPENCODE_SESSION_ID", "b"), 1),
        ]);
        // 50 is the pty daemon, which runs every tab's shells.
        let env = HashMap::from([
            env(51, 510, "OPENCODE_SESSION_ID", "a"),
            env(52, 520, "OPENCODE_SESSION_ID", "b"),
        ]);
        let owners = assign(&procs, &cards, &markers, &env, &HashMap::new());
        assert_eq!(owners[&10], vec![0, 1]);
        assert_eq!(owners[&51], vec![0]);
        assert_eq!(owners[&52], vec![1]);
        assert!(!owners.contains_key(&50));
    }

    #[test]
    fn cpu_counts_reaped_children_once() {
        let owners = HashMap::from([(10, vec![0]), (11, vec![0]), (12, vec![0])]);
        let prev = HashMap::from([((10, 100), (50, (1, 1))), ((11, 110), (20, (10, 100)))]);
        // 11 ran 10 more ticks, exited and was reaped by 10, which also used
        // 5 itself; 12 is new and used 7.
        let procs = HashMap::from([(10, proc(1, 100, 50 + 5 + 30)), (12, proc(10, 120, 7))]);
        assert_eq!(cpu_ticks(&prev, &procs, &owners, 1), vec![5 + 10 + 7]);
        // A reused PID is a new process, not a continuation.
        let procs = HashMap::from([(10, proc(1, 100, 50)), (11, proc(10, 999, 3))]);
        let prev = HashMap::from([((10, 100), (50, (1, 1)))]);
        assert_eq!(cpu_ticks(&prev, &procs, &owners, 1), vec![3]);
    }

    #[test]
    fn folders_are_measured_like_du() {
        let root = std::env::temp_dir().join(format!("agentlight-walk-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::write(root.join("sub/a"), vec![1u8; 64 * 1024]).unwrap();
        let alone = walk(&root, 100, Instant::now() + MAX_WALK).unwrap();
        // A hard link doesn't take space again, and a symlink isn't followed.
        fs::hard_link(root.join("sub/a"), root.join("b")).unwrap();
        std::os::unix::fs::symlink("/usr", root.join("usr")).unwrap();
        let linked = walk(&root, 100, Instant::now() + MAX_WALK).unwrap();
        assert!(alone >= 64 * 1024);
        assert!(linked - alone < 16 * 1024, "{alone} -> {linked}");
        assert_eq!(walk(&root, 2, Instant::now() + MAX_WALK), None);
        assert_eq!(walk(&root.join("b"), 100, Instant::now() + MAX_WALK), None);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_biggest_folder_on_a_nearly_full_disk_is_flagged() {
        let f = |dir: &str, mib, fs, free| (PathBuf::from(dir), mib, fs, free);
        let warned = disk_warnings(&[
            // Disk 1 is nearly full: b is the biggest, c ties with it.
            f("/a", 100, 1, 4),
            f("/b", 900, 1, 4),
            f("/c", 900, 1, 4),
            // Disk 2 has room, however big its folder.
            f("/d", 5000, 2, 10),
            // Disk 3 is judged on its own.
            f("/e", 10, 3, 9),
        ]);
        let mut dirs: Vec<_> = warned
            .iter()
            .map(|(d, free)| (d.to_str().unwrap(), *free))
            .collect();
        dirs.sort();
        assert_eq!(dirs, vec![("/b", 4), ("/c", 4), ("/e", 9)]);
        assert!(disk_warnings(&[]).is_empty());
        // This disk is real; its figures just have to make sense.
        let (_, free) = disk_free(Path::new("/")).unwrap();
        assert!(free <= 100);
        let res = Res {
            c: 1,
            m: 2,
            d: None,
            n: 3,
            f: None,
        };
        assert_eq!(
            serde_json::to_string(&res).unwrap(),
            r#"{"c":1,"m":2,"n":3}"#
        );
    }

    #[test]
    fn measures_this_process() {
        let me = std::process::id();
        let mut agents = vec![crate::tests::bare_agent("self")];
        agents[0].source = Source::new(vec![me], CLAUDE, [me.to_string()], "");
        measure(&mut agents);
        let res = agents[0].res.as_ref().expect("figures");
        assert!(res.n >= 1 && res.m > 0);
    }
}
