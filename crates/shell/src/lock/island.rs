//! What the lock screen shows: the desktop's own wallpaper under a dim, and on the main screen a
//! large clock and the island. Locking, the clock flies out of the island into the middle of the
//! screen and the island closes into a padlock; it holds a dot for each character typed, and says
//! what went wrong. Unlocking goes the same way back, so the screen unlocks into the notch as the
//! desktop has it.

use super::*;
use kit::motion::{self, Tween};

/// How dark the wallpaper is behind the clock, and how long it takes to get there.
const DIM: f64 = 0.42;
const DIM_MS: i64 = 160;
/// How long the clock waits at most for the wallpaper before it flies out.
const WAIT_MS: i64 = 150;
/// Unlocking: how long what's in the island takes to go, then the clock to fly back into it.
pub(super) const OUT_MS: i64 = 110;
pub(super) const BACK_MS: i64 = 240;
/// How long a message stays in the island.
const NOTE_MS: u64 = 3200;
const SHAKE_MS: i64 = 420;

/// How wide the island is around its padlock.
const LOCK_W: f64 = 60.0;
/// The most dots it shows, how large they are, how far apart and the room beside them.
const DOTS: usize = 12;
const DOT: f64 = 8.0;
const STEP: f64 = 15.0;
const SIDE: f64 = 22.0;

/// How many dots stand for `typed` characters.
fn dots(typed: usize) -> usize {
    typed.min(DOTS)
}

/// How wide the island is around `n` dots.
fn row(n: usize) -> f64 {
    (2.0 * SIDE + DOT + n.saturating_sub(1) as f64 * STEP).max(LOCK_W)
}

/// Whether locking and unlocking are animated.
pub(super) fn moves(app: &App) -> bool {
    app.prefs.borrow().lock_motion && !motion::reduced()
}

pub(super) struct Island {
    w: Tween,
    /// The padlock, the message beside it, and how much of its warning color it has.
    lock: Tween,
    note: Tween,
    bad: Tween,
    /// How far the padlock is from the middle to the message's left.
    side: Tween,
    /// Whether the message shows, which stays after that to fade, how wide it is and which it is.
    saying: bool,
    text: String,
    text_w: f64,
    turn: u64,
    typed: usize,
    /// How many dots there's room for, and how much of each is there.
    count: Tween,
    dots: [Tween; DOTS],
    /// Since when it checks the password, and since when it shakes.
    checking: Option<i64>,
    shake: Option<i64>,
}

impl Island {
    /// The island as the desktop has it, `w` wide around the clock.
    fn new(w: f64) -> Self {
        let none = Tween::still(0.0);
        Self { w: Tween::still(w), lock: none, note: none, bad: none, side: none, saying: false, text: String::new(), text_w: 0.0, turn: 0, typed: 0, count: none, dots: [none; DOTS], checking: None, shake: None }
    }

    /// Closes into the padlock, or what was typed before that.
    fn close(&mut self, now: i64) {
        if self.typed > 0 || self.saying { return self.aim(now); }
        self.w.go(LOCK_W, now, motion::MORPH_MS, motion::springy(motion::BOUNCE));
        self.lock.after(1.0, now, 60, 160, motion::STANDARD);
    }

    /// Goes to what it is to hold now.
    fn aim(&mut self, now: i64) {
        let (note, n) = (self.saying, dots(self.typed));
        let (w, ms, curve) = if note {
            (LOCK_W + self.text_w, motion::MORPH_MS, motion::morph())
        } else {
            (row(n), motion::BOUNCE_MS, motion::bounce())
        };
        self.w.go(w, now, ms, curve);
        // Out of sight, the padlock comes in where it's to be.
        if self.lock.value(now) < 0.05 { self.side.set(if note { 1.0 } else { 0.0 }); }
        self.side.go(if note { 1.0 } else { 0.0 }, now, ms, curve);
        self.note.go(if note { 1.0 } else { 0.0 }, now, if note { 200 } else { 100 }, motion::STANDARD);
        self.lock.go(if note || n == 0 { 1.0 } else { 0.0 }, now, 120, motion::STANDARD);
        self.bad.go(if note { 1.0 } else { 0.0 }, now, 160, motion::STANDARD);
        if n > 0 {
            self.count.go(n as f64, now, motion::BOUNCE_MS, motion::bounce());
        }
        for (i, dot) in self.dots.iter_mut().enumerate() {
            if i < n { dot.go(1.0, now, motion::BOUNCE_MS, motion::bounce()) } else { dot.go(0.0, now, 120, motion::STANDARD) }
        }
    }

