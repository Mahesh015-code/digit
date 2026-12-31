//! Minimizing pours a window into its icon in the dock, and opening it again pours it back out. A
//! picture of the window does the moving; the window itself is put away once the picture lies over
//! it, and shown again where the picture ends up. Hyprland only: niri has nothing to minimize to.

use super::{Side, State, stack};
use crate::windowshot;
use gtk::{gdk, gio, glib, graphene, gsk, prelude::*};
use gtk4_layer_shell::{Layer, LayerShell};
use kit::motion::{self, Curve, Part, Tween};
use kit::wm::{self, Win};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

const AWAY_MS: f64 = 460.0;
const BACK_MS: f64 = 400.0;
/// How long the picture takes to clear off the window that's back under it.
const CLEAR_MS: i64 = 90;
/// How long a picture may take before the window goes without one.
const PICTURE: Duration = Duration::from_millis(150);
/// How long a window that comes back at another size gets to draw itself anew.
const REDRAW: Duration = Duration::from_millis(60);
/// How long it may go without a frame.
const STUCK: Duration = Duration::from_millis(500);
/// The way there is even; what is made of it eases (see `Pour`).
const EVEN: Curve = Curve::new(0.0, 0.0, 1.0, 1.0);

type Point = (f64, f64);
type Rect = (f64, f64, f64, f64);

/// Where the real window is.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Real {
    Shown,
    Away,
    /// Back in its place, but not to be seen yet.
    Unseen,
}

struct Flight {
    id: u64,
    window: gtk::Window,
    picture: gdk::Texture,
    corner: f64,
    /// Its place on the screen, and the one it's on the way from when that changed meanwhile.
    place: (Rect, Rect),
    moved: Tween,
    origin: Point,
    into: Into,
    /// 0 is the window, 1 is all of it in the icon.
    t: Tween,
    away: bool,
    real: Real,
    busy: bool,
    clear: Tween,
    /// How many frames were drawn, and whether it has set off: not before the first is seen.
    frames: u32,
    begun: bool,
}

type Shared = Rc<RefCell<Flight>>;

thread_local! {
    static FLIGHTS: RefCell<Vec<Shared>> = const { RefCell::new(Vec::new()) };
    /// Windows whose picture is being taken.
    static STARTING: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
}

/// Where a window goes: the middle of its icon, and how wide it is by then.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct Into {
    pub(super) side: Side,
    pub(super) at: Point,
    pub(super) size: f64,
}

fn flying(id: u64) -> Option<Shared> {
    FLIGHTS.with(|f| f.borrow().iter().find(|f| f.borrow().id == id).cloned())
}

/// Notes that `id` is about to fly; false when it already is.
fn begin(id: u64) -> bool {
    STARTING.with(|s| {
        let mut s = s.borrow_mut();
        let new = !s.contains(&id);
        if new { s.push(id); }
        new
    })
}

fn begun(id: u64) {
    STARTING.with(|s| s.borrow_mut().retain(|x| *x != id));
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    gio::spawn_blocking(f).await.ok()
}

/// Minimizes window `id`, or the focused one.
pub fn minimize(id: Option<u64>) {
    glib::spawn_future_local(async move {
        let found = blocking(move || {
            let w = match id {
                Some(id) => wm::windows().into_iter().find(|w| w.id == id),
                None => wm::focused_window(),
            }?;
            let corner = wm::corner(&w);
            Some((w, corner))
        });
        let Some((win, corner)) = found.await.flatten() else { return };
        let id = win.id;
        if let Some(f) = flying(id) { return turn(&f, true); }
        if win.minimized || !begin(id) { return; }
        let picture = if able(&win) { windowshot::one(&win.stable, PICTURE).await } else { None };
        begun(id);
        if !picture.is_some_and(|p| launch(&win, corner, p, true)) {
            blocking(move || wm::minimize_window(id)).await;
        }
    });
}

