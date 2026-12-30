//! The about screen (`AboutFragment`) and the settings screens (`preferences_*.xml` +
//! `RootPreferenceFragment` and the category fragments).

use crate::format;
use crate::runtime::AppRuntime;
use crate::settings::keys;
use crate::text::Text;
use crate::vm::music::Statistics;

/// Project links.
pub mod links {
    /// Source code.
    pub const SOURCE: &str = "https://github.com/SugarButterBuns/Coverture";
    /// Feedback (same as the source).
    pub const FEEDBACK: &str = SOURCE;
    /// Author profile.
    pub const PROFILE: &str = "https://github.com/SugarButterBuns";
    /// Upstream wiki.
    pub const WIKI: &str = "https://github.com/OxygenCobalt/Auxio/wiki";
    /// Licenses page.
    pub const LICENSES: &str = "https://github.com/OxygenCobalt/Auxio/wiki/Licenses";
    /// Upstream donations.
    pub const DONATE: &str = "https://github.com/sponsors/OxygenCobalt";
}

/// The about screen.
#[derive(Clone, Debug, PartialEq)]
pub struct AboutViewModel {
    /// The version name.
    pub version: String,
    /// Statistics lines (`fmt_lib_song_count`, ... `fmt_lib_total_size`), when loaded.
    pub statistics: Option<Vec<Text>>,
}

impl AboutViewModel {
    /// Build it for a version string and the music statistics.
    pub fn new(version: &str, stats: Option<Statistics>) -> Self {
        let statistics = stats.map(|s| {
            vec![
                Text::fmt("fmt_lib_song_count", vec![s.songs.into()]),
                Text::fmt("fmt_lib_album_count", vec![s.albums.into()]),
                Text::fmt("fmt_lib_artist_count", vec![s.artists.into()]),
                Text::fmt("fmt_lib_genre_count", vec![s.genres.into()]),
                Text::fmt("fmt_lib_total_duration", vec![Text::raw(format::duration_ms(s.duration_ms, false)).into()]),
                Text::fmt("fmt_lib_total_size", vec![Text::raw(format::file_size(s.total_size_bytes)).into()]),
            ]
        });
        AboutViewModel { version: version.to_owned(), statistics }
    }

    /// Open a link in the browser (toasts `err_no_app` when impossible).
    pub fn open(&self, rt: &AppRuntime, url: &str) {
        if !rt.platform().open_url(url) {
            rt.platform().show_toast(Text::res("err_no_app"));
        }
    }
}

// --- Settings screens ---

/// A settings screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PrefScreen {
    /// `set_root_title`.
    Root,
    /// `set_ui`.
    Ui,
    /// `set_personalize`.
    Personalize,
    /// `set_content`.
    Music,
    /// `set_audio`.
    Audio,
}

/// Dialog preferences.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PrefDialog {
    /// [`LocationsDialog`](super::dialogs::LocationsDialog).
    Locations,
    /// [`AccentDialog`](super::dialogs::AccentDialog).
    Accent,
    /// [`SeparatorsDialog`](super::dialogs::SeparatorsDialog).
    Separators,
    /// [`TabsDialog`](super::dialogs::TabsDialog).
    HomeTabs,
    /// [`PreAmpDialog`](super::dialogs::PreAmpDialog).
    PreAmp,
}

/// Preference widgets.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PrefKind {
    /// Opens a sub-screen.
    Screen(PrefScreen),
    /// Opens a dialog.
    Dialog(PrefDialog),
    /// A one-shot action (reload / rescan).
    Action,
    /// A switch.
    Switch {
        /// Default.
        default: bool,
    },
    /// A single choice list of int codes.
    IntList {
        /// Default.
        default: i32,
        /// `(title key, value)` entries.
        entries: &'static [(&'static str, i32)],
        /// Whether the summary is the selected entry title.
        simple_summary: bool,
    },
}

/// A preference.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pref {
    /// The stored key.
    pub key: &'static str,
    /// Title key.
    pub title: &'static str,
    /// Summary key.
    pub summary: Option<&'static str>,
    /// The widget.
    pub kind: PrefKind,
}

