//! Binding tests: the real core (`DesktopPlatform`, silent real-time sink) over the generated
//! test library, driven through the UI contract callbacks on a headless Slint platform.
//!
//! Slint platforms are per thread and the generated UI needs a deep stack in debug builds, so
//! everything runs in one test on a dedicated thread.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use coverture_core::desktop::DesktopPlatform;
use coverture_core::runtime::AppRuntime;
use playback::NullSink;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, WindowAdapter};
use slint::{ComponentHandle, Model, ModelRc};

use super::{MainUi, UiOptions};
use crate::shell::{ShellPlatform, set_music_folder};
use crate::*;

type Queue = Arc<Mutex<Vec<Box<dyn FnOnce() + Send>>>>;

struct Headless {
    start: Instant,
    queue: Queue,
    window: Rc<RefCell<Option<Rc<MinimalSoftwareWindow>>>>,
}

struct Proxy(Queue);

impl slint::platform::EventLoopProxy for Proxy {
    fn quit_event_loop(&self) -> Result<(), slint::EventLoopError> {
        Ok(())
    }
    fn invoke_from_event_loop(&self, event: Box<dyn FnOnce() + Send>) -> Result<(), slint::EventLoopError> {
        self.0.lock().unwrap().push(event);
        Ok(())
    }
}

impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        let w = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        *self.window.borrow_mut() = Some(w.clone());
        Ok(w)
    }
    fn new_event_loop_proxy(&self) -> Option<Box<dyn slint::platform::EventLoopProxy>> {
        Some(Box::new(Proxy(self.queue.clone())))
    }
    fn duration_since_start(&self) -> Duration {
        self.start.elapsed()
    }
}

struct Env {
    queue: Queue,
    rt: AppRuntime,
    ui: MainUi,
    songs: usize,
}

impl Env {
    fn pump(&self) {
        loop {
            let jobs: Vec<_> = std::mem::take(&mut *self.queue.lock().unwrap());
            if jobs.is_empty() {
                break;
            }
            for j in jobs {
                j();
            }
        }
        slint::platform::update_timers_and_animations();
    }

