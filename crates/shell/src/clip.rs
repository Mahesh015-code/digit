use crate::app::App;
use gtk::{gdk, glib, prelude::*};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Read;
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::rc::Rc;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};
use wayland_client::backend::ObjectId;
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, event_created_child};
use wayland_protocols::ext::data_control::v1::client::{ext_data_control_device_v1 as dev, ext_data_control_manager_v1 as mgr, ext_data_control_offer_v1 as offer};

mod store;

/// How much is kept: how many copies, how many of them images, and their size.
#[derive(Clone, Copy)]
struct Limits {
    clips: usize,
    images: usize,
    bytes: usize,
    /// What images may add up to on disk; None while they share `bytes` in memory.
    saved: Option<usize>,
}

const MEMORY: Limits = Limits { clips: 60, images: 8, bytes: 16 * 1024 * 1024, saved: None };
const SAVED: Limits = Limits { clips: 750, images: usize::MAX, bytes: 16 * 1024 * 1024, saved: Some(256 * 1024 * 1024) };
const TEXT_MAX: usize = 512 * 1024;
const IMAGE_MAX: usize = 16 * 1024 * 1024;
const PIXELS_MAX: usize = 16 * 1024 * 1024;
const FILES: [&str; 2] = ["x-special/gnome-copied-files", "text/uri-list"];
const IMAGE: [&str; 4] = ["image/png", "image/jpeg", "image/webp", "image/bmp"];
const TEXT: [&str; 4] = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain", "STRING"];

#[derive(Clone, PartialEq)]
pub struct Image {
    /// The SHA-256 of its bytes, which is also its file's name once saved.
    pub hash: Arc<str>,
    pub mime: &'static str,
    pub width: usize,
    pub height: usize,
    pub bytes: usize,
}

#[derive(Clone, PartialEq)]
pub enum Data {
    Text(Arc<str>),
    Image(Image),
    /// Copied files and folders, as `file://` addresses.
    Files(Arc<[String]>),
}

/// Something copied, with an image's bytes.
pub type Taken = (Data, Option<glib::Bytes>);

pub struct Clip {
    pub id: u64,
    pub data: Data,
    /// When it was copied; 0 when that isn't known, for what was imported.
    pub at: i64,
    /// An image's bytes, until they are saved.
    held: RefCell<Option<glib::Bytes>>,
    /// The bytes are on their way to the disk.
    sent: Cell<bool>,
    pub texture: RefCell<Option<(i32, gdk::Texture)>>,
}

/// Where an image's bytes are, for a worker thread to read.
pub enum Source {
    Held(glib::Bytes),
    Saved(std::path::PathBuf),
}

impl Source {
    pub fn read(self) -> Option<glib::Bytes> {
        match self {
            Source::Held(b) => Some(b),
            Source::Saved(p) => std::fs::read(p).ok().map(glib::Bytes::from_owned),
        }
    }
}

impl Clip {
    fn new(data: Data, at: i64, held: Option<glib::Bytes>) -> Self {
        let id = NEXT.with(|n| n.replace(n.get() + 1));
        Clip { id, data, at, held: RefCell::new(held), sent: Cell::new(false), texture: RefCell::new(None) }
    }

    pub fn source(&self) -> Option<Source> {
        let Data::Image(i) = &self.data else { return None };
        Some(self.held.borrow().clone().map_or_else(|| Source::Saved(store::path(&i.hash)), Source::Held))
    }
}

#[derive(Default)]
struct Saving {
    jobs: Option<mpsc::Sender<store::Job>>,
    /// The history is saved, or will be once what's on disk has been read.
    on: bool,
    ready: bool,
}

thread_local! {
    static HISTORY: RefCell<VecDeque<Rc<Clip>>> = const { RefCell::new(VecDeque::new()) };
    static NEXT: Cell<u64> = const { Cell::new(1) };
    static SAVING: RefCell<Saving> = RefCell::default();
}

pub fn history() -> Vec<Rc<Clip>> {
    HISTORY.with(|h| h.borrow().iter().cloned().collect())
}

pub fn clear() {
    HISTORY.with(|h| h.borrow_mut().clear());
    save();
}

pub fn remove(ids: &[u64]) {
    HISTORY.with(|h| h.borrow_mut().retain(|c| !ids.contains(&c.id)));
    save();
}

