//! A drive's ring in the sidebar, drawn like the shell's battery rings (`batteries::cell`): the
//! drive's icon on a round disc, and how full the drive is around it.

use gtk::{cairo, gio, glib, prelude::*};
use kit::motion::{SETTLE, Tween};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::f64::consts::{FRAC_PI_2, TAU};
use std::rc::Rc;

/// The shell's ring at a row's size: across, the line's width, and how full is nearly full.
const ACROSS: f64 = 34.0;
const LINE: f64 = 2.8;
const NEARLY: f64 = 0.9;

thread_local! {
    /// What each place last showed, so a rebuilt sidebar carries on from there.
    static SEEN: RefCell<HashMap<String, (f64, String)>> = RefCell::default();
}

/// How much of the ring a drive fills, or nothing for one that doesn't say its size.
fn used(size: u64, left: u64) -> Option<f64> {
    (size > 0).then(|| (1.0 - left as f64 / size as f64).clamp(0.0, 1.0))
}

/// The disc with `icon`. With a `place` the ring goes round it and `free` says the space left,
/// both once the filesystem answers, so a slow drive never holds up the sidebar.
pub(super) fn new(icon: &str, place: Option<(&gio::File, &gtk::Label)>) -> gtk::Overlay {
    let root = gtk::Overlay::new();
    root.add_css_class("ring");
    root.set_valign(gtk::Align::Center);
    let area = gtk::DrawingArea::new();
    area.set_content_width(ACROSS as i32);
    area.set_content_height(ACROSS as i32);
    root.set_child(Some(&area));
    let glyph = kit::ui::sym(icon);
    glyph.set_halign(gtk::Align::Center);
    glyph.set_valign(gtk::Align::Center);
    root.add_overlay(&glyph);
    let Some((file, free)) = place else { return root };

    let key = file.uri().to_string();
    let seen = SEEN.with_borrow(|s| s.get(&key).cloned());
    let known = Rc::new(Cell::new(seen.is_some()));
    let level = Rc::new(Cell::new(Tween::still(seen.as_ref().map_or(0.0, |s| s.0))));
    if let Some((full, text)) = &seen {
        tell(&area, free, *full, text);
    }
    let (l, k) = (level.clone(), known.clone());
    area.set_draw_func(move |a, cr, w, h| {
        if !k.get() {
            return;
        }
        let ink = a.color();
        let (x, y, r) = (f64::from(w) / 2.0, f64::from(h) / 2.0, (ACROSS - LINE) / 2.0);
        let line = |share: f64, alpha: f64| {
            cr.set_source_rgba(ink.red().into(), ink.green().into(), ink.blue().into(), f64::from(ink.alpha()) * alpha);
            cr.new_path();
            cr.arc(x, y, r, -FRAC_PI_2, -FRAC_PI_2 + TAU * share);
            let _ = cr.stroke();
        };
        cr.set_line_width(LINE);
        cr.set_line_cap(cairo::LineCap::Round);
        line(1.0, 0.12);
        line(l.get().value(glib::monotonic_time()).clamp(0.02, 1.0), 1.0);
    });
    let (file, area, free) = (file.clone(), area.downgrade(), free.downgrade());
    glib::spawn_future_local(async move {
        let Ok(info) = file.query_filesystem_info_future("filesystem::size,filesystem::free", glib::Priority::LOW).await else { return };
        let (size, left) = (info.attribute_uint64("filesystem::size"), info.attribute_uint64("filesystem::free"));
        let (Some(full), Some(area), Some(free)) = (used(size, left), area.upgrade(), free.upgrade()) else { return };
        let text = format!("{} free", glib::format_size(left));
        tell(&area, &free, full, &text);
        if let Some(row) = free.ancestor(gtk::ListBoxRow::static_type()) {
            row.set_tooltip_text(Some(&format!("{text} of {}, {:.0}% full", glib::format_size(size), full * 100.0)));
        }
        SEEN.with_borrow_mut(|s| s.insert(key, (full, text)));
        known.set(true);
        let mut t = level.get();
        t.go(full, glib::monotonic_time(), 620, SETTLE);
        level.set(t);
        area.queue_draw();
        area.add_tick_callback(move |a, _| {
            a.queue_draw();
            if level.get().settled(glib::monotonic_time()) { glib::ControlFlow::Break } else { glib::ControlFlow::Continue }
        });
    });
    root
}

fn tell(area: &gtk::DrawingArea, free: &gtk::Label, full: f64, text: &str) {
    free.set_text(text);
    free.set_visible(true);
    if full > NEARLY {
        area.add_css_class("full");
        free.add_css_class("full");
    } else {
        area.remove_css_class("full");
        free.remove_css_class("full");
    }
}

#[cfg(test)]
mod tests {
    use super::used;

    #[test]
    fn a_drive_fills_its_ring_by_what_is_used() {
        assert_eq!(used(100, 25), Some(0.75));
        assert_eq!(used(100, 0), Some(1.0));
        // More free than there is, as some network drives answer, is an empty ring.
        assert_eq!(used(100, 200), Some(0.0));
        assert_eq!(used(0, 0), None);
    }
}
