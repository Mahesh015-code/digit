//! The selected image or files, large, on a surface of its own beside the clipboard list.

use super::clips::{self, Raw};
use super::*;
use crate::clip::{Clip, Data, Source};
use crate::paint::Paint;

const PANE: f64 = 320.0;
const NARROWEST: f64 = 200.0;
/// Space kept between the pane and the screen's edge.
const EDGE: f64 = 16.0;
const CAPTION: f64 = 44.0;
const LOWEST: f64 = 120.0;
const ICON: f64 = 96.0;
const FILE_ROW: f64 = 36.0;
const FILES: usize = 9;
/// Arrowing past entries shouldn't decode each of them.
const DWELL_MS: u64 = 60;

enum Body {
    Picture { texture: gdk::Texture, w: f64, h: f64, name: String, detail: String },
    File { icon: Option<gdk::Paintable>, name: String, detail: String },
    Files { rows: Vec<(Option<gdk::Paintable>, String)>, more: usize },
}

impl Body {
    fn height(&self) -> f64 {
        match self {
            Body::Picture { h, .. } => (h + 2.0 * INSET + CAPTION).max(LOWEST),
            Body::File { .. } => ICON + 40.0 + CAPTION + 2.0 * INSET,
            Body::Files { rows, more } => (rows.len() + usize::from(*more > 0)) as f64 * FILE_ROW + 2.0 * INSET,
        }
    }
}

/// What the worker found; icons are looked up back on the main thread.
enum Found {
    Picture(gdk::Texture, String, String),
    File(Raw, String, String),
    Files(Vec<(Raw, String)>, usize),
}

struct Inner {
    app: Rc<App>,
    window: gtk::Window,
    paint: Paint,
    fade: Tween,
    rise: Tween,
    height: Tween,
    swap: Tween,
    now: Option<Body>,
    old: Option<Body>,
    width: f64,
    entry: Option<u64>,
    turn: u64,
    open: bool,
    ticking: bool,
    region: (i32, i32),
}

#[derive(Clone)]
pub(super) struct Preview(Rc<RefCell<Inner>>);

/// How wide the pane can be on a screen this wide, if it fits beside the list at all.
fn width(screen: f64) -> Option<f64> {
    let room = (screen - WIDTH) / 2.0 - GAP - EDGE;
    (room >= NARROWEST).then(|| room.min(PANE).floor())
}

/// The largest size that fits, never larger than the image is.
fn fitted(w: f64, h: f64, max_w: f64, max_h: f64) -> (f64, f64) {
    let k = (max_w / w).min(max_h / h).min(1.0);
    ((w * k).round().max(1.0), (h * k).round().max(1.0))
}

fn room(width: f64) -> (f64, f64) {
    (width - 2.0 * INSET, MAX_PANEL - 2.0 * INSET - CAPTION)
}

fn find(data: &Data, source: Option<Source>, width: f64, scale: i32) -> Option<Found> {
    let (max_w, max_h) = room(width);
    let px = |w: usize, h: usize| {
        let (w, h) = fitted(w as f64, h as f64, max_w, max_h);
        (w.max(h) * f64::from(scale)).ceil() as i32
    };
    match data {
        Data::Text(_) => None,
        Data::Image(i) => {
            let texture = crate::images::decode(&source?.read()?, px(i.width, i.height))?;
            Some(Found::Picture(texture, format!("{} × {}", i.width, i.height), glib::format_size(i.bytes as u64).to_string()))
        }
        Data::Files(f) if f.len() == 1 => {
            let path = clips::path(&f[0])?;
            let raw = clips::examine(&path);
            let (name, folder) = (clips::name(&f[0]), path.parent().map(home).unwrap_or_default());
            if raw.gone { return Some(Found::File(raw, name, "No longer there".into())); }
            let size = std::fs::metadata(&path).ok().filter(|m| m.is_file()).map(|m| glib::format_size(m.len()).to_string());
            let detail = size.map_or(folder.clone(), |s| format!("{s} · {folder}"));
            if clips::is_picture(raw.kind.as_deref()) && clips::modest(&path)
                && let Ok(s) = imagesize::size(&path)
                && let Some(t) = std::fs::read(&path).ok().and_then(|b| crate::images::decode(&b, px(s.width, s.height))) {
                return Some(Found::Picture(t, name, format!("{} × {} · {detail}", s.width, s.height)));
            }
            Some(Found::File(raw, name, detail))
        }
        Data::Files(f) => {
            let shown = if f.len() > FILES + 1 { FILES } else { f.len() };
            let rows = f[..shown].iter().map(|u| (clips::path(u).map_or(Raw { picture: None, kind: None, gone: true }, |p| clips::examine(&p)), clips::name(u))).collect();
            Some(Found::Files(rows, f.len() - shown))
        }
    }
}