pub fn saved() -> bool {
    SAVING.with(|s| s.borrow().on)
}

fn limits() -> Limits {
    if saved() { SAVED } else { MEMORY }
}

/// Hands the list to the disk thread, if it's kept.
fn save() {
    SAVING.with(|s| {
        let s = s.borrow();
        let Some(jobs) = s.jobs.as_ref().filter(|_| s.ready) else { return };
        let all = history();
        let new = all.iter().filter(|c| !c.sent.get()).filter_map(|c| {
            let (Data::Image(i), Some(b)) = (&c.data, c.held.borrow().clone()) else { return None };
            c.sent.set(true);
            Some((i.hash.clone(), b))
        }).collect();
        let _ = jobs.send(store::Job::Save(all.iter().map(|c| (c.at, c.data.clone())).collect(), new));
    });
}

/// Waits for what was just copied to reach the disk, as the shell quits.
pub fn flush() {
    let Some(jobs) = SAVING.with(|s| s.borrow().jobs.clone()) else { return };
    let (tx, rx) = mpsc::channel();
    if jobs.send(store::Job::Flush(tx)).is_ok() {
        let _ = rx.recv_timeout(Duration::from_secs(2));
    }
}

/// Starts or stops keeping the history on disk. Stopping leaves the newest copies in memory, and
/// deletes the saved ones only when Settings really says off, not when it can't be read.
pub fn keep(app: &Rc<App>, on: bool) {
    let jobs = SAVING.with(|s| s.borrow().jobs.clone()).or_else(|| disk(app));
    let Some(jobs) = jobs else { return };
    SAVING.with(|s| {
        let mut s = s.borrow_mut();
        (s.on, s.ready) = (on, false);
    });
    if on {
        let _ = jobs.send(store::Job::Load);
        return;
    }
    let back = HISTORY.with(|h| {
        let mut h = h.borrow_mut();
        trim(&mut h, MEMORY);
        h.iter().for_each(|c| c.sent.set(false));
        h.iter().filter(|c| c.held.borrow().is_none()).filter_map(|c| if let Data::Image(i) = &c.data { Some(i.hash.clone()) } else { None }).collect()
    });
    let wipe = crate::config::table().get("clipboard_keep").and_then(|v| v.as_bool()) == Some(false);
    let _ = jobs.send(store::Job::Forget { back, wipe });
}

fn disk(app: &Rc<App>) -> Option<mpsc::Sender<store::Job>> {
    let (tx, rx) = async_channel::unbounded();
    let jobs = store::start(store::dir(), tx)?;
    SAVING.with(|s| s.borrow_mut().jobs = Some(jobs.clone()));
    let weak = Rc::downgrade(app);
    glib::spawn_future_local(async move {
        while let Ok(event) = rx.recv().await {
            if settle(event) && let Some(app) = weak.upgrade() {
                crate::launcher::clips_changed(&app);
            }
        }
    });
    Some(jobs)
}

/// Takes in what the disk thread did. Whether the list changed.
fn settle(event: store::Event) -> bool {
    let find = |hash: &str| history().into_iter().find(|c| matches!(&c.data, Data::Image(i) if &*i.hash == hash));
    match event {
        store::Event::Loaded(Err(e)) => {
            eprintln!("digit: clipboard history can't be read, so it isn't saved: {e}");
            SAVING.with(|s| s.borrow_mut().on = false);
            HISTORY.with(|h| trim(&mut h.borrow_mut(), MEMORY));
            false
        }
        store::Event::Loaded(Ok(list)) => {
            if !saved() { return false; }
            let copied = !history().is_empty();
            adopt(list.into_iter().map(|(at, d)| (at, (d, None))));
            SAVING.with(|s| s.borrow_mut().ready = true);
            if copied { save(); }
            true
        }
        store::Event::Written { done, failed } => {
            for c in done.iter().filter_map(|h| find(h)).filter(|_| saved()) { *c.held.borrow_mut() = None; }
            for c in failed.iter().filter_map(|h| find(h)) { c.sent.set(false); }
            false
        }
        store::Event::Back(list) => {
            for (hash, bytes) in list {
                if let Some(c) = find(&hash) { *c.held.borrow_mut() = Some(bytes); }
            }
            HISTORY.with(|h| h.borrow_mut().retain(|c| !matches!(c.data, Data::Image(_)) || c.held.borrow().is_some()));
            true
        }
    }
}

