//! The overview: the workspaces in the middle of the screen, five in a row, each window at its
//! place in them with its picture. It grows out of the island and goes back into it.
//! The panel in a corner (`spaces`) is the other choice, and opens this one when it's chosen.
use crate::app::App;
use crate::compositor;
use crate::config::{Opening, Windows};
use crate::draw::{self, Face};
use crate::fly::{self, Rect, Shape};
use crate::paint::Paint;
use crate::spaces::{self, CHIP_H, Chip, Target};
use crate::windowshot::Shots;
use gtk::{cairo, gdk, gio, glib, graphene, gsk, prelude::*};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use kit::motion::{self, Tween};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

const COLS: usize = 5;
const GAP: f64 = 6.0;
const PAD: f64 = 12.0;
const RADIUS: f64 = 28.0;
const CELL_R: f64 = 14.0;
const WINDOW_R: f64 = 8.0;
/// The app's icon: over a picture, and at most without one.
const BADGE: f64 = 22.0;
const ICON: f64 = 44.0;

fn inside(r: Rect, x: f64, y: f64) -> bool {
    x >= r.0 && x <= r.0 + r.2 && y >= r.1 && y <= r.1 + r.3
}

/// The first workspace of the page `active` is on, with `count` on each.
pub fn page(active: u64, count: u64) -> u64 {
    (active.max(1) - 1) / count.max(1) * count + 1
}

/// Where everything is, in the panel's own coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Grid {
    screen: (f64, f64),
    cell: (f64, f64),
    rows: usize,
    chips: usize,
}

impl Grid {
    /// For a screen with `area` left to windows, each workspace `scale` times that, and less
    /// where a row of them wouldn't fit.
    fn new(screen: (f64, f64), area: (f64, f64), scale: f64, count: u64, chips: usize) -> Grid {
        let rows = (count as usize).div_ceil(COLS).max(1);
        let below = if chips > 0 { GAP + CHIP_H } else { 0.0 };
        let wide = (screen.0 * 0.96 - 2.0 * PAD - (COLS - 1) as f64 * GAP) / COLS as f64 / area.0.max(1.0);
        let tall = (screen.1 * 0.9 - 2.0 * PAD - (rows - 1) as f64 * GAP - below) / rows as f64 / area.1.max(1.0);
        let k = scale.min(wide).min(tall).max(0.02);
        Grid { screen, cell: ((area.0 * k).round(), (area.1 * k).round()), rows, chips }
    }

    fn size(&self) -> (f64, f64) {
        let below = if self.chips > 0 { GAP + CHIP_H } else { 0.0 };
        (2.0 * PAD + COLS as f64 * self.cell.0 + (COLS - 1) as f64 * GAP, 2.0 * PAD + self.rows as f64 * self.cell.1 + (self.rows - 1) as f64 * GAP + below)
    }

    /// The panel on the screen.
    fn panel(&self) -> Rect {
        let (w, h) = self.size();
        (((self.screen.0 - w) / 2.0).round(), ((self.screen.1 - h) / 2.0).round(), w, h)
    }

    fn cell(&self, i: usize) -> Rect {
        self.at((i % COLS) as f64, (i / COLS) as f64)
    }

    fn at(&self, col: f64, row: f64) -> Rect {
        (PAD + col * (self.cell.0 + GAP), PAD + row * (self.cell.1 + GAP), self.cell.0, self.cell.1)
    }

    fn chip(&self, k: usize) -> Rect {
        let n = self.chips.max(1) as f64;
        let w = ((self.size().0 - 2.0 * PAD - (n - 1.0) * GAP) / n).min(self.cell.0);
        (PAD + k as f64 * (w + GAP), PAD + self.rows as f64 * (self.cell.1 + GAP), w, CHIP_H)
    }

    /// A window at `rect` on a screen with `area` for windows, in the cell of its workspace: at
    /// its place there, and never out of it.
    fn window(&self, i: usize, rect: Rect, area: Rect) -> Rect {
        let c = self.cell(i);
        let k = self.ratio(area);
        let (w, h) = ((rect.2 * k).clamp(8.0, c.2), (rect.3 * k).clamp(8.0, c.3));
        let x = ((rect.0 - area.0) * k).clamp(0.0, c.2 - w);
        let y = ((rect.1 - area.1) * k).clamp(0.0, c.3 - h);
        (c.0 + x, c.1 + y, w, h)
    }

    /// How much smaller windows of a screen with `area` for them are here.
    fn ratio(&self, area: Rect) -> f64 {
        (self.cell.0 / area.2.max(1.0)).min(self.cell.1 / area.3.max(1.0))
    }

