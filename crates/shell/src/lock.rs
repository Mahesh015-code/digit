use crate::app::App;
use crate::draw::{self, Face};
use crate::morph::{Morph, Outline};
use crate::paint::Paint;
use crate::session::{self, Act};
use gtk::glib::translate::{FromGlibPtrFull, ToGlibPtr};
use gtk::{gdk, gio, glib, graphene, pango, prelude::*};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use kit::palette::Rgb;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;
use kit::secret::wipe;

mod island;
mod process;
pub use process::{run, status, watch};

mod ffi {
    use gtk::glib::ffi::gboolean;
    use gtk::glib::gobject_ffi::GObject;

    #[link(name = "gtk4-layer-shell")]
    unsafe extern "C" {
        pub fn gtk_session_lock_is_supported() -> gboolean;
        pub fn gtk_session_lock_instance_new() -> *mut GObject;
        pub fn gtk_session_lock_instance_lock(instance: *mut GObject) -> gboolean;
        pub fn gtk_session_lock_instance_unlock(instance: *mut GObject);
        pub fn gtk_session_lock_instance_assign_window_to_monitor(instance: *mut GObject, window: *mut gtk::ffi::GtkWindow, monitor: *mut gtk::gdk::ffi::GdkMonitor);
    }
}

enum Mode {
    Real(glib::Object),
    Preview,
}

#[derive(Clone)]
struct Sheet {
    monitor: gdk::Monitor,
    window: gtk::Window,
    paint: Paint,
    actions: gtk::Box,
    /// Holds the password, unseen: the island shows how long it is. The main screen's sheet has
    /// the one in use; what is typed on the others goes to it.
    entry: gtk::PasswordEntry,
    stage: Rc<island::Stage>,
}

/// How long the lock screen's last picture takes to fade off the desktop once unlocked.
const FADE_MS: i64 = 200;
/// How long unlocking waits at most for what shows once unlocked to be drawn, and how long all of
/// it takes at most.
const READY_MS: i64 = 300;
const REVEAL_MS: i64 = 1500;

/// `x` eased in and out, 0 to 1.
fn smooth(x: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// How far something `ms` long that started at `start` got at `now`, 0 to 1.
fn part(start: i64, now: i64, ms: i64) -> f64 {
    ((now - start) as f64 / (ms * 1000) as f64).clamp(0.0, 1.0)
}

/// What a screen unlocks into: a surface of its own above the whole desktop that shows the dimmed
/// wallpaper and the island (`main`: on the main screen) just as the lock screen leaves them (see
/// [`reveal`]). It's made and drawn before the screen unlocks, so nothing changes the moment it
/// does. Once `go` holds that it may start, it fades for the desktop and its windows to come in
/// from under it; the notch is there in the same place, so the island seems to stay. Returns
/// whether it's drawn.
fn settle(app: &Rc<App>, monitor: &gdk::Monitor, go: Rc<Cell<Option<i64>>>, main: bool) -> Rc<Cell<bool>> {
    let output = monitor.connector().map(|c| c.to_string()).unwrap_or_default();
    let window = gtk::Window::new();
    window.init_layer_shell();
    // Under a preview, which is no lock and lies on top itself.
    window.set_layer(if active() { Layer::Overlay } else { Layer::Top });
    window.set_namespace(Some("digit-unlock"));
    window.set_exclusive_zone(-1);
    window.set_keyboard_mode(KeyboardMode::None);
    window.set_monitor(Some(monitor));
    for e in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
        window.set_anchor(e, true);
    }
    window.add_css_class("digit");
    let paint = Paint::new(-1, -1);
    paint.set_hexpand(true);
    paint.set_vexpand(true);
    let ready = Rc::new(Cell::new(false));
    let picture: RefCell<Option<Option<(gdk::Texture, graphene::Rect)>>> = RefCell::new(None);
    {
        let (weak, a, go, ready) = (paint.downgrade(), Rc::downgrade(app), go.clone(), ready.clone());
        paint.on_draw(move |s| {
            let (Some(p), Some(app)) = (weak.upgrade(), a.upgrade()) else { return };
            let (w, h) = (p.width() as f64, p.height() as f64);
            if w < 2.0 || h < 2.0 {
                return;
            }
            let now = p.frame_clock().map(|c| c.frame_time()).unwrap_or_else(glib::monotonic_time);
            ready.set(true);
            let veil = 1.0 - go.get().map_or(0.0, |start| smooth(part(start, now, FADE_MS)));
            if veil > 0.0 {
                s.push_opacity(veil);
                island::last(s, &p, &app, picture.borrow_mut().get_or_insert_with(|| app.wallpapers.sharp(&output, w, h)).as_ref(), main, now);
                s.pop();
            }
        });
    }
    window.set_child(Some(&paint));
    window.connect_realize(|w| {
        if let Some(surface) = w.surface() {
            surface.set_input_region(Some(&gtk::cairo::Region::create()));
        }
    });
    window.present();
    // Until it may start; it goes when the desktop is all there.
    let w = window.clone();
    paint.add_tick_callback(move |p, frames| {
        p.queue_draw();
        let now = frames.frame_time();
        let start = match go.get() {
            None => return glib::ControlFlow::Continue,
            // The first frame unlocked.
            Some(i64::MAX) => {
                go.set(Some(now));
                now
            }
            Some(t) => t,
        };
        if part(start, now, FADE_MS) < 1.0 {
            return glib::ControlFlow::Continue;
        }
        // Empty before it goes, for no compositor to fade it out once more.
        let w = w.clone();
        glib::timeout_add_local_once(Duration::from_millis(160), move || w.destroy());
        glib::ControlFlow::Break
    });
    // Whatever happens to unlocking, nothing stays behind.
    let w = window.downgrade();
    glib::timeout_add_local_once(Duration::from_secs(4), move || {
        if let Some(w) = w.upgrade() {
            w.destroy();
        }
    });
    ready
}