fn home(path: &std::path::Path) -> String {
    match path.strip_prefix(glib::home_dir()) {
        Ok(p) if p.as_os_str().is_empty() => "~".into(),
        Ok(p) => format!("~/{}", p.display()),
        Err(_) => path.display().to_string(),
    }
}

fn icon(raw: &Raw, size: i32, scale: i32) -> Option<gdk::Paintable> {
    if let Some(t) = &raw.picture { return Some(t.clone().upcast()); }
    let icon = gio::content_type_get_icon(raw.kind.as_deref()?);
    let theme = gtk::IconTheme::for_display(&gdk::Display::default()?);
    Some(theme.lookup_by_gicon(&icon, size, scale, gtk::TextDirection::Ltr, gtk::IconLookupFlags::empty()).upcast())
}

fn body(found: Found, width: f64, scale: i32) -> Body {
    match found {
        Found::Picture(texture, name, detail) => {
            let (max_w, max_h) = room(width);
            let (w, h) = fitted(f64::from(texture.width()) / f64::from(scale), f64::from(texture.height()) / f64::from(scale), max_w, max_h);
            Body::Picture { texture, w, h, name, detail }
        }
        Found::File(raw, name, detail) => Body::File { icon: icon(&raw, ICON as i32, scale), name, detail },
        Found::Files(rows, more) => Body::Files { rows: rows.into_iter().map(|(raw, name)| (icon(&raw, 24, scale), name)).collect(), more },
    }
}

impl Preview {
    pub(super) fn new(app: &Rc<App>, on_click: impl Fn() + 'static) -> Self {
        let window = gtk::Window::new();
        window.init_layer_shell();
        window.set_layer(Layer::Overlay);
        window.set_namespace(Some("digit-launcher-preview"));
        window.set_anchor(Edge::Top, true);
        window.set_anchor(Edge::Left, true);
        window.set_exclusive_zone(-1);
        window.set_keyboard_mode(KeyboardMode::None);
        window.add_css_class("digit");
        let paint = Paint::new((PANE + 2.0 * PAD) as i32, (MAX_PANEL + 2.0 * PAD) as i32);
        window.set_child(Some(&paint));
        let still = Tween::still;
        let me = Preview(Rc::new(RefCell::new(Inner {
            app: app.clone(), window, paint: paint.clone(), fade: still(0.0), rise: still(0.0), height: still(0.0), swap: still(1.0),
            now: None, old: None, width: PANE, entry: None, turn: 0, open: false, ticking: false, region: (0, 0),
        })));
        let weak = Rc::downgrade(&me.0);
        paint.on_draw(move |s| {
            if let Some(inner) = weak.upgrade() { inner.borrow().draw(s, glib::monotonic_time()); }
        });
        let click = gtk::GestureClick::new();
        click.connect_released(move |_, _, _, _| on_click());
        paint.add_controller(click);
        me
    }

    pub(super) fn show(&self, clip: &Rc<Clip>, monitor: &gdk::Monitor, top: i32) {
        let screen = f64::from(monitor.geometry().width());
        let Some(width) = width(screen) else { return self.hide() };
        let turn = {
            let mut p = self.0.borrow_mut();
            if p.entry == Some(clip.id) { return; }
            p.entry = Some(clip.id);
            p.turn += 1;
            if !p.window.is_visible() {
                p.width = width;
                p.window.set_monitor(Some(monitor));
                p.window.set_margin(Edge::Left, ((screen + WIDTH) / 2.0 + GAP - PAD) as i32);
                p.window.set_margin(Edge::Top, top + (PANEL_TOP - PAD) as i32);
            }
            p.turn
        };
        let (me, clip, scale) = (self.clone(), clip.clone(), monitor.scale_factor().max(crate::images::scale()));
        glib::spawn_future_local(async move {
            glib::timeout_future(Duration::from_millis(DWELL_MS)).await;
            if me.0.borrow().turn != turn { return; }
            let (data, source, width) = (clip.data.clone(), clip.source(), me.0.borrow().width);
            let found = gio::spawn_blocking(move || find(&data, source, width, scale)).await.ok().flatten();
            // The selection moved on while this was read.
            if me.0.borrow().turn != turn { return; }
            match found {
                Some(found) => me.put(body(found, width, scale)),
                None => me.hide(),
            }
        });
    }

