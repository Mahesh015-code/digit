//! The clipboard history on disk: `index.json` lists the copies, newest first, and each image is
//! a file of its own, named after its SHA-256. One thread does all of it, in order.

use super::{Data, Image};
use gtk::glib;
use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::Duration;

/// Copies made this close together are written once.
const GATHER: Duration = Duration::from_millis(400);

pub type Entry = (i64, Data);
pub type Pixels = (Arc<str>, glib::Bytes);

pub enum Job {
    Load,
    /// The whole list, and the images in it that aren't on disk yet.
    Save(Vec<Entry>, Vec<Pixels>),
    /// Reads these images back into memory, then deletes everything saved if `wipe`.
    Forget { back: Vec<Arc<str>>, wipe: bool },
    Flush(mpsc::Sender<()>),
}

pub enum Event {
    Loaded(Result<Vec<Entry>, String>),
    Written { done: Vec<Arc<str>>, failed: Vec<Arc<str>> },
    Back(Vec<Pixels>),
}

pub fn dir() -> PathBuf {
    kit::theme::state_dir().join("clipboard")
}

/// Starts the thread; it ends once the sender is gone.
pub fn start(dir: PathBuf, events: async_channel::Sender<Event>) -> Option<mpsc::Sender<Job>> {
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new().name("digit-clip-store".into()).spawn(move || run(Disk { dir, known: HashSet::new() }, &rx, &events)).ok()?;
    Some(tx)
}

fn run(mut disk: Disk, rx: &mpsc::Receiver<Job>, events: &async_channel::Sender<Event>) {
    let mut waiting: Option<(Vec<Entry>, Vec<Pixels>)> = None;
    loop {
        let job = match &waiting {
            Some(_) => rx.recv_timeout(GATHER),
            None => rx.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected),
        };
        if let Ok(Job::Save(list, mut images)) = job {
            if let Some((_, before)) = waiting.take() { images.splice(0..0, before); }
            waiting = Some((list, images));
            continue;
        }
        if let Some((list, images)) = waiting.take() {
            let (done, failed) = disk.save(&list, &images);
            let _ = events.send_blocking(Event::Written { done, failed });
        }
        match job {
            Ok(Job::Load) => { let _ = events.send_blocking(Event::Loaded(disk.load())); }
            Ok(Job::Forget { back, wipe }) => {
                let back = back.into_iter().filter_map(|h| std::fs::read(disk.dir.join(&*h)).ok().map(|b| (h, glib::Bytes::from_owned(b)))).collect();
                if wipe { disk.wipe(); }
                let _ = events.send_blocking(Event::Back(back));
            }
            Ok(Job::Flush(done)) => { let _ = done.send(()); }
            Ok(Job::Save(..)) | Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }
}

struct Disk {
    dir: PathBuf,
    /// The images on disk that the list named when it was last read or written.
    known: HashSet<Arc<str>>,
}

fn is_hash(name: &str) -> bool {
    name.len() == 64 && name.bytes().all(|b| b.is_ascii_hexdigit())
}

impl Disk {
    fn index(&self) -> PathBuf {
        self.dir.join("index.json")
    }

