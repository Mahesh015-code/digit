//! Pictures of windows for the overview, through ext-image-copy-capture. A thread with its own
//! connection to the compositor takes them, small already, for as long as the `Shots` it was
//! started with lives. They are only ever in memory.
use std::collections::HashMap;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use wayland_client::protocol::{wl_buffer, wl_registry, wl_shm, wl_shm_pool};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum, event_created_child};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::{ext_foreign_toplevel_handle_v1 as handle, ext_foreign_toplevel_list_v1 as list};
use wayland_protocols::ext::image_capture_source::v1::client::{ext_foreign_toplevel_image_capture_source_manager_v1 as sources, ext_image_capture_source_v1 as source};
use wayland_protocols::ext::image_copy_capture::v1::client::{ext_image_copy_capture_frame_v1 as frame, ext_image_copy_capture_manager_v1 as copies, ext_image_copy_capture_session_v1 as session};

/// The least time between two pictures of one window.
const EVERY: Duration = Duration::from_millis(33);
/// The most time between two of one that doesn't change: Hyprland takes one whether it did or not.
const IDLE: Duration = Duration::from_millis(260);
/// How soon the thread sees that it isn't needed any more, or that other windows are wanted.
const LOOK: Duration = Duration::from_millis(50);

/// A window's picture: premultiplied BGRA, without gaps between its rows.
pub struct Picture {
    pub window: String,
    pub w: usize,
    pub h: usize,
    pub data: Vec<u8>,
}

/// The windows wanted, by the compositor's identifier, and how much smaller each one's picture is.
type Wanted = Arc<Mutex<HashMap<String, f64>>>;

/// How many are taking pictures, and when the last one ended.
static TAKING: AtomicUsize = AtomicUsize::new(0);
static ENDED: Mutex<Option<Instant>> = Mutex::new(None);

/// Whether pictures are being taken, or were a moment ago. Hyprland tells of each window's as of
/// a program sharing it, and of its end a little late.
pub fn casting() -> bool {
    TAKING.load(Ordering::Relaxed) > 0 || ENDED.lock().unwrap_or_else(|e| e.into_inner()).is_some_and(|t| t.elapsed() < Duration::from_millis(1500))
}

/// Pictures being taken; dropping it ends that.
pub struct Shots {
    wanted: Wanted,
    stop: Arc<AtomicBool>,
}

impl Shots {
    /// Starts taking pictures, one of each window or one each time it changes (`live`).
    pub fn start(live: bool) -> (Shots, async_channel::Receiver<Picture>) {
        let (tx, rx) = async_channel::unbounded();
        let shots = Shots { wanted: Wanted::default(), stop: Arc::default() };
        let (wanted, stop) = (shots.wanted.clone(), shots.stop.clone());
        TAKING.fetch_add(1, Ordering::Relaxed);
        let run = move || {
            if let Err(e) = take(&wanted, &stop, live, &tx) {
                eprintln!("digit: no window pictures: {e}");
            }
        };
        let _ = std::thread::Builder::new().name("window-shots".into()).spawn(run);
        (shots, rx)
    }

    pub fn want(&self, windows: HashMap<String, f64>) {
        *self.wanted.lock().unwrap_or_else(|e| e.into_inner()) = windows;
    }
}

/// A picture of one window at its full size, or none within `wait`.
pub async fn one(window: &str, wait: Duration) -> Option<Picture> {
    let (shots, rx) = Shots::start(false);
    shots.want(HashMap::from([(window.to_string(), 1.0)]));
    let late = rx.clone();
    let timer = gtk::glib::timeout_add_local_once(wait, move || { late.close(); });
    let got = rx.recv().await.ok();
    // Closed, the timer has run and is gone.
    if !rx.is_closed() { timer.remove(); }
    got
}

impl Drop for Shots {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        *ENDED.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
        TAKING.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Memory shared with the compositor, which copies a window into it.
struct Shared {
    ptr: *mut libc::c_void,
    len: usize,
    fd: OwnedFd,
}

impl Shared {
    fn new(len: usize) -> Option<Shared> {
        // SAFETY: the descriptor is created and owned here; the mapping is exactly `len` bytes of it, kept with it and unmapped once in Drop.
        unsafe {
            let raw = libc::memfd_create(c"digit-window".as_ptr(), libc::MFD_CLOEXEC);
            if raw < 0 {
                return None;
            }
            let fd = OwnedFd::from_raw_fd(raw);
            if libc::ftruncate(raw, len as libc::off_t) != 0 {
                return None;
            }
            let ptr = libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, raw, 0);
            (ptr != libc::MAP_FAILED).then_some(Shared { ptr, len, fd })
        }
    }