/// A category of preferences.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PrefCategory {
    /// Title key (`None`: untitled).
    pub title: Option<&'static str>,
    /// Preferences.
    pub prefs: &'static [Pref],
}

const fn pref(key: &'static str, title: &'static str, summary: Option<&'static str>, kind: PrefKind) -> Pref {
    Pref { key, title, summary, kind }
}

const THEMES: &[(&str, i32)] = &[("set_theme_auto", -1), ("set_theme_day", 1), ("set_theme_night", 2), ("set_theme_oled", keys::THEME_OLED)];
const COVER_MODES: &[(&str, i32)] = &[
    ("set_cover_mode_off", 0xA11C),
    ("set_cover_mode_save_space", 0xA125),
    ("set_cover_mode_balanced", 0xA11D),
    ("set_cover_mode_high_quality", 0xA11E),
    ("set_cover_mode_as_is", 0xA126),
];
const BAR_ACTIONS: &[(&str, i32)] =
    &[("set_action_mode_next", 0xA119), ("set_action_mode_repeat", 0xA11A), ("lbl_shuffle", 0xA11B)];
const PLAY_IN_LIST: &[(&str, i32)] = &[
    ("set_play_song_from_all", 0xA11F),
    ("set_play_song_from_album", 0xA120),
    ("set_play_song_from_artist", 0xA121),
    ("set_play_song_from_genre", 0xA122),
    ("set_play_song_by_itself", 0xA124),
];
const PLAY_IN_PARENT: &[(&str, i32)] = &[
    ("set_play_song_none", i32::MIN),
    ("set_play_song_from_all", 0xA11F),
    ("set_play_song_from_album", 0xA120),
    ("set_play_song_from_artist", 0xA121),
    ("set_play_song_from_genre", 0xA122),
    ("set_play_song_by_itself", 0xA124),
];
const REPLAY_GAIN: &[(&str, i32)] = &[
    ("set_replay_gain_mode_off", 0xA110),
    ("set_replay_gain_mode_track", 0xA111),
    ("set_replay_gain_mode_album", 0xA112),
    ("set_replay_gain_mode_dynamic", 0xA113),
];

/// The screen title.
pub fn screen_title(screen: PrefScreen) -> Text {
    Text::res(match screen {
        PrefScreen::Root => "set_root_title",
        PrefScreen::Ui => "set_ui",
        PrefScreen::Personalize => "set_personalize",
        PrefScreen::Music => "set_content",
        PrefScreen::Audio => "set_audio",
    })
}

/// The preferences of a screen.
pub fn screen(screen: PrefScreen) -> &'static [PrefCategory] {
    match screen {
        PrefScreen::Root => SCREEN_ROOT,
        PrefScreen::Ui => SCREEN_UI,
        PrefScreen::Personalize => SCREEN_PERSONALIZE,
        PrefScreen::Music => SCREEN_MUSIC,
        PrefScreen::Audio => SCREEN_AUDIO,
    }
}

const SCREEN_ROOT: &[PrefCategory] = &[
            PrefCategory {
                title: None,
                prefs: &[
                    pref("auxio_ui", "set_ui", Some("set_ui_desc"), PrefKind::Screen(PrefScreen::Ui)),
                    pref("auxio_personalize", "set_personalize", Some("set_personalize_desc"), PrefKind::Screen(PrefScreen::Personalize)),
                    pref("auxio_music", "set_content", Some("set_content_desc"), PrefKind::Screen(PrefScreen::Music)),
                    pref("auxio_audio", "set_audio", Some("set_audio_desc"), PrefKind::Screen(PrefScreen::Audio)),
                ],
            },
            PrefCategory {
                title: Some("set_library"),
                prefs: &[
                    pref("auxio_music_dirs", "set_locations", Some("set_locations_desc"), PrefKind::Dialog(PrefDialog::Locations)),
                    pref("auxio_reindex", "set_reindex", Some("set_reindex_desc"), PrefKind::Action),
                    pref("auxio_rescan", "set_rescan", Some("set_rescan_desc"), PrefKind::Action),
                ],
            },
        ];