    /// The password is `typed` characters long now.
    pub(super) fn typed(&mut self, typed: usize, now: i64) {
        // Once it's being checked it's gone from the box; its dots wait for the answer.
        if self.checking.is_some() || typed == self.typed {
            return;
        }
        // With no dot left to come, the last one gives instead.
        if typed.min(self.typed) >= DOTS {
            self.dots[DOTS - 1].set(0.6);
        }
        if typed > 0 { self.saying = false; }
        if self.typed == 0 { self.count.set(1.0); }
        self.typed = typed;
        self.aim(now);
    }

    pub(super) fn check(&mut self, now: i64) {
        self.saying = false;
        self.checking = Some(now);
        self.aim(now);
    }

    /// Empty again, with `text` (`width` wide) beside the padlock, or nothing. Returns which
    /// message it is, for [`quiet`](Self::quiet).
    pub(super) fn say(&mut self, text: &str, width: f64, shake: bool, now: i64) -> u64 {
        self.checking = None;
        self.typed = 0;
        self.saying = !text.is_empty();
        if self.saying { (self.text, self.text_w) = (text.to_string(), width); }
        self.turn += 1;
        if shake && !motion::reduced() { self.shake = Some(now); }
        self.aim(now);
        self.turn
    }

    /// Takes the message `turn` away, unless another took its place.
    fn quiet(&mut self, turn: u64, now: i64) {
        if self.turn == turn && self.saying {
            self.saying = false;
            self.aim(now);
        }
    }

    /// Lets go of what it holds, then opens up to `w` for the clock to come back.
    fn leave(&mut self, w: f64, now: i64) {
        self.checking = None;
        self.shake = None;
        for t in [&mut self.lock, &mut self.note, &mut self.bad].into_iter().chain(&mut self.dots) {
            t.go(0.0, now, OUT_MS, motion::STANDARD);
        }
        self.w.after(w, now, OUT_MS, BACK_MS, motion::EMPHASIZED_DECEL);
    }

    fn moving(&self, now: i64) -> bool {
        (self.checking.is_some() && !motion::reduced())
            || self.shake.is_some_and(|at| now - at < SHAKE_MS * 1000)
            || [&self.w, &self.lock, &self.note, &self.bad, &self.side, &self.count].into_iter().chain(&self.dots).any(|t| !t.settled(now))
    }

    fn draw(&self, s: &gtk::Snapshot, p: &Paint, app: &App, rest: &crate::intro::Rest, now: i64) {
        let pal = app.palette_at(now);
        let dx = self.shake.map_or(0.0, |at| {
            let t = part(at, now, SHAKE_MS);
            (t * std::f64::consts::PI * 6.0).sin() * 9.0 * (1.0 - t)
        });
        let (cx, w) = (p.width() as f64 / 2.0 + dx, self.w.value(now).max(rest.depth));
        let mid = rest.top + rest.depth / 2.0;
        let Some(shape) = crate::notch::Shape::of(cx, &crate::intro::Rest { width: w, ..*rest }, true) else { return };
        shape.fill(s, pal.body.alpha(1.0));
        shape.clip(s);
        let left = cx - w / 2.0;
        let ink = pal.ink_main;
        let (lock, note) = (self.lock.value(now).clamp(0.0, 1.0), self.note.value(now).clamp(0.0, 1.0));
        if lock > 0.01 {
            let x = cx + (left + 24.0 - cx) * self.side.value(now);
            draw::icon(s, p, &app.cfg, "lock", 18.0, true, pal.risk.mix(ink, self.bad.value(now).clamp(0.0, 1.0)).alpha(lock), x, mid);
        }
        if note > 0.01 {
            draw::text(s, p, &app.cfg, &self.text, 14.0, NOTE, ink.alpha(note), left + 40.0, mid, self.text_w + 4.0, pango::Alignment::Left);
        }
        let start = cx - (self.count.value(now) - 1.0).max(0.0) * STEP / 2.0;
        for (i, dot) in self.dots.iter().enumerate() {
            let k = dot.value(now).max(0.0);
            if k < 0.01 { continue; }
            // While it's checked, a wave runs along them.
            let seen = match self.checking {
                Some(at) if !motion::reduced() => 0.65 + 0.35 * ((now - at) as f64 / 130_000.0 - i as f64 * 0.7).cos(),
                Some(_) => 0.6,
                None => 1.0,
            };
            let d = DOT * k;
            draw::fill(s, &draw::round(start + i as f64 * STEP - d / 2.0, mid - d / 2.0, d, d, d / 2.0), ink.alpha(seen * k.min(1.0)));
        }
        s.pop();
    }
}