/// Whether `monitor` is the main screen (see `kit::screens::primary`).
fn is_main(app: &App, monitor: &gdk::Monitor) -> bool {
    app.primary().is_none_or(|m| m == *monitor)
}

/// Makes `face` the one with the clock and the island, as when the main screen goes away.
fn promote(face: &Sheet) {
    face.stage.main.set(true);
    face.actions.set_visible(true);
    face.stage.tick();
    face.entry.grab_focus();
}

/// The main screen's sheet.
fn main_face() -> Option<Sheet> {
    STATE.with(|s| s.borrow().as_ref().and_then(|st| st.faces.iter().find(|f| f.stage.main.get()).cloned()))
}

struct State {
    generation: u64,
    app: std::rc::Weak<App>,
    mode: Mode,
    faces: Vec<Sheet>,
    busy: bool,
    clock: Option<glib::SourceId>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
    static GENERATION: Cell<u64> = const { Cell::new(0) };
    static SLEEP_EPOCH: Cell<u64> = const { Cell::new(0) };
    static SLEEPING: Cell<bool> = const { Cell::new(false) };
    static STYLED: Cell<bool> = const { Cell::new(false) };
}

pub fn active() -> bool {
    process::active() || STATE.with(|s| s.borrow().as_ref().is_some_and(|st| matches!(st.mode, Mode::Real(_))))
}

fn showing() -> bool {
    STATE.with(|s| s.borrow().is_some())
}

fn next_generation() -> u64 {
    GENERATION.with(|g| {
        let next = g.get().checked_add(1).expect("lock generation exhausted");
        g.set(next);
        next
    })
}

fn current(generation: u64) -> bool {
    STATE.with(|s| s.borrow().as_ref().is_some_and(|st| st.generation == generation))
}

pub fn supported() -> bool {
    // SAFETY: takes nothing and only asks the compositor connection GTK already has.
    unsafe { ffi::gtk_session_lock_is_supported() != 0 }
}