    fn put(&self, body: Body) {
        let window = {
            let mut p = self.0.borrow_mut();
            let now = glib::monotonic_time();
            let height = body.height();
            if p.open {
                p.old = p.now.replace(body);
                p.swap.set(0.0);
                p.swap.go(1.0, now, 180, motion::STANDARD);
                p.height.go(height, now, 180, motion::STANDARD);
            } else {
                p.old = None;
                p.now = Some(body);
                p.swap.set(1.0);
                p.height.set(height);
                p.open = true;
                p.fade.go(1.0, now, 240, motion::STANDARD);
                p.rise.go(1.0, now, 560, motion::SETTLE);
            }
            p.window.clone()
        };
        window.present();
        self.kick();
    }

    pub(super) fn hide(&self) {
        {
            let mut p = self.0.borrow_mut();
            p.entry = None;
            p.turn += 1;
            if !p.open { return; }
            p.open = false;
            let now = glib::monotonic_time();
            p.fade.go(0.0, now, 200, motion::STANDARD);
            p.rise.go(0.0, now, motion::PANEL_CLOSE_MS, motion::LEAVE);
        }
        self.kick();
    }

    fn kick(&self) {
        let paint = {
            let mut p = self.0.borrow_mut();
            if std::mem::replace(&mut p.ticking, true) { return; }
            p.paint.clone()
        };
        let weak = Rc::downgrade(&self.0);
        paint.add_tick_callback(move |w, clock| {
            let Some(inner) = weak.upgrade() else { return glib::ControlFlow::Break };
            let Ok(mut p) = inner.try_borrow_mut() else { return glib::ControlFlow::Continue };
            w.queue_draw();
            if p.step(clock.frame_time()) { return glib::ControlFlow::Continue; }
            p.ticking = false;
            glib::ControlFlow::Break
        });
    }
}

impl Inner {
    fn step(&mut self, now: i64) -> bool {
        // Only the pane takes clicks, not the shadow around it.
        let region = if self.open { (self.width as i32, self.height.target() as i32) } else { (0, 0) };
        if region != self.region && let Some(surface) = self.window.surface() {
            surface.set_input_region(Some(&cairo::Region::create_rectangle(&cairo::RectangleInt::new(PAD as i32, PAD as i32, region.0, region.1))));
            self.region = region;
        }
        if self.swap.settled(now) { self.old = None; }
        let moving = [&self.fade, &self.rise, &self.height, &self.swap].iter().any(|t| !t.settled(now)) || self.app.palette_moving(now);
        if !moving && !self.open {
            let window = self.window.clone();
            glib::idle_add_local_once(move || window.set_visible(false));
            (self.now, self.old, self.region) = (None, None, (0, 0));
            draw::forget(&self.paint);
        }
        moving
    }

    fn draw(&self, s: &gtk::Snapshot, now: i64) {
        let fade = self.fade.value(now).clamp(0.0, 1.0);
        if fade < 0.003 { return; }
        let pal = self.app.palette_at(now);
        s.push_opacity(fade);
        s.save();
        let dy = if self.open { -10.0 } else { -6.0 } * (1.0 - self.rise.value(now));
        s.translate(&graphene::Point::new(0.0, dy.round() as f32));
        let height = self.height.value(now);
        let radius = crate::metrics::scaled(PANEL_R, self.app.round(), height);
        let pane = rounded(PAD, PAD, self.width, height, radius);
        slab(s, &pane, pal.body);
        s.push_rounded_clip(&pane);
        let swap = self.swap.value(now).clamp(0.0, 1.0);
        for (body, alpha) in [(&self.old, 1.0 - swap), (&self.now, swap)] {
            let Some(body) = body.as_ref().filter(|_| alpha > 0.003) else { continue };
            s.push_opacity(alpha);
            self.body(s, &pal, body, crate::metrics::nested(radius, INSET));
            s.pop();
        }
        s.pop();
        s.restore();
        s.pop();
    }