    fn bytes(&self) -> &[u8] {
        // SAFETY: `ptr` maps `len` readable bytes for as long as `self` lives; it's read only between a finished copy and the next request for one.
        unsafe { std::slice::from_raw_parts(self.ptr as *const u8, self.len) }
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        // SAFETY: unmaps exactly the mapping `new` made, once, as its owner goes.
        unsafe {
            libc::munmap(self.ptr, self.len);
        }
    }
}

struct Buffer {
    memory: Shared,
    wl: wl_buffer::WlBuffer,
    size: (u32, u32),
    format: wl_shm::Format,
}

impl Drop for Buffer {
    fn drop(&mut self) {
        self.wl.destroy();
    }
}

/// One window's capture.
struct Take {
    source: source::ExtImageCaptureSourceV1,
    session: session::ExtImageCopyCaptureSessionV1,
    size: (u32, u32),
    format: Option<wl_shm::Format>,
    /// The compositor has said which size and format it takes.
    told: bool,
    buffer: Option<Buffer>,
    frame: Option<frame::ExtImageCopyCaptureFrameV1>,
    ready: bool,
    over: bool,
    last: Option<Instant>,
    /// How long until the next, and the last one sent.
    every: Duration,
    sent: Vec<u8>,
}

impl Drop for Take {
    fn drop(&mut self) {
        if let Some(f) = self.frame.take() {
            f.destroy();
        }
        self.session.destroy();
        self.source.destroy();
    }
}

#[derive(Default)]
struct St {
    shm: Option<wl_shm::WlShm>,
    list: Option<list::ExtForeignToplevelListV1>,
    sources: Option<sources::ExtForeignToplevelImageCaptureSourceManagerV1>,
    copies: Option<copies::ExtImageCopyCaptureManagerV1>,
    windows: Vec<(handle::ExtForeignToplevelHandleV1, String)>,
    takes: HashMap<String, Take>,
}

fn usable(f: wl_shm::Format) -> bool {
    use wl_shm::Format::*;
    matches!(f, Argb8888 | Xrgb8888 | Abgr8888 | Xbgr8888)
}

impl Dispatch<wl_registry::WlRegistry, ()> for St {
    fn event(s: &mut Self, r: &wl_registry::WlRegistry, e: wl_registry::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        let wl_registry::Event::Global { name, interface, .. } = e else { return };
        match interface.as_str() {
            "wl_shm" => s.shm = Some(r.bind(name, 1, qh, ())),
            "ext_foreign_toplevel_list_v1" => s.list = Some(r.bind(name, 1, qh, ())),
            "ext_foreign_toplevel_image_capture_source_manager_v1" => s.sources = Some(r.bind(name, 1, qh, ())),
            "ext_image_copy_capture_manager_v1" => s.copies = Some(r.bind(name, 1, qh, ())),
            _ => {}
        }
    }
}

impl Dispatch<list::ExtForeignToplevelListV1, ()> for St {
    fn event(s: &mut Self, _: &list::ExtForeignToplevelListV1, e: list::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let list::Event::Toplevel { toplevel } = e {
            s.windows.push((toplevel, String::new()));
        }
    }
    event_created_child!(St, list::ExtForeignToplevelListV1, [list::EVT_TOPLEVEL_OPCODE => (handle::ExtForeignToplevelHandleV1, ())]);
}

impl Dispatch<handle::ExtForeignToplevelHandleV1, ()> for St {
    fn event(s: &mut Self, h: &handle::ExtForeignToplevelHandleV1, e: handle::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        let Some(i) = s.windows.iter().position(|w| w.0 == *h) else { return };
        match e {
            handle::Event::Identifier { identifier } => s.windows[i].1 = identifier,
            handle::Event::Closed => {
                let (h, id) = s.windows.swap_remove(i);
                s.takes.remove(&id);
                h.destroy();
            }
            _ => {}
        }
    }
}

impl Dispatch<session::ExtImageCopyCaptureSessionV1, String> for St {
    fn event(s: &mut Self, p: &session::ExtImageCopyCaptureSessionV1, e: session::Event, id: &String, _: &Connection, _: &QueueHandle<Self>) {
        let Some(t) = s.takes.get_mut(id).filter(|t| t.session == *p) else { return };
        // Size and formats come in any order, then done; anything after that is a new round.
        if t.told && !matches!(e, session::Event::Stopped) {
            (t.told, t.format) = (false, None);
        }
        match e {
            session::Event::BufferSize { width, height } => t.size = (width, height),
            session::Event::ShmFormat { format: WEnum::Value(f) } if usable(f) && t.format.is_none() => t.format = Some(f),
            session::Event::Done => t.told = true,
            session::Event::Stopped => t.over = true,
            _ => {}
        }
    }
}

