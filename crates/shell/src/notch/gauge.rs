//! Volume, brightness and keyboard light in the island: the clock gives way to an icon, a bar and
//! a percentage, which spread from the middle as the island widens.

use super::*;
use crate::app::Level;

/// How wide the closed island is around it.
pub(super) const W: f64 = 236.0;
/// How far the island goes along when there is no further up or down, and for how long.
const NUDGE: (f64, i64) = (9.0, 280);
/// The bar, and how much thicker it is while it moves.
const BAR: (f64, f64) = (5.0, 3.0);
/// A press this long after the last is a new one, not a key that's held.
const HELD: i64 = 300_000;

pub(super) struct Gauge {
    level: Tween,
    touch: Tween,
    nudge: Tween,
    way: f64,
    icon: (&'static str, &'static str),
    swap: Tween,
    /// The last press that was counted, and when it was.
    press: (u64, i64),
    last: f64,
}

impl Gauge {
    pub(super) fn new() -> Self {
        Self { level: Tween::still(0.0), touch: Tween::still(0.0), nudge: Tween::still(1.0), way: 1.0, icon: ("", ""), swap: Tween::still(1.0), press: (0, 0), last: -1.0 }
    }

    /// Goes to what `to` says. `fresh`: it wasn't showing. `press` tells one request from the next.
    pub(super) fn go(&mut self, to: &Level, fresh: bool, press: u64, now: i64) {
        if fresh {
            self.level.set(to.value);
            self.icon = (to.icon, to.icon);
            self.swap.set(1.0);
        } else if self.icon.0 != to.icon {
            self.icon = (to.icon, self.icon.0);
            self.swap.set(0.0);
            self.swap.go(1.0, now, motion::BOUNCE_MS, motion::bounce());
        }
        if self.press.0 == press {
            return;
        }
        let held = !fresh && now - self.press.1 < HELD;
        self.press = (press, now);
        // Soon there, however often it's told to go on: a held key does that all the time.
        self.level.go(to.value, now, 220, motion::EMPHASIZED_DECEL);
        self.touch.go(1.0, now, 120, motion::STANDARD);
        let end = !to.muted && (to.value <= 0.0 || to.value >= 1.0);
        if end && (!held || self.last != to.value) && motion::on(motion::Part::Bounce) {
            self.way = if to.value > 0.0 { 1.0 } else { -1.0 };
            self.nudge.set(0.0);
            self.nudge.go(1.0, now, NUDGE.1, motion::EMPHASIZED_DECEL);
        }
        self.last = to.value;
    }

    /// Whether it still moves.
    pub(super) fn step(&mut self, now: i64) -> bool {
        if self.touch.target() > 0.0 && self.touch.settled(now) && self.level.settled(now) {
            self.touch.go(0.0, now, 260, motion::STANDARD);
        }
        [&self.level, &self.touch, &self.nudge, &self.swap].iter().any(|t| !t.settled(now))
    }

    /// How much wider the island is for a nudge.
    pub(super) fn over(&self, now: i64) -> f64 {
        if self.nudge.settled(now) { return 0.0; }
        self.way * NUDGE.0 * (self.nudge.value(now).clamp(0.0, 1.0) * std::f64::consts::PI).sin()
    }
}

impl View {
    /// `mid`: the middle of the header; `shown`: how much of it is there.
    pub(super) fn draw_gauge(&self, s: &gtk::Snapshot, mid: f64, shown: f64, now: i64) {
        let (pal, g) = (self.pal.get(), &self.gauge);
        let half = (self.width(now) - 2.0 * self.room()) / 2.0;
        // The icon sits as far from the side as from the top.
        let ix = CX - half + mid.max(9.0 + 8.0);
        let swap = g.swap.value(now);
        let e = swap.clamp(0.0, 1.0);
        for (icon, a, k) in [(g.icon.1, 1.0 - e, 1.0 - 0.4 * e), (g.icon.0, e, 0.6 + 0.4 * swap)] {
            if a > 0.01 {
                crate::feel::scaled(s, k, ix, mid, || self.icon(s, icon, 18.0, true, pal.ink_main.alpha(a), ix, mid));
            }
        }
        let value = g.level.value(now).max(0.0);
        // As wide as it can get, for the bar to hold still while the number runs.
        let label = self.text_width("100%", 14.0, Face::Number(560)).ceil() + 2.0;
        let end = CX + half - 14.0;
        self.text(s, &format!("{}%", (value * 100.0).round()), 14.0, Face::Number(560), pal.ink_main, end - label, mid, label, pango::Alignment::Right);
        let (from, to) = (ix + 9.0 + 9.0, end - label - 8.0);
        let w = (to - from) * (0.4 + 0.6 * shown);
        let h = BAR.0 + BAR.1 * g.touch.value(now).clamp(0.0, 1.0);
        if w < h {
            return;
        }
        let track = Rect { x: (from + to - w) / 2.0, y: mid - h / 2.0, w, h };
        let round = |r: &Rect| gsk::RoundedRect::from_rect(r.graphene(), (h / 2.0) as f32);
        s.push_rounded_clip(&round(&track));
        s.append_color(&pal.ink_main.alpha(0.15).rgba(), &track.graphene());
        // It leaves over the left end, round all the way down to nothing.
        let fill = Rect { x: track.x - h + (w + h) * value.min(1.0) - w, ..track };
        s.push_rounded_clip(&round(&fill));
        s.append_color(&pal.ink_main.rgba(), &fill.graphene());
        s.pop();
        s.pop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(value: f64) -> Level {
        Level { icon: "volume_up", value, muted: false }
    }

    #[test]
    fn a_nudge_comes_at_either_end_and_not_again_while_the_key_is_held() {
        motion::apply(false);
        let mut g = Gauge::new();
        let peak = |g: &Gauge, now: i64| (0..=280).map(|ms| g.over(now + ms * 1000)).fold(0.0, |a: f64, b| if b.abs() > a.abs() { b } else { a });
        g.go(&at(0.95), true, 1, 0);
        assert_eq!(peak(&g, 0), 0.0);
        g.go(&at(1.0), false, 2, 100_000);
        assert!(peak(&g, 100_000) > 8.0);
        g.go(&at(1.0), false, 3, 600_000 - HELD);
        g.go(&at(1.0), false, 4, 590_000);
        assert_eq!(peak(&g, 590_000), 0.0, "held");
        g.go(&at(1.0), false, 5, 2_000_000);
        assert!(peak(&g, 2_000_000) > 8.0, "pressed again");
        g.go(&at(0.0), false, 6, 3_000_000);
        assert!(peak(&g, 3_000_000) < -8.0);
        g.go(&Level { muted: true, ..at(0.0) }, false, 7, 5_000_000);
        assert_eq!(peak(&g, 5_000_000), 0.0, "muting is no end");
    }

    #[test]
    fn drawing_again_is_no_press_and_another_level_takes_over_from_where_it_is() {
        motion::apply(false);
        let mut g = Gauge::new();
        g.go(&at(0.4), true, 1, 0);
        while g.step(2_000_000) { g.touch.set(0.0); }
        g.go(&at(0.4), false, 1, 3_000_000);
        assert!(!g.step(3_000_000), "nothing moves");
        g.go(&Level { icon: "light_mode", value: 0.8, muted: false }, false, 2, 4_000_000);
        assert_eq!((g.level.value(4_000_000), g.icon), (0.4, ("light_mode", "volume_up")));
        assert!(g.step(4_000_000));
        assert_eq!(g.level.value(5_000_000), 0.8);
    }
}