    fn wait(&self, what: &str, mut cond: impl FnMut() -> bool) {
        let start = Instant::now();
        loop {
            self.pump();
            if cond() {
                return;
            }
            assert!(start.elapsed() < Duration::from_secs(60), "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn w(&self) -> &AppWindow {
        self.ui.window()
    }
}

fn rows(m: &ModelRc<ListRow>) -> Vec<ListRow> {
    (0..m.row_count()).filter_map(|i| m.row_data(i)).collect()
}

fn find(m: &ModelRc<ListRow>, title: &str) -> ListRow {
    rows(m).into_iter().find(|r| r.title == title).unwrap_or_else(|| panic!("no row {title}"))
}

fn setup() -> Env {
    let queue: Queue = Arc::default();
    let window = Rc::new(RefCell::new(None));
    slint::platform::set_platform(Box::new(Headless { start: Instant::now(), queue: queue.clone(), window })).unwrap();
    let root = std::env::temp_dir().join(format!("coverture-app-tests-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (music, data) = (root.join("music"), root.join("data"));
    std::fs::create_dir_all(&data).unwrap();
    let songs = crate::testlib::write(&music).unwrap();
    let desktop = DesktopPlatform::new(&data).with_sink(|| Box::new(NullSink::realtime(1.0, Duration::from_millis(20))));
    let platform = Arc::new(ShellPlatform::new(desktop, "en"));
    let rt = AppRuntime::new(platform).unwrap();
    set_music_folder(&rt, &music);
    let ui = MainUi::with_options(&rt, UiOptions { locale: Some("en".into()), ..Default::default() }).unwrap();
    rt.start();
    Env { queue, rt, ui, songs }
}

fn scenario() {
    let env = setup();
    let w = env.w();
    let hs = w.global::<HomeState>();
    let nav = w.global::<Nav>();

    // Library scan fills every home list.
    env.wait("library", || env.rt.library().is_some_and(|l| l.songs().len() == env.songs));
    env.wait("song rows", || hs.get_songs().row_count() == env.songs);
    assert!(!hs.get_no_music());
    let songs = rows(&hs.get_songs());
    assert!(songs.iter().all(|r| !r.title.is_empty() && r.kind == RowKind::Song));
    assert!(songs.iter().any(|r| r.title == "Dawn at Tromsø"));
    assert_eq!(hs.get_albums().row_count(), 7);
    assert!(rows(&hs.get_artists()).iter().any(|r| r.title == "Marta Ruiz"));
    assert!(hs.get_genres().row_count() >= 5);

    // Ids are stable: the same song keeps its row id after a refresh of the list.
    let id = find(&hs.get_songs(), "Skyline").id;
    env.ui.flush();
    assert_eq!(find(&hs.get_songs(), "Skyline").id, id);

    // Album detail with discs; playing from it.
    let album = find(&hs.get_albums(), "Steam & Brass");
    hs.invoke_item_clicked(ListId::HomeAlbums, album.id);
    env.wait("detail", || nav.get_screen() == Screen::Detail);
    let ds = w.global::<DetailState>();
    env.wait("detail rows", || ds.get_rows().row_count() > 0);
    assert_eq!(ds.get_header().name, "Steam & Brass");
    let drows = rows(&ds.get_rows());
    assert_eq!(drows.iter().filter(|r| r.kind == RowKind::DiscHeader).count(), 2);
    let tracks: Vec<_> = drows.iter().filter(|r| r.kind == RowKind::AlbumSong).collect();
    assert_eq!(tracks.len(), 7);
    assert_eq!(tracks[0].number, 1);
    assert!(nav.get_can_go_back());
    ds.invoke_item_clicked(tracks[1].id);
    let ps = w.global::<PlaybackState>();
    env.wait("playing", || ps.get_title() == "Whistle Stop" && ps.get_playing());
    assert!(nav.get_sheet_visible());
    assert_eq!(ps.get_artist(), "The Copper Kettles");
    env.wait("active row", || rows(&ds.get_rows()).iter().any(|r| r.active && r.title == "Whistle Stop"));

    // Back returns home; at the root, back is not consumed.
    assert!(env.ui.handle_back());
    env.wait("home", || nav.get_screen() == Screen::Home);
    assert!(!env.ui.handle_back());
    // With the toolbar's overflow menu open, back closes the menu and stays in the app.
    nav.set_overflow_open(true);
    assert!(env.ui.handle_back());
    assert!(!nav.get_overflow_open());
    assert!(!env.ui.handle_back());

    // Transport controls go to the core.
    ps.invoke_next();
    env.wait("next", || ps.get_title() == "Gears and Gaskets");
    ps.invoke_play_pause();
    env.wait("paused", || !ps.get_playing());
    let qs = w.global::<QueueState>();
    env.wait("queue", || qs.get_rows().row_count() == 7);
    assert_eq!(qs.get_current_index(), 2);
    assert!(rows(&qs.get_rows())[..2].iter().all(|r| r.dimmed) && !rows(&qs.get_rows())[3].dimmed);
    // Dragging a queue row moves it (remove + insert).
    let titles = |m: &ModelRc<ListRow>| rows(m).iter().map(|r| r.title.to_string()).collect::<Vec<_>>();
    let mut expected = titles(&qs.get_rows());
    let moved = expected.remove(3);
    expected.insert(5, moved);
    qs.invoke_move_row(3, 5);
    env.wait("queue move", || titles(&qs.get_rows()) == expected);
    assert_eq!(qs.get_current_index(), 2);

    // Search.
    nav.invoke_navigate(Screen::Search);
    let ss = w.global::<SearchState>();
    ss.invoke_query_changed("night".into());
    env.wait("search", || rows(&ss.get_rows()).iter().any(|r| r.title == "Night Shift"));
    nav.invoke_back();
    env.wait("home", || nav.get_screen() == Screen::Home);

    // Song menu -> add to playlist -> new playlist.
    let song = find(&hs.get_songs(), "Polar Drift");
    hs.invoke_item_menu(ListId::HomeSongs, song.id);
    env.wait("menu", || nav.get_dialog() == DialogKind::Menu);
    let ms = w.global::<MenuState>();
    assert_eq!(ms.get_item().title, "Polar Drift");
    let actions: Vec<String> = (0..ms.get_items().row_count()).map(|i| ms.get_items().row_data(i).unwrap().action.into()).collect();
    assert!(actions.iter().any(|a| a == "play_next") && actions.iter().any(|a| a == "playlist_add"), "{actions:?}");
    ms.invoke_action("playlist_add".into());
    env.wait("add to playlist", || nav.get_dialog() == DialogKind::AddToPlaylist);
    let pd = w.global::<PlaylistDialogState>();
    pd.invoke_new_playlist();
    env.wait("name dialog", || nav.get_dialog() == DialogKind::PlaylistName);
    pd.invoke_name_edited("Road Trip".into());
    pd.invoke_confirm_name("Road Trip".into());
    env.wait("playlist", || env.rt.library().is_some_and(|l| l.playlists().len() == 1));
    env.wait("playlist row", || rows(&hs.get_playlists()).iter().any(|r| r.title == "Road Trip"));
    env.wait("dialog closed", || nav.get_dialog() == DialogKind::None);
    let w2 = w.global::<Snackbar>();
    env.wait("snackbar", || w2.get_serial() > 0 && !w2.get_message().is_empty());
    // Playlist edits keep the other home lists' ids (no full reset).
    assert_eq!(find(&hs.get_songs(), "Skyline").id, id);

    // Playlist detail: editing moves songs through the core.
    let lib = env.rt.library().unwrap();
    let pl = lib.playlists()[0].clone();
    assert_eq!(pl.songs.len(), 1);
    drop(lib);
    for t in ["Skyline", "Prism"] {
        hs.invoke_item_long_pressed(ListId::HomeSongs, find(&hs.get_songs(), t).id);
    }
    env.wait("selection", || w.global::<Selection>().get_count() == 2);
    w.global::<Selection>().invoke_add_to_playlist();
    env.wait("picker", || nav.get_dialog() == DialogKind::AddToPlaylist && pd.get_choices().row_count() > 0);
    let choice = find(&pd.get_choices(), "Road Trip");
    pd.invoke_choose(choice.id);
    env.wait("added", || env.rt.library().is_some_and(|l| l.playlists()[0].songs.len() == 3));
    let pr = find(&hs.get_playlists(), "Road Trip");
    hs.invoke_item_clicked(ListId::HomePlaylists, pr.id);
    env.wait("playlist detail", || ds.get_header().name == "Road Trip" && ds.get_rows().row_count() == 4);
    ds.invoke_header_edit();
    env.wait("editing", || ds.get_editing());
    // Move the first song (adapter position 1) to the end (position 3).
    ds.invoke_move_row(1, 3);
    ds.invoke_save_edit();
    env.wait("saved", || {
        let l = env.rt.library().unwrap();
        let names: Vec<_> = l.playlists()[0].songs.iter().map(|s| l.song(*s).name.raw().unwrap_or("").to_owned()).collect();
        names == ["Skyline", "Prism", "Polar Drift"]
    });
    assert!(env.ui.handle_back());

    // A full rescan replaces the cached covers: the old ones must not stay next to the new.
    let show_covers = || {
        rows(&hs.get_songs());
        env.wait("covers", || env.ui.covers_idle());
        env.pump();
        super::covers::covers().cached()
    };
    let counts: Vec<usize> = (0..3)
        .map(|_| {
            let revision = env.rt.settings().revision();
            env.rt.rescan();
            env.wait("rescan", || env.rt.settings().revision() != revision);
            env.rt.music().wait_for_index();
            env.pump();
            show_covers()
        })
        .collect();
    assert!(counts[0] > 0 && counts.iter().all(|c| *c == counts[0]), "{counts:?}");

    // The artist chooser's subscription goes away with the dialog: reopening it must not add up.
    let lib = env.rt.library().unwrap();
    let duet = lib.songs().iter().find(|s| s.artists.len() > 1).expect("a song with several artists").uid;
    drop(lib);
    let b = &env.ui.binding;
    let subs = b.subs.borrow().len();
    for _ in 0..3 {
        b.vms.detail.show_song_artist(&duet);
        env.wait("artist chooser", || nav.get_dialog() == DialogKind::MusicChoices);
        assert!(b.st.borrow().choice_sub.is_some());
        assert!(env.ui.handle_back());
        env.wait("chooser closed", || nav.get_dialog() == DialogKind::None);
        assert!(b.st.borrow().choice_sub.is_none());
    }
    assert_eq!(b.subs.borrow().len(), subs);

    // Sort dialog applies to the home list.
    hs.set_current_tab(0);
    hs.invoke_tab_selected(0);
    hs.invoke_sort();
    env.wait("sort", || nav.get_dialog() == DialogKind::Sort);
    let sort = w.global::<SortState>();
    assert!(sort.get_modes().row_count() >= 3);
    sort.invoke_apply(sort.get_selected_mode(), 1);
    env.wait("descending", || {
        let r = rows(&hs.get_songs());
        r.len() == env.songs && r.first().map(|r| r.title.to_string()) != songs.first().map(|r| r.title.to_string())
    });

    // Settings: theme and locale.
    let set = w.global::<SettingsState>();
    set.invoke_int_changed("KEY_THEME2".into(), 2);
    env.wait("dark theme", || env.rt.settings().theme() == 2);
    let en = rows(&hs.get_genres()).iter().map(|r| r.subtitle.to_string()).collect::<Vec<_>>().join("|");
    env.ui.set_locale("de");
    env.pump();
    let de = rows(&hs.get_genres()).iter().map(|r| r.subtitle.to_string()).collect::<Vec<_>>().join("|");
    assert_ne!(en, de, "genre info lines are translated");
    assert!(de.contains("Lied"), "{de}");

    env.rt.shutdown();
}

#[test]
fn binding_scenario() {
    std::thread::Builder::new().stack_size(256 << 20).spawn(scenario).unwrap().join().unwrap();
}