impl Dispatch<frame::ExtImageCopyCaptureFrameV1, String> for St {
    fn event(s: &mut Self, p: &frame::ExtImageCopyCaptureFrameV1, e: frame::Event, id: &String, _: &Connection, _: &QueueHandle<Self>) {
        let Some(t) = s.takes.get_mut(id).filter(|t| t.frame.as_ref() == Some(p)) else { return };
        match e {
            frame::Event::Ready => t.ready = true,
            frame::Event::Failed { reason } => {
                if let Some(f) = t.frame.take() {
                    f.destroy();
                }
                t.last = Some(Instant::now());
                match reason {
                    // The window changed size meanwhile: the next one is made for the new size.
                    WEnum::Value(frame::FailureReason::BufferConstraints) => t.buffer = None,
                    WEnum::Value(frame::FailureReason::Stopped) => t.over = true,
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

macro_rules! ignore {
    ($($t:ty),*) => { $(impl Dispatch<$t, ()> for St {
        fn event(_: &mut Self, _: &$t, _: <$t as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
    })* };
}
ignore!(wl_shm::WlShm, wl_shm_pool::WlShmPool, wl_buffer::WlBuffer, sources::ExtForeignToplevelImageCaptureSourceManagerV1, source::ExtImageCaptureSourceV1, copies::ExtImageCopyCaptureManagerV1);

fn take(wanted: &Wanted, stop: &AtomicBool, live: bool, out: &async_channel::Sender<Picture>) -> Result<(), String> {
    let conn = Connection::connect_to_env().map_err(|e| e.to_string())?;
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());
    let mut st = St::default();
    // The globals, then the windows, then what they are called.
    for _ in 0..3 {
        queue.roundtrip(&mut st).map_err(|e| e.to_string())?;
    }
    let (Some(shm), Some(_), Some(sources), Some(copies)) = (st.shm.clone(), &st.list, st.sources.clone(), st.copies.clone()) else {
        return Err("the compositor doesn't offer them".into());
    };
    while !stop.load(Ordering::Relaxed) {
        let want = wanted.lock().unwrap_or_else(|e| e.into_inner()).clone();
        st.takes.retain(|id, _| want.contains_key(id));
        for (h, id) in &st.windows {
            if want.contains_key(id) && !st.takes.contains_key(id) {
                let source = sources.create_source(h, &qh, ());
                let session = copies.create_session(&source, copies::Options::empty(), &qh, id.clone());
                st.takes.insert(id.clone(), Take { source, session, size: (0, 0), format: None, told: false, buffer: None, frame: None, ready: false, over: false, last: None, every: EVERY, sent: Vec::new() });
            }
        }
        let mut wait = LOOK;
        for (id, t) in st.takes.iter_mut() {
            if std::mem::take(&mut t.ready) {
                if let Some(f) = t.frame.take() {
                    f.destroy();
                }
                t.last = Some(Instant::now());
                if let Some(b) = &t.buffer {
                    let (w, h, data) = shrink(b.memory.bytes(), (b.size.0 as usize, b.size.1 as usize), want[id], b.format);
                    if t.sent == data {
                        t.every = (t.every * 2).min(IDLE);
                    } else {
                        t.every = EVERY;
                        t.sent.clone_from(&data);
                        if out.send_blocking(Picture { window: id.clone(), w, h, data }).is_err() {
                            return Ok(());
                        }
                    }
                }
                t.over |= !live;
            }
            let Some(format) = t.format.filter(|_| t.told && !t.over && t.frame.is_none() && t.size.0 > 0 && t.size.1 > 0) else { continue };
            if let Some(left) = t.last.and_then(|l| t.every.checked_sub(l.elapsed())) {
                wait = wait.min(left);
                continue;
            }
            if !t.buffer.as_ref().is_some_and(|b| b.size == t.size && b.format == format) {
                t.buffer = buffer(&shm, &qh, t.size, format);
            }
            let Some(b) = &t.buffer else { t.over = true; continue };
            let f = t.session.create_frame(&qh, id.clone());
            f.attach_buffer(&b.wl);
            f.damage_buffer(0, 0, t.size.0 as i32, t.size.1 as i32);
            f.capture();
            t.frame = Some(f);
        }
        queue.flush().map_err(|e| e.to_string())?;
        if let Some(read) = queue.prepare_read() {
            let mut fd = libc::pollfd { fd: read.connection_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 };
            // SAFETY: `fd` is one valid pollfd on the stack, its descriptor open while `read` lives.
            let n = unsafe { libc::poll(&mut fd, 1, wait.as_millis() as i32 + 1) };
            if n > 0 {
                read.read().map_err(|e| e.to_string())?;
            }
        }
        queue.dispatch_pending(&mut st).map_err(|e| e.to_string())?;
    }
    st.takes.clear();
    let _ = conn.flush();
    Ok(())
}

fn buffer(shm: &wl_shm::WlShm, qh: &QueueHandle<St>, size: (u32, u32), format: wl_shm::Format) -> Option<Buffer> {
    let stride = size.0.checked_mul(4)?;
    let len = i32::try_from(stride.checked_mul(size.1)?).ok()?;
    let memory = Shared::new(len as usize)?;
    let pool = shm.create_pool(memory.fd.as_fd(), len, qh, ());
    let wl = pool.create_buffer(0, size.0 as i32, size.1 as i32, stride as i32, format, qh, ());
    pool.destroy();
    Some(Buffer { memory, wl, size, format })
}

/// `src` made `by` times its size (never larger), each pixel the mean of those it stands for.
fn shrink(src: &[u8], (w, h): (usize, usize), by: f64, format: wl_shm::Format) -> (usize, usize, Vec<u8>) {
    let by = by.clamp(0.0, 1.0);
    let (tw, th) = (((w as f64 * by).round() as usize).clamp(1, w), ((h as f64 * by).round() as usize).clamp(1, h));
    let swap = matches!(format, wl_shm::Format::Abgr8888 | wl_shm::Format::Xbgr8888);
    let solid = matches!(format, wl_shm::Format::Xrgb8888 | wl_shm::Format::Xbgr8888);
    if (tw, th) == (w, h) && !swap {
        let mut out = src[..w * h * 4].to_vec();
        if solid { out.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p[3] = 255); }
        return (w, h, out);
    }
    let mut out = Vec::with_capacity(tw * th * 4);
    let mut sums = vec![[0u32; 4]; tw];
    for y in 0..th {
        let (y0, y1) = (y * h / th, ((y + 1) * h / th).max(y * h / th + 1));
        sums.fill([0; 4]);
        for row in src.chunks_exact(w * 4).take(y1).skip(y0) {
            for (x, sum) in sums.iter_mut().enumerate() {
                let (x0, x1) = (x * w / tw, (x + 1) * w / tw);
                for px in row[x0 * 4..x1 * 4].as_chunks::<4>().0 {
                    for (s, p) in sum.iter_mut().zip(px) {
                        *s += u32::from(*p);
                    }
                }
            }
        }
        for (x, sum) in sums.iter().enumerate() {
            let n = (((x + 1) * w / tw - x * w / tw) * (y1 - y0)) as u32;
            let [b, g, r, a] = sum.map(|s| (s / n) as u8);
            let (b, r) = if swap { (r, b) } else { (b, r) };
            out.extend([b, g, r, if solid { 255 } else { a }]);
        }
    }
    (tw, th, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_smaller_picture_is_the_mean_of_its_pixels_in_one_order() {
        // Two by two, in two halves: dark on the left, light on the right.
        let src: Vec<u8> = [[0, 10, 20, 0], [100, 110, 120, 0], [20, 30, 40, 0], [120, 130, 140, 0]].concat();
        assert_eq!(shrink(&src, (2, 2), 0.5, wl_shm::Format::Xrgb8888), (1, 1, vec![60, 70, 80, 255]));
        assert_eq!(shrink(&src, (2, 2), 0.5, wl_shm::Format::Abgr8888), (1, 1, vec![80, 70, 60, 0]));
        assert_eq!(shrink(&src, (2, 2), 1.0, wl_shm::Format::Argb8888), (2, 2, src.clone()));
        assert_eq!(shrink(&src, (2, 2), 9.0, wl_shm::Format::Argb8888).0, 2, "never larger than the window");
        assert_eq!(shrink(&src, (2, 2), 1.0, wl_shm::Format::Xrgb8888).2[..8], [0, 10, 20, 255, 100, 110, 120, 255]);
        let odd = vec![7u8; 5 * 3 * 4];
        assert_eq!(shrink(&odd, (5, 3), 0.4, wl_shm::Format::Argb8888), (2, 1, vec![7; 8]));
    }
}