/// Brings the minimized window `id` back and focuses it.
pub fn restore(id: u64) {
    if let Some(f) = flying(id) { return turn(&f, false); }
    if !begin(id) { return; }
    glib::spawn_future_local(async move {
        let wanted = motion::on(Part::Genie);
        let back = blocking(move || {
            let was = wm::windows().into_iter().find(|w| w.id == id).filter(|w| wanted && able(w));
            let back = was.as_ref().and_then(|_| wm::bring_back_unseen(id));
            let Some((was, back)) = was.zip(back) else {
                wm::restore(id);
                return None;
            };
            let size = |w: &Win| w.rect.map(|r| (r.2, r.3));
            let (same, corner) = (size(&was) == size(&back), wm::corner(&back));
            Some((back, corner, same))
        });
        if let Some((win, corner, same)) = back.await.flatten() {
            if !same { glib::timeout_future(REDRAW).await; }
            let picture = windowshot::one(&win.stable, PICTURE).await;
            if !picture.is_some_and(|p| launch(&win, corner, p, false)) {
                blocking(move || { wm::unveil(id); wm::let_be(id); }).await;
            }
        }
        begun(id);
    });
}

/// Whether window `id` is on its way into the dock or out of it.
pub(super) fn is_flying(id: u64) -> bool {
    flying(id).is_some()
}

/// Whether `w` can be shown by a picture. One left out of screen sharing has none, and its
/// picture is all black.
fn able(w: &Win) -> bool {
    motion::on(Part::Genie) && !w.private && !w.stable.is_empty() && w.rect.is_some_and(|r| r.2 >= 1.0 && r.3 >= 1.0)
}

/// Puts the picture over the window, or in its icon, and has it go. False when it can't.
fn launch(win: &Win, corner: f64, picture: windowshot::Picture, away: bool) -> bool {
    let (Some(rect), Some(monitor)) = (win.rect, crate::screens::for_output(Some(&win.output))) else { return false };
    let geo = monitor.geometry();
    let origin = (geo.x() as f64, geo.y() as f64);
    let place = (rect.0 - origin.0, rect.1 - origin.1, rect.2, rect.3);
    super::lift(true);
    let into = super::landing(win.id, &win.output, (geo.width() as f64, geo.height() as f64));
    let (window, paint) = stack::overlay(Some(&monitor), "digit-genie", false);
    // Over every window, and under the dock, which is lifted above it.
    window.set_layer(Layer::Top);
    let bytes = glib::Bytes::from_owned(picture.data);
    let picture = gdk::MemoryTexture::new(picture.w as i32, picture.h as i32, gdk::MemoryFormat::B8g8r8a8Premultiplied, &bytes, picture.w * 4).upcast();
    let start = Tween::still(if away { 0.0 } else { 1.0 });
    let f = Rc::new(RefCell::new(Flight {
        id: win.id, window: window.clone(), picture, corner, place: (place, place), moved: Tween::still(1.0), origin, into,
        t: start, away, real: if away { Real::Shown } else { Real::Unseen }, busy: false, clear: Tween::still(1.0), frames: 0, begun: false,
    }));
    let weak = Rc::downgrade(&f);
    paint.on_draw(move |s| {
        let Some(f) = weak.upgrade() else { return };
        let Ok(mut f) = f.try_borrow_mut() else { return };
        f.frames += 1;
        f.draw(s, glib::monotonic_time());
    });
    let weak = Rc::downgrade(&f);
    paint.add_tick_callback(move |p, _| {
        let Some(f) = weak.upgrade() else { return glib::ControlFlow::Break };
        p.queue_draw();
        if step(&f, glib::monotonic_time()) { glib::ControlFlow::Continue } else { glib::ControlFlow::Break }
    });
    FLIGHTS.with(|l| l.borrow_mut().push(f.clone()));
    window.present();
    // Without frames, as when its screen goes off, it would never get there.
    let (weak, mut drawn) = (Rc::downgrade(&f), 0);
    glib::timeout_add_local(STUCK, move || {
        let Some(f) = weak.upgrade().filter(|f| flying(f.borrow().id).is_some_and(|x| Rc::ptr_eq(&x, f))) else { return glib::ControlFlow::Break };
        let now = f.borrow().frames;
        if now != drawn {
            drawn = now;
            return glib::ControlFlow::Continue;
        }
        let (id, away) = { let f = f.borrow(); (f.id, f.away) };
        finish(&f, move || if away { wm::put_away(id) } else { wm::unveil(id) });
        glib::ControlFlow::Break
    });
    true
}

