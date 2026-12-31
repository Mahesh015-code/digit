//! The way out of the island and back into it: Spotlight and the overview start as its shape, fly
//! to their place as they grow to their size, and leave by going back into it.

use crate::app::App;
use kit::motion::{self, Tween};
use std::rc::Rc;

/// Left, top, width and height.
pub type Rect = (f64, f64, f64, f64);

/// How long the way back takes: most of it is done in half of that.
pub const BACK_MS: i64 = 300;
/// How much of the way back is left when the island takes it in.
const LAND_MS: i64 = 120;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Shape {
    pub rect: Rect,
    pub r: f64,
}

/// `k` of the way from `from` to `to`; a little past it while it bounces.
pub fn at(from: Shape, to: Shape, k: f64) -> Shape {
    let mix = |a: f64, b: f64| a + (b - a) * k;
    let (a, b) = (from.rect, to.rect);
    let rect = (mix(a.0, b.0), mix(a.1, b.1), mix(a.2, b.2).max(1.0), mix(a.3, b.3).max(1.0));
    Shape { rect, r: mix(from.r, to.r).clamp(0.0, rect.2.min(rect.3) / 2.0) }
}

/// `v` from 0 at `a` to 1 at `b`.
fn part(v: f64, a: f64, b: f64) -> f64 {
    ((v - a) / (b - a)).clamp(0.0, 1.0)
}

/// How much of the shape shows: it comes off the island rather than over its clock at once.
pub fn body(k: f64) -> f64 {
    part(k, 0.0, 0.06)
}

/// How much of the shadow at its place shows. In flight there's none: a blurred shadow that
/// changes size every frame flickers.
pub fn shadow(k: f64) -> f64 {
    part(k, 0.9, 1.0)
}

/// How much shows of what's in a shape and grows along with it.
pub fn inside(k: f64) -> f64 {
    part(k, 0.25, 0.75)
}

pub fn out(t: &mut Tween, now: i64) {
    t.go(1.0, now, motion::MORPH_MS, motion::morph());
}

pub fn back(t: &mut Tween, now: i64) {
    t.go(0.0, now, BACK_MS, motion::RETURN_SPATIAL);
}

/// The island on `output`'s screen, `wide` across. Under a menu bar that's one piece there is
/// none: the workspace pill if `pill`, or the clock.
pub fn origin(app: &App, output: &str, wide: f64, pill: bool) -> Shape {
    app.notches.borrow().iter().find_map(|n| n.port(output, pill)).unwrap_or(Shape { rect: (wide / 2.0 - 58.0, -34.0, 116.0, 34.0), r: 17.0 })
}

/// The island gives a little as something leaves it.
pub fn leave(app: &App, output: &str) {
    give(app, output, true);
}

/// It takes in what comes back, unless that turned around on the way.
pub fn land(app: &Rc<App>, output: String, back: impl Fn() -> bool + 'static) {
    let app = Rc::downgrade(app);
    let wait = std::time::Duration::from_millis((BACK_MS - LAND_MS) as u64);
    gtk::glib::timeout_add_local_once(wait, move || {
        if let Some(app) = app.upgrade().filter(|_| back()) { give(&app, &output, false); }
    });
}

fn give(app: &App, output: &str, out: bool) {
    let notch = app.notches.borrow().iter().find(|n| n.output() == output).cloned();
    if let Some(n) = notch { n.give(out); }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: i64 = 1000;
    const FROM: Shape = Shape { rect: (902.0, 4.0, 116.0, 34.0), r: 17.0 };
    const TO: Shape = Shape { rect: (620.0, 238.0, 680.0, 56.0), r: 28.0 };

    #[test]
    fn it_starts_on_the_island_and_ends_in_its_place() {
        assert_eq!((at(FROM, TO, 0.0), at(FROM, TO, 1.0)), (FROM, TO));
        assert_eq!((body(0.0), body(1.0), inside(0.0), inside(1.0), shadow(0.8), shadow(1.0)), (0.0, 1.0, 0.0, 1.0, 0.0, 1.0));
        let small = at(FROM, Shape { rect: (0.0, 0.0, 10.0, 10.0), r: 40.0 }, 1.0);
        assert_eq!(small.r, 5.0, "corners never cross");
    }

    #[test]
    fn it_can_turn_around_anywhere_without_a_jump() {
        motion::apply(false);
        for turn in [20, 60, 120, 200, 330] {
            let mut t = Tween::still(0.0);
            out(&mut t, 0);
            let before = t.value(turn * MS);
            back(&mut t, turn * MS);
            assert!((t.value(turn * MS) - before).abs() < 1e-9);
            let mid = t.value((turn + 50) * MS);
            out(&mut t, (turn + 50) * MS);
            assert!((t.value((turn + 50) * MS) - mid).abs() < 1e-9);
            assert_eq!(t.value((turn + 50 + motion::MORPH_MS) * MS), 1.0);
        }
    }

    #[test]
    fn it_is_quick_and_only_the_way_out_goes_past_its_end() {
        motion::apply(false);
        let mut t = Tween::still(0.0);
        out(&mut t, 0);
        assert!(t.value(200 * MS) > 0.9, "{}", t.value(200 * MS));
        let peak = (0..=400).map(|ms| t.value(ms * MS)).fold(0.0, f64::max);
        assert!((1.0..1.05).contains(&peak), "{peak}");
        back(&mut t, 400 * MS);
        assert!((400..=700).all(|ms| (0.0..=1.0).contains(&t.value(ms * MS))));
        assert!(t.value(416 * MS) > 0.9 && t.value(560 * MS) < 0.1, "it sets off softly, and is quick all the same");
    }
}
