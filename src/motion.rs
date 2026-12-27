//! Pet motion runs on a separate clock so input never delays the audio poll.
use std::time::{Duration, Instant};

pub const TRANSITION_MS: u32 = 25;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Eyes {
    #[default]
    Open,
    Half,
    Closed,
    Happy,
}

#[derive(Clone, Copy)]
enum Reaction {
    Tap(Instant),
    Success(Instant),
}

// A short press, a smaller rebound, then rest. The badge never moves.
fn rebound(ms: u64) -> f32 {
    let (start, end, from, to) = match ms {
        0..65 => (0, 65, 0., -6.),
        65..165 => (65, 165, -6., 2.),
        165..280 => (165, 280, 2., 0.),
        _ => return 0.,
    };
    let t = (ms - start) as f32 / (end - start) as f32;
    from + (to - from) * t * t * (3. - 2. * t)
}

pub const POPUP_MS: u64 = 180;

/// Distance toward the pet in logical pixels, and whole-window opacity.
pub fn popup_frame(ms: u64) -> (f32, u8) {
    let t = (ms.min(POPUP_MS) as f32) / (POPUP_MS as f32);
    let remaining = (1. - t).powi(3);
    (
        14. * remaining,
        (48. + 207. * (1. - remaining)).round() as u8,
    )
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pose {
    pub eyes: Eyes,
    pub lift: f32,
    pub tilt: f32,
    pub sparkle: f32,
}

pub struct Motion {
    start: Instant,
    last: Instant,
    enabled: bool,
    pub hovered: bool,
    attention: f32,
    tilt: f32,
    target: f32,
    reaction: Option<Reaction>,
    pub pose: Pose,
}

fn blink(ms: u64) -> (Eyes, u32) {
    // Vary the spacing. Schedule the next eyelid frame even on slow idle ticks.
    let t = ms % 15700;
    let next = [3250, 8110, 11800, 15520, 18950]
        .into_iter()
        .find(|&end| end > t)
        .unwrap();
    let remaining = (next - t) as u32;
    match remaining {
        1..=50 => (Eyes::Half, remaining),
        51..=135 => (Eyes::Closed, remaining - 50),
        136..=180 => (Eyes::Half, remaining - 135),
        _ => (Eyes::Open, remaining - 180),
    }
}
fn ease(current: f32, target: f32, seconds: f32, time: f32) -> f32 {
    let delta = (current - target) * (-seconds / time).exp();
    if delta.abs() < 0.012 {
        target
    } else {
        target + delta
    }
}

impl Motion {
    pub fn new(enabled: bool) -> Self {
        let start = Instant::now();
        Self {
            start,
            last: start,
            enabled,
            hovered: false,
            attention: 0.,
            tilt: 0.,
            target: 0.,
            reaction: None,
            pose: Pose::default(),
        }
    }
    pub fn drag(&mut self, distance: f32) {
        // Limit the angle even if the pointer jumps across monitors.
        self.target = (distance / 10.).clamp(-6., 6.);
    }
    pub fn tap(&mut self, now: Instant) {
        self.reaction = self.enabled.then_some(Reaction::Tap(now));
    }
    pub fn result(&mut self, now: Instant, success: bool) {
        self.reaction = (self.enabled && success).then_some(Reaction::Success(now));
    }
    pub fn enabled(&self) -> bool {
        self.enabled
    }
    pub fn sample(&mut self, now: Instant, idle: bool, dragging: bool) -> u32 {
        let dt = now
            .duration_since(self.last)
            .min(Duration::from_millis(45))
            .as_secs_f32();
        self.last = now;
        if !self.enabled {
            self.pose = Pose::default();
            return 0;
        }
        let t = now.duration_since(self.start);
        let ms = t.as_millis() as u64;
        let attention = if idle && self.hovered && !dragging {
            1.
        } else {
            0.
        };
        if !dragging {
            self.target = 0.;
        }
        self.tilt = ease(
            self.tilt,
            self.target,
            dt,
            if dragging { 0.05 } else { 0.072 },
        );
        self.attention = if idle {
            ease(self.attention, attention, dt, 0.055)
        } else {
            0.
        };
        let (eyes, next) = if idle && !dragging {
            blink(ms)
        } else {
            (Eyes::Open, 0)
        };
        let breath = if idle && !dragging {
            1. - (std::f32::consts::TAU * (ms % 4200) as f32 / 4200.).cos()
        } else {
            0.
        };
        let sparkle = self.attention
            * (0.9 + 0.1 * (std::f32::consts::TAU * (ms % 1600) as f32 / 1600.).sin());
        self.pose = Pose {
            eyes,
            lift: ((breath + 2. * self.attention) * 4.).round() / 4.,
            tilt: (self.tilt * 10.).round() / 10.,
            sparkle: (sparkle * 20.).round() / 20.,
        };
        let moving = self.tilt != self.target || self.attention != attention;
        let interval = match (moving, next) {
            (true, 0) => TRANSITION_MS,
            (true, n) => n.min(TRANSITION_MS),
            (false, n) => n.min(100),
        };
        if idle || dragging {
            self.reaction = None;
        }
        let delay = match self.reaction {
            Some(Reaction::Tap(start)) => {
                let ms = now.duration_since(start).as_millis() as u64;
                self.pose.lift = rebound(ms);
                if ms < 280 { 16 } else { 0 }
            }
            Some(Reaction::Success(start)) => {
                let ms = now.duration_since(start).as_millis() as u64;
                if ms < 1300 {
                    self.pose.eyes = Eyes::Happy;
                    if ms < 500 {
                        self.pose.sparkle = (std::f32::consts::PI * ms as f32 / 500.).sin();
                        TRANSITION_MS
                    } else {
                        // Keep the smile without repainting during the hold.
                        (1300 - ms) as u32
                    }
                } else {
                    0
                }
            }
            None => return interval,
        };
        if delay == 0 {
            self.reaction = None;
            interval
        } else if interval == 0 {
            delay
        } else {
            interval.min(delay)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tap_compresses_rebounds_and_stops() {
        let mut m = Motion::new(true);
        let start = m.start;
        m.tap(start);
        for (ms, lift) in [(0, 0.), (65, -6.), (165, 2.), (280, 0.)] {
            let delay = m.sample(start + Duration::from_millis(ms), false, false);
            assert_eq!(m.pose.lift, lift);
            assert_eq!(delay > 0, ms < 280);
        }
        for ms in 0..400 {
            assert!((-6.0..=2.0).contains(&rebound(ms)));
        }
    }

    #[test]
    fn success_expires_and_never_leaks_into_errors_or_new_jobs() {
        let mut m = Motion::new(true);
        let start = m.start;
        m.result(start, true);
        let at = |ms| start + Duration::from_millis(ms);
        m.sample(at(250), false, false);
        assert_eq!(m.pose.eyes, Eyes::Happy);
        assert_eq!(m.pose.sparkle, 1.);
        assert_eq!(m.sample(at(500), false, false), 800);
        assert_eq!(m.pose.sparkle, 0.);
        assert_eq!(m.sample(at(1300), false, false), 0);
        assert_eq!(m.pose, Pose::default());
        m.result(at(1400), true);
        m.tap(at(1430));
        m.sample(at(1490), false, false);
        assert_eq!(m.pose.eyes, Eyes::Open);
        m.result(at(1500), false);
        assert_eq!(m.sample(at(1510), false, false), 0);
        assert_eq!(m.pose, Pose::default());
    }

    #[test]
    fn popup_moves_monotonically_to_its_anchor() {
        let mut last = popup_frame(0);
        assert_eq!(last, (14., 48));
        for ms in 1..=POPUP_MS + 10 {
            let frame = popup_frame(ms);
            assert!(frame.0 <= last.0 && frame.0 >= 0. && frame.1 >= last.1);
            last = frame;
        }
        assert_eq!(last, (0., 255));
    }

    #[test]
    fn blink_visits_each_frame_even_at_idle_rate() {
        let mut ms = 0;
        let mut changes = Vec::new();
        while ms < 15700 {
            let (eyes, next) = blink(ms);
            assert!(next > 0);
            if changes.last() != Some(&eyes) {
                changes.push(eyes)
            }
            ms += next.min(100) as u64;
        }
        let mut sequence = vec![Eyes::Open];
        for _ in 0..4 {
            sequence.extend([Eyes::Half, Eyes::Closed, Eyes::Half, Eyes::Open]);
        }
        assert_eq!(changes, sequence);
        assert_eq!(blink(15700), blink(0));
    }

    #[test]
    fn breathing_and_hover_pause_for_a_job_or_result() {
        let mut m = Motion::new(true);
        let at = move |ms| m.start + Duration::from_millis(ms);
        assert_eq!(m.sample(at(0), true, false), 100);
        assert_eq!(m.pose, Pose::default());
        m.sample(at(2100), true, false);
        assert_eq!(m.pose.lift, 2.);
        m.hovered = true;
        for t in (2125..2450).step_by(25) {
            m.sample(at(t), true, false);
        }
        assert!(m.pose.lift > 3. && m.pose.sparkle > 0.7);
        assert_eq!(m.sample(at(3140), false, false), 0);
        assert_eq!(m.pose, Pose::default());
        m.hovered = false;
        m.sample(at(4200), true, false);
        assert_eq!(m.pose, Pose::default());
    }

    #[test]
    fn tilt_is_bounded_and_settles_after_release() {
        for direction in [-1., 1.] {
            let mut m = Motion::new(true);
            m.drag(direction * 400.);
            for i in 1..20 {
                m.sample(m.start + Duration::from_millis(i * 25), true, true);
                assert!(m.pose.tilt * direction > 0. && m.pose.tilt.abs() <= 6.);
                assert_eq!(m.pose.eyes, Eyes::Open);
            }
            assert_eq!(m.pose.tilt, 6. * direction);
            let mut interval = 0;
            for i in 20..45 {
                interval = m.sample(m.start + Duration::from_millis(i * 25), false, false);
            }
            assert_eq!(m.pose, Pose::default());
            assert_eq!(interval, 0);
        }
    }

    #[test]
    fn reduced_motion_stays_still_and_needs_no_timer() {
        let mut m = Motion::new(false);
        assert!(!m.enabled());
        m.tap(m.start);
        assert_eq!(
            m.sample(m.start + Duration::from_millis(65), false, false),
            0
        );
        assert_eq!(m.pose, Pose::default());
        m.result(m.start + Duration::from_millis(100), true);
        assert_eq!(
            m.sample(m.start + Duration::from_millis(350), false, false),
            0
        );
        assert_eq!(m.pose, Pose::default());
        m.hovered = true;
        m.drag(80.);
        for (idle, dragging) in [(true, false), (false, false), (true, true)] {
            assert_eq!(
                m.sample(m.start + Duration::from_millis(3140), idle, dragging),
                0
            );
            assert_eq!(m.pose, Pose::default());
        }
    }
}