const NOTE: Face = Face::Text(500);
/// The time as the notch has it.
const SMALL: (f64, Face) = (16.0, Face::Number(500));

/// The time in the island and in the middle of the screen: what it says, and how it gets from the
/// one to the other. Made anew when any of the rest changes.
struct Clock {
    key: (String, i32, i32, String),
    fly: Morph,
}

/// The screen's middle clock: its size, and its middle.
fn large(h: f64) -> (f64, f64) {
    ((h * 0.15).clamp(88.0, 220.0), h * 0.46)
}

fn wallpaper(s: &gtk::Snapshot, (tex, rect): &(gdk::Texture, graphene::Rect), full: &graphene::Rect, seen: f64) {
    s.push_clip(full);
    s.push_opacity(seen);
    s.append_texture(tex, rect);
    s.pop();
    s.pop();
}

fn time(app: &App) -> String {
    glib::DateTime::now_local().ok().and_then(|d| d.format(&app.cfg.clock).ok()).map(|s| s.to_string()).unwrap_or_default()
}

/// The notch at rest around the time alone.
fn rest(p: &Paint, app: &App) -> crate::intro::Rest {
    let of = |t: &str| draw::width(p, &app.cfg, t, SMALL.0, SMALL.1);
    crate::notch::closed(app, (of(&time(app)) - of("00:00")).max(0.0))
}

/// Each character of `text` in the island, and its left and width: set one by one, as the notch
/// does for its digits to roll.
fn cells(p: &Paint, app: &App, text: &str) -> Vec<(String, f64, f64)> {
    let mut cells: Vec<_> = text.chars().map(|c| c.to_string()).map(|c| { let w = draw::width(p, &app.cfg, &c, SMALL.0, SMALL.1); (c, 0.0, w) }).collect();
    let mut x = ((p.width() as f64 - cells.iter().map(|c| c.2).sum::<f64>()) / 2.0).round();
    for cell in &mut cells {
        cell.1 = x;
        x += cell.2;
    }
    cells
}

/// The time at rest in the island.
fn small(s: &gtk::Snapshot, p: &Paint, app: &App, rest: &crate::intro::Rest, now: i64) {
    for (c, x, w) in cells(p, app, &time(app)) {
        draw::text(s, p, &app.cfg, &c, SMALL.0, SMALL.1, app.palette_at(now).ink_main, x, rest.top + rest.depth / 2.0, w + 1.0, pango::Alignment::Left);
    }
}

/// The last picture of the lock screen, for the desktop to come in from under: the dimmed
/// wallpaper, and on the main screen the island with the clock back in it.
pub(super) fn last(s: &gtk::Snapshot, p: &Paint, app: &App, picture: Option<&(gdk::Texture, graphene::Rect)>, main: bool, now: i64) {
    let full = graphene::Rect::new(0.0, 0.0, p.width() as f32, p.height() as f32);
    if let Some(picture) = picture {
        s.append_color(&gdk::RGBA::BLACK, &full);
        wallpaper(s, picture, &full, 1.0);
        s.append_color(&gdk::RGBA::new(0.0, 0.0, 0.0, DIM as f32), &full);
    }
    if main {
        let rest = rest(p, app);
        if let Some(shape) = crate::notch::Shape::of(p.width() as f64 / 2.0, &rest, true) {
            shape.fill(s, app.palette_at(now).body.alpha(1.0));
        }
        small(s, p, app, &rest, now);
    }
}