    /// The `k`th of `n` windows whose places aren't known: side by side in even tiles.
    fn tile(&self, i: usize, k: usize, n: usize) -> Rect {
        let c = self.cell(i);
        let cols = (n as f64).sqrt().ceil().max(1.0) as usize;
        let rows = n.div_ceil(cols).max(1);
        let (w, h) = ((c.2 - (cols + 1) as f64 * GAP) / cols as f64, (c.3 - (rows + 1) as f64 * GAP) / rows as f64);
        (c.0 + GAP + (k % cols) as f64 * (w + GAP), c.1 + GAP + (k / cols) as f64 * (h + GAP), w, h)
    }
}

struct Win {
    id: u64,
    stable: String,
    app_id: String,
    icon: Option<gdk::Paintable>,
    rect: Rect,
}

struct Cell {
    idx: u64,
    target: Target,
    active: bool,
    windows: Vec<Win>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Spot {
    Cell(usize),
    Window(usize, usize),
    Special(usize),
}

struct Drag {
    window: u64,
    from: usize,
    start: (f64, f64),
    at: (f64, f64),
    moving: bool,
}

struct State {
    app: Rc<App>,
    window: gtk::Window,
    paint: Paint,
    output: String,
    open: bool,
    grid: Grid,
    /// Where it grows from, on the screen.
    from: Shape,
    cells: Vec<Cell>,
    chips: Vec<Chip>,
    shots: Option<Shots>,
    pictures: HashMap<String, gdk::MemoryTexture>,
    drag: Option<Drag>,
    /// Set when a drag ends so the click that follows it doesn't also pick.
    dropped: bool,
    hot: Option<Spot>,
    glow: Vec<Tween>,
    rise: Tween,
    /// The active workspace's column and row, which its ring slides to.
    ring: (Tween, Tween),
    ticking: bool,
    /// The workspace Super+Tab went to last while it's open.
    cursor: Option<u64>,
}

type Shared = Rc<RefCell<State>>;

thread_local! {
    static ONE: RefCell<Option<Shared>> = const { RefCell::new(None) };
}

fn one() -> Option<Shared> {
    ONE.with(|one| one.borrow().clone())
}

fn get(app: &Rc<App>) -> Shared {
    ONE.with(|one| one.borrow_mut().get_or_insert_with(|| build(app)).clone())
}

/// Super+Tab: opens it, and while it's open goes to the next workspace in use.
pub fn cycle(app: &Rc<App>) {
    let st = get(app);
    if !st.borrow().open {
        return show(&st, compositor::focused_output());
    }
    let next = {
        let mut s = st.borrow_mut();
        let used: Vec<(u64, u64)> = s.app.spaces.borrow().iter().filter(|sp| sp.output == s.output && (sp.filled || sp.active)).map(|sp| (sp.idx, sp.id)).collect();
        // Presses can come faster than the compositor reports the switch: go on from the last one.
        let at = s.cursor.or_else(|| s.cells.iter().find(|c| c.active).map(|c| c.idx));
        let next = spaces::next_used(&used, at);
        if let Some((idx, _)) = next { s.cursor = Some(idx); }
        next
    };
    if let Some((_, id)) = next {
        spaces::send(move || compositor::focus_space(id));
        load(&st);
        kick(&st);
    }
}

pub fn show_on(app: &Rc<App>, output: Option<String>) {
    let st = get(app);
    if !st.borrow().open {
        show(&st, output);
    }
}

/// The workspaces changed.
pub fn changed() {
    if let Some(st) = one().filter(|st| st.borrow().open) {
        load(&st);
        kick(&st);
    }
}

fn build(app: &Rc<App>) -> Shared {
    let window = gtk::Window::new();
    window.init_layer_shell();
    window.set_layer(Layer::Overlay);
    window.set_namespace(Some("digit-overview"));
    for e in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
        window.set_anchor(e, true);
    }
    window.set_exclusive_zone(-1);
    window.set_keyboard_mode(KeyboardMode::None);
    window.add_css_class("digit");
    let paint = Paint::new(-1, -1);
    window.set_child(Some(&paint));
    let st = Rc::new(RefCell::new(State {
        app: app.clone(),
        window: window.clone(),
        paint: paint.clone(),
        output: String::new(),
        open: false,
        grid: Grid::default(),
        from: Shape::default(),
        cells: Vec::new(),
        chips: Vec::new(),
        shots: None,
        pictures: HashMap::new(),
        drag: None,
        dropped: false,
        hot: None,
        glow: Vec::new(),
        rise: Tween::still(0.0),
        ring: (Tween::still(0.0), Tween::still(0.0)),
        ticking: false,
        cursor: None,
    }));
    let weak = Rc::downgrade(&st);
    paint.on_draw(move |s| {
        if let Some(st) = weak.upgrade() && let Ok(st) = st.try_borrow() {
            st.draw(s);
        }
    });
    let keys = gtk::EventControllerKey::new();
    let weak = Rc::downgrade(&st);
    keys.connect_key_pressed(move |_, key, _, _| {
        let Some(st) = weak.upgrade() else { return glib::Propagation::Proceed };
        match key {
            gdk::Key::Escape => close(&st),
            gdk::Key::Right | gdk::Key::Tab => nudge(&st, 1),
            gdk::Key::Left | gdk::Key::ISO_Left_Tab => nudge(&st, -1),
            gdk::Key::Down => nudge(&st, COLS as i32),
            gdk::Key::Up => nudge(&st, -(COLS as i32)),
            gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::space => {
                let hot = st.borrow().hot;
                if let Some(spot) = hot { pick(&st, spot); }
            }
            _ => return glib::Propagation::Proceed,
        }
        glib::Propagation::Stop
    });
    window.add_controller(keys);
    let motion = gtk::EventControllerMotion::new();
    let weak = Rc::downgrade(&st);
    motion.connect_motion(move |_, x, y| {
        let Some(st) = weak.upgrade() else { return };
        let at = match st.try_borrow() {
            Ok(s) if s.drag.as_ref().is_none_or(|d| !d.moving) => s.spot_at(x, y),
            _ => return,
        };
        hover(&st, at);
    });
    paint.add_controller(motion);
    let click = gtk::GestureClick::new();
    click.set_button(0);
    let weak = Rc::downgrade(&st);
    click.connect_released(move |g, _, x, y| {
        let Some(st) = weak.upgrade() else { return };
        if std::mem::take(&mut st.borrow_mut().dropped) {
            return;
        }
        let (at, on_panel) = { let s = st.borrow(); (s.spot_at(x, y), inside(s.grid.panel(), x, y)) };
        match (g.current_button(), at) {
            (gdk::BUTTON_PRIMARY, Some(spot)) => pick(&st, spot),
            (gdk::BUTTON_MIDDLE, Some(Spot::Window(i, j))) => {
                let id = st.borrow().cells[i].windows[j].id;
                after(&st, move || { kit::wm::close(id); });
            }
            _ if !on_panel => close(&st),
            _ => {}
        }
    });
    paint.add_controller(click);
    let drag = gtk::GestureDrag::new();
    let weak = Rc::downgrade(&st);
    drag.connect_drag_begin(move |_, x, y| {
        let Some(st) = weak.upgrade() else { return };
        let mut s = st.borrow_mut();
        s.dropped = false;
        s.drag = match s.spot_at(x, y) {
            Some(Spot::Window(i, j)) => Some(Drag { window: s.cells[i].windows[j].id, from: i, start: (x, y), at: (x, y), moving: false }),
            _ => None,
        };
    });
    let weak = Rc::downgrade(&st);
    drag.connect_drag_update(move |_, dx, dy| {
        let Some(st) = weak.upgrade() else { return };
        let over = {
            let mut s = st.borrow_mut();
            let Some(d) = s.drag.as_mut() else { return };
            if !d.moving && dx.hypot(dy) < 6.0 {
                return;
            }
            d.moving = true;
            d.at = (d.start.0 + dx, d.start.1 + dy);
            let (x, y) = d.at;
            s.cell_at(x, y).map(Spot::Cell)
        };
        hover(&st, over);
        st.borrow().paint.queue_draw();
    });
    let weak = Rc::downgrade(&st);
    drag.connect_drag_end(move |_, _, _| {
        let Some(st) = weak.upgrade() else { return };
        let moved = {
            let mut s = st.borrow_mut();
            let Some(d) = s.drag.take().filter(|d| d.moving) else { return };
            s.dropped = true;
            s.cell_at(d.at.0, d.at.1).filter(|&to| to != d.from).map(|to| (d.window, s.cells[to].target, s.output.clone()))
        };
        st.borrow().paint.queue_draw();
        if let Some((window, space, output)) = moved {
            after(&st, move || {
                match space {
                    Target::Id(id) => kit::wm::move_to_space(window, id),
                    Target::Index(idx) => kit::wm::move_to_space_index(window, idx, &output),
                };
            });
        }
    });
    paint.add_controller(drag);
    st
}