/// Adds older copies below the ones here, leaving out what's already listed. How many fit.
fn adopt(older: impl Iterator<Item = (i64, Taken)>) -> usize {
    HISTORY.with(|h| {
        let mut h = h.borrow_mut();
        let mut seen: HashSet<u64> = h.iter().map(|c| c.id).collect();
        for (at, (data, held)) in older {
            if !h.iter().any(|c| c.data == data) { h.push_back(Rc::new(Clip::new(data, at, held))); }
        }
        trim(&mut h, limits());
        h.iter().filter(|c| seen.insert(c.id)).count()
    })
}

/// Brings in what cliphist kept, and tells how it went.
pub fn import(app: &Rc<App>) -> &'static str {
    if !SAVING.with(|s| s.borrow().ready) { return "clipboard history isn't saved"; }
    let app = app.clone();
    glib::spawn_future_local(async move {
        let got = gtk::gio::spawn_blocking(|| store::import(std::path::Path::new("cliphist"))).await.unwrap_or_else(|_| Err("the import stopped".into()));
        let text = match got {
            Ok(list) => {
                let n = adopt(list.into_iter().map(|t| (0, t)));
                save();
                crate::launcher::clips_changed(&app);
                match n { 0 => "Nothing new to import".into(), 1 => "1 copy imported".into(), n => format!("{n} copies imported") }
            }
            Err(e) => {
                eprintln!("digit: clipboard import: {e}");
                "Clipboard import failed".into()
            }
        };
        app.request(crate::app::Peek::Note { text });
    });
    "ok"
}

fn sniff(b: &[u8]) -> Option<&'static str> {
    match b {
        [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', ..] => Some(IMAGE[0]),
        [0xff, 0xd8, 0xff, ..] => Some(IMAGE[1]),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some(IMAGE[2]),
        [b'B', b'M', _, _, _, _, 0, 0, 0, 0, ..] => Some(IMAGE[3]),
        _ => None,
    }
}

fn image(bytes: Vec<u8>) -> Option<Taken> {
    let mime = sniff(&bytes)?;
    let size = imagesize::blob_size(&bytes).ok()?;
    if size.width == 0 || size.height == 0 || size.width.checked_mul(size.height).is_none_or(|n| n > PIXELS_MAX) { return None; }
    let bytes = glib::Bytes::from_owned(bytes);
    let hash = glib::compute_checksum_for_bytes(glib::ChecksumType::Sha256, &bytes)?;
    Some((Data::Image(Image { hash: hash.as_str().into(), mime, width: size.width, height: size.height, bytes: bytes.len() }), Some(bytes)))
}

fn text(bytes: Vec<u8>) -> Option<Taken> {
    let text = String::from_utf8(bytes).ok()?;
    (!text.trim().is_empty()).then(|| (Data::Text(text.into()), None))
}

/// Copied files, when that's all the list names. A cut is kept as a copy.
fn files(bytes: &[u8]) -> Option<Taken> {
    let lines = std::str::from_utf8(bytes).ok()?.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#'));
    let list: Vec<String> = lines.enumerate().filter(|(i, l)| *i > 0 || !matches!(*l, "copy" | "cut")).map(|(_, l)| l.to_string()).collect();
    (!list.is_empty() && list.iter().all(|u| u.starts_with("file://"))).then(|| (Data::Files(list.into()), None))
}

/// Sorts bytes that came without a type.
fn sort_out(bytes: Vec<u8>) -> Option<Taken> {
    if sniff(&bytes).is_some() { return if bytes.len() <= IMAGE_MAX { image(bytes) } else { None }; }
    if bytes.len() > TEXT_MAX { return None; }
    files(&bytes).or_else(|| text(bytes))
}

fn trim(h: &mut VecDeque<Rc<Clip>>, limits: Limits) {
    let (mut images, mut bytes, mut saved, mut room) = (0, 0, 0, true);
    h.truncate(limits.clips);
    h.retain(|c| match (&c.data, limits.saved) {
        (Data::Image(i), Some(max)) => {
            saved += i.bytes;
            saved <= max
        }
        (data, _) => {
            let size = match data {
                Data::Text(t) => t.len(),
                Data::Files(f) => f.iter().map(String::len).sum(),
                Data::Image(i) => {
                    images += 1;
                    if images > limits.images { return false; }
                    i.bytes
                }
            };
            bytes += size;
            room &= bytes <= limits.bytes;
            room
        }
    });
}