/// Takes the picture down, and has the window as it should be by `last`.
fn finish(f: &Shared, last: impl FnOnce() -> bool + Send + 'static) {
    let (id, window) = { let f = f.borrow(); (f.id, f.window.clone()) };
    FLIGHTS.with(|l| l.borrow_mut().retain(|x| !Rc::ptr_eq(x, f)));
    glib::idle_add_local_once(move || window.destroy());
    if FLIGHTS.with(|l| l.borrow().is_empty()) && !crate::appgrid::is_open() { super::lift(false); }
    glib::spawn_future_local(async move { blocking(move || { last(); wm::let_be(id) }).await; });
}

/// Turns it around, or on again, from where it is.
fn turn(f: &Shared, away: bool) {
    f.borrow_mut().away = away;
    head(f);
    settle(f);
}

/// Goes on to where it's headed, once what it hides is ready for that.
fn head(f: &Shared) {
    let mut f = f.borrow_mut();
    let to = if f.away { 1.0 } else { 0.0 };
    let ready = f.t.target() != to && (!f.away || f.real != Real::Shown);
    if ready {
        let now = glib::monotonic_time();
        let left = (to - f.t.value(now)).abs();
        let ms = if f.away { AWAY_MS } else { BACK_MS };
        f.t.go(to, now, (ms * left) as i64, EVEN);
    }
}

/// Has the real window follow, one step at a time, however often it's turned around meanwhile.
fn settle(f: &Shared) {
    if std::mem::replace(&mut f.borrow_mut().busy, true) { return; }
    let f = f.clone();
    glib::spawn_future_local(async move {
        loop {
            let (id, real, away) = { let f = f.borrow(); (f.id, f.real, f.away) };
            match (real, away) {
                (Real::Shown | Real::Unseen, true) => {
                    let gone = blocking(move || wm::put_away(id)).await == Some(true);
                    let mut f = f.borrow_mut();
                    // It stays then, or was closed.
                    if gone { f.real = Real::Away; } else { f.away = false; }
                }
                (Real::Away, false) => {
                    let back = blocking(move || wm::bring_back_unseen(id).or_else(|| { wm::restore(id); None })).await.flatten();
                    let mut f = f.borrow_mut();
                    f.real = if back.is_some() { Real::Unseen } else { Real::Shown };
                    if let Some(r) = back.and_then(|w| w.rect) {
                        let (now, o) = (glib::monotonic_time(), f.origin);
                        let to = (r.0 - o.0, r.1 - o.1, r.2, r.3);
                        if to != f.place.1 {
                            f.place = (f.rect(now), to);
                            f.moved = Tween::still(0.0);
                            f.moved.go(1.0, now, 200, motion::STANDARD);
                        }
                    }
                }
                _ => break,
            }
            head(&f);
        }
        f.borrow_mut().busy = false;
    });
}