/// Asks the compositor for something that moves windows, and shows how it left them.
fn after(st: &Shared, job: impl FnOnce() + Send + 'static) {
    let weak = Rc::downgrade(st);
    glib::spawn_future_local(async move {
        let _ = gio::spawn_blocking(job).await;
        // It answers before the windows have moved, and a window may take its time to close.
        for ms in [120, 500] {
            glib::timeout_future(Duration::from_millis(ms)).await;
            let Some(st) = weak.upgrade().filter(|st| st.borrow().open) else { return };
            load(&st);
            kick(&st);
        }
    });
}

/// Reads the workspaces and their windows again.
fn load(st: &Shared) {
    let (windows, specials, areas) = (kit::wm::windows(), kit::wm::specials(), kit::wm::areas());
    let mut s = st.borrow_mut();
    let screen = s.screen();
    let wanted = s.app.prefs.borrow().overview;
    let scale = s.window.scale_factor().max(1);
    let apps = s.app.apps.clone();
    let whole = (0.0, 0.0, screen.0, screen.1);
    let mine = areas.get(&s.output).copied().unwrap_or(whole);
    s.chips = spaces::chips(specials, &s.output, &apps, scale);
    let grid = Grid::new(screen, (mine.2, mine.3), wanted.scale, wanted.count, s.chips.len());
    s.grid = grid;
    let niri = kit::wm::which() == kit::wm::Wm::Niri;
    let slots = slots(&s.app.spaces.borrow(), &s.output, wanted.count, niri, s.cursor);
    s.cells = slots.into_iter().enumerate().map(|(i, (idx, target, active))| {
        let here: Vec<&kit::wm::Win> = windows.iter().filter(|w| !w.minimized && target == Target::Id(w.space)).collect();
        // A floating window lies over the tiled ones, and a fullscreen one over all.
        let mut order: Vec<usize> = (0..here.len()).collect();
        order.sort_by_key(|&k| (here[k].fullscreen, here[k].floating, here[k].stamp));
        let windows = order.into_iter().map(|k| {
            let w = here[k];
            let area = areas.get(&w.output).copied().unwrap_or(mine);
            Win {
                id: w.id,
                // One kept out of screen sharing shows as its icon here too.
                stable: if w.private { String::new() } else { w.stable.clone() },
                app_id: w.app_id.clone(),
                icon: draw::app_icon(&apps, &w.app_id, ICON as i32, scale),
                rect: w.rect.map_or_else(|| grid.tile(i, k, here.len()), |r| grid.window(i, r, area)),
            }
        }).collect();
        Cell { idx, target, active, windows }
    }).collect();
    let n = s.cells.len();
    s.glow.resize(n, Tween::still(0.0));
    let gone = match s.hot {
        Some(Spot::Cell(i)) => i >= n,
        Some(Spot::Window(i, j)) => s.cells.get(i).is_none_or(|c| j >= c.windows.len()),
        Some(Spot::Special(k)) => k >= s.chips.len(),
        None => false,
    };
    if gone { s.hot = None; }
    if s.drag.as_ref().is_some_and(|d| !s.cells.iter().any(|c| c.windows.iter().any(|w| w.id == d.window))) {
        s.drag = None;
        s.dropped = true;
    }
    if let Some(i) = s.cells.iter().position(|c| c.active) {
        let now = glib::monotonic_time();
        let (col, row) = ((i % COLS) as f64, (i / COLS) as f64);
        s.ring.0.go(col, now, 280, motion::EMPHASIZED_DECEL);
        s.ring.1.go(row, now, 280, motion::EMPHASIZED_DECEL);
    }
    let ids: HashMap<String, f64> = s.cells.iter().flat_map(|c| &c.windows).filter(|w| !w.stable.is_empty())
        .map(|w| {
            let area = windows.iter().find(|x| x.id == w.id).and_then(|x| areas.get(&x.output)).copied().unwrap_or(mine);
            (w.stable.clone(), grid.ratio(area))
        }).collect();
    s.pictures.retain(|id, _| ids.contains_key(id));
    if let Some(shots) = &s.shots { shots.want(ids); }
}

