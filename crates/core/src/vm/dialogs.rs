//! Settings dialogs: separators, music locations, ReplayGain pre-amp, home tabs, accent, and the
//! indexing error details dialog. Each is a plain state object: build it, mutate it from UI
//! events, read its fields to render, and call `save`.

use std::sync::{Arc, Mutex};

use musikr::fs::mediastore::FilterMode;
use musikr::tag::Separators;

use crate::format;
use crate::model::{Accent, LocationMode, MusicType, Tab};
use crate::music::IndexError;
use crate::platform::{LocationInfo, Platform, PlatformRequest, PlatformResponse};
use crate::runtime::AppRuntime;
use crate::settings::{AppSettings, MediaStoreLocations, SafLocations};
use crate::text::Text;

// --- Separators ---

/// The separator checkboxes, in display and save order.
pub const SEPARATORS: [(char, &str); 5] = [
    (Separators::COMMA, "set_separators_comma"),
    (Separators::SEMICOLON, "set_separators_semicolon"),
    (Separators::SLASH, "set_separators_slash"),
    (Separators::PLUS, "set_separators_plus"),
    (Separators::AND, "set_separators_and"),
];

/// `SeparatorsDialog` (title `set_separators`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeparatorsDialog {
    /// Checked state per entry of [`SEPARATORS`].
    pub checked: [bool; 5],
}

impl SeparatorsDialog {
    /// Load from settings.
    pub fn load(settings: &AppSettings) -> Self {
        let current = settings.separators();
        SeparatorsDialog { checked: SEPARATORS.map(|(c, _)| current.contains(c)) }
    }

    /// Toggle an entry.
    pub fn toggle(&mut self, index: usize) {
        if let Some(c) = self.checked.get_mut(index) {
            *c = !*c;
        }
    }

    /// The separators string that would be saved.
    pub fn value(&self) -> String {
        SEPARATORS.iter().zip(self.checked).filter(|(_, on)| *on).map(|((c, _), _)| *c).collect()
    }

    /// Save (OK).
    pub fn save(&self, settings: &AppSettings) {
        settings.set_separators(&self.value());
    }
}

// --- Pre-amp ---

/// `PreAmpCustomizeDialog` (title `set_pre_amp`): two sliders from -15 to 15 dB in 0.1 steps.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PreAmpDialog {
    /// Adjustment with ReplayGain tags (`set_pre_amp_with`).
    pub with: f32,
    /// Adjustment without tags (`set_pre_amp_without`).
    pub without: f32,
}

impl PreAmpDialog {
    /// Slider minimum.
    pub const MIN: f32 = -15.0;
    /// Slider maximum.
    pub const MAX: f32 = 15.0;
    /// Slider step.
    pub const STEP: f32 = 0.1;

    /// Load from settings.
    pub fn load(settings: &AppSettings) -> Self {
        let p = settings.playback().replay_gain_pre_amp;
        PreAmpDialog { with: p.with, without: p.without }
    }

    /// Clamp and snap a slider value.
    pub fn snap(v: f32) -> f32 {
        ((v.clamp(Self::MIN, Self::MAX) / Self::STEP).round() * Self::STEP * 10.0).round() / 10.0
    }

    /// Slider ticker text (`formatDb`).
    pub fn label(v: f32) -> Text {
        format::db(v)
    }

    /// "Reset" (`lbl_reset`): set both to 0.
    pub fn reset(&mut self) {
        self.with = 0.0;
        self.without = 0.0;
    }

    /// Save (OK).
    pub fn save(&self, settings: &AppSettings) {
        settings.set_pre_amp(Self::snap(self.with), Self::snap(self.without));
    }
}

// --- Tabs ---

/// `TabCustomizeDialog` (title `set_lib_tabs`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabsDialog {
    /// The tabs in order.
    pub tabs: Vec<Tab>,
}

impl TabsDialog {
    /// Load from settings.
    pub fn load(settings: &AppSettings) -> Self {
        TabsDialog { tabs: settings.home_tabs() }
    }

    /// Toggle a tab's visibility.
    pub fn toggle(&mut self, index: usize) {
        if let Some(t) = self.tabs.get_mut(index) {
            t.visible = !t.visible;
        }
    }

    /// Drag a tab.
    pub fn move_tab(&mut self, from: usize, to: usize) {
        if from < self.tabs.len() && to < self.tabs.len() {
            let t = self.tabs.remove(from);
            self.tabs.insert(to, t);
        }
    }