/// One frame on; false once it's over.
fn step(f: &Shared, now: i64) -> bool {
    let (id, begins, over) = {
        let mut f = f.borrow_mut();
        // By the second frame after the first, that one is on the screen.
        let begins = !f.begun && f.frames >= 3;
        if begins { f.begun = true; }
        (f.id, begins, f.begun && !f.busy && f.t.settled(now) && f.t.target() == if f.away { 1.0 } else { 0.0 })
    };
    if begins {
        head(f);
        settle(f);
        return true;
    }
    if !over { return true; }
    let mut s = f.borrow_mut();
    if !s.away && s.real == Real::Unseen {
        s.real = Real::Shown;
        s.busy = true;
        drop(s);
        let f = f.clone();
        glib::spawn_future_local(async move {
            blocking(move || wm::unveil(id)).await;
            let mut f = f.borrow_mut();
            f.clear.go(0.0, glib::monotonic_time(), CLEAR_MS, motion::STANDARD);
            f.busy = false;
        });
        return true;
    }
    if !s.away && !s.clear.settled(now) { return true; }
    drop(s);
    finish(f, || true);
    false
}

impl Flight {
    fn rect(&self, now: i64) -> Rect {
        let (a, b, k) = (self.place.0, self.place.1, self.moved.value(now));
        let mix = |a: f64, b: f64| a + (b - a) * k;
        (mix(a.0, b.0), mix(a.1, b.1), mix(a.2, b.2), mix(a.3, b.3))
    }

    fn draw(&self, s: &gtk::Snapshot, now: i64) {
        let clear = self.clear.value(now).clamp(0.0, 1.0);
        if clear < 0.01 { return; }
        s.push_opacity(clear);
        let (rect, p) = (self.rect(now), self.t.value(now).clamp(0.0, 1.0));
        if p == 0.0 {
            let r = graphene::Rect::new(rect.0 as f32, rect.1 as f32, rect.2 as f32, rect.3 as f32);
            s.push_rounded_clip(&gsk::RoundedRect::from_rect(r, self.corner as f32));
            s.append_texture(&self.picture, &r);
            s.pop();
        } else {
            let fine = self.window.surface().map_or(1.0, |s| s.scale()).max(1.0);
            Pour::new(rect, self.corner, self.into, p).each(1.0 / fine, |clip, whole| {
                s.push_clip(&clip);
                s.append_scaled_texture(&self.picture, gsk::ScalingFilter::Linear, &whole);
                s.pop();
            });
        }
        s.pop();
    }
}

/// The window on its way at one moment. Seen from the dock: `out` counts toward it, and `along`
/// its edge. The sides bend into a funnel that ends as wide as the icon and stays where it is,
/// and the window slides down through it.
struct Pour {
    side: Side,
    along: (f64, f64),
    out: (f64, f64),
    icon: (f64, f64),
    depth: f64,
    corner: f64,
    bend: f64,
    slide: f64,
}

/// From 0 to 1 as `v` goes from `a` to `b`, slow at both ends.
fn ease(v: f64, a: f64, b: f64) -> f64 {
    0.5 - 0.5 * (((v - a) / (b - a)).clamp(0.0, 1.0) * std::f64::consts::PI).cos()
}

impl Pour {
    fn new((x, y, w, h): Rect, corner: f64, into: Into, p: f64) -> Self {
        let (along, out, middle, depth) = match into.side {
            Side::Bottom => ((x, w), (y, h), into.at.0, into.at.1),
            Side::Right => ((y, h), (x, w), into.at.1, into.at.0),
            Side::Left => ((y, h), (-(x + w), w), into.at.1, -into.at.0),
        };
        // However near the icon the window lies, it has some way to go.
        let depth = depth.max(out.0 + 1.0);
        Self { side: into.side, along, out, icon: (middle, into.size), depth, corner: corner.clamp(0.0, w.min(h) / 2.0), bend: ease(p, 0.0, 0.5), slide: ease(p, 0.12, 1.0) }
    }

    /// Where the window's near edge and the last that's seen of it are.
    fn ends(&self) -> (f64, f64) {
        let far = self.out.0 + self.out.1;
        let start = self.out.0 + self.slide * (self.depth - self.out.0);
        // It may have begun past the icon, behind the dock.
        let last = far.max(self.depth) + (self.depth - far.max(self.depth)) * self.bend;
        (start, last.min(start + self.out.1))
    }