    fn body(&self, s: &gtk::Snapshot, pal: &Palette, body: &Body, radius: f64) {
        let (cfg, paint) = (&self.app.cfg, &self.paint);
        let (left, wide) = (PAD + INSET + 8.0, self.width - 2.0 * INSET - 16.0);
        let caption = |name: &str, detail: &str| {
            let y = PAD + body.height() - INSET - CAPTION / 2.0;
            draw::text(s, paint, cfg, name, 13.0, Face::Text(520), pal.ink_main, left, y - 6.0, wide, pango::Alignment::Center);
            draw::text(s, paint, cfg, detail, 12.5, Face::Text(420), pal.ink_meta, left, y + 12.0, wide, pango::Alignment::Center);
        };
        match body {
            Body::Picture { texture, w, h, name, detail } => {
                let (x, y) = ((PAD + (self.width - w) / 2.0).round(), (PAD + INSET + (body.height() - 2.0 * INSET - CAPTION - h) / 2.0).round());
                s.push_rounded_clip(&rounded(x, y, *w, *h, radius.min(w.min(*h) / 4.0)));
                s.append_scaled_texture(texture, gsk::ScalingFilter::Trilinear, &graphene::Rect::new(x as f32, y as f32, *w as f32, *h as f32));
                s.pop();
                caption(name, detail);
            }
            Body::File { icon, name, detail } => {
                let (cx, cy) = (PAD + self.width / 2.0, PAD + INSET + 20.0 + ICON / 2.0);
                match icon {
                    Some(p) => contain(s, p, cx, cy, ICON),
                    None => draw::icon(s, paint, cfg, "draft", 56.0, false, pal.ink_faint, cx, cy),
                }
                caption(name, detail);
            }
            Body::Files { rows, more } => {
                let line = |i: usize| PAD + INSET + (i as f64 + 0.5) * FILE_ROW;
                for (i, (icon, name)) in rows.iter().enumerate() {
                    match icon {
                        Some(p) => contain(s, p, left + 12.0, line(i), 24.0),
                        None => draw::icon(s, paint, cfg, "draft", 20.0, false, pal.ink_faint, left + 12.0, line(i)),
                    }
                    let ink = if icon.is_some() { pal.ink_main } else { pal.ink_faint };
                    draw::text(s, paint, cfg, name, 13.0, Face::Text(480), ink, left + 34.0, line(i), wide - 34.0, pango::Alignment::Left);
                }
                if *more > 0 {
                    draw::text(s, paint, cfg, &format!("and {more} more"), 12.5, Face::Text(420), pal.ink_meta, left + 34.0, line(rows.len()), wide - 34.0, pango::Alignment::Left);
                }
            }
        }
    }
}

/// Draws `p` inside a `size` square around a point, keeping its shape: thumbnails aren't square.
fn contain(s: &gtk::Snapshot, p: &gdk::Paintable, cx: f64, cy: f64, size: f64) {
    let ratio = match p.intrinsic_aspect_ratio() { r if r > 0.0 => r, _ => 1.0 };
    let (w, h) = if ratio >= 1.0 { (size, size / ratio) } else { (size * ratio, size) };
    s.save();
    s.translate(&graphene::Point::new((cx - w / 2.0).round() as f32, (cy - h / 2.0).round() as f32));
    p.snapshot(s, w, h);
    s.restore();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pane_narrows_with_the_screen_and_then_stays_away() {
        assert_eq!((width(1920.0), width(1280.0), width(1024.0)), (Some(320.0), Some(274.0), None));
    }

    #[test]
    fn images_are_fitted_and_never_enlarged() {
        assert_eq!(fitted(1920.0, 1080.0, 304.0, 388.0), (304.0, 171.0));
        assert_eq!(fitted(100.0, 4000.0, 304.0, 388.0), (10.0, 388.0));
        assert_eq!(fitted(16.0, 16.0, 304.0, 388.0), (16.0, 16.0));
    }
}