    /// Whether OK is enabled (at least one visible tab).
    pub fn can_save(&self) -> bool {
        self.tabs.iter().any(|t| t.visible)
    }

    /// The label of a tab.
    pub fn label(kind: MusicType) -> Text {
        kind.label()
    }

    /// Save (OK).
    pub fn save(&self, settings: &AppSettings) {
        if self.can_save() {
            settings.set_home_tabs(&self.tabs);
        }
    }
}

// --- Accent ---

/// `AccentCustomizeDialog` (title `set_accent`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccentDialog {
    /// Choices.
    pub accents: Vec<Accent>,
    /// The selection.
    pub selected: Accent,
    initial: Accent,
}

impl AccentDialog {
    /// Load from settings.
    pub fn load(settings: &AppSettings) -> Self {
        let selected = settings.accent();
        AccentDialog { accents: Accent::all(settings.sdk()), selected, initial: selected }
    }

    /// Select an accent.
    pub fn select(&mut self, accent: Accent) {
        self.selected = accent;
    }

    /// Save (OK): only writes if changed (the activity is then recreated).
    pub fn save(&self, settings: &AppSettings) -> bool {
        if self.selected == self.initial {
            return false;
        }
        settings.set_accent(self.selected);
        true
    }
}

// --- Error details ---

/// `ErrorDetailsDialog` (title `lbl_error_info`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ErrorDetailsDialog {
    /// The error.
    pub error: IndexError,
}

impl ErrorDetailsDialog {
    /// The issue form opened by "Report".
    pub const LINK_ISSUES: &'static str = "https://github.com/OxygenCobalt/Auxio/issues/new?assignees=OxygenCobalt&labels=bug&projects=&template=bug-crash-report.yml";

    /// The text shown (the original showed the stack trace).
    pub fn details(&self) -> String {
        self.error.details.trim_end_matches('\n').to_owned()
    }

    /// "Copy": copies the details (`lbl_copied` toast).
    pub fn copy(&self, platform: &dyn Platform) {
        platform.copy_to_clipboard(&self.error.details);
        platform.show_toast(Text::res("lbl_copied"));
    }

    /// "Retry" (`lbl_retry`).
    pub fn retry(&self, rt: &AppRuntime) {
        rt.refresh();
    }

    /// "Report" (`lbl_report`).
    pub fn report(&self, platform: &dyn Platform) {
        platform.open_url(Self::LINK_ISSUES);
    }
}

// --- Locations ---

#[derive(Clone, Debug, PartialEq, Eq)]
struct LocationsState {
    file_picker: bool,
    include_mode: bool,
    include: Vec<LocationInfo>,
    exclude: Vec<LocationInfo>,
    filter: Vec<LocationInfo>,
    with_hidden: bool,
    multithread: bool,
    exclude_non_music: bool,
    extras_expanded: bool,
    has_permission: bool,
    permission_granted_in_session: bool,
}

/// Which folder list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocationList {
    /// "Folders to load" (file picker mode).
    Include,
    /// Excluded folders (file picker mode extras).
    Exclude,
    /// Filtered folders (system database mode extras); local only.
    Filter,
}

/// Visibility and texts of the locations dialog for its current state.
#[derive(Clone, Debug, PartialEq)]
pub struct LocationsLayout {
    /// `lng_file_picker` / `lng_system_database`.
    pub mode_description: Text,
    /// `lng_include_folders` / `lng_exclude_folders` (system database mode).
    pub filter_mode_description: Text,
    /// The permission card (title, subtitle), when the permission is missing.
    pub permission_card: Option<(Text, Text)>,
    /// Whether permission-dependent controls are enabled.
    pub controls_enabled: bool,
    /// Visible sections.
    pub show_include: bool,
    /// Excluded folders list.
    pub show_exclude: bool,
    /// Filter mode + filtered folders.
    pub show_filter: bool,
    /// "Include hidden" switch.
    pub show_with_hidden: bool,
    /// "Multithread" switch.
    pub show_multithread: bool,
    /// "Exclude non-music" switch.
    pub show_exclude_non_music: bool,
    /// Whether "Save" is enabled.
    pub can_save: bool,
}

