//! Processor use, memory and frames, printed each second and summed up at the end.

use std::time::{Duration, Instant};

use runout_desktop::metrics::Usage;
use runout_desktop::session::Session;

const EVERY: Duration = Duration::from_secs(1);
/// Starting costs far more than running, so the summary leaves it out.
const START_UP: Duration = Duration::from_secs(4);

#[derive(Clone, Copy)]
struct Sample {
    at: Instant,
    usage: Usage,
    frames: u64,
}

pub struct Stats {
    started: Instant,
    last: Sample,
    /// The first sample after starting up.
    settled: Option<Sample>,
    /// Frames of renderers that have been replaced since, so that a rebuild does not hide them.
    earlier_frames: u64,
    live_frames: u64,
    most_private: usize,
}

impl Stats {
    pub fn new() -> Self {
        let now = Instant::now();
        Self {
            started: now,
            last: Sample {
                at: now,
                usage: Usage::now(),
                frames: 0,
            },
            settled: None,
            earlier_frames: 0,
            live_frames: 0,
            most_private: 0,
        }
    }

    fn sample(&mut self, session: Option<&Session>) -> Sample {
        let controls = session.into_iter().flat_map(Session::controls);
        let live = controls.map(|control| control.frames()).sum();
        if live < self.live_frames {
            self.earlier_frames += self.live_frames;
        }
        self.live_frames = live;
        let usage = Usage::now();
        self.most_private = self.most_private.max(usage.private_bytes);
        Sample {
            at: Instant::now(),
            usage,
            frames: self.earlier_frames + live,
        }
    }

    /// Call often; prints once a second.
    pub fn tick(&mut self, session: Option<&Session>) {
        // The caller wakes about once a second itself, so a little early is on time.
        if self.last.at.elapsed() + Duration::from_millis(20) < EVERY {
            return;
        }
        let sample = self.sample(session);
        println!("{}", describe(&self.last, &sample));
        self.last = sample;
        if self.settled.is_none() && self.started.elapsed() >= START_UP {
            self.settled = Some(sample);
        }
    }

    pub fn finish(&mut self, session: Option<&Session>) {
        let sample = self.sample(session);
        if let Some(settled) = &self.settled {
            println!(
                "steady for {:.1} s: {}, at most {} MB private, {} rebuilds",
                (sample.at - settled.at).as_secs_f64(),
                describe(settled, &sample),
                self.most_private / 1_000_000,
                session.map_or(0, |session| session.rebuilds)
            );
        }
    }
}

fn describe(from: &Sample, to: &Sample) -> String {
    let frames = to.frames - from.frames;
    let seconds = (to.at - from.at).as_secs_f64().max(1e-6);
    format!(
        "cpu {:.2}%, {} MB private, {} MB working set, {frames} frames ({:.1} a second)",
        to.usage.cpu_percent_since(&from.usage),
        to.usage.private_bytes / 1_000_000,
        to.usage.working_set / 1_000_000,
        frames as f64 / seconds
    )
}