/// One screen of the lock screen, and how far along it is.
pub(super) struct Stage {
    app: std::rc::Weak<App>,
    output: String,
    paint: glib::WeakRef<Paint>,
    actions: gtk::Box,
    /// The main screen has the clock, the island and the buttons; the others only the wallpaper.
    pub(super) main: Cell<bool>,
    picture: RefCell<Option<(gdk::Texture, graphene::Rect)>>,
    /// How large the screen was when that was found.
    size: Cell<(f64, f64)>,
    /// When it was drawn first, when the wallpaper came after that, when locking started to move
    /// and when unlocking did.
    first: Cell<Option<i64>>,
    came: Cell<Option<i64>>,
    begun: Cell<Option<i64>>,
    left: Cell<Option<i64>>,
    /// How far the clock is out of the island.
    out: Cell<Tween>,
    clock: RefCell<Option<Clock>>,
    island: RefCell<Option<Island>>,
    ticking: Cell<bool>,
}

impl Stage {
    pub(super) fn new(app: &Rc<App>, output: String, paint: &Paint, actions: &gtk::Box, main: bool) -> Rc<Self> {
        let stage = Rc::new(Self {
            app: Rc::downgrade(app), output, paint: paint.downgrade(), actions: actions.clone(), main: Cell::new(main),
            picture: RefCell::default(), size: Cell::default(), first: Cell::default(), came: Cell::default(), begun: Cell::default(), left: Cell::default(),
            out: Cell::new(Tween::still(0.0)), clock: RefCell::default(), island: RefCell::default(), ticking: Cell::default(),
        });
        let weak = Rc::downgrade(&stage);
        paint.on_draw(move |s| {
            if let Some(stage) = weak.upgrade() { stage.draw(s); }
        });
        stage.actions.set_opacity(0.0);
        stage.tick();
        stage
    }

    /// Changes the island, once there is one.
    pub(super) fn island<R>(self: &Rc<Self>, f: impl FnOnce(&mut Island, i64) -> R) -> Option<R> {
        let now = App::now();
        let out = self.island.borrow_mut().as_mut().map(|i| f(i, now));
        self.tick();
        out
    }

