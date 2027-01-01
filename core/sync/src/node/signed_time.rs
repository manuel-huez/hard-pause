//! Asks the time servers for samples and stamps, on their own threads.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use hard_pause_engine::replica::{Replica, StampTarget};
use hard_pause_engine::{ClockReading, State};

use super::{Inner, Shared};

const SAMPLE_INTERVAL: Duration = Duration::from_secs(15 * 60);
/// The shortest time between two requests to the time servers.
const SAMPLE_RETRY: Duration = Duration::from_secs(30);
/// Between two calls, a larger jump of the wall clock means sleep or a changed clock.
const CLOCK_JUMP_SECONDS: f64 = 30.0;

impl Shared {
    pub(super) fn ask_for_time(
        self: &Arc<Self>,
        inner: &mut Inner,
        state: &State,
        reading: &ClockReading,
        other_wait: bool,
    ) {
        let now = Instant::now();
        let waiting = other_wait || state.has_active_blocks();
        self.ask_for_sample(inner, reading, now, waiting);
        self.ask_for_stamps(inner, state, now);
    }

    /// Samples signed time while something waits: at once after sleep, a changed clock or
    /// the start of a wait, and then every 15 minutes.
    fn ask_for_sample(
        self: &Arc<Self>,
        inner: &mut Inner,
        reading: &ClockReading,
        now: Instant,
        waiting: bool,
    ) {
        let wall = reading.wall_time.unix_seconds();
        let work = &mut inner.time;
        let jumped = work.last_call.is_some_and(|(last_wall, last)| {
            (wall - last_wall - (now - last).as_secs_f64()).abs() > CLOCK_JUMP_SECONDS
        });
        work.last_call = Some((wall, now));
        if jumped || (waiting && !work.was_waiting) {
            work.last_success = None;
        }
        work.was_waiting = waiting;
        let due = waiting
            && (inner.needs_signed_time
                || work
                    .last_success
                    .is_none_or(|last| now - last >= SAMPLE_INTERVAL));
        if !due || work.sampling || !may_ask(work.last_attempt, now) {
            return;
        }
        work.sampling = true;
        work.last_attempt = Some(now);
        let (shared, sent) = (self.clone(), reading.clone());
        std::thread::spawn(move || {
            let sample = shared.time.sample(sent);
            let work = &mut shared.change().time;
            work.sampling = false;
            if sample.is_some() {
                work.last_success = Some(Instant::now());
                work.sample = sample;
            }
        });
    }

    /// Only another device needs a stamp, and the one that has it shares it.
    fn ask_for_stamps(self: &Arc<Self>, inner: &mut Inner, state: &State, now: Instant) {
        let work = &mut inner.time;
        if inner.peers.is_empty() || !work.stamping.is_empty() {
            return;
        }
        let shared_stamps: HashSet<StampTarget> =
            inner.replicas.values().flat_map(stamped).collect();
        let targets: Vec<StampTarget> = state
            .missing_stamps()
            .into_iter()
            .filter(|target| !shared_stamps.contains(target))
            .collect();
        // A new request is stamped at once; a failed attempt waits.
        if targets.is_empty() || !may_ask(work.last_stamp_attempt, now) {
            return;
        }
        work.last_stamp_attempt = Some(now);
        work.stamping = targets.iter().copied().collect();
        let shared = self.clone();
        std::thread::spawn(move || {
            for target in targets {
                let stamp = shared.time.stamp(&target.nonce());
                let work = &mut shared.change().time;
                if let Some(stamp) = stamp {
                    work.stamps.push((target, stamp));
                    work.last_stamp_attempt = None;
                }
                work.stamping.remove(&target);
            }
        });
    }
}

fn may_ask(last: Option<Instant>, now: Instant) -> bool {
    last.is_none_or(|last| now - last >= SAMPLE_RETRY)
}

fn stamped(replica: &Replica) -> Vec<StampTarget> {
    let mut targets = Vec::new();
    for block in &replica.blocks {
        let Some(activation) = &block.activation else {
            continue;
        };
        let target = |request| StampTarget {
            block: block.id,
            activation: activation.id,
            request,
        };
        if activation.stamp.is_some() {
            targets.push(target(None));
        }
        if let Some(request) = &activation.request {
            if request.stamp.is_some() {
                targets.push(target(Some(request.id)));
            }
        }
    }
    targets
}