    fn load(&mut self) -> Result<Vec<Entry>, String> {
        self.known.clear();
        let text = match std::fs::read(self.index()) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e.to_string()),
        };
        let Some(list) = parse(&text) else {
            // Kept for a look, its images too: nothing is cleaned up this time.
            std::fs::rename(self.index(), self.dir.join("index.broken.json")).map_err(|e| e.to_string())?;
            return Ok(Vec::new());
        };
        let list: Vec<Entry> = list.into_iter().filter(|(_, d)| !matches!(d, Data::Image(i) if !self.dir.join(&*i.hash).is_file())).collect();
        self.known = images(&list);
        for e in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if (is_hash(&name) && !self.known.contains(name.as_str())) || (name.starts_with('.') && name.ends_with(".new")) {
                let _ = std::fs::remove_file(e.path());
            }
        }
        Ok(list)
    }

    fn folder(&self) -> io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(&self.dir)?;
        std::fs::set_permissions(&self.dir, std::fs::Permissions::from_mode(0o700))
    }

    /// Images go first and are deleted last, so the list never names one that isn't there.
    fn save(&mut self, list: &[Entry], new: &[Pixels]) -> (Vec<Arc<str>>, Vec<Arc<str>>) {
        let named = images(list);
        let (mut done, mut failed) = (Vec::new(), Vec::new());
        let ready = self.folder();
        for (hash, bytes) in new.iter().filter(|(h, _)| named.contains(h)) {
            if ready.is_ok() && kit::atomic::write_private(&self.dir.join(&**hash), bytes).is_ok() {
                self.known.insert(hash.clone());
                done.push(hash.clone());
            } else {
                failed.push(hash.clone());
            }
        }
        if let Err(e) = ready.and_then(|()| kit::atomic::write_private(&self.index(), json(list).as_bytes())) {
            eprintln!("digit: clipboard history not saved: {e}");
            return (done, failed);
        }
        self.known.retain(|h| {
            let keep = named.contains(h);
            if !keep { let _ = std::fs::remove_file(self.dir.join(&**h)); }
            keep
        });
        (done, failed)
    }

    fn wipe(&mut self) {
        self.known.clear();
        for e in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if is_hash(&name) || name == "index.json" || name == "index.broken.json" || (name.starts_with('.') && name.ends_with(".new")) {
                let _ = std::fs::remove_file(e.path());
            }
        }
        let _ = std::fs::remove_dir(&self.dir);
    }
}

fn images(list: &[Entry]) -> HashSet<Arc<str>> {
    list.iter().filter_map(|(_, d)| if let Data::Image(i) = d { Some(i.hash.clone()) } else { None }).collect()
}

fn json(list: &[Entry]) -> String {
    use serde_json::json;
    let clips: Vec<serde_json::Value> = list.iter().map(|(at, d)| match d {
        Data::Text(t) => json!({ "at": at, "text": &**t }),
        Data::Files(f) => json!({ "at": at, "files": &**f }),
        Data::Image(i) => json!({ "at": at, "image": &*i.hash, "mime": i.mime, "width": i.width, "height": i.height, "bytes": i.bytes }),
    }).collect();
    json!({ "version": 1, "clips": clips }).to_string()
}

fn parse(text: &[u8]) -> Option<Vec<Entry>> {
    let v: serde_json::Value = serde_json::from_slice(text).ok()?;
    let clips = v.get("clips")?.as_array()?;
    Some(clips.iter().filter_map(|c| {
        let number = |k: &str| c.get(k).and_then(|n| n.as_u64()).map(|n| n as usize);
        let data = if let Some(t) = c.get("text") {
            Data::Text(t.as_str()?.into())
        } else if let Some(f) = c.get("files") {
            let files: Vec<String> = f.as_array()?.iter().filter_map(|u| u.as_str()).filter(|u| u.starts_with("file://")).map(str::to_string).collect();
            if files.is_empty() { return None; }
            Data::Files(files.into())
        } else {
            let hash = c.get("image")?.as_str().filter(|h| is_hash(h))?;
            let mime = super::IMAGE.into_iter().find(|m| c.get("mime").and_then(|v| v.as_str()) == Some(m))?;
            Data::Image(Image { hash: hash.into(), mime, width: number("width")?, height: number("height")?, bytes: number("bytes")? })
        };
        Some((c.get("at").and_then(|a| a.as_i64()).unwrap_or(0), data))
    }).collect())
}

pub fn path(hash: &str) -> PathBuf {
    dir().join(hash)
}