fn style(app: &App) {
    if STYLED.with(|s| s.replace(true)) {
        return;
    }
    let Some(display) = gdk::Display::default() else { return };
    let font = &app.cfg.font;
    let icons = &app.cfg.icon_font;
    let css = gtk::CssProvider::new();
    css.load_from_string(&format!(
        "window.digit-lock {{ background: black; }}
        .lock-action {{ min-width: 44px; min-height: 44px; padding: 0; border-radius: 22px; border: none; box-shadow: none; outline: none; background: rgba(255,255,255,0.13); color: white; }}
        .lock-action:hover {{ background: rgba(255,255,255,0.24); }}
        .lock-action:active {{ background: rgba(255,255,255,0.32); }}
        .lock-glyph {{ font-family: \"{icons}\"; font-size: 21px; color: white; }}
        .lock-caption {{ font-family: \"{font}\"; font-size: 12px; color: rgba(255,255,255,0.78); }}"
    ));
    gtk::style_context_add_provider_for_display(&display, &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 2);
}

async fn locked_hint(on: bool) {
    let Ok(conn) = crate::bus::system().await else { return };
    let Ok(s) = zbus::Proxy::new_owned(conn, "org.freedesktop.login1", "/org/freedesktop/login1/session/auto", "org.freedesktop.login1.Session").await else { return };
    let _ = s.call_method("SetLockedHint", &(on,)).await;
}

pub fn confirmed() -> bool {
    process::confirmed()
}

pub fn lock(app: &Rc<App>) -> bool {
    process::request(app)
}

/// A submitted lock request is not sufficient to release a sleep inhibitor.
pub async fn ensure(app: &Rc<App>, timeout: Duration) -> bool {
    if confirmed() { return true; }
    let deadline = std::time::Instant::now() + timeout;
    while process::revealing() && !process::worker() && std::time::Instant::now() < deadline {
        glib::timeout_future(Duration::from_millis(20)).await;
    }
    if !lock(app) { return false; }
    while process::pending() && std::time::Instant::now() < deadline {
        glib::timeout_future(Duration::from_millis(20)).await;
    }
    confirmed()
}

/// The first start of the shell in a session: locks at once when chosen, before anything is
/// drawn, and waits for the compositor to confirm it. `None` when there was nothing to lock.
pub fn at_login(app: &Rc<App>) -> Option<bool> {
    let first = process::first_start();
    if !first || !app.prefs.borrow().lock_at_login { return None; }
    Some(glib::MainContext::default().block_on(ensure(app, Duration::from_secs(5))))
}

fn cancel_preview() {
    let preview = STATE.with_borrow(|s| s.as_ref().filter(|st| matches!(st.mode, Mode::Preview)).map(|st| st.generation));
    if let Some(generation) = preview { finish(generation); }
}

fn prepare_scene(app: &Rc<App>) {
    crate::load_palette(app);
    let weak = Rc::downgrade(app);
    glib::spawn_future_local(async move {
        let scene = gio::spawn_blocking(|| {
            let snapshot = crate::ipc::send_timeout(&["lock-scene".into()], Duration::from_millis(250)).ok()
                .and_then(|s| serde_json::from_str::<crate::wallpaper::LockScene>(&s).ok());
            let spaces = crate::compositor::space_list(&[]);
            (snapshot, spaces)
        }).await;
        let (Some(app), Ok((snapshot, spaces))) = (weak.upgrade(), scene) else { return };
        *app.spaces.borrow_mut() = spaces;
        if !app.cfg.wallpaper { return; }
        app.wallpapers.prepare_lock(snapshot, &app);
        let display = gdk::Display::default().unwrap();
        let weak = Rc::downgrade(&app);
        display.monitors().connect_items_changed(move |_, _, _, _| {
            if let Some(app) = weak.upgrade() { app.wallpapers.place_lock(); }
        });
    });
}

fn acquire(app: &Rc<App>) -> bool {
    style(app);
    // SAFETY: takes nothing and returns a new object, or null, which is checked below.
    let ptr = unsafe { ffi::gtk_session_lock_instance_new() };
    if ptr.is_null() {
        process::end(false);
        return false;
    }
    // SAFETY: `ptr` is the non-null new object above, whose one reference this takes over.
    let instance: glib::Object = unsafe { glib::Object::from_glib_full(ptr) };
    let generation = next_generation();
    STATE.with(|s| *s.borrow_mut() = Some(State { generation, app: Rc::downgrade(app), mode: Mode::Real(instance.clone()), faces: Vec::new(), busy: false, clock: None }));
    let a = app.clone();
    instance.connect_local("monitor", false, move |args| {
        if !current(generation) { return None; }
        let inst = args.first()?.get::<glib::Object>().ok()?;
        let monitor = args.get(1)?.get::<gdk::Monitor>().ok()?;
        if STATE.with(|s| s.borrow().as_ref().is_some_and(|st| st.faces.iter().any(|f| f.monitor == monitor))) { return None; }
        monitor.connect_invalidate(move |monitor| {
            if !current(generation) { return; }
            let removed = STATE.with(|s| {
                let mut slot = s.borrow_mut();
                let st = slot.as_mut()?;
                let index = st.faces.iter().position(|f| f.monitor == *monitor)?;
                Some(st.faces.remove(index))
            });
            if let Some(face) = removed {
                face.window.destroy();
                // The password must stay somewhere: another screen takes it.
                let left = STATE.with(|s| s.borrow().as_ref().and_then(|st| (!st.faces.iter().any(|f| f.stage.main.get())).then(|| st.faces.first().cloned()).flatten()));
                if let Some(next) = left { promote(&next); }
            }
        });
        // One screen holds the password: the main one, unless another took it while it was gone.
        let main = is_main(&a, &monitor) && main_face().is_none();
        let face = build(&a, &monitor, false, generation, main);
        // SAFETY: the instance, window and monitor are live objects borrowed for the call; the lock keeps its own references.
        unsafe {
            ffi::gtk_session_lock_instance_assign_window_to_monitor(inst.as_ptr(), face.window.to_glib_none().0, monitor.to_glib_none().0);
        }
        STATE.with(|s| {
            if let Some(st) = s.borrow_mut().as_mut() {
                st.faces.push(face);
            }
        });
        // Let GTK finish enumerating outputs before choosing a fallback primary.
        if !main {
            glib::idle_add_local_once(move || {
                if current(generation) && main_face().is_none() {
                    let first = STATE.with_borrow(|s| s.as_ref()?.faces.first().cloned());
                    if let Some(face) = first { promote(&face); }
                }
            });
        }
        None
    });
    instance.connect_local("locked", false, move |_| {
        if !current(generation) { return None; }
        process::publish(process::Phase::Locked);
        glib::spawn_future_local(locked_hint(true));
        None
    });
    instance.connect_local("failed", false, move |_| {
        if !current(generation) { return None; }
        // The native library still accesses the instance after this signal.
        process::end(false);
        None
    });
    instance.connect_local("unlocked", false, move |_| {
        finish(generation);
        None
    });
    start_clock();
    // SAFETY: `ptr` is the live instance, kept alive by `instance` in STATE.
    let ok = unsafe { ffi::gtk_session_lock_instance_lock(ptr) } != 0;
    if !ok && current(generation) && !confirmed() {
        let was = STATE.with(|s| s.borrow_mut().take());
        if let Some(id) = was.and_then(|st| st.clock) { id.remove(); }
        process::end(false);
        return false;
    }
    true
}

pub fn preview(app: &Rc<App>, output: Option<&str>) {
    if active() || showing() {
        return;
    }
    style(app);
    let generation = next_generation();
    STATE.with(|s| *s.borrow_mut() = Some(State { generation, app: Rc::downgrade(app), mode: Mode::Preview, faces: Vec::new(), busy: false, clock: None }));
    for m in kit::screens::all() {
        if output.is_some_and(|o| m.connector().as_deref() != Some(o)) {
            continue;
        }
        // A preview of one screen shows that screen as the main one would look.
        let face = build(app, &m, true, generation, output.is_some() || is_main(app, &m));
        face.window.present();
        STATE.with(|s| {
            if let Some(st) = s.borrow_mut().as_mut() {
                st.faces.push(face);
            }
        });
    }
    if STATE.with(|s| s.borrow().as_ref().is_some_and(|st| st.faces.is_empty())) {
        finish(generation);
        return;
    }
    start_clock();
}

fn start_clock() {
    let last = Rc::new(RefCell::new(String::new()));
    let id = glib::timeout_add_seconds_local(1, move || {
        let now = glib::DateTime::now_local().ok().and_then(|d| d.format("%H:%M").ok()).map(|s| s.to_string()).unwrap_or_default();
        if *last.borrow() != now {
            *last.borrow_mut() = now;
            STATE.with(|s| {
                if let Some(st) = s.borrow().as_ref() {
                    st.faces.iter().for_each(|f| f.paint.queue_draw());
                }
            });
        }
        glib::ControlFlow::Continue
    });
    STATE.with(|s| {
        if let Some(st) = s.borrow_mut().as_mut() {
            st.clock = Some(id);
        }
    });
}

fn finish(generation: u64) {
    if !current(generation) { return; }
    let was = STATE.with(|s| s.borrow_mut().take());
    let Some(st) = was else { return };
    if let Some(id) = st.clock {
        id.remove();
    }
    crate::desk::show();

    if matches!(st.mode, Mode::Preview) {
        if let Some(app) = st.app.upgrade() { crate::sysmon::wake(&app); }
        for f in st.faces {
            f.window.destroy();
        }
    } else {
        // GTK emits unlocked before sending unlock_and_destroy. Leave the
        // callback first so the Wayland round trip finishes before we exit.
        glib::idle_add_local_once(|| process::end(true));
    }
}

/// Whether the screen `monitor` unlocks into a fullscreen app, which nothing should lie over. Only
/// known on Hyprland.
fn covered(app: &App, monitor: &gdk::Monitor) -> bool {
    let output = monitor.connector().map(|c| c.to_string()).unwrap_or_default();
    app.spaces.borrow().iter().any(|sp| sp.output == output && sp.active && sp.full)
}

/// The password was right. The island empties and the clock flies back into it, all on the lock
/// screen itself: no frame of it waits for a desktop that has yet to wake up. Then the screen
/// unlocks into the same picture, which fades off the desktop (see [`settle`]). At once without
/// animations, or when the main screen unlocks into a fullscreen app.
fn reveal(generation: u64) {
    let app = STATE.with(|s| s.borrow().as_ref().and_then(|st| st.app.upgrade()));
    let Some(app) = app.filter(|a| island::moves(a)) else {
        unlock(generation);
        return;
    };
    let Some(main) = main_face().filter(|f| !covered(&app, &f.monitor)) else {
        unlock(generation);
        return;
    };
    let go: Rc<Cell<Option<i64>>> = Rc::default();
    let ready = RefCell::new(Vec::new());
    if process::worker() { process::publish(process::Phase::Revealing); }
    each(|f| {
        if !process::worker() && !covered(&app, &f.monitor) { ready.borrow_mut().push(settle(&app, &f.monitor, go.clone(), f.stage.main.get())); }
    });
    // It starts once what comes after is drawn, for making that not to take from its time.
    let (ready, asked, begun, done) = (ready.into_inner(), glib::monotonic_time(), Cell::new(None), go.clone());
    main.paint.add_tick_callback(move |_, clock| {
        let now = clock.frame_time();
        let Some(start) = begun.get() else {
            if ready.iter().all(|r| r.get()) || now - asked > READY_MS * 1000 {
                begun.set(Some(now));
                each(|f| f.stage.leave(now));
            }
            return glib::ControlFlow::Continue;
        };
        // The frame after the last one of it.
        if now - start < (island::OUT_MS + island::BACK_MS + 10) * 1000 {
            return glib::ControlFlow::Continue;
        }
        done.set(Some(i64::MAX));
        unlock(generation);
        glib::ControlFlow::Break
    });
    // Whatever becomes of its frames, the screen unlocks.
    glib::timeout_add_local_once(Duration::from_millis(REVEAL_MS as u64), move || {
        if go.get().is_none() {
            go.set(Some(i64::MAX));
            unlock(generation);
        }
    });
}

fn unlock(generation: u64) {
    if !current(generation) { return; }
    crate::desk::show();
    let real = STATE.with(|s| match s.borrow().as_ref().map(|st| &st.mode) {
        Some(Mode::Real(i)) => Some(i.clone()),
        _ => None,
    });
    match real {
        // SAFETY: `instance` is a live, owned reference to the lock instance.
        Some(instance) => unsafe { ffi::gtk_session_lock_instance_unlock(instance.as_ptr()) },
        None => finish(generation),
    }
}


/// Whether unlocking opens the login keyring too: chosen, and not just a preview.
fn opens_keyring() -> bool {
    STATE.with_borrow(|s| s.as_ref().is_some_and(|st| matches!(st.mode, Mode::Real(_)) && st.app.upgrade().is_some_and(|a| a.prefs.borrow().lock_keyring)))
}

async fn verify(bytes: Vec<u8>, keyring: bool) -> Option<bool> {
    let argv = ["/proc/self/exe", "auth", crate::auth::KEYRING].map(std::ffi::OsStr::new);
    let Ok(p) = gio::Subprocess::newv(&argv[..if keyring { 3 } else { 2 }], gio::SubprocessFlags::STDIN_PIPE | gio::SubprocessFlags::STDOUT_SILENCE | gio::SubprocessFlags::STDERR_SILENCE) else {
        let mut b = bytes;
        wipe(&mut b);
        return Some(false);
    };
    let Some(stdin) = p.stdin_pipe() else {
        let mut b = bytes;
        wipe(&mut b);
        p.force_exit();
        let _ = p.wait_future().await;
        return Some(false);
    };
    let work = Box::pin(async {
        match stdin.write_all_future(bytes, glib::Priority::DEFAULT).await {
            Ok((mut b, _, _)) => wipe(&mut b),
            Err((mut b, _)) => wipe(&mut b),
        }
        let _ = stdin.close_future(glib::Priority::DEFAULT).await;
        p.wait_future().await.is_ok() && p.is_successful()
    });
    match futures_util::future::select(work, Box::pin(glib::timeout_future(Duration::from_secs(30)))).await {
        futures_util::future::Either::Left((ok, _)) => Some(ok),
        futures_util::future::Either::Right((_, work)) => {
            p.force_exit();
            // Complete the pending write so its password buffer is wiped, then reap.
            let _ = work.await;
            let _ = p.wait_future().await;
            None
        }
    }
}

fn each(f: impl Fn(&Sheet)) {
    let faces = STATE.with(|s| s.borrow().as_ref().map(|st| st.faces.clone()).unwrap_or_default());
    faces.iter().for_each(f);
}

pub fn appearance_changed() {
    each(|f| f.stage.tick());
}

/// Says `text` in the island, or nothing; `shake` for a password that wasn't it.
fn say(text: &str, shake: bool) {
    each(|f| if f.stage.main.get() { f.stage.say(text, shake) });
}

pub(crate) fn is_worker() -> bool { process::worker() }

pub(crate) fn sleep_failed(text: &str) {
    if STATE.with_borrow(|s| s.as_ref().is_some_and(|st| !st.busy)) {
        say(text, false);
    }
}

pub(crate) fn sleep_changed(going: bool) {
    SLEEPING.set(going);
    SLEEP_EPOCH.set(SLEEP_EPOCH.get().wrapping_add(1));
    each(|f| f.entry.set_text(""));
}

fn submit(entry: &gtk::PasswordEntry, generation: u64) {
    if !current(generation) || SLEEPING.get() || (process::worker() && !confirmed()) { return; }
    let epoch = SLEEP_EPOCH.get();
    let busy = STATE.with(|s| s.borrow().as_ref().is_none_or(|st| st.busy));
    if busy {
        return;
    }
    let bytes = {
        let text = entry.text();
        if text.is_empty() {
            return;
        }
        text.as_bytes().to_vec()
    };
    // Before the box is emptied: its dots stay until the answer.
    each(|f| { f.stage.island(|i, now| i.check(now)); });
    entry.set_text("");
    STATE.with(|s| {
        if let Some(st) = s.borrow_mut().as_mut() {
            st.busy = true;
        }
    });
    each(|f| f.entry.set_sensitive(false));
    glib::spawn_future_local(async move {
        let ok = verify(bytes, opens_keyring()).await;
        if !current(generation) { return; }
        let interrupted = epoch != SLEEP_EPOCH.get();
        if !interrupted && ok == Some(true) {
            reveal(generation);
            return;
        }
        STATE.with(|s| {
            if let Some(st) = s.borrow_mut().as_mut() {
                st.busy = false;
            }
        });
        each(|f| f.entry.set_sensitive(true));
        match (interrupted, ok) {
            (true, _) => say("", false),
            (_, None) => say("Authentication timed out", true),
            _ if caps_lock() => say("Incorrect. Caps Lock is on", true),
            _ => say("Incorrect password", true),
        }
        each(|f| {
            if f.window.is_active() {
                f.entry.grab_focus();
            }
        });
    });
}

fn caps_lock() -> bool {
    gdk::Display::default().and_then(|d| d.default_seat()).and_then(|s| s.keyboard()).is_some_and(|k| k.is_caps_locked())
}

fn build(app: &Rc<App>, monitor: &gdk::Monitor, preview: bool, generation: u64, main: bool) -> Sheet {
    let window = gtk::Window::new();
    window.add_css_class("digit-lock");
    if preview {
        window.init_layer_shell();
        window.set_layer(Layer::Overlay);
        window.set_namespace(Some("digit-lock-preview"));
        window.set_exclusive_zone(-1);
        window.set_keyboard_mode(KeyboardMode::Exclusive);
        window.set_monitor(Some(monitor));
        for e in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            window.set_anchor(e, true);
        }
    }
    let output = monitor.connector().map(|c| c.to_string()).unwrap_or_default();
    let paint = Paint::new(-1, -1);
    paint.set_hexpand(true);
    paint.set_vexpand(true);
    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(&paint));
    // Typed into but never seen: the island only takes how long the text is from it.
    let entry = gtk::PasswordEntry::new();
    entry.set_show_peek_icon(false);
    entry.update_property(&[gtk::accessible::Property::Label("Password")]);
    entry.set_halign(gtk::Align::Center);
    entry.set_valign(gtk::Align::Center);
    entry.set_opacity(0.0);
    entry.set_can_target(false);
    overlay.add_overlay(&entry);
    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 22);
    actions.set_halign(gtk::Align::End);
    actions.set_valign(gtk::Align::End);
    actions.set_margin_end(36);
    actions.set_margin_bottom(32);
    for (act, glyph, label) in [(Act::Sleep, "bedtime", "Sleep"), (Act::Restart, "restart_alt", "Restart"), (Act::PowerOff, "power_settings_new", "Shut Down")] {
        let cell = gtk::Box::new(gtk::Orientation::Vertical, 7);
        let button = gtk::Button::new();
        button.add_css_class("lock-action");
        button.set_halign(gtk::Align::Center);
        button.set_focus_on_click(false);
        let g = gtk::Label::new(Some(glyph));
        g.add_css_class("lock-glyph");
        button.set_child(Some(&g));
        let a = app.clone();
        button.connect_clicked(move |_| session::run(&a, act));
        let caption = gtk::Label::new(Some(label));
        caption.add_css_class("lock-caption");
        cell.append(&button);
        cell.append(&caption);
        actions.append(&cell);
    }
    overlay.add_overlay(&actions);
    actions.set_visible(main);
    let stage = island::Stage::new(app, output, &paint, &actions, main);
    let weak = Rc::downgrade(&stage);
    entry.connect_changed(move |e| {
        let typed = e.delegate().and_downcast::<gtk::Text>().map_or(0, |t| t.text_length());
        if let Some(stage) = weak.upgrade() { stage.island(|i, now| i.typed(typed as usize, now)); }
    });
    window.set_child(Some(&overlay));
    entry.connect_activate(move |e| submit(e, generation));
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let e = entry.clone();
    let mine = stage.clone();
    keys.connect_key_pressed(move |_, key, _, mods| {
        if !current(generation) { return glib::Propagation::Proceed; }
        // Typed on a screen without the password: it goes into the main screen's.
        if !mine.main.get() {
            if let Some(m) = main_face() {
                forward(&m.entry, key, mods, generation);
            }
            return glib::Propagation::Stop;
        }
        if key == gdk::Key::Escape {
            let preview = STATE.with(|s| s.borrow().as_ref().is_some_and(|st| matches!(st.mode, Mode::Preview)));
            if e.text().is_empty() && preview {
                glib::idle_add_local_once(move || finish(generation));
            } else {
                e.set_text("");
            }
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    window.add_controller(keys);
    let e = entry.clone();
    let mine = stage.clone();
    window.connect_map(move |_| {
        if !mine.main.get() {
            return;
        }
        let e = e.clone();
        glib::timeout_add_local_once(Duration::from_millis(60), move || {
            e.grab_focus();
        });
    });
    let e = entry.clone();
    let mine = stage.clone();
    window.connect_is_active_notify(move |w| {
        if w.is_active() && mine.main.get() {
            e.grab_focus();
        }
    });
    Sheet { monitor: monitor.clone(), window, paint, actions, entry, stage }
}

/// A key pressed on a screen without the password box, put into `entry` on the main screen:
/// letters go in, Backspace takes the last one off, Enter tries it and Escape clears it.
fn forward(entry: &gtk::PasswordEntry, key: gdk::Key, mods: gdk::ModifierType, generation: u64) {
    if !entry.is_sensitive() {
        return;
    }
    match key {
        gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::ISO_Enter => submit(entry, generation),
        gdk::Key::Escape => entry.set_text(""),
        gdk::Key::BackSpace => {
            let text = entry.text();
            let mut chars = text.chars();
            chars.next_back();
            entry.set_text(chars.as_str());
        }
        _ if !mods.intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK | gdk::ModifierType::SUPER_MASK) => {
            if let Some(c) = key.to_unicode().filter(|c| !c.is_control()) {
                let mut text = entry.text().to_string();
                text.push(c);
                entry.set_text(&text);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(mode: Mode) -> u64 {
        let generation = next_generation();
        STATE.with(|s| *s.borrow_mut() = Some(State { generation, app: std::rc::Weak::new(), mode, faces: Vec::new(), busy: false, clock: None }));
        generation
    }

    #[test]
    fn preview_is_not_a_real_lock_and_stale_generation_cannot_finish_replacement() {
        let preview = state(Mode::Preview);
        assert!(showing());
        assert!(!active());
        assert!(!confirmed());
        let real = state(Mode::Real(glib::Object::new()));
        assert!(active());
        assert!(!confirmed());
        process::publish(process::Phase::Locked);
        assert!(confirmed());
        assert!(!current(preview));
        finish(preview);
        assert!(current(real));
        STATE.with(|s| s.borrow_mut().take());
        process::publish(process::Phase::Idle);
    }

    #[test]
    fn authentication_is_stale_after_sleep_even_on_resume() {
        let epoch = SLEEP_EPOCH.get();
        sleep_changed(true);
        assert!(SLEEPING.get());
        sleep_changed(false);
        assert!(!SLEEPING.get());
        assert_ne!(epoch, SLEEP_EPOCH.get());
    }

    #[test]
    fn finishing_empty_preview_clears_state() {
        let preview = state(Mode::Preview);
        finish(preview);
        assert!(!showing());
        assert!(!current(preview));
    }
}
