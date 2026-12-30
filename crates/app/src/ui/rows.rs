//! Lazy, diff-updated list models for the UI's `[ListRow]` properties.
//!
//! Rows are kept as compact [`Spec`]s (or, for the home lists, just the library's `Music` ids)
//! and only turned into `ListRow`s — text resolved, cover requested — when a visible row asks
//! for its data. Updates compare the old and new lists and notify only the changed range, so a
//! 20k song list re-renders a handful of rows when one item changes.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};

use coverture_core::image::CoverRequest;
use coverture_core::model::Music;
use coverture_core::text::Text;
use coverture_core::vm::{self, HeaderKind, Item, Row};
use musikr::{Library, Uid};
use coverture_ui::{Model, ModelNotify, SharedString};

use super::covers::{self, Waiter};
use crate::{InfoKind, ListRow, MusicType, RowKind};

/// One row, before localization.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Spec {
    pub kind: RowKind,
    pub ty: MusicType,
    pub uid: Option<Uid>,
    pub title: Text,
    pub subtitle: Text,
    pub number: i32,
    pub extra: Option<Text>,
    pub cover: Option<CoverRequest>,
    pub circular: bool,
}

impl Spec {
    fn plain(kind: RowKind, title: Text) -> Spec {
        Spec {
            kind,
            ty: MusicType::Song,
            uid: None,
            title,
            subtitle: Text::empty(),
            number: 0,
            extra: None,
            cover: None,
            circular: false,
        }
    }

    /// A music row (`row` from a core list); `album_song` uses the track number layout.
    pub fn from_row(row: &Row, editable: bool) -> Spec {
        let (kind, ty) = match row.music {
            Music::Song(_) if editable => (RowKind::EditableSong, MusicType::Song),
            Music::Song(_) if row.number.is_some() => (RowKind::AlbumSong, MusicType::Song),
            Music::Song(_) => (RowKind::Song, MusicType::Song),
            Music::Album(_) => (RowKind::Album, MusicType::Album),
            Music::Artist(_) => (RowKind::Artist, MusicType::Artist),
            Music::Genre(_) => (RowKind::Genre, MusicType::Genre),
            Music::Playlist(_) => (RowKind::Playlist, MusicType::Playlist),
        };
        Spec {
            kind,
            ty,
            uid: Some(row.uid),
            title: row.title.clone(),
            subtitle: row.subtitle.clone(),
            number: 0,
            // The track number is resolved lazily (it is a localized number).
            extra: row.number.clone(),
            cover: row.cover.clone(),
            circular: row.circular,
        }
    }

    /// A list item (rows, headers, dividers, disc groups).
    pub fn from_item(item: &Item, editable: bool) -> Spec {
        match item {
            Item::Music(r) => Spec::from_row(r, editable),
            Item::Header { title, kind } => Spec::plain(
                match kind {
                    HeaderKind::Basic => RowKind::Header,
                    HeaderKind::Sort => RowKind::SortHeader,
                    HeaderKind::Edit => RowKind::EditHeader,
                },
                title.clone(),
            ),
            Item::Divider => Spec::plain(RowKind::Divider, Text::empty()),
            Item::Disc { title, subtitle } => {
                let mut s = Spec::plain(RowKind::DiscHeader, title.clone());
                s.number = disc_number(title);
                s.extra = subtitle.clone();
                s
            }
        }
    }
}

/// The disc number of a `fmt_disc_no` text (0: no disc).
fn disc_number(t: &Text) -> i32 {
    match t {
        Text::Res { key: "fmt_disc_no", args } => match args.first() {
            Some(coverture_core::text::Arg::Int(n)) => *n as i32,
            _ => 0,
        },
        _ => 0,
    }
}

/// A changed range between two lists: `prefix` equal rows, then `old` rows replaced by `new`.
#[derive(Debug, PartialEq)]
struct Change {
    prefix: usize,
    old: usize,
    new: usize,
}

/// The changed middle of two lists (equal prefix and suffix trimmed); `None` if equal.
fn diff<T: PartialEq>(old: &[T], new: &[T]) -> Option<Change> {
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let max_suffix = old.len().min(new.len()) - prefix;
    let suffix = old.iter().rev().zip(new.iter().rev()).take(max_suffix).take_while(|(a, b)| a == b).count();
    let (old, new) = (old.len() - prefix - suffix, new.len() - prefix - suffix);
    (old != 0 || new != 0).then_some(Change { prefix, old, new })
}