/// The workspaces of the page shown on `output`: each one's number, where going there leads, and
/// whether it's the active one (`cursor`, once Super+Tab went there).
fn slots(all: &[compositor::Space], output: &str, count: u64, niri: bool, cursor: Option<u64>) -> Vec<(u64, Target, bool)> {
    let here = |s: &&compositor::Space| !niri || s.output == output;
    let active = cursor.or_else(|| all.iter().find(|s| s.output == output && s.active).map(|s| s.idx)).unwrap_or(1);
    let first = page(active, count);
    (first..first + count)
        .filter_map(|idx| match all.iter().filter(here).find(|s| s.idx == idx) {
            Some(s) => Some((idx, Target::Id(s.id), idx == active)),
            // niri has the workspaces it has, and always an empty one after them.
            None if niri => None,
            None => Some((idx, Target::Index(idx), idx == active)),
        })
        .collect()
}

fn show(st: &Shared, output: Option<String>) {
    let look = {
        let mut s = st.borrow_mut();
        let monitor = crate::screens::for_output(output.as_deref());
        s.output = monitor.as_ref().and_then(|m| m.connector()).map(|c| c.to_string()).unwrap_or_default();
        if !s.window.is_visible() {
            s.window.set_monitor(monitor.as_ref());
        }
        s.open = true;
        (s.cursor, s.hot, s.drag, s.dropped) = (None, None, None, false);
        let look = s.app.prefs.borrow().overview;
        let now = glib::monotonic_time();
        match look.open {
            Opening::None => s.rise.set(1.0),
            Opening::Fade => s.rise.go(1.0, now, 240, motion::STANDARD),
            Opening::Grow => {
                s.from = fly::origin(&s.app, &s.output, s.screen().0, true);
                fly::leave(&s.app, &s.output);
                fly::out(&mut s.rise, now);
            }
        }
        // As with the menu bar's menus, keep the keyboard here: Hyprland's
        // focus-follows-mouse must not dismiss a panel opened by a shortcut.
        s.window.set_keyboard_mode(KeyboardMode::Exclusive);
        look
    };
    if look.windows != Windows::Icons {
        let (shots, pictures) = Shots::start(look.windows == Windows::Live);
        st.borrow_mut().shots = Some(shots);
        let weak = Rc::downgrade(st);
        glib::spawn_future_local(async move {
            while let Ok(p) = pictures.recv().await {
                let Some(st) = weak.upgrade() else { return };
                let mut s = st.borrow_mut();
                if s.shots.is_none() { return; }
                let texture = gdk::MemoryTexture::new(p.w as i32, p.h as i32, gdk::MemoryFormat::B8g8r8a8Premultiplied, &glib::Bytes::from_owned(p.data), p.w * 4);
                s.pictures.insert(p.window, texture);
                s.paint.queue_draw();
            }
        });
    }
    load(st);
    {
        let mut s = st.borrow_mut();
        // It opens on the active workspace, with nothing to slide from.
        let active = s.cells.iter().position(|c| c.active);
        s.hot = active.map(Spot::Cell);
        for (i, g) in s.glow.iter_mut().enumerate() {
            g.set(if Some(i) == active { 1.0 } else { 0.0 });
        }
        let (col, row) = (s.ring.0.target(), s.ring.1.target());
        s.ring.0.set(col);
        s.ring.1.set(row);
    }
    let window = st.borrow().window.clone();
    window.present();
    region(st);
    kick(st);
}