    /// Its sides at `at`.
    fn sides(&self, at: f64) -> (f64, f64) {
        let k = self.bend * ease(at, self.out.0, self.depth);
        let mix = |a: f64, b: f64| a + (b - a) * k;
        let (a, len) = self.along;
        (mix(a, self.icon.0 - self.icon.1 / 2.0), mix(a + len, self.icon.0 + self.icon.1 / 2.0))
    }

    /// How much is cut off either side for its corners, in parts of its width.
    fn cut(&self, start: f64, at: f64) -> f64 {
        let edge = (at - start).min(start + self.out.1 - at).max(0.0);
        if edge >= self.corner { return 0.0; }
        let up = self.corner - edge;
        (self.corner - (self.corner * self.corner - up * up).max(0.0).sqrt()) / self.along.1.max(1.0)
    }

    fn rect(&self, along: f64, out: f64, len: f64, tall: f64) -> graphene::Rect {
        let (x, y, w, h) = match self.side {
            Side::Bottom => (along, out, len, tall),
            Side::Right => (out, along, tall, len),
            Side::Left => (-(out + tall), along, tall, len),
        };
        graphene::Rect::new(x as f32, y as f32, w as f32, h as f32)
    }

    /// Its strips, `fine` thin where its sides aren't straight: what of the screen each covers, and
    /// where the whole picture lies for that part of it to show there.
    fn each(&self, fine: f64, mut strip: impl FnMut(graphene::Rect, graphene::Rect)) {
        let (start, last) = self.ends();
        // On whole pixels, for no seams to show.
        let mut at = (start / fine).round() * fine;
        while at < last {
            let (l, r) = self.sides(at + fine / 2.0);
            let cut = self.cut(start, at + fine / 2.0);
            let mut tall = fine;
            while tall < 48.0 * fine && at + 2.0 * tall <= last {
                let (l2, r2) = self.sides(at + 2.0 * tall);
                let straight = (l2 - l).abs() < 0.3 && (r2 - r).abs() < 0.3 && cut == 0.0 && self.cut(start, at + 2.0 * tall) == 0.0;
                if !straight { break; }
                tall *= 2.0;
            }
            let inset = cut * (r - l);
            strip(self.rect(l + inset, at, r - l - 2.0 * inset, tall.min(last - at)), self.rect(l, start, r - l, self.out.1));
            at += tall;
        }
    }
}

/// The icon of window `id` as `s` shows it on a screen `screen` big.
pub(super) fn icon(s: &State, id: u64, screen: Point) -> Option<Into> {
    let i = s.items.iter().position(|i| i.windows.iter().any(|w| w.id == id))?;
    let (a, size) = *s.layout(glib::monotonic_time()).get(i)?;
    Some(Into { side: s.geo.side, at: super::to_screen(s.geo.side, (a + size / 2.0, super::LIFT + s.geo.body() / 2.0), screen), size: size * 0.7 })
}