const SCREEN_UI: &[PrefCategory] = &[PrefCategory {
            title: None,
            prefs: &[
                pref(keys::THEME, "set_theme", None, PrefKind::IntList { default: -1, entries: THEMES, simple_summary: true }),
                pref(keys::ACCENT, "set_accent", None, PrefKind::Dialog(PrefDialog::Accent)),
                pref(keys::ROUND_MODE, "set_round_mode", Some("set_round_mode_desc"), PrefKind::Switch { default: true }),
            ],
        }];

const SCREEN_PERSONALIZE: &[PrefCategory] = &[
            PrefCategory {
                title: Some("set_display"),
                prefs: &[
                    pref(keys::HOME_TABS, "set_lib_tabs", Some("set_lib_tabs_desc"), PrefKind::Dialog(PrefDialog::HomeTabs)),
                    pref(
                        "auxio_bar_action",
                        "set_bar_action",
                        None,
                        PrefKind::IntList { default: 0xA119, entries: BAR_ACTIONS, simple_summary: true },
                    ),
                    pref(
                        "coverture_lockscreen_player",
                        "set_lockscreen_player",
                        Some("set_lockscreen_player_desc"),
                        PrefKind::Switch { default: false },
                    ),
                ],
            },
            PrefCategory {
                title: Some("set_behavior"),
                prefs: &[
                    pref(
                        "auxio_play_in_list_with",
                        "set_play_in_list_with",
                        None,
                        PrefKind::IntList { default: 0xA11F, entries: PLAY_IN_LIST, simple_summary: true },
                    ),
                    pref(
                        "auxio_play_in_parent_with",
                        "set_play_in_parent_with",
                        None,
                        PrefKind::IntList { default: i32::MIN, entries: PLAY_IN_PARENT, simple_summary: true },
                    ),
                    pref("KEY_KEEP_SHUFFLE", "set_keep_shuffle", Some("set_keep_shuffle_desc"), PrefKind::Switch { default: true }),
                    pref("auxio_task_exit", "set_task_exit", Some("set_task_exit_desc"), PrefKind::Switch { default: false }),
                ],
            },
        ];

const SCREEN_MUSIC: &[PrefCategory] = &[
            PrefCategory {
                title: Some("set_music"),
                prefs: &[
                    pref(keys::OBSERVING, "set_observing", Some("set_observing_desc"), PrefKind::Switch { default: false }),
                    pref(keys::SEPARATORS, "set_separators", Some("set_separators_desc"), PrefKind::Dialog(PrefDialog::Separators)),
                    pref(
                        keys::AUTO_SORT_NAMES,
                        "set_intelligent_sorting",
                        Some("set_intelligent_sorting_desc"),
                        PrefKind::Switch { default: true },
                    ),
                    pref(
                        keys::HIDE_COLLABORATORS,
                        "set_hide_collaborators",
                        Some("set_hide_collaborators_desc"),
                        PrefKind::Switch { default: false },
                    ),
                ],
            },
            PrefCategory {
                title: Some("set_images"),
                prefs: &[
                    pref(
                        keys::COVER_MODE,
                        "set_cover_mode",
                        None,
                        PrefKind::IntList { default: 0xA11D, entries: COVER_MODES, simple_summary: true },
                    ),
                    pref(keys::SQUARE_COVERS, "set_square_covers", Some("set_square_covers_desc"), PrefKind::Switch { default: false }),
                ],
            },
        ];