fn close(st: &Shared) {
    {
        let mut s = st.borrow_mut();
        if !s.open {
            return;
        }
        s.open = false;
        s.shots = None;
        s.drag = None;
        let now = glib::monotonic_time();
        let how = s.app.prefs.borrow().overview.open;
        match how {
            Opening::None => s.rise.set(0.0),
            Opening::Fade => s.rise.go(0.0, now, 160, motion::STANDARD),
            Opening::Grow => {
                fly::back(&mut s.rise, now);
                let weak = Rc::downgrade(st);
                fly::land(&s.app, s.output.clone(), move || weak.upgrade().is_none_or(|st| !st.borrow().open));
            }
        }
        s.window.set_keyboard_mode(KeyboardMode::None);
    }
    region(st);
    kick(st);
}

fn pick(st: &Shared, spot: Spot) {
    let output = st.borrow().output.clone();
    let job: Option<Box<dyn FnOnce() + Send>> = {
        let s = st.borrow();
        match spot {
            Spot::Cell(i) => s.cells.get(i).map(|c| c.target).map(|t| Box::new(move || match t {
                Target::Id(id) => compositor::focus_space(id),
                Target::Index(idx) => { kit::wm::focus_space_index(idx, &output); }
            }) as _),
            Spot::Window(i, j) => s.cells.get(i).and_then(|c| c.windows.get(j)).map(|w| w.id).map(|id| Box::new(move || compositor::focus_after_panel(id)) as _),
            Spot::Special(k) => s.chips.get(k).map(|c| c.name.clone()).map(|name| Box::new(move || { kit::wm::toggle_special(&name); }) as _),
        }
    };
    close(st);
    if let Some(job) = job { spaces::send(job); }
}

fn hover(st: &Shared, at: Option<Spot>) {
    {
        let mut s = st.borrow_mut();
        if s.hot == at {
            return;
        }
        s.hot = at;
        let cell = match at { Some(Spot::Cell(i) | Spot::Window(i, _)) => Some(i), _ => None };
        let now = glib::monotonic_time();
        for (i, g) in s.glow.iter_mut().enumerate() {
            let on = cell == Some(i);
            g.go(if on { 1.0 } else { 0.0 }, now, if on { motion::HOVER_IN_MS } else { motion::HOVER_OUT_MS }, motion::STANDARD);
        }
        s.paint.set_cursor_from_name(at.is_some().then_some("pointer"));
    }
    kick(st);
}

fn nudge(st: &Shared, by: i32) {
    let next = {
        let s = st.borrow();
        let n = s.cells.len() as i32;
        if n == 0 {
            return;
        }
        let at = match s.hot {
            Some(Spot::Cell(i) | Spot::Window(i, _)) => i as i32,
            _ => s.cells.iter().position(|c| c.active).unwrap_or(0) as i32,
        };
        // Up and down keep to their column.
        if by.abs() > 1 && !(0..n).contains(&(at + by)) { at } else { (at + by).clamp(0, n - 1) }
    };
    hover(st, Some(Spot::Cell(next as usize)));
}

fn region(st: &Shared) {
    let s = st.borrow();
    let Some(surface) = s.window.surface() else { return };
    let (w, h) = s.screen();
    let all = cairo::RectangleInt::new(0, 0, w as i32, h as i32);
    surface.set_input_region(Some(&if s.open { cairo::Region::create_rectangle(&all) } else { cairo::Region::create() }));
}