    /// Says `text` in the island for a moment; `shake` for a password that wasn't it.
    pub(super) fn say(self: &Rc<Self>, text: &str, shake: bool) {
        let (Some(app), Some(p)) = (self.app.upgrade(), self.paint.upgrade()) else { return };
        let width = draw::width(&p, &app.cfg, text, 14.0, NOTE).ceil();
        let Some(turn) = self.island(|i, now| i.say(text, width, shake, now)) else { return };
        if text.is_empty() { return; }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_millis(NOTE_MS), move || {
            if let Some(stage) = weak.upgrade() { stage.island(|i, now| i.quiet(turn, now)); }
        });
    }

    /// Starts to unlock at `now`: the island empties and the clock flies back into it.
    pub(super) fn leave(self: &Rc<Self>, now: i64) {
        let (Some(app), Some(p)) = (self.app.upgrade(), self.paint.upgrade()) else { return };
        self.left.set(Some(now));
        let w = rest(&p, &app).width;
        if let Some(i) = self.island.borrow_mut().as_mut() { i.leave(w, now); }
        let mut out = self.out.get();
        out.after(0.0, now, OUT_MS, BACK_MS, motion::EMPHASIZED_DECEL);
        self.out.set(out);
        self.tick();
    }

    /// Draws it until nothing moves any more.
    pub(super) fn tick(self: &Rc<Self>) {
        let Some(p) = self.paint.upgrade() else { return };
        p.queue_draw();
        if self.ticking.replace(true) { return; }
        let weak = Rc::downgrade(self);
        p.add_tick_callback(move |p, clock| {
            let Some(stage) = weak.upgrade() else { return glib::ControlFlow::Break };
            p.queue_draw();
            let now = clock.frame_time();
            stage.step(p, now);
            if stage.moving(now) { return glib::ControlFlow::Continue; }
            stage.ticking.set(false);
            glib::ControlFlow::Break
        });
    }

    fn moving(&self, now: i64) -> bool {
        self.begun.get().is_none_or(|at| part(at, now, DIM_MS) < 1.0)
            || self.came.get().is_some_and(|at| part(at, now, DIM_MS) < 1.0)
            || self.left.get().is_some_and(|at| part(at, now, OUT_MS + BACK_MS) < 1.0)
            || !self.out.get().settled(now)
            || self.island.borrow().as_ref().is_some_and(|i| i.moving(now))
    }

    /// Finds the wallpaper, and starts to move once it's there, or has taken too long.
    fn step(&self, p: &Paint, now: i64) {
        let Some(app) = self.app.upgrade() else { return };
        let (w, h) = (p.width() as f64, p.height() as f64);
        if w < 2.0 || h < 2.0 { return; }
        let moves = moves(&app);
        let had = self.picture.borrow().is_some();
        if (!had || self.size.get() != (w, h)) && let Some(found) = app.wallpapers.sharp(&self.output, w, h) {
            self.picture.replace(Some(found));
            self.size.set((w, h));
            // After the first picture it fades in.
            if !had && self.first.get().is_some() && moves { self.came.set(Some(now)); }
        }
        if self.island.borrow().is_none() {
            self.island.replace(Some(Island::new(rest(p, &app).width)));
        }
        let first = self.first.get().unwrap_or_else(|| { self.first.set(Some(now)); now });
        if self.begun.get().is_none() && (!moves || self.picture.borrow().is_some() || now - first >= WAIT_MS * 1000) {
            // Without animations it's all there at once.
            let at = if moves { now } else { now - 1_000_000 };
            self.begun.set(Some(at));
            if let Some(i) = self.island.borrow_mut().as_mut() { i.close(at); }
            let mut out = self.out.get();
            out.go(1.0, at, motion::MORPH_MS, motion::morph());
            self.out.set(out);
        }
        let here = self.begun.get().map_or(0.0, |at| smooth(part(at, now, DIM_MS)));
        self.actions.set_opacity(here * (1.0 - self.left.get().map_or(0.0, |at| smooth(part(at, now, OUT_MS)))));
    }

    fn draw(&self, s: &gtk::Snapshot) {
        let (Some(app), Some(p)) = (self.app.upgrade(), self.paint.upgrade()) else { return };
        let now = p.frame_clock().map(|c| c.frame_time()).unwrap_or_else(glib::monotonic_time);
        self.draw_at(s, &p, &app, now);
    }

    fn draw_at(&self, s: &gtk::Snapshot, p: &Paint, app: &App, now: i64) {
        let (w, h) = (p.width() as f64, p.height() as f64);
        if w < 2.0 || h < 2.0 { return; }
        self.step(p, now);
        let full = graphene::Rect::new(0.0, 0.0, w as f32, h as f32);
        // Until the wallpaper is there, a dark shade of the color taken from it.
        s.append_color(&app.palette_at(now).accent.mix(Rgb::new(0.0, 0.0, 0.0), 0.14).rgba(), &full);
        if let Some(picture) = self.picture.borrow().as_ref() {
            wallpaper(s, picture, &full, self.came.get().map_or(1.0, |at| smooth(part(at, now, DIM_MS))));
        }
        let dim = DIM * self.begun.get().map_or(0.0, |at| smooth(part(at, now, DIM_MS)));
        s.append_color(&gdk::RGBA::new(0.0, 0.0, 0.0, dim as f32), &full);
        if !self.main.get() { return; }
        let rest = rest(p, app);
        if let Some(i) = self.island.borrow().as_ref() { i.draw(s, p, app, &rest, now); }
        self.draw_clock(s, p, app, &rest, (w, h), now);
    }

    fn draw_clock(&self, s: &gtk::Snapshot, p: &Paint, app: &App, rest: &crate::intro::Rest, (w, h): (f64, f64), now: i64) {
        let out = self.out.get();
        let (e, still) = (out.value(now), out.settled(now));
        if still && e <= 0.0 {
            return small(s, p, app, rest, now);
        }
        let (px, mid) = large(h);
        let white = Rgb::new(1.0, 1.0, 1.0);
        let ink = white.mix(app.palette_at(now).ink_main, e.clamp(0.0, 1.0));
        let font = app.prefs.borrow().font_of("clock");
        let text = time(app);
        // Close to the island it casts none.
        let shade = 0.28 * e.clamp(0.0, 1.0);
        let shadowed = !kit::effects::reduced();
        if shadowed { s.push_shadow(&[gtk::gsk::Shadow::new(gdk::RGBA::new(0.0, 0.0, 0.0, shade as f32), 0.0, 2.0, 18.0)]); }
        if still {
            draw::in_font(&font, || draw::text(s, p, &app.cfg, &text, px, SMALL.1, ink, -w / 2.0, mid, 2.0 * w, pango::Alignment::Center));
        } else {
            let mut slot = self.clock.borrow_mut();
            let key = (text, w as i32, h as i32, font);
            if slot.as_ref().is_none_or(|c| c.key != key) {
                let from = Outline::all(cells(p, app, &key.0).into_iter().map(|(c, x, w)| draw::outline(p, &app.cfg, &c, SMALL.0, SMALL.1, (0.0, 0.0), x, rest.top + rest.depth / 2.0, w + 1.0, pango::Alignment::Left)));
                let mut to = Outline::default();
                draw::in_font(&key.3, || to = draw::outline(p, &app.cfg, &key.0, px, SMALL.1, (0.0, 0.0), -w / 2.0, mid, 2.0 * w, pango::Alignment::Center));
                *slot = Some(Clock { key, fly: Morph::new(from, to) });
            }
            if let Some(clock) = slot.as_ref() {
                clock.fly.at(e).iter().for_each(|(o, seen)| o.fill(s, &ink.alpha(*seen).rgba()));
            }
        }
        if shadowed { s.pop(); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: i64 = 1000;

    #[test]
    fn a_dot_for_each_character_until_there_are_enough() {
        assert_eq!([0, 1, 5, 12, 13, 400].map(dots), [0, 1, 5, 12, 12, 12]);
        assert_eq!((row(0), row(1), row(DOTS)), (LOCK_W, LOCK_W, 217.0));
        motion::apply(false);
        let mut i = Island::new(116.0);
        i.close(1);
        i.typed(3, 500 * MS);
        i.typed(5, 600 * MS);
        i.typed(4, 700 * MS);
        let there = |i: &Island, at: i64| i.dots.iter().filter(|d| d.value(at) > 0.5).count();
        assert_eq!(there(&i, 1200 * MS), 4);
        // Escape empties it.
        i.typed(0, 1300 * MS);
        assert_eq!((there(&i, 2000 * MS), i.w.value(2000 * MS), i.lock.value(2000 * MS)), (0, LOCK_W, 1.0));
    }

    #[test]
    fn what_is_typed_before_it_closes_stays() {
        motion::apply(false);
        let mut i = Island::new(116.0);
        i.typed(2, 1);
        i.close(50 * MS);
        assert_eq!((i.w.target(), i.lock.target(), i.dots[1].target()), (row(2), 0.0, 1.0));
    }

    #[test]
    fn the_dots_wait_for_the_answer_after_the_password_is_gone() {
        motion::apply(false);
        let mut i = Island::new(116.0);
        i.typed(6, 1);
        i.check(500 * MS);
        i.typed(0, 501 * MS);
        assert_eq!(i.typed, 6);
        assert!(i.moving(20_000 * MS));
        let turn = i.say("Incorrect password", 120.0, true, 900 * MS);
        assert_eq!((i.typed, i.w.target()), (0, LOCK_W + 120.0));
        // Typing takes the message away, and its end leaves the next one alone.
        i.typed(1, 1000 * MS);
        assert_eq!((i.w.target(), i.lock.target()), (LOCK_W, 0.0));
        let next = i.say("Authentication timed out", 150.0, true, 1100 * MS);
        i.quiet(turn, 1200 * MS);
        assert_eq!(i.note.target(), 1.0);
        i.quiet(next, 1300 * MS);
        assert_eq!((i.note.target(), i.w.target()), (0.0, LOCK_W));
    }

    #[test]
    fn it_leaves_as_the_desktop_has_it() {
        motion::apply(false);
        let mut i = Island::new(116.0);
        i.close(1);
        i.typed(8, 500 * MS);
        i.check(900 * MS);
        i.leave(116.0, 1400 * MS);
        let end = (1400 + OUT_MS + BACK_MS) * MS;
        assert_eq!((i.w.value(end), i.lock.value(end)), (116.0, 0.0));
        assert!(i.dots.iter().all(|d| d.value(1400 * MS + OUT_MS * MS) == 0.0));
        assert!(!i.moving(end));
    }
}