fn push((data, held): Taken) {
    HISTORY.with(|h| {
        let mut h = h.borrow_mut();
        let at = glib::real_time();
        // Copied again: the same entry moves to the top.
        let clip = match h.iter().position(|c| c.data == data).and_then(|i| h.remove(i)) {
            Some(c) => Clip { id: c.id, data, at, held: c.held.clone(), sent: c.sent.clone(), texture: c.texture.clone() },
            None => Clip::new(data, at, held),
        };
        h.push_front(Rc::new(clip));
        trim(&mut h, limits());
    });
    save();
}

/// What a file manager offers for copied files, so pasting works in all of them.
pub fn file_provider(list: &[gtk::gio::File], cut: bool) -> gdk::ContentProvider {
    let uris: Vec<String> = list.iter().map(|f| f.uri().to_string()).collect();
    let gnome = format!("{}\n{}", if cut { "cut" } else { "copy" }, uris.join("\n"));
    let text = list.iter().map(|f| f.path().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|| f.uri().to_string())).collect::<Vec<_>>().join("\n");
    gdk::ContentProvider::new_union(&[
        gdk::ContentProvider::for_value(&gdk::FileList::from_array(list).to_value()),
        gdk::ContentProvider::for_bytes(FILES[0], &glib::Bytes::from_owned(gnome.into_bytes())),
        gdk::ContentProvider::for_bytes(FILES[1], &glib::Bytes::from_owned(format!("{}\r\n", uris.join("\r\n")).into_bytes())),
        gdk::ContentProvider::for_bytes(TEXT[0], &glib::Bytes::from_owned(text.into_bytes())),
    ])
}

pub fn start(app: &Rc<App>) {
    let on = app.prefs.borrow().clipboard_keep;
    if on || store::dir().exists() { keep(app, on); }
    let (tx, rx) = async_channel::bounded::<Taken>(16);
    let spawned = std::thread::Builder::new().name("digit-clip".into()).spawn(move || {
        let mut delay = 2u64;
        loop {
            let started = Instant::now();
            let _ = watch(&tx);
            if tx.is_closed() {
                return;
            }
            if started.elapsed() > Duration::from_secs(60) {
                delay = 2;
            }
            std::thread::sleep(Duration::from_secs(delay));
            delay = (delay * 2).min(60);
        }
    });
    if spawned.is_err() {
        return;
    }
    let weak = Rc::downgrade(app);
    glib::spawn_future_local(async move {
        while let Ok(data) = rx.recv().await {
            push(data);
            if let Some(app) = weak.upgrade() {
                crate::launcher::clips_changed(&app);
            }
        }
    });
}

#[derive(Default)]
struct Watch {
    seat: Option<wl_seat::WlSeat>,
    mgr: Option<mgr::ExtDataControlManagerV1>,
    mimes: HashMap<ObjectId, Vec<String>>,
    pending: Option<offer::ExtDataControlOfferV1>,
    gone: bool,
}

