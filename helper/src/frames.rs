//! Session frames gathered on a background thread. Under heavy load a pass can
//! take seconds, and the display counts 6 s without a frame as a lost
//! connection, so the senders resend the latest frame on time instead.
use crate::{collect, state, State};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Condvar, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

/// How often a frame is gathered and sent.
pub(crate) const PERIOD: Duration = Duration::from_secs(2);
/// The longest a frame is resent. After that the display is left to show the
/// connection as lost, because the data really is stale.
const RESEND_LIMIT: Duration = Duration::from_secs(30);
/// Steps that take this long are logged.
pub(crate) const SLOW: Duration = Duration::from_secs(3);

#[derive(Default)]
struct Shared {
    latest: Mutex<Option<(Instant, State)>>,
    ready: Condvar,
    stop: AtomicBool,
}

/// Gathers frames for one connection until dropped.
pub(crate) struct Collector {
    shared: Arc<Shared>,
}

impl Collector {
    pub(crate) fn start(demo: bool) -> Self {
        let shared = Arc::new(Shared::default());
        let worker = shared.clone();
        thread::spawn(move || {
            while !worker.stop.load(Ordering::Relaxed) {
                let started = Instant::now();
                let frame = state(collect(demo));
                let took = started.elapsed();
                if took >= SLOW {
                    note(&format!(
                        "Gathering session status took {:.1} s",
                        took.as_secs_f32()
                    ));
                }
                *worker.latest.lock().unwrap() = Some((Instant::now(), frame));
                worker.ready.notify_all();
                let next = started + PERIOD;
                while !worker.stop.load(Ordering::Relaxed) && Instant::now() < next {
                    thread::sleep(Duration::from_millis(100));
                }
            }
        });
        Collector { shared }
    }
    /// The latest frame, brought up to date, waiting up to `wait` for the
    /// first one. None if there is none yet or it's too old to resend.
    pub(crate) fn latest(&self, wait: Duration) -> Option<State> {
        let guard = self.shared.latest.lock().unwrap();
        let (guard, _) = self
            .shared
            .ready
            .wait_timeout_while(guard, wait, |latest| latest.is_none())
            .unwrap();
        let (at, frame) = guard.as_ref()?;
        let age = at.elapsed();
        let mut frame = (age <= RESEND_LIMIT).then(|| aged(frame.clone(), age.as_secs()))?;
        drop(guard);
        // Gathering sessions can lag on a busy computer, which is exactly when
        // its CPU figures matter, so those are always read fresh.
        frame.sys = crate::system::sample();
        Some(frame)
    }
}
impl Drop for Collector {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
    }
}

/// A resent frame keeps the display's clock and ages current.
fn aged(mut frame: State, by: u64) -> State {
    frame.now += by;
    for agent in &mut frame.agents {
        agent.age += by;
        for child in &mut agent.children {
            child.age += by;
        }
    }
    frame
}

/// Print a line to the log with the local time.
pub(crate) fn note(message: &str) {
    let t = crate::now() as libc::time_t;
    let mut local: libc::tm = unsafe { std::mem::zeroed() };
    let ok = unsafe { !libc::localtime_r(&t, &mut local).is_null() };
    if ok {
        eprintln!(
            "{:02}:{:02}:{:02} {message}",
            local.tm_hour, local.tm_min, local.tm_sec
        );
    } else {
        eprintln!("{message}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resent_frames_keep_clock_and_ages_current() {
        let fresh = state(collect(true));
        let frame = aged(fresh.clone(), 5);
        assert_eq!(frame.now, fresh.now + 5);
        for (old, new) in frame.agents.iter().zip(&fresh.agents) {
            assert_eq!(old.age, new.age + 5);
            for (a, b) in old.children.iter().zip(&new.children) {
                assert_eq!(a.age, b.age + 5);
            }
        }
    }
    #[test]
    fn the_collector_hands_out_frames_and_stops_when_dropped() {
        let collector = Collector::start(true);
        let frame = collector.latest(Duration::from_secs(5)).expect("a frame");
        assert!(!frame.agents.is_empty());
        let shared = collector.shared.clone();
        drop(collector);
        assert!(shared.stop.load(Ordering::Relaxed));
        // A frame too old to resend isn't handed out.
        let old = Collector {
            shared: Arc::new(Shared::default()),
        };
        *old.shared.latest.lock().unwrap() = Some((
            Instant::now() - RESEND_LIMIT - Duration::from_secs(1),
            state(collect(true)),
        ));
        assert!(old.latest(Duration::ZERO).is_none());
    }
}