/// Where the rows come from.
enum Rows {
    /// Home lists: library ids, rows built on demand.
    Lazy { lib: Option<Library>, items: Vec<Music> },
    /// Everything else.
    Specs(Vec<Spec>),
}

impl Rows {
    fn len(&self) -> usize {
        match self {
            Rows::Lazy { items, .. } => items.len(),
            Rows::Specs(s) => s.len(),
        }
    }
}

fn same_library(a: &Option<Library>, b: &Option<Library>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => {
            // Song/album/artist/genre ids stay valid while the device library is the same
            // (playlist edits publish new snapshots sharing it). Playlist lists use specs.
            a.songs().as_ptr() == b.songs().as_ptr()
                && a.songs().len() == b.songs().len()
                && a.albums().as_ptr() == b.albums().as_ptr()
                && a.artists().as_ptr() == b.artists().as_ptr()
                && a.genres().as_ptr() == b.genres().as_ptr()
        }
        (None, None) => true,
        _ => false,
    }
}

/// A `[ListRow]` model.
pub(crate) struct RowModel {
    rows: RefCell<Rows>,
    notify: ModelNotify,
    me: RefCell<Weak<RowModel>>,
    /// Stable ids: row ids are indexes into this table, so a row's id survives list changes.
    ids: RefCell<(HashMap<Uid, i32>, Vec<Uid>)>,
    active: Cell<Option<Uid>>,
    /// The playing item of a lazy (home) list, see [`RowModel::set_active_item`].
    active_music: Cell<Option<Music>>,
    selected: RefCell<HashSet<Uid>>,
    /// Dim rows before this index (queue).
    dim_before: Cell<Option<usize>>,
    cover_size: Cell<u32>,
}

impl RowModel {
    pub fn new() -> Rc<RowModel> {
        let m = Rc::new(RowModel {
            rows: RefCell::new(Rows::Specs(Vec::new())),
            notify: ModelNotify,
            me: RefCell::new(Weak::new()),
            ids: RefCell::default(),
            active: Cell::new(None),
            active_music: Cell::new(None),
            selected: RefCell::default(),
            dim_before: Cell::new(None),
            cover_size: Cell::new(covers::SMALL),
        });
        *m.me.borrow_mut() = Rc::downgrade(&m);
        m
    }

    pub fn len(&self) -> usize {
        self.rows.borrow().len()
    }

    /// The UID of a row id.
    pub fn uid_of_id(&self, id: i32) -> Option<Uid> {
        usize::try_from(id).ok().and_then(|i| self.ids.borrow().1.get(i).copied())
    }

    /// The UID at a row index.
    pub fn uid_at(&self, index: usize) -> Option<Uid> {
        match &*self.rows.borrow() {
            Rows::Lazy { lib, items } => {
                let (lib, m) = (lib.as_ref()?, items.get(index)?);
                Some(m.uid(lib))
            }
            Rows::Specs(s) => s.get(index)?.uid,
        }
    }

    fn id_for(&self, uid: Uid) -> i32 {
        let mut ids = self.ids.borrow_mut();
        if let Some(i) = ids.0.get(&uid) {
            return *i;
        }
        let i = ids.1.len() as i32;
        ids.1.push(uid);
        ids.0.insert(uid, i);
        i
    }

    /// Replace the rows of a home list.
    pub fn set_lazy(&self, lib: Option<Library>, items: Vec<Music>) {
        // Diff in place and move the new list in: no copy of a (possibly 20k item) list.
        let change = {
            let mut rows = self.rows.borrow_mut();
            match &mut *rows {
                Rows::Lazy { lib: old_lib, items: old } if same_library(old_lib, &lib) => {
                    let change = diff(old, &items);
                    *old = items;
                    *old_lib = lib;
                    Some(change)
                }
                _ => {
                    *rows = Rows::Lazy { lib, items };
                    None
                }
            }
        };
        // Notify after the borrow ends: views may read the model while handling it.
        match change {
            Some(c) => self.notify_change(c),
            None => self.notify.reset(),
        }
    }

