//! Keep the full window in the monitor work area. Only the visible part of
//! its layered bitmap changes, so hidden pixels let clicks pass through.
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{POINT, RECT};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Left,
    Right,
    Top,
    Bottom,
}

impl Edge {
    pub fn nearest(r: RECT, area: RECT, margin: i32) -> Option<Self> {
        [
            (r.left - area.left, Self::Left),
            (area.right - r.right, Self::Right),
            (r.top - area.top, Self::Top),
            (area.bottom - r.bottom, Self::Bottom),
        ]
        .into_iter()
        .filter(|(d, _)| *d <= margin)
        .min_by_key(|(d, _)| *d)
        .map(|(_, edge)| edge)
    }

    pub fn align(self, r: RECT, area: RECT, w: i32, h: i32) -> POINT {
        let mut p = POINT {
            x: r.left,
            y: r.top,
        };
        match self {
            Self::Left => p.x = area.left,
            Self::Right => p.x = area.right - w,
            Self::Top => p.y = area.top,
            Self::Bottom => p.y = area.bottom - h,
        }
        p.x = p.x.clamp(area.left, (area.right - w).max(area.left));
        p.y = p.y.clamp(area.top, (area.bottom - h).max(area.top));
        p
    }
}

const WAIT: Duration = Duration::from_millis(850);
const FRAME: u32 = 16;
#[derive(Default)]
pub struct Dock {
    pub edge: Option<Edge>,
    pub amount: f32,
    hide_at: Option<Instant>,
    last: Option<Instant>,
    // Windows can emit mouse moves as the bitmap changes under a still pointer.
    stationary: Option<POINT>,
}

impl Dock {
    pub fn park(&mut self, edge: Option<Edge>, now: Instant, pointer: POINT) {
        *self = Self {
            edge,
            ..Self::default()
        };
        self.leave(now, pointer);
    }
    pub fn leave(&mut self, now: Instant, pointer: POINT) {
        if self.edge.is_some() && self.hide_at.is_none() {
            self.hide_at = Some(now + WAIT);
            self.stationary = Some(pointer);
        }
    }
    pub fn hover(&mut self, pointer: POINT) -> bool {
        if self.hide_at.is_none()
            || self
                .stationary
                .is_some_and(|p| (pointer.x - p.x).abs() + (pointer.y - p.y).abs() < 2)
        {
            return false;
        }
        self.hide_at = None;
        self.stationary = None;
        self.last = None;
        true
    }
    pub fn sample(&mut self, now: Instant, idle: bool, animated: bool) -> u32 {
        if self.edge.is_none() || !idle {
            self.amount = 0.;
            self.last = None;
            self.hide_at = None;
            return 0;
        }
        let hiding = self.hide_at.is_some_and(|when| now >= when);
        let target = if hiding { 1. } else { 0. };
        if self.amount != target {
            let dt = self
                .last
                .map_or(0., |t| now.duration_since(t).as_secs_f32());
            self.last = Some(now);
            self.amount = if !animated {
                target
            } else if hiding {
                (self.amount + dt / 0.22).min(1.)
            } else {
                (self.amount - dt / 0.16).max(0.)
            };
            if self.amount != target {
                return FRAME;
            }
        }
        self.last = None;
        if let Some(deadline) = self.hide_at
            && now < deadline
        {
            return (deadline - now).as_millis().max(1) as u32;
        }
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Edge::*;

    #[test]
    fn snap_chooses_only_the_nearest_work_area_edge() {
        let area = RECT {
            left: -1920,
            top: 32,
            right: 0,
            bottom: 1040,
        };
        for (x, y, side) in [
            (-1907, 500, Some(Left)),
            (-196, 500, Some(Right)),
            (-840, 46, Some(Top)),
            (-840, 860, Some(Bottom)),
            (-1910, 33, Some(Top)),
            (-1920, 32, Some(Left)),
            (-1899, 47, None),
        ] {
            let r = RECT {
                left: x,
                top: y,
                right: x + 184,
                bottom: y + 179,
            };
            assert_eq!(Edge::nearest(r, area, 14), side);
            if let Some(edge) = side {
                let p = edge.align(r, area, 221, 215);
                assert!(p.x >= area.left && p.x + 221 <= area.right);
                assert!(p.y >= area.top && p.y + 215 <= area.bottom);
                assert!(match edge {
                    Left => p.x == area.left,
                    Right => p.x + 221 == area.right,
                    Top => p.y == area.top,
                    Bottom => p.y + 215 == area.bottom,
                });
            }
        }
    }

    #[test]
    fn the_pointer_can_reveal_and_reverse_an_incomplete_slide() {
        let mut d = Dock::default();
        let now = Instant::now();
        let at = |ms| now + Duration::from_millis(ms);
        d.park(Some(Left), now, POINT::default());
        assert_eq!(d.sample(now, true, true), 850);
        assert_eq!(d.sample(at(850), true, true), FRAME);
        d.sample(at(960), true, true);
        assert!((d.amount - 0.5).abs() < 0.01);
        assert!(!d.hover(POINT::default()));
        assert!(d.hover(POINT { x: 4, y: 0 }));
        d.sample(at(965), true, true);
        assert_eq!(d.sample(at(1100), true, true), 0);
        assert_eq!(d.amount, 0.);
        d.leave(at(1110), POINT::default());
        d.sample(at(1960), true, true);
        assert_eq!(d.sample(at(2200), true, true), 0);
        assert_eq!(d.amount, 1.);
        assert_eq!(d.sample(at(2400), false, true), 0);
        assert_eq!(d.amount, 0.);
    }

    #[test]
    fn reduced_motion_snaps_and_removing_the_dock_stops_its_clock() {
        let mut d = Dock::default();
        let now = Instant::now();
        d.park(Some(Right), now, POINT::default());
        assert_eq!(d.sample(now + WAIT, true, false), 0);
        assert_eq!(d.amount, 1.);
        assert!(d.hover(POINT { x: 10, y: 20 }));
        assert_eq!(d.sample(now + WAIT, true, false), 0);
        assert_eq!(d.amount, 0.);
        d.park(None, now, POINT::default());
        assert_eq!(d.sample(now + WAIT, true, true), 0);
        assert_eq!(d.amount, 0.);
    }
}