/// Reads cliphist's history, newest first, without changing it.
pub fn import(program: &Path) -> Result<Vec<super::Taken>, String> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let run = |arg: &str, input: &str| -> io::Result<Vec<u8>> {
        let mut child = Command::new(program).arg(arg).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
        if let Some(mut stdin) = child.stdin.take() { let _ = stdin.write_all(input.as_bytes()); }
        let out = child.wait_with_output()?;
        if out.status.success() { Ok(out.stdout) } else { Err(io::Error::other(format!("{arg} failed"))) }
    };
    let list = run("list", "").map_err(|e| e.to_string())?;
    let list = String::from_utf8_lossy(&list);
    let ids = list.lines().filter_map(|l| l.split_once('\t')).map(|(id, _)| id).filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()));
    Ok(ids.take(super::SAVED.clips).filter_map(|id| super::sort_out(run("decode", &format!("{id}\t")).ok()?)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("digit-clip-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn disk(dir: &Path) -> Disk {
        Disk { dir: dir.to_path_buf(), known: HashSet::new() }
    }

    fn image(n: u8) -> (Data, Pixels) {
        let hash: Arc<str> = format!("{n:02x}").repeat(32).into();
        (Data::Image(Image { hash: hash.clone(), mime: "image/png", width: 4, height: 2, bytes: 3 }), (hash, glib::Bytes::from_owned(vec![n; 3])))
    }

    #[test]
    fn saved_copies_come_back_private_and_in_order() {
        let dir = scratch("round");
        let (pic, pixels) = image(1);
        let list = vec![(9, Data::Text("one\ntwo".into())), (5, Data::Files(vec!["file:///a%20b".to_string()].into())), (0, pic)];
        let (done, failed) = disk(&dir).save(&list, std::slice::from_ref(&pixels));
        assert_eq!((done.len(), failed.len()), (1, 0));
        assert!(disk(&dir).load().unwrap() == list);
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&dir), mode(&dir.join("index.json")), mode(&dir.join(&*pixels.0))), (0o700, 0o600, 0o600));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn images_leave_the_disk_with_their_entry() {
        let dir = scratch("drop");
        let ((a, pa), (b, pb)) = (image(1), image(2));
        let mut d = disk(&dir);
        d.save(&[(2, a), (1, b.clone())], &[pa.clone(), pb.clone()]);
        d.save(&[(1, b)], &[]);
        assert!(!dir.join(&*pa.0).exists() && dir.join(&*pb.0).exists());
        std::fs::write(dir.join("notes.txt"), "mine").unwrap();
        d.wipe();
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "only what the history wrote is deleted");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_damaged_list_is_set_aside_and_a_missing_image_skipped() {
        let dir = scratch("damage");
        let ((a, pa), (b, pb)) = (image(1), image(2));
        disk(&dir).save(&[(2, a), (1, b)], &[pa.clone(), pb.clone()]);
        std::fs::remove_file(dir.join(&*pa.0)).unwrap();
        let stray = dir.join("ab".repeat(32));
        std::fs::write(&stray, "x").unwrap();
        assert_eq!(disk(&dir).load().unwrap().len(), 1);
        assert!(!stray.exists());
        std::fs::write(dir.join("index.json"), "{ half").unwrap();
        assert!(disk(&dir).load().unwrap().is_empty());
        assert!(dir.join("index.broken.json").exists() && dir.join(&*pb.0).exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn names_from_the_list_never_leave_the_folder() {
        let text = br#"{"clips":[{"image":"../../secret","mime":"image/png","width":1,"height":1,"bytes":1},{"files":["https://a.b"]},{"text":"ok"}]}"#;
        assert!(parse(text).unwrap() == vec![(0, Data::Text("ok".into()))]);
    }

    #[test]
    fn quick_saves_are_gathered_without_losing_an_image() {
        let dir = scratch("gather");
        let (tx, rx) = async_channel::unbounded();
        let store = start(dir.clone(), tx).unwrap();
        let ((a, pa), (b, pb)) = (image(1), image(2));
        store.send(Job::Save(vec![(1, a.clone())], vec![pa])).unwrap();
        store.send(Job::Save(vec![(2, b), (1, a)], vec![pb])).unwrap();
        let (done, wait) = mpsc::channel();
        store.send(Job::Flush(done)).unwrap();
        wait.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(rx.try_recv(), Ok(Event::Written { done, .. }) if done.len() == 2));
        assert_eq!(disk(&dir).load().unwrap().len(), 2);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn cliphist_entries_are_sorted_into_kinds() {
        let dir = scratch("cliphist");
        std::fs::create_dir_all(&dir).unwrap();
        let program = dir.join("cliphist");
        std::fs::write(&program, "#!/bin/sh\nif [ \"$1\" = list ]; then printf '3\\tfile:///a\\n2\\thello\\n1\\tgone\\n'; exit; fi\nread -r id _\ncase $id in 3) printf 'file:///a\\r\\nfile:///b\\r\\n';; 2) printf 'hello\\nyou';; *) exit 1;; esac\n").unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let got: Vec<Data> = import(&program).unwrap().into_iter().map(|t| t.0).collect();
        assert!(got == vec![Data::Files(vec!["file:///a".to_string(), "file:///b".to_string()].into()), Data::Text("hello\nyou".into())]);
        assert!(import(&dir.join("missing")).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