/// `LocationsDialog` (title `set_locations`, buttons `lbl_cancel` / `lbl_save`).
#[derive(Clone)]
pub struct LocationsDialog {
    rt: AppRuntime,
    state: Arc<Mutex<LocationsState>>,
}

fn infos(platform: &dyn Platform, uris: &[String]) -> Vec<LocationInfo> {
    uris.iter()
        .map(|u| {
            platform.location_info(u).unwrap_or(LocationInfo { uri: u.clone(), display: u.clone(), third_party: false })
        })
        .collect()
}

impl LocationsDialog {
    /// Load the current configuration.
    pub fn new(rt: &AppRuntime) -> Self {
        let s = rt.settings();
        let p = rt.platform();
        let saf = s.saf_locations();
        let ms = s.media_store_locations();
        LocationsDialog {
            rt: rt.clone(),
            state: Arc::new(Mutex::new(LocationsState {
                file_picker: s.location_mode() == LocationMode::Saf,
                include_mode: ms.mode == FilterMode::Include,
                include: infos(&**p, &saf.sources),
                exclude: infos(&**p, &saf.exclude),
                filter: infos(&**p, &ms.filtered),
                with_hidden: saf.with_hidden,
                multithread: saf.multithread,
                exclude_non_music: ms.exclude_non_music,
                extras_expanded: false,
                has_permission: p.has_storage_permission(),
                permission_granted_in_session: false,
            })),
        }
    }

    /// Whether file picker (SAF) mode is selected (`set_file_picker` vs `set_system_database`).
    pub fn is_file_picker(&self) -> bool {
        self.state.lock().unwrap().file_picker
    }

    /// Choose the mode.
    pub fn set_file_picker(&self, v: bool) {
        self.state.lock().unwrap().file_picker = v;
    }

    /// Whether the filter is "include" (`set_include`) rather than "exclude" (`set_exclude`).
    pub fn is_include_mode(&self) -> bool {
        self.state.lock().unwrap().include_mode
    }

    /// Choose the filter mode.
    pub fn set_include_mode(&self, v: bool) {
        self.state.lock().unwrap().include_mode = v;
    }

    /// Toggle the extras (`set_extra_settings`).
    pub fn toggle_extras(&self) {
        let mut st = self.state.lock().unwrap();
        st.extras_expanded = !st.extras_expanded;
    }

    /// Whether extras are expanded.
    pub fn extras_expanded(&self) -> bool {
        self.state.lock().unwrap().extras_expanded
    }

    /// Switch states: (with hidden, multithread, exclude non-music).
    pub fn switches(&self) -> (bool, bool, bool) {
        let st = self.state.lock().unwrap();
        (st.with_hidden, st.multithread, st.exclude_non_music)
    }

    /// Set the "include hidden" switch.
    pub fn set_with_hidden(&self, v: bool) {
        self.state.lock().unwrap().with_hidden = v;
    }

    /// Set the "multithread" switch.
    pub fn set_multithread(&self, v: bool) {
        self.state.lock().unwrap().multithread = v;
    }

    /// Set the "exclude non-music" switch.
    pub fn set_exclude_non_music(&self, v: bool) {
        self.state.lock().unwrap().exclude_non_music = v;
    }

    /// A folder list.
    pub fn list(&self, which: LocationList) -> Vec<LocationInfo> {
        let st = self.state.lock().unwrap();
        match which {
            LocationList::Include => st.include.clone(),
            LocationList::Exclude => st.exclude.clone(),
            LocationList::Filter => st.filter.clone(),
        }
    }

    /// Remove a folder.
    pub fn remove(&self, which: LocationList, index: usize) {
        let mut st = self.state.lock().unwrap();
        let list = match which {
            LocationList::Include => &mut st.include,
            LocationList::Exclude => &mut st.exclude,
            LocationList::Filter => &mut st.filter,
        };
        if index < list.len() {
            list.remove(index);
        }
    }