    /// Replace the rows.
    pub fn set_specs(&self, specs: Vec<Spec>) {
        let change = {
            let mut rows = self.rows.borrow_mut();
            match &mut *rows {
                Rows::Specs(old) => {
                    let change = diff(old, &specs);
                    *old = specs;
                    Some(change)
                }
                Rows::Lazy { .. } => {
                    *rows = Rows::Specs(specs);
                    None
                }
            }
        };
        match change {
            Some(c) => self.notify_change(c),
            None => self.notify.reset(),
        }
    }

    /// Re-render everything (locale change).
    pub fn reset(&self) {
        self.notify.reset();
    }

    fn notify_change(&self, c: Option<Change>) {
        let Some(Change { prefix, old, new }) = c else { return };
        // Large rewrites (re-sorts, reloads) are cheaper as a reset.
        if old.min(new) > 512 {
            self.notify.reset();
            return;
        }
        let common = old.min(new);
        for i in prefix..prefix + common {
            self.notify.row_changed(i);
        }
        if new > old {
            self.notify.row_added(prefix + common, new - old);
        } else if old > new {
            self.notify.row_removed(prefix + common, old - new);
        }
    }

    fn notify_where(&self, mut pred: impl FnMut(Option<Uid>) -> bool) {
        for i in 0..self.len() {
            if pred(self.uid_at(i)) {
                self.notify.row_changed(i);
            }
        }
    }

    /// Highlight the playing item.
    pub fn set_active(&self, uid: Option<Uid>) {
        let old = self.active.replace(uid);
        if old != uid {
            self.notify_where(|u| u.is_some() && (u == old || u == uid));
        }
    }

    /// Highlight the playing item of a home list. Lazy rows are matched by `music`, so no row
    /// needs its UID looked up (this runs on every playback change).
    pub fn set_active_item(&self, music: Option<Music>, uid: Option<Uid>) {
        let old_uid = self.active.replace(uid);
        let old_music = self.active_music.replace(music);
        if old_uid == uid && old_music == music {
            return;
        }
        let changed: Vec<usize> = match &*self.rows.borrow() {
            Rows::Lazy { items, .. } => items
                .iter()
                .enumerate()
                .filter(|(_, m)| Some(**m) == old_music || Some(**m) == music)
                .map(|(i, _)| i)
                .collect(),
            Rows::Specs(specs) => specs
                .iter()
                .enumerate()
                .filter(|(_, s)| s.uid.is_some() && (s.uid == old_uid || s.uid == uid))
                .map(|(i, _)| i)
                .collect(),
        };
        for i in changed {
            self.notify.row_changed(i);
        }
    }

    /// Mark selected items.
    pub fn set_selected(&self, selected: &[Uid]) {
        let new: HashSet<Uid> = selected.iter().copied().collect();
        let old = std::mem::replace(&mut *self.selected.borrow_mut(), new.clone());
        if old != new {
            let changed: HashSet<Uid> = old.symmetric_difference(&new).copied().collect();
            self.notify_where(|u| u.is_some_and(|u| changed.contains(&u)));
        }
    }

    /// Dim rows before `index` (the queue's played songs).
    pub fn set_dim_before(&self, index: Option<usize>) {
        let old = self.dim_before.replace(index);
        if old != index {
            let (a, b) = (old.unwrap_or(0), index.unwrap_or(0));
            for i in a.min(b)..a.max(b).min(self.len()) {
                self.notify.row_changed(i);
            }
        }
    }

    /// A cover this model asked for (for row `index`, showing `uid`) arrived.
    pub fn cover_ready(&self, index: usize, uid: Option<Uid>) {
        if index < self.len() && self.uid_at(index) == uid {
            self.notify.row_changed(index);
            return;
        }
        // The list changed while the cover loaded: re-render the rows now showing the item.
        let Some(uid) = uid else { return };
        let rows: Vec<usize> = (0..self.len()).filter(|i| self.uid_at(*i) == Some(uid)).collect();
        for i in rows {
            self.notify.row_changed(i);
        }
    }

    fn spec_at(&self, index: usize) -> Option<Spec> {
        match &*self.rows.borrow() {
            Rows::Lazy { lib, items } => {
                let lib = lib.as_ref()?;
                let m = *items.get(index)?;
                Some(Spec::from_row(&vm::row(lib, m), false))
            }
            Rows::Specs(s) => s.get(index).cloned(),
        }
    }