const SCREEN_AUDIO: &[PrefCategory] = &[
            PrefCategory {
                title: Some("set_playback"),
                prefs: &[
                    pref("auxio_headset_autoplay", "set_headset_autoplay", Some("set_headset_autoplay_desc"), PrefKind::Switch {
                        default: false,
                    }),
                    pref("KEY_PREV_REWIND", "set_rewind_prev", Some("set_rewind_prev_desc"), PrefKind::Switch { default: true }),
                    pref("KEY_LOOP_PAUSE", "set_repeat_pause", Some("set_repeat_pause_desc"), PrefKind::Switch { default: false }),
                    pref("auxio_remember_pause", "set_remember_pause", Some("set_remember_pause_desc"), PrefKind::Switch {
                        default: false,
                    }),
                ],
            },
            PrefCategory {
                title: Some("set_replay_gain"),
                prefs: &[
                    pref(
                        "auxio_replay_gain",
                        "set_replay_gain_mode",
                        None,
                        PrefKind::IntList { default: 0xA113, entries: REPLAY_GAIN, simple_summary: true },
                    ),
                    pref("auxio_pre_amp", "set_pre_amp", Some("set_pre_amp_desc"), PrefKind::Dialog(PrefDialog::PreAmp)),
                ],
            },
        ];

/// What a preference click asks the UI to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrefClick {
    /// Nothing more (value already changed / action done).
    Done,
    /// Navigate to a screen.
    Screen(PrefScreen),
    /// Open a dialog.
    Dialog(PrefDialog),
    /// Show the single-choice list.
    ChooseInt,
    /// The theme changed: recreate the UI.
    Recreate,
}

/// The settings screens' model.
pub struct SettingsViewModel {
    rt: AppRuntime,
}

impl SettingsViewModel {
    /// Create it.
    pub fn new(rt: &AppRuntime) -> Self {
        SettingsViewModel { rt: rt.clone() }
    }

    /// A switch's value.
    pub fn bool_value(&self, p: &Pref) -> bool {
        let PrefKind::Switch { default } = p.kind else { return false };
        self.rt.settings().prefs().get_bool(p.key, default)
    }

    /// An int list's value.
    pub fn int_value(&self, p: &Pref) -> i32 {
        let PrefKind::IntList { default, .. } = p.kind else { return 0 };
        if p.key == keys::THEME {
            return self.rt.settings().theme_choice();
        }
        self.rt.settings().prefs().get_int(p.key, default)
    }

    /// The summary line shown under a preference.
    pub fn summary(&self, p: &Pref) -> Option<Text> {
        match p.kind {
            PrefKind::IntList { entries, simple_summary: true, .. } => {
                let v = self.int_value(p);
                entries.iter().find(|(_, e)| *e == v).map(|(t, _)| Text::res(t))
            }
            PrefKind::Dialog(PrefDialog::Accent) => Some(self.rt.settings().accent().name()),
            _ => p.summary.map(Text::res),
        }
    }

    /// Click a preference (switches toggle; actions run).
    pub fn click(&self, p: &Pref) -> PrefClick {
        match p.kind {
            PrefKind::Screen(s) => PrefClick::Screen(s),
            PrefKind::Dialog(d) => PrefClick::Dialog(d),
            PrefKind::IntList { .. } => PrefClick::ChooseInt,
            PrefKind::Action => {
                match p.key {
                    "auxio_reindex" => self.rt.refresh(),
                    "auxio_rescan" => self.rt.rescan(),
                    _ => {}
                }
                PrefClick::Done
            }
            PrefKind::Switch { .. } => {
                let v = !self.bool_value(p);
                self.set_bool(p, v)
            }
        }
    }

    /// Set a switch.
    pub fn set_bool(&self, p: &Pref, v: bool) -> PrefClick {
        if p.key == "coverture_lockscreen_player" && v {
            super::lockscreen::enable_lockscreen_player(&self.rt);
            return PrefClick::Done;
        }
        self.rt.settings().prefs().put(p.key, crate::settings::Value::Bool(v));
        PrefClick::Done
    }

    /// Choose an int list entry.
    pub fn set_int(&self, p: &Pref, v: i32) -> PrefClick {
        if p.key == keys::THEME {
            self.rt.settings().set_theme_choice(v);
            return PrefClick::Recreate;
        }
        self.rt.settings().prefs().put(p.key, crate::settings::Value::Int(v));
        PrefClick::Done
    }
}