impl Dispatch<wl_registry::WlRegistry, ()> for Watch {
    fn event(w: &mut Self, r: &wl_registry::WlRegistry, e: wl_registry::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        if let wl_registry::Event::Global { name, interface, version } = e {
            match interface.as_str() {
                "wl_seat" if w.seat.is_none() => w.seat = Some(r.bind(name, version.min(7), qh, ())),
                "ext_data_control_manager_v1" => w.mgr = Some(r.bind(name, 1, qh, ())),
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for Watch {
    fn event(_: &mut Self, _: &wl_seat::WlSeat, _: wl_seat::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<mgr::ExtDataControlManagerV1, ()> for Watch {
    fn event(_: &mut Self, _: &mgr::ExtDataControlManagerV1, _: mgr::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<dev::ExtDataControlDeviceV1, ()> for Watch {
    fn event(w: &mut Self, _: &dev::ExtDataControlDeviceV1, e: dev::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match e {
            dev::Event::DataOffer { id } => {
                w.mimes.insert(id.id(), Vec::new());
            }
            dev::Event::Selection { id } => {
                if let Some(old) = w.pending.take() {
                    w.mimes.remove(&old.id());
                    old.destroy();
                }
                w.pending = id;
            }
            dev::Event::PrimarySelection { id: Some(o) } => {
                w.mimes.remove(&o.id());
                o.destroy();
            }
            dev::Event::Finished => w.gone = true,
            _ => {}
        }
    }

    event_created_child!(Watch, dev::ExtDataControlDeviceV1, [dev::EVT_DATA_OFFER_OPCODE => (offer::ExtDataControlOfferV1, ())]);
}

impl Dispatch<offer::ExtDataControlOfferV1, ()> for Watch {
    fn event(w: &mut Self, o: &offer::ExtDataControlOfferV1, e: offer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let offer::Event::Offer { mime_type } = e {
            w.mimes.entry(o.id()).or_default().push(mime_type);
        }
    }
}

fn watch(tx: &async_channel::Sender<Taken>) -> Result<(), String> {
    let conn = Connection::connect_to_env().map_err(|e| e.to_string())?;
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());
    let mut w = Watch::default();
    queue.roundtrip(&mut w).map_err(|e| e.to_string())?;
    let (Some(seat), Some(m)) = (w.seat.clone(), w.mgr.clone()) else { return Err("no data control".into()) };
    let device = m.get_data_device(&seat, &qh, ());
    loop {
        queue.blocking_dispatch(&mut w).map_err(|e| e.to_string())?;
        if w.gone || tx.is_closed() {
            device.destroy();
            return Ok(());
        }
        if let Some(o) = w.pending.take() {
            let mimes = w.mimes.remove(&o.id()).unwrap_or_default();
            if let Some(data) = take(&conn, &o, &mimes)
                && tx.send_blocking(data).is_err() {
                o.destroy();
                return Ok(());
            }
            o.destroy();
            let _ = conn.flush();
        }
    }
}

fn take(conn: &Connection, o: &offer::ExtDataControlOfferV1, mimes: &[String]) -> Option<Taken> {
    choose(mimes, |mime, limit| {
        let (read, write) = std::io::pipe().ok()?;
        o.receive(mime.to_string(), write.as_fd());
        conn.flush().ok()?;
        drop(write);
        slurp(OwnedFd::from(read), limit).filter(|b| !b.is_empty())
    })
}

/// Files first, then text, then an image: spreadsheets offer a picture along with copied cells.
fn choose(mimes: &[String], mut read: impl FnMut(&str, usize) -> Option<Vec<u8>>) -> Option<Taken> {
    if mimes.iter().any(|m| m == "x-kde-passwordManagerHint") {
        return None;
    }
    let offered = |list: &[&'static str]| list.iter().copied().find(|t| mimes.iter().any(|m| m == t));
    if let Some(m) = offered(&FILES) && let Some(f) = read(m, TEXT_MAX).and_then(|b| files(&b)) { return Some(f); }
    if let Some(m) = offered(&TEXT) { return text(read(m, TEXT_MAX)?); }
    image(read(offered(&IMAGE)?, IMAGE_MAX)?)
}

fn slurp(fd: OwnedFd, limit: usize) -> Option<Vec<u8>> {
    let raw = fd.as_raw_fd();
    // SAFETY: fcntl on a descriptor this function owns, changing only its O_NONBLOCK flag.
    unsafe {
        let flags = libc::fcntl(raw, libc::F_GETFL);
        libc::fcntl(raw, libc::F_SETFL, flags | libc::O_NONBLOCK);
    }
    let mut file = std::fs::File::from(fd);
    let mut out = Vec::new();
    let mut buf = [0u8; 65536];
    let deadline = Instant::now() + Duration::from_millis(1500);
    loop {
        match file.read(&mut buf) {
            Ok(0) => {
                // Grown by doubling: what isn't filled goes back.
                out.shrink_to_fit();
                return Some(out);
            }
            Ok(n) => {
                out.extend_from_slice(&buf[..n]);
                if out.len() > limit {
                    return None;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return None;
                }
                let mut p = libc::pollfd { fd: raw, events: libc::POLLIN, revents: 0 };
                // SAFETY: `p` is one valid pollfd for a descriptor owned here, and the count passed is 1.
                unsafe { libc::poll(&mut p, 1, left.as_millis().min(i32::MAX as u128) as i32) };
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend_from_slice(&w.to_be_bytes());
        png.extend_from_slice(&h.to_be_bytes());
        png.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
        png
    }

    fn picture(n: u8, bytes: usize) -> Data {
        Data::Image(Image { hash: format!("{n}").into(), mime: IMAGE[0], width: 1, height: 1, bytes })
    }

    fn list(data: Vec<Data>) -> VecDeque<Rc<Clip>> {
        data.into_iter().map(|d| Rc::new(Clip::new(d, 0, None))).collect()
    }

    #[test]
    fn history_evicts_oldest_by_bytes() {
        let six = 6 * 1024 * 1024;
        let mut h = list(vec![picture(2, six), picture(1, six), picture(0, six), Data::Text("old".into())]);
        trim(&mut h, MEMORY);
        assert!(h.iter().map(|c| c.data.clone()).collect::<Vec<_>>() == vec![picture(2, six), picture(1, six)]);
    }

    #[test]
    fn saved_images_have_their_own_room() {
        let big = 100 * 1024 * 1024;
        let mut h = list(vec![picture(3, big), picture(2, big), picture(1, big), Data::Text("old".into())]);
        trim(&mut h, SAVED);
        assert!(h.iter().map(|c| c.data.clone()).collect::<Vec<_>>() == vec![picture(3, big), picture(2, big), Data::Text("old".into())]);
        let mut h = list((0..900).map(|i| Data::Text(i.to_string().into())).collect());
        trim(&mut h, SAVED);
        assert_eq!(h.len(), 750);
    }

    #[test]
    fn rejects_oversized_images_before_decoding() {
        assert!(image(png(8000, 8000)).is_none());
        assert!(image(b"not png".to_vec()).is_none());
        let bytes = png(4000, 4000);
        let Some((Data::Image(i), Some(held))) = image(bytes.clone()) else { panic!("refused") };
        assert_eq!((i.width, i.height, i.bytes, i.hash.len()), (4000, 4000, bytes.len(), 64));
        assert_eq!(&*held, &bytes[..], "a copy keeps the original bytes");
    }

    fn pick(offer: &[(&str, &[u8])]) -> Option<Data> {
        let mimes: Vec<String> = offer.iter().map(|(m, _)| m.to_string()).collect();
        choose(&mimes, |m, _| offer.iter().find(|(o, _)| *o == m).map(|(_, b)| b.to_vec())).map(|t| t.0)
    }

    #[test]
    fn each_kind_of_copy_is_taken_as_what_it_is() {
        let shot = png(4, 2);
        let two: Data = Data::Files(vec!["file:///a%20b".to_string(), "file:///c".to_string()].into());
        assert!(pick(&[("text/plain", b"/a b\n/c"), ("x-special/gnome-copied-files", b"cut\nfile:///a%20b\nfile:///c")]) == Some(two.clone()));
        assert!(pick(&[("text/plain", b"/a b"), ("text/uri-list", b"# list\r\nfile:///a%20b\r\nfile:///c\r\n")]) == Some(two));
        assert!(pick(&[("text/uri-list", b"https://a.b\r\n"), ("text/plain", b"https://a.b")]) == Some(Data::Text("https://a.b".into())));
        assert!(pick(&[("image/png", &shot), ("text/plain", b"1\t2")]) == Some(Data::Text("1\t2".into())), "copied cells stay text");
        assert!(matches!(pick(&[("text/html", b"<img>"), ("image/png", &shot)]), Some(Data::Image(_))));
        assert!(pick(&[("text/plain", b"secret"), ("x-kde-passwordManagerHint", b"secret")]).is_none());
        assert!(pick(&[("text/plain", b"  \n")]).is_none());
    }

    #[test]
    fn copying_again_moves_the_entry_up_and_older_ones_go_below() {
        clear();
        let shot = image(png(4, 2)).unwrap();
        push(shot.clone());
        let id = history()[0].id;
        push((Data::Text("a".into()), None));
        push(shot.clone());
        let now = history();
        assert_eq!((now.len(), now[0].id), (2, id));
        assert!(now[0].held.borrow().is_some());
        assert_eq!(adopt([(0, (Data::Text("a".into()), None)), (0, shot), (0, (Data::Text("b".into()), None))].into_iter()), 1);
        assert!(history()[2].data == Data::Text("b".into()));
        remove(&[id]);
        assert_eq!(history().len(), 2);
        clear();
    }
}