fn kick(st: &Shared) {
    let paint = {
        let mut s = st.borrow_mut();
        s.paint.queue_draw();
        if std::mem::replace(&mut s.ticking, true) {
            return;
        }
        s.paint.clone()
    };
    let weak = Rc::downgrade(st);
    paint.add_tick_callback(move |w, clock| {
        let Some(st) = weak.upgrade() else { return glib::ControlFlow::Break };
        let Ok(mut s) = st.try_borrow_mut() else { return glib::ControlFlow::Continue };
        let now = clock.frame_time();
        w.queue_draw();
        if [&s.rise, &s.ring.0, &s.ring.1].into_iter().chain(&s.glow).any(|t| !t.settled(now)) {
            return glib::ControlFlow::Continue;
        }
        s.ticking = false;
        if !s.open && s.window.is_visible() {
            let window = s.window.clone();
            s.cells.clear();
            s.glow.clear();
            s.pictures.clear();
            draw::forget(&s.paint);
            drop(s);
            window.set_visible(false);
            glib::idle_add_local_once(move || {
                if one().is_some_and(|st| st.try_borrow().is_ok_and(|s| !s.open)) {
                    let gone = ONE.with(|one| one.borrow_mut().take());
                    window.destroy();
                    drop(gone);
                    App::trim();
                }
            });
        }
        glib::ControlFlow::Break
    });
}

impl State {
    fn screen(&self) -> (f64, f64) {
        let monitor = crate::screens::for_output(Some(&self.output));
        monitor.map_or((1920.0, 1080.0), |m| (m.geometry().width() as f64, m.geometry().height() as f64))
    }

    fn cell_at(&self, x: f64, y: f64) -> Option<usize> {
        let p = self.grid.panel();
        (0..self.cells.len()).find(|&i| inside(self.grid.cell(i), x - p.0, y - p.1))
    }

    fn spot_at(&self, x: f64, y: f64) -> Option<Spot> {
        let p = self.grid.panel();
        let (px, py) = (x - p.0, y - p.1);
        if let Some(k) = (0..self.chips.len()).find(|&k| inside(self.grid.chip(k), px, py)) {
            return Some(Spot::Special(k));
        }
        let i = self.cell_at(x, y)?;
        // The one drawn last is on top.
        let j = self.cells[i].windows.iter().rposition(|w| inside(w.rect, px, py));
        Some(j.map_or(Spot::Cell(i), |j| Spot::Window(i, j)))
    }

    fn draw(&self, s: &gtk::Snapshot) {
        let now = self.paint.frame_clock().map(|c| c.frame_time()).unwrap_or_else(glib::monotonic_time);
        let rise = self.rise.value(now).max(0.0);
        if rise < 0.003 {
            return;
        }
        let look = self.app.prefs.borrow().overview;
        let pal = self.app.palette_at(now);
        let round = self.app.round();
        let to = self.grid.panel();
        let (rect, radius, body, inner) = opened(look.open, self.from, to, RADIUS * round, rise);
        s.push_opacity(body);
        let shape = draw::round(rect.0, rect.1, rect.2, rect.3, radius);
        let (under, dark) = if look.open == Opening::Grow { (draw::round(to.0, to.1, to.2, to.3, RADIUS * round), fly::shadow(rise)) } else { (shape, rise) };
        s.append_outset_shadow(&under, &gdk::RGBA::new(0.0, 0.0, 0.0, 0.34 * dark as f32), 0.0, 10.0, 0.0, 30.0);
        draw::fill(s, &shape, pal.body.alpha(1.0));
        s.push_rounded_clip(&shape);
        s.push_opacity(inner);
        s.save();
        s.translate(&graphene::Point::new(rect.0 as f32, rect.1 as f32));
        let k = (rect.2 / to.2) as f32;
        s.scale(k, k);
        self.contents(s, now, &pal, round);
        s.restore();
        s.pop();
        s.pop();
        s.pop();
    }