    /// Add a folder picked by the user (the picker result). Third-party folders are refused
    /// for the filter list (`err_bad_location`); include folders that cannot be opened are
    /// ignored.
    pub fn add_uri(&self, which: LocationList, uri: &str) {
        let platform = self.rt.platform();
        let info = platform.location_info(uri);
        let mut st = self.state.lock().unwrap();
        match which {
            LocationList::Include => {
                if let Some(i) = info
                    && !st.include.iter().any(|l| l.uri == i.uri)
                {
                    st.include.push(i);
                }
            }
            LocationList::Exclude => {
                let i = info.unwrap_or(LocationInfo { uri: uri.into(), display: uri.into(), third_party: false });
                if !st.exclude.iter().any(|l| l.uri == i.uri) {
                    st.exclude.push(i);
                }
            }
            LocationList::Filter => {
                let i = info.unwrap_or(LocationInfo { uri: uri.into(), display: uri.into(), third_party: false });
                if i.third_party {
                    drop(st);
                    platform.show_toast(Text::res("err_bad_location"));
                    return;
                }
                if !st.filter.iter().any(|l| l.uri == i.uri) {
                    st.filter.push(i);
                }
            }
        }
    }

    /// The "+" button: ask the platform for a folder and add it. `done` is called after the
    /// list changed (on the platform's thread).
    pub fn pick(&self, which: LocationList, done: impl FnOnce() + Send + 'static) {
        let this = self.clone();
        let platform = self.rt.platform().clone();
        self.rt.platform().request(
            PlatformRequest::PickFolder { local_only: which == LocationList::Filter },
            Box::new(move |r| {
                match r {
                    PlatformResponse::Uri(uri) => this.add_uri(which, &uri),
                    PlatformResponse::Cancelled => {}
                    PlatformResponse::Granted(_) => platform.show_toast(Text::res("err_no_app")),
                }
                done();
            }),
        );
    }

    /// The permission card: request the storage permission.
    pub fn request_permission(&self, done: impl FnOnce() + Send + 'static) {
        let state = self.state.clone();
        self.rt.platform().request(
            PlatformRequest::StoragePermission,
            Box::new(move |r| {
                if let PlatformResponse::Granted(g) = r {
                    let mut st = state.lock().unwrap();
                    st.has_permission = g;
                    if g {
                        st.permission_granted_in_session = true;
                    }
                }
                done();
            }),
        );
    }

    /// What to show.
    pub fn layout(&self) -> LocationsLayout {
        let st = self.state.lock().unwrap();
        let fp = st.file_picker;
        let ex = st.extras_expanded;
        LocationsLayout {
            mode_description: Text::res(if fp { "lng_file_picker" } else { "lng_system_database" }),
            filter_mode_description: Text::res(if st.include_mode { "lng_include_folders" } else { "lng_exclude_folders" }),
            permission_card: (!st.has_permission).then(|| {
                if fp {
                    (Text::res("set_grant_storage_anyway"), Text::res("lng_grant_storage_anyway"))
                } else {
                    (Text::res("set_grant_storage"), Text::res("lng_grant_storage_required"))
                }
            }),
            controls_enabled: fp || st.has_permission,
            show_include: fp,
            show_exclude: fp && ex,
            show_filter: !fp && ex,
            show_with_hidden: fp && ex,
            show_multithread: fp && ex,
            show_exclude_non_music: !fp && ex,
            can_save: if fp { !st.include.is_empty() } else { st.has_permission },
        }
    }

    /// Save (`saveChanges`).
    pub fn save(&self) {
        let st = self.state.lock().unwrap().clone();
        let settings = self.rt.settings();
        let current_mode = settings.location_mode();
        let new_mode = if st.file_picker { LocationMode::Saf } else { LocationMode::MediaStore };
        let mode_changed = current_mode != new_mode;
        let mut config_changed = mode_changed;
        if st.file_picker {
            let q = SafLocations {
                sources: st.include.iter().map(|l| l.uri.clone()).collect(),
                exclude: st.exclude.iter().map(|l| l.uri.clone()).collect(),
                with_hidden: st.with_hidden,
                multithread: st.multithread,
            };
            if !mode_changed {
                config_changed = settings.saf_locations() != q;
            }
            settings.set_saf_locations(&q);
        } else {
            let q = MediaStoreLocations {
                mode: if st.include_mode { FilterMode::Include } else { FilterMode::Exclude },
                filtered: st.filter.iter().map(|l| l.uri.clone()).collect(),
                exclude_non_music: st.exclude_non_music,
            };
            if !mode_changed {
                config_changed = settings.media_store_locations() != q;
            }
            settings.set_media_store_locations(&q);
        }
        settings.set_location_mode(new_mode);
        if !config_changed && st.permission_granted_in_session {
            settings.force_location_update();
        }
    }
}