    /// Build the `ListRow` of a spec (also used for menus and dialogs).
    pub fn build(&self, spec: &Spec, index: usize) -> ListRow {
        let l = crate::i18n::localizer();
        let resolve = |t: &Text| -> SharedString { t.resolve(&*l).into() };
        let mut r = ListRow { kind: spec.kind, r#type: spec.ty, info: InfoKind::Text, ..Default::default() };
        r.id = spec.uid.map(|u| self.id_for(u)).unwrap_or(-1);
        match spec.kind {
            RowKind::Divider => return r,
            RowKind::DiscHeader => {
                r.number = spec.number;
                r.extra = spec.extra.as_ref().map(resolve).unwrap_or_default();
                return r;
            }
            RowKind::Header | RowKind::SortHeader | RowKind::EditHeader => {
                r.title = resolve(&spec.title);
                return r;
            }
            _ => {}
        }
        r.title = resolve(&spec.title);
        r.subtitle = resolve(&spec.subtitle);
        if spec.kind == RowKind::AlbumSong {
            r.number = spec.extra.as_ref().map(|t| t.resolve(&*l)).and_then(|s| s.trim().parse().ok()).unwrap_or(0);
            r.extra = r.subtitle.clone();
        }
        if let Some(uid) = spec.uid {
            r.active = self.active.get() == Some(uid);
            r.selected = self.selected.borrow().contains(&uid);
        }
        r.dimmed = self.dim_before.get().is_some_and(|d| index < d);
        if let Some(req) = &spec.cover {
            let waiter = Waiter::Row(self.me.borrow().clone(), index, spec.uid);
            r.cover = covers::covers().get(req, self.cover_size.get(), spec.circular, waiter);
        }
        r
    }
}

impl Model for RowModel {
    type Data = ListRow;

    fn row_count(&self) -> usize {
        self.len()
    }

    fn row_data(&self, row: usize) -> Option<ListRow> {
        let spec = self.spec_at(row)?;
        Some(self.build(&spec, row))
    }

    // Without building the row: its texts and cover are not needed for the layout.
    fn class(&self, row: usize) -> Option<u32> {
        match &*self.rows.borrow() {
            Rows::Lazy { .. } => self.spec_at(row).map(|s| s.kind as u32),
            Rows::Specs(s) => s.get(row).map(|s| s.kind as u32),
        }
    }
    // The home lists hold one type of music each.
    fn uniform(&self) -> bool {
        matches!(&*self.rows.borrow(), Rows::Lazy { .. })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(t: &str) -> Spec {
        Spec::plain(RowKind::Header, Text::raw(t))
    }

    #[test]
    fn diff_updates() {
        let m = RowModel::new();
        m.set_specs(vec![spec("a"), spec("b"), spec("c")]);
        assert_eq!(m.row_count(), 3);
        m.set_specs(vec![spec("a"), spec("x"), spec("b"), spec("c")]);
        assert_eq!(m.row_count(), 4);
        assert_eq!(m.row_data(1).unwrap().title, "x");
        m.set_specs(vec![spec("a"), spec("c")]);
        assert_eq!(m.row_count(), 2);
        assert_eq!(m.row_data(1).unwrap().title, "c");
    }

    #[test]
    fn diff_ranges() {
        assert_eq!(diff(&[1, 2, 3], &[1, 2, 3]), None);
        assert_eq!(diff(&[1, 2, 3], &[1, 9, 3]), Some(Change { prefix: 1, old: 1, new: 1 }));
        assert_eq!(diff(&[1, 2, 3], &[1, 2, 4, 3]), Some(Change { prefix: 2, old: 0, new: 1 }));
        assert_eq!(diff(&[1, 1], &[1]), Some(Change { prefix: 1, old: 1, new: 0 }));
        assert_eq!(diff::<i32>(&[], &[1]), Some(Change { prefix: 0, old: 0, new: 1 }));
    }

    #[test]
    fn disc_numbers() {
        let s = Spec::from_item(&Item::Disc { title: Text::fmt("fmt_disc_no", vec![2.into()]), subtitle: None }, false);
        assert_eq!(s.kind, RowKind::DiscHeader);
        assert_eq!(s.number, 2);
        let s = Spec::from_item(&Item::Disc { title: Text::res("def_disc"), subtitle: Some(Text::raw("Bonus")) }, false);
        assert_eq!(s.number, 0);
    }
}