    fn contents(&self, s: &gtk::Snapshot, now: i64, pal: &kit::palette::Palette, round: f64) {
        let cfg = &self.app.cfg;
        let lifted = self.drag.as_ref().filter(|d| d.moving);
        for (i, cell) in self.cells.iter().enumerate() {
            let r = self.grid.cell(i);
            let glow = self.glow.get(i).map_or(0.0, |g| g.value(now).clamp(0.0, 1.0));
            draw::fill(s, &draw::round(r.0, r.1, r.2, r.3, CELL_R * round), pal.ink_main.alpha(0.07 + 0.07 * glow));
            draw::centered(s, &self.paint, cfg, &cell.idx.to_string(), (r.3 * 0.3).round(), Face::Number(600), pal.ink_main.alpha(0.2), r.0 + r.2 / 2.0, r.1 + r.3 / 2.0);
        }
        let (col, row) = (self.ring.0.value(now), self.ring.1.value(now));
        for (i, cell) in self.cells.iter().enumerate() {
            let r = self.grid.cell(i);
            // Windows keep to the corners of their workspace.
            s.push_rounded_clip(&draw::round(r.0, r.1, r.2, r.3, CELL_R * round));
            for (j, w) in cell.windows.iter().enumerate() {
                if lifted.is_none_or(|d| d.window != w.id) {
                    self.window(s, w, w.rect, self.hot == Some(Spot::Window(i, j)), pal, round);
                }
            }
            s.pop();
        }
        if self.cells.iter().any(|c| c.active) {
            let r = self.grid.at(col, row);
            let ring = draw::round(r.0, r.1, r.2, r.3, CELL_R * round);
            s.append_border(&ring, &[2.0; 4], &[pal.accent.rgba(); 4]);
        }
        for (k, chip) in self.chips.iter().enumerate() {
            let (x, y, w, _) = self.grid.chip(k);
            chip.draw(s, &self.paint, cfg, pal, (x, y, w), if self.hot == Some(Spot::Special(k)) { 1.0 } else { 0.0 });
        }
        // The window being moved is over everything, under the pointer where it was taken.
        if let Some(d) = lifted && let Some(w) = self.cells.iter().flat_map(|c| &c.windows).find(|w| w.id == d.window) {
            let r = (w.rect.0 + d.at.0 - d.start.0, w.rect.1 + d.at.1 - d.start.1, w.rect.2, w.rect.3);
            s.push_opacity(0.92);
            self.window(s, w, r, true, pal, round);
            s.pop();
        }
    }

    fn window(&self, s: &gtk::Snapshot, w: &Win, r: Rect, hot: bool, pal: &kit::palette::Palette, round: f64) {
        let shape = draw::round(r.0, r.1, r.2, r.3, (WINDOW_R * round).min(r.2 / 2.0).min(r.3 / 2.0));
        let picture = self.pictures.get(&w.stable);
        s.push_rounded_clip(&shape);
        draw::fill(s, &shape, pal.body.mix(pal.ink_main, 0.84).alpha(1.0));
        if let Some(p) = picture {
            s.append_scaled_texture(p, gsk::ScalingFilter::Linear, &graphene::Rect::new(r.0 as f32, r.1 as f32, r.2 as f32, r.3 as f32));
        }
        if hot { draw::fill(s, &shape, pal.ink_main.alpha(0.12)); }
        s.pop();
        let small = r.2.min(r.3);
        let (size, x, y) = if picture.is_some() {
            let size = BADGE.min(small * 0.5);
            (size, r.0 + 6.0, r.1 + r.3 - size - 6.0)
        } else {
            let size = ICON.min(small * 0.6);
            (size, r.0 + (r.2 - size) / 2.0, r.1 + (r.3 - size) / 2.0)
        };
        match &w.icon {
            Some(p) => draw::paintable(s, p, x, y, size),
            None => draw::monogram(s, &self.paint, &self.app.cfg, &crate::apps::pretty(&w.app_id), x, y, size, pal.raised, pal.ink_main),
        }
    }
}