/// Without an icon to go to: the middle of the dock's edge.
pub(super) fn edge(side: Side, screen: Point) -> Into {
    let middle = if side == Side::Bottom { screen.0 / 2.0 } else { screen.1 / 2.0 };
    Into { side, at: super::to_screen(side, (middle, 0.0), screen), size: 40.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOW: Rect = (100.0, 48.0, 900.0, 700.0);
    const SCREEN: Point = (1920.0, 1080.0);

    fn into(side: Side) -> Into {
        let at = match side { Side::Bottom => (1200.0, 1040.0), Side::Left => (40.0, 500.0), Side::Right => (1880.0, 500.0) };
        Into { side, at, size: 35.0 }
    }

    fn strips(p: &Pour) -> Vec<(graphene::Rect, graphene::Rect)> {
        let mut all = Vec::new();
        p.each(1.0, |a, b| all.push((a, b)));
        all
    }

    fn around(all: &[(graphene::Rect, graphene::Rect)]) -> graphene::Rect {
        all.iter().map(|s| s.0).reduce(|a, b| a.union(&b)).unwrap()
    }

    #[test]
    fn it_starts_as_the_window_and_ends_in_the_icon_on_every_side() {
        for side in [Side::Bottom, Side::Left, Side::Right] {
            let first = strips(&Pour::new(WINDOW, 14.0, into(side), 0.0));
            assert_eq!(around(&first), graphene::Rect::new(100.0, 48.0, 900.0, 700.0), "{side:?}");
            assert!(first.iter().all(|s| s.1 == graphene::Rect::new(100.0, 48.0, 900.0, 700.0)), "{side:?}: every part shows its own");
            let icon = into(side);
            let last = around(&strips(&Pour::new(WINDOW, 14.0, icon, 0.97)));
            let r = icon.size;
            let dock = graphene::Rect::new((icon.at.0 - r) as f32, (icon.at.1 - r) as f32, 2.0 * r as f32, 2.0 * r as f32);
            assert!(dock.contains_rect(&last), "{side:?}: {last:?}");
            assert!(strips(&Pour::new(WINDOW, 14.0, icon, 1.0)).is_empty(), "{side:?}: nothing is left");
        }
    }

    #[test]
    fn its_sides_never_cross_and_its_strips_leave_no_gap() {
        for side in [Side::Bottom, Side::Left, Side::Right] {
            for i in 0..=100 {
                let p = Pour::new(WINDOW, 14.0, into(side), i as f64 / 100.0);
                let (start, last) = p.ends();
                let mut at = (start).round();
                p.each(1.0, |clip, _| {
                    let (from, tall, wide) = match side {
                        Side::Bottom => (clip.y(), clip.height(), clip.width()),
                        Side::Right => (clip.x(), clip.width(), clip.height()),
                        Side::Left => (-(clip.x() + clip.width()), clip.width(), clip.height()),
                    };
                    assert!((from as f64 - at).abs() < 0.01, "{side:?} {i}: {from} after {at}");
                    assert!(wide > 0.0, "{side:?} {i}");
                    at += tall as f64;
                });
                assert!(last <= start || (at - last).abs() < 1.01, "{side:?} {i}");
            }
        }
    }

    #[test]
    fn it_moves_a_little_at_a_time_all_the_way() {
        // 120 frames a second: no more than a tenth of the screen in one.
        let far = |p: f64| { let p = Pour::new(WINDOW, 14.0, into(Side::Bottom), p); let (l, r) = p.sides(p.depth); (p.ends().0, l, r) };
        let n = (AWAY_MS / 1000.0 * 120.0) as usize;
        for i in 0..n {
            let (a, b) = (far(i as f64 / n as f64), far((i + 1) as f64 / n as f64));
            assert!((b.0 - a.0).abs() < 60.0 && (b.1 - a.1).abs() < 110.0 && (b.2 - a.2).abs() < 110.0, "{i}: {a:?} {b:?}");
            assert!(b.0 >= a.0, "never back");
        }
    }

    #[test]
    fn a_window_that_reaches_behind_the_dock_is_whole_at_first() {
        let tall = (10.0, 48.0, 1900.0, 1022.0);
        assert_eq!(around(&strips(&Pour::new(tall, 14.0, into(Side::Bottom), 0.0))), graphene::Rect::new(10.0, 48.0, 1900.0, 1022.0));
    }

    #[test]
    fn without_an_icon_it_goes_off_the_middle_of_the_docks_edge() {
        assert_eq!([Side::Bottom, Side::Left, Side::Right].map(|s| edge(s, SCREEN).at), [(960.0, 1080.0), (0.0, 540.0), (1920.0, 540.0)]);
    }
}
