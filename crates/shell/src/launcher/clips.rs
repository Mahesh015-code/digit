//! What Spotlight's clipboard rows need beyond text: thumbnails and file icons, read on a worker
//! as their row comes into view, and copying an entry again.

use super::*;
use crate::clip::{Clip, Data, Source};
use std::path::PathBuf;

/// What a row found out about its images or files.
pub(super) struct Seen {
    pub(super) look: Option<Look>,
    /// None of the copied files exist any more.
    pub(super) gone: bool,
}

/// The same, as the worker hands it over: icons can't cross threads.
pub(super) struct Raw {
    pub(super) picture: Option<gdk::Texture>,
    pub(super) kind: Option<String>,
    pub(super) gone: bool,
}

pub(super) fn path(uri: &str) -> Option<PathBuf> {
    gio::File::for_uri(uri).path()
}

pub(super) fn name(uri: &str) -> String {
    path(uri).and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())).unwrap_or_else(|| uri.to_string())
}

pub(super) fn is_picture(kind: Option<&str>) -> bool {
    kind.is_some_and(|k| k.starts_with("image/"))
}

/// The file's type and its thumbnail, made now for a picture and otherwise only if it has one.
pub(super) fn examine(path: &std::path::Path) -> Raw {
    let info = gio::File::for_path(path).query_info("standard::content-type,thumbnail::path", gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE);
    let Ok(info) = info else { return Raw { picture: None, kind: None, gone: true } };
    let kind = info.content_type().map(|t| t.to_string());
    let picture = match info.attribute_byte_string("thumbnail::path").map(PathBuf::from).filter(|p| p.exists()) {
        Some(t) => gdk::Texture::from_filename(t).ok(),
        None if is_picture(kind.as_deref()) && modest(path) => crate::wallpaper::thumbnail(&path.to_string_lossy()),
        None => None,
    };
    Raw { picture, kind, gone: false }
}

/// Small enough to decode for a preview.
pub(super) fn modest(path: &std::path::Path) -> bool {
    imagesize::size(path).map_or(true, |s| s.width.saturating_mul(s.height) <= 100_000_000)
}

fn look(data: &Data, source: Option<Source>, px: i32) -> Raw {
    match data {
        Data::Files(f) if f.len() == 1 => path(&f[0]).map_or(Raw { picture: None, kind: None, gone: true }, |p| examine(&p)),
        Data::Files(f) => Raw { picture: None, kind: None, gone: !f.iter().filter_map(|u| path(u)).any(|p| p.exists()) },
        _ => Raw { picture: source.and_then(Source::read).and_then(|b| crate::images::decode(&b, px)), kind: None, gone: false },
    }
}

impl State {
    /// Looks up what a clipboard row shows, once.
    pub(super) fn look_up(&mut self, clip: &Rc<Clip>) {
        if matches!(clip.data, Data::Text(_)) || self.seen.contains_key(&clip.id) || !self.looking.insert(clip.id) { return; }
        let px = 60 * crate::images::scale();
        let cached = clip.texture.borrow().clone().filter(|(n, _)| *n == px);
        if let Some((_, t)) = cached {
            self.seen.insert(clip.id, Seen { look: Some(Look::Picture(t)), gone: false });
            return;
        }
        let (data, source, clip) = (clip.data.clone(), clip.source(), clip.clone());
        let (weak, opening) = (self.canvas.imp().state.borrow().clone(), self.opening);
        glib::spawn_future_local(async move {
            let Ok(raw) = gio::spawn_blocking(move || look(&data, source, px)).await else { return };
            if let (Some(t), Data::Image(_)) = (&raw.picture, &clip.data) { *clip.texture.borrow_mut() = Some((px, t.clone())); }
            let Some(state) = weak.upgrade() else { return };
            let mut s = state.borrow_mut();
            if s.opening != opening || !s.open { return; }
            let look = raw.picture.map(Look::Picture).or_else(|| raw.kind.map(|k| Look::Icon(gio::content_type_get_icon(&k))));
            s.seen.insert(clip.id, Seen { look, gone: raw.gone });
            s.canvas.queue_draw();
        });
    }

    /// The copies the line at `at` stands for: one, or each that has the same color.
    fn clips_at(&self, at: usize) -> Vec<u64> {
        match self.lines.get(at) {
            Some(Line::Item(i)) => match self.items.get(*i).map(|it| &it.act) {
                Some(Act::Clip(c)) => vec![c.id],
                _ => Vec::new(),
            },
            Some(Line::Palette(c)) => self.colors.get(*c).map(|c| c.ids.clone()).unwrap_or_default(),
            _ => Vec::new(),
        }
    }
}

/// The entry the preview should show for the selection.
pub(super) fn selected(s: &State) -> Option<Rc<Clip>> {
    if !s.open || s.shown != Mode::Clip { return None; }
    let Some(Line::Item(i)) = s.lines.get(s.selected) else { return None };
    match &s.items.get(*i)?.act {
        Act::Clip(c) if !matches!(c.data, Data::Text(_)) => Some(c.clone()),
        _ => None,
    }
}