/// The panel `k` of the way open: where it is, its corners, and how much of it and of what's
/// on it shows.
fn opened(how: Opening, from: Shape, to: Rect, radius: f64, k: f64) -> (Rect, f64, f64, f64) {
    match how {
        Opening::Grow => {
            let at = fly::at(from, Shape { rect: to, r: radius }, k);
            (at.rect, at.r, fly::body(k), fly::inside(k))
        }
        _ => {
            let z = 0.97 + 0.03 * k;
            ((to.0 + to.2 * (1.0 - z) / 2.0, to.1 + to.3 * (1.0 - z) / 2.0, to.2 * z, to.3 * z), radius, k, 1.0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compositor::Space;

    fn grid(count: u64, chips: usize) -> Grid {
        Grid::new((1920.0, 1080.0), (1920.0, 1042.0), 0.18, count, chips)
    }

    #[test]
    fn workspaces_come_in_pages() {
        assert_eq!([1, 10, 11, 20, 21].map(|n| page(n, 10)), [1, 1, 11, 11, 21]);
        assert_eq!([5, 6].map(|n| page(n, 5)), [1, 6]);
        assert_eq!(page(0, 10), 1);
    }

    #[test]
    fn the_panel_is_in_the_middle_and_fits_any_screen() {
        for (screen, area) in [((1920.0, 1080.0), (1920.0, 1042.0)), ((1080.0, 1920.0), (1080.0, 1882.0)), ((1280.0, 720.0), (1280.0, 682.0)), ((3440.0, 1440.0), (3440.0, 1402.0))] {
            for scale in [0.14, 0.18, 0.22] {
                for (count, chips) in [(5, 0), (10, 0), (10, 3)] {
                    let g = Grid::new(screen, area, scale, count, chips);
                    let (x, y, w, h) = g.panel();
                    assert!(x >= 0.0 && y >= 0.0 && x + w <= screen.0 && y + h <= screen.1, "{screen:?} {scale} {count}");
                    assert!((x + w / 2.0 - screen.0 / 2.0).abs() <= 1.0 && (y + h / 2.0 - screen.1 / 2.0).abs() <= 1.0);
                    let last = g.cell(count as usize - 1);
                    assert!((last.0 + last.2 + PAD - w).abs() < 0.01);
                    assert_eq!(last.1 + last.3 + PAD + if chips > 0 { GAP + CHIP_H } else { 0.0 }, h);
                }
            }
        }
        assert_eq!(grid(10, 0).cell, (346.0, 188.0), "as large as in quickshell");
    }

    #[test]
    fn windows_lie_at_their_place_and_never_out_of_their_workspace() {
        let (g, area) = (grid(10, 0), (0.0, 38.0, 1920.0, 1042.0));
        let seven = g.cell(6);
        let half = g.window(6, (960.0, 38.0, 960.0, 1042.0), area);
        assert!((half.0 - seven.0 - seven.2 / 2.0).abs() < 1.0 && (half.2 - seven.2 / 2.0).abs() < 1.0);
        for r in [(-500.0, -500.0, 300.0, 300.0), (1900.0, 1070.0, 800.0, 600.0), (0.0, 0.0, 9000.0, 9000.0), (10.0, 50.0, 0.0, 0.0)] {
            let w = g.window(6, r, area);
            assert!(w.0 >= seven.0 && w.1 >= seven.1 && w.0 + w.2 <= seven.0 + seven.2 + 0.01 && w.1 + w.3 <= seven.1 + seven.3 + 0.01, "{r:?} {w:?}");
        }
        // One on another, larger screen is taken from that screen's corner.
        let other = (1920.0, 0.0, 2560.0, 1440.0);
        let w = g.window(0, (1920.0, 0.0, 2560.0, 1440.0), other);
        assert_eq!((w.0, w.1), (g.cell(0).0, g.cell(0).1));
        assert!(w.2 <= g.cell.0 + 0.01 && w.3 <= g.cell.1 + 0.01);
    }

    #[test]
    fn windows_without_a_place_share_the_workspace_evenly() {
        let g = grid(10, 0);
        for n in 1..=9 {
            let c = g.cell(3);
            let all: Vec<Rect> = (0..n).map(|k| g.tile(3, k, n)).collect();
            for (k, a) in all.iter().enumerate() {
                assert!(a.0 >= c.0 && a.1 >= c.1 && a.0 + a.2 <= c.0 + c.2 && a.1 + a.3 <= c.1 + c.3 && a.2 > 0.0 && a.3 > 0.0);
                assert!(all.iter().skip(k + 1).all(|b| a.0 + a.2 <= b.0 || b.0 + b.2 <= a.0 || a.1 + a.3 <= b.1 || b.1 + b.3 <= a.1), "{n}");
            }
        }
    }

    #[test]
    fn every_number_shows_and_leads_to_its_workspace() {
        let space = |id: u64, idx: u64, output: &str, active: bool| Space { id, idx, output: output.into(), active, focused: active, filled: true, covered: false, tiled: false, full: false };
        let all = [space(2, 2, "A", true), space(3, 3, "B", true), space(12, 12, "A", false)];
        let s = slots(&all, "A", 10, false, None);
        assert_eq!(s.len(), 10);
        assert_eq!(&s[..3], &[(1, Target::Index(1), false), (2, Target::Id(2), true), (3, Target::Id(3), false)]);
        // Super+Tab to the next page shows it before the compositor says so.
        let s = slots(&all, "A", 10, false, Some(12));
        assert_eq!((s[0].0, s.iter().filter(|c| c.2).map(|c| c.0).collect::<Vec<_>>()), (11, vec![12]));
        // niri numbers each screen's own, and shows only those there are.
        let niri = [space(70, 1, "A", false), space(71, 2, "A", true), space(80, 1, "B", true)];
        assert_eq!(slots(&niri, "A", 10, true, None), [(1, Target::Id(70), false), (2, Target::Id(71), true)]);
    }

    #[test]
    fn it_grows_from_the_island_and_ends_in_the_middle_whichever_way_it_opens() {
        let (from, to) = (Shape { rect: (836.0, 5.0, 248.0, 28.0), r: 14.0 }, grid(10, 0).panel());
        let start = opened(Opening::Grow, from, to, RADIUS, 0.0);
        assert_eq!((start.0, start.1, start.3), (from.rect, 14.0, 0.0));
        for how in [Opening::Grow, Opening::Fade, Opening::None] {
            let end = opened(how, from, to, RADIUS, 1.0);
            assert!((end.0.0 - to.0).abs() < 0.01 && (end.0.2 - to.2).abs() < 0.01);
            assert_eq!((end.1, end.2, end.3), (RADIUS, 1.0, 1.0));
        }
    }
}