/// Where the selection goes once the line at `at` is gone: the one that takes its place, or the
/// last one.
fn next(lines: &[Line], at: usize) -> usize {
    (at..lines.len()).find(|&i| lines[i].pickable()).or_else(|| lines.iter().rposition(Line::pickable)).unwrap_or(0)
}

impl Launcher {
    /// Takes the selected copy out of the history and keeps the list where it was.
    pub(super) fn forget(&self) {
        let (ids, at, scroll) = {
            let s = self.0.borrow();
            (s.clips_at(s.selected), s.selected, s.scroll.target())
        };
        if ids.is_empty() { return; }
        crate::clip::remove(&ids);
        self.search();
        {
            let mut s = self.0.borrow_mut();
            s.selected = next(&s.lines, at);
            let limit = (s.content() - s.panel.target() + 2.0 * INSET).max(0.0);
            s.scroll.set(scroll.min(limit));
            s.place_pill();
            s.reveal();
        }
        self.kick();
        self.peek();
    }

    /// Delete removes the selected copy where it has no text to delete.
    pub(super) fn can_forget(&self, mods: gdk::ModifierType) -> bool {
        let s = self.0.borrow();
        let plain = !mods.intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK | gdk::ModifierType::ALT_MASK);
        s.shown == Mode::Clip && plain && at_end(&s.field.text(), s.field.position(), s.field.selection_bounds().is_some())
    }

    /// Over the selected row's delete button.
    pub(super) fn bin_hit(&self, x: f64, y: f64) -> bool {
        let Some(line) = self.line_at(x, y) else { return false };
        let s = self.0.borrow();
        line == s.selected && matches!(s.lines.get(line), Some(Line::Item(_))) && !s.clips_at(line).is_empty() && (x - BIN_X).abs() <= BIN / 2.0 + 2.0
    }

    /// Shows the selected image or files beside the list, or puts that away.
    pub(super) fn peek(&self) {
        let (clip, preview) = {
            let mut s = self.0.borrow_mut();
            let clip = selected(&s);
            if clip.is_some() && s.preview.is_none() {
                let weak = Rc::downgrade(&self.0);
                s.preview = Some(preview::Preview::new(&s.app, move || {
                    if let Some(s) = weak.upgrade() { Launcher(s).activate(None); }
                }));
            }
            (clip.zip(s.place.clone()), s.preview.clone())
        };
        let Some(preview) = preview else { return };
        match clip {
            Some((clip, (monitor, top))) => preview.show(&clip, &monitor, top),
            None => preview.hide(),
        }
    }
}

fn at_end(text: &str, caret: i32, selecting: bool) -> bool {
    !selecting && caret >= text.chars().count() as i32
}

/// Puts an entry back on the clipboard.
pub(super) fn copy(clip: &Rc<Clip>) {
    let Some(clipboard) = gdk::Display::default().map(|d| d.clipboard()) else { return };
    match &clip.data {
        Data::Text(text) => clipboard.set_text(text),
        Data::Image(i) => {
            let (mime, Some(source)) = (i.mime, clip.source()) else { return };
            glib::spawn_future_local(async move {
                let Ok(Some(bytes)) = gio::spawn_blocking(move || source.read()).await else { return };
                let _ = clipboard.set_content(Some(&gdk::ContentProvider::for_bytes(mime, &bytes)));
            });
        }
        Data::Files(uris) => {
            let uris = uris.clone();
            glib::spawn_future_local(async move {
                let all: Vec<PathBuf> = uris.iter().filter_map(|u| path(u)).collect();
                let there = { let all = all.clone(); gio::spawn_blocking(move || all.into_iter().filter(|p| p.exists()).collect::<Vec<_>>()).await.unwrap_or_default() };
                if there.is_empty() {
                    clipboard.set_text(&all.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>().join("\n"));
                } else {
                    let files: Vec<gio::File> = there.iter().map(gio::File::for_path).collect();
                    let _ = clipboard.set_content(Some(&crate::clip::file_provider(&files, false)));
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deleting_selects_the_entry_that_takes_its_place() {
        let lines = [Line::Item(0), Line::Palette(0), Line::Item(1)];
        assert_eq!((next(&lines, 1), next(&lines, 3), next(&[], 0)), (1, 2, 0));
        assert_eq!(next(&[Line::Head("a".into()), Line::Item(0)], 0), 1);
    }

    #[test]
    fn names_are_readable_and_missing_files_are_noticed() {
        assert_eq!(name("file:///tmp/a%20b.txt"), "a b.txt");
        let none = Data::Files(vec!["file:///no/such/one".to_string(), "file:///no/such/two".to_string()].into());
        assert!(look(&none, None, 60).gone);
        let one = Data::Files(vec!["file:///no/such/one".to_string(), "file:///".to_string()].into());
        assert!(!look(&one, None, 60).gone);
        assert!(!look(&Data::Files(vec!["file:///".to_string()].into()), None, 60).gone);
    }

    #[test]
    fn delete_edits_the_search_until_the_caret_is_at_its_end() {
        assert!(at_end("", 0, false) && at_end("né", 2, false));
        assert!(!at_end("né", 1, false) && !at_end("né", 2, true));
    }
}
