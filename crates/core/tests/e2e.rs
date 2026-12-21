//! Headless end-to-end: scan a temp library, play an album through the view models on a null
//! sink, edit the queue, shut down (state saved), and restore it in a fresh runtime. Also drives
//! the media browser / session helpers and the widget model over the same runtime.

mod support;

use std::time::Duration;

use coverture_core::player::ParentRef;
use coverture_core::runtime::{AppRuntime, LaunchAction};
use coverture_core::vm::auto::{self, MediaSessionUid, MusicBrowser, SearchExtras, TabNode};
use coverture_core::vm::{widget, PlaybackViewModel, QueueViewModel};
use playback::{RepeatMode, ShuffleMode};
use support::*;

const T: Duration = Duration::from_secs(10);

fn queue_titles(rt: &AppRuntime) -> Vec<String> {
    rt.playback().queue().iter().map(|t| t.song().name.raw().unwrap().to_owned()).collect()
}

fn current_title(rt: &AppRuntime) -> Option<String> {
    rt.playback().current_song().map(|t| t.song().name.raw().unwrap().to_owned())
}

#[test]
fn play_edit_queue_persist_restore() {
    let env = Env::new("e2e");
    let (rt, platform) = env.started();
    rt.launch(LaunchAction::None);
    let lib = rt.library().unwrap();
    let abbey = lib.album(album(&lib, "Abbey Road")).uid;
    let uid_of = |t: &str| lib.song(song(&lib, t)).uid;

    let pvm = PlaybackViewModel::new(&rt);
    let qvm = QueueViewModel::new(&rt);
    pvm.play_parent(&abbey, ShuffleMode::Off);
    wait_until("album playing", T, || current_title(&rt).as_deref() == Some("Come Together"));
    assert_eq!(queue_titles(&rt), ["Come Together", "Something"]);
    assert_eq!(pvm.parent(), Some(ParentRef::Album(album(&lib, "Abbey Road"))));
    wait_until("is playing", T, || pvm.is_playing());
    wait_until("foreground", T, || platform.log().playback_foreground);

    // Queue edits.
    pvm.play_next(&[uid_of("Intro")]);
    pvm.add_to_queue(&[uid_of("Café del Mar"), uid_of("Daydreaming")]);
    wait_until("queue additions", T, || rt.playback().queue().len() == 5);
    assert_eq!(queue_titles(&rt), ["Come Together", "Intro", "Something", "Café del Mar", "Daydreaming"]);
    // Non-adjacent moves are a swap, like the original's double `moveMediaItem` (drags only ever
    // move to adjacent positions).
    assert!(qvm.move_item(4, 2));
    wait_until("move", T, || queue_titles(&rt)[2] == "Daydreaming");
    assert_eq!(queue_titles(&rt), ["Come Together", "Intro", "Daydreaming", "Café del Mar", "Something"]);
    qvm.remove(3);
    wait_until("remove", T, || rt.playback().queue().len() == 4);
    assert_eq!(queue_titles(&rt), ["Come Together", "Intro", "Daydreaming", "Something"]);
    let rows = qvm.rows();
    assert!(rows[0].is_current && !rows[1].is_current);

    // Skip, repeat, pause, seek.
    pvm.next();
    wait_until("next", T, || current_title(&rt).as_deref() == Some("Intro"));
    // The view model follows through an event, slightly after the player itself.
    wait_until("queue row", T, || qvm.rows()[0].is_previous);
    pvm.toggle_repeat_mode();
    assert_eq!(pvm.repeat_mode(), RepeatMode::All);
    rt.playback().set_playing(false);
    wait_until("paused", T, || !pvm.is_playing());
    pvm.seek_to(5); // deciseconds
    wait_until("seek", T, || rt.playback().progression().elapsed_position_ms() == 500);
    assert_eq!(pvm.position_ds(), 5);

    // Widget and session metadata reflect the state.
    let w = widget::widget_state(&rt).unwrap();
    assert!(!w.is_playing);
    assert_eq!(w.repeat_mode, RepeatMode::All);
    let meta = auto::session_metadata(&rt).unwrap();
    assert_eq!(rt.resolve(&meta.title), "Intro");
    assert_eq!(rt.resolve(&meta.parent), "Abbey Road");

    let expected_queue = queue_titles(&rt);
    rt.shutdown();
    drop((pvm, qvm, rt));

    // A new runtime restores the saved state once the library is loaded.
    let (rt, _platform) = env.started();
    rt.launch(LaunchAction::None);
    wait_until("restored", T, || current_title(&rt).as_deref() == Some("Intro"));
    assert_eq!(queue_titles(&rt), expected_queue);
    assert_eq!(rt.playback().index(), Some(1));
    assert_eq!(rt.playback().repeat_mode(), RepeatMode::All);
    assert!(!rt.playback().progression().is_playing);
    assert_eq!(rt.playback().progression().elapsed_position_ms(), 500);
    let lib = rt.library().unwrap();
    let parent = rt.playback().parent().and_then(|p| ParentRef::from_parent(&p, &lib));
    assert_eq!(parent, Some(ParentRef::Album(album(&lib, "Abbey Road"))));

    // A rescan that drops a song keeps the rest of the queue.
    std::fs::remove_file(env.music.join("beatles/02.wav")).unwrap();
    rt.refresh();
    rt.music().wait_for_index();
    wait_until("queue corrected", T, || rt.playback().queue().len() == 3);
    assert_eq!(current_title(&rt).as_deref(), Some("Intro"));
    rt.shutdown();
}

#[test]
fn media_browser_and_session_commands() {
    let env = Env::new("auto");
    let (rt, _platform) = env.started();
    rt.launch(LaunchAction::None);
    let lib = rt.library().unwrap();

    // Media ids round-trip in both the short and the legacy forms.
    let abbey = lib.album(album(&lib, "Abbey Road")).uid;
    let id = MediaSessionUid::Item(abbey);
    assert_eq!(MediaSessionUid::parse(&id.to_string()), Some(id));
    assert_eq!(
        MediaSessionUid::parse(&format!("io.github.sugarbutterbuns.coverture.item:{abbey}")),
        Some(id)
    );
    assert_eq!(MediaSessionUid::parse("mcta"), Some(MediaSessionUid::Tab(TabNode::Home(coverture_core::model::MusicType::Albums))));
    assert_eq!(
        MediaSessionUid::parse("io.github.sugarbutterbuns.coverture.category:home/41227"),
        Some(MediaSessionUid::Tab(TabNode::Home(coverture_core::model::MusicType::Songs)))
    );
    assert_eq!(MediaSessionUid::parse("mi"), None);

    // Browse: root has the tabs (overflowing into "more"), albums tab lists albums, an album
    // lists its songs with the album as their parent.
    let browser = MusicBrowser::new(&rt);
    let root = browser.children(&MusicBrowser::root_id(), 4).unwrap();
    assert_eq!(root.len(), 4);
    assert_eq!(root[3].id, MediaSessionUid::Tab(TabNode::More));
    assert_eq!(browser.children("mctm", 4).unwrap().len(), 2);
    let albums = browser.children("mcta", 10).unwrap();
    assert_eq!(albums.len(), 4);
    let songs = browser.children(&id.to_string(), 10).unwrap();
    assert_eq!(songs.len(), 2);
    assert!(songs.iter().all(|s| s.playable && s.child_of == Some(id)));
    assert_eq!(rt.resolve(&songs[0].title), "Come Together");

    // Play from a media id within its parent.
    let cmd = auto::play_from_media_id(&rt, &songs[1].id.to_string(), Some(&id.to_string())).unwrap();
    rt.playback().play(cmd);
    wait_until("played from id", T, || current_title(&rt).as_deref() == Some("Something"));
    assert_eq!(queue_titles(&rt), ["Come Together", "Something"]);

    // Voice search: focused album search, then a free-form fuzzy search.
    let extras = SearchExtras {
        focus: Some("vnd.android.cursor.item/album".into()),
        album: Some("awesome wave".into()),
        ..Default::default()
    };
    rt.playback().play(auto::play_from_search(&rt, "awesome wave", &extras).unwrap());
    wait_until("album from search", T, || current_title(&rt).as_deref() == Some("Intro"));
    rt.playback().play(auto::play_from_search(&rt, "Daydreamin", &SearchExtras::default()).unwrap());
    wait_until("song from search", T, || current_title(&rt).as_deref() == Some("Daydreaming"));
    assert!((auto::jaro_winkler("MARTHA", "MARHTA") - 0.9611).abs() < 1e-3);

    // Custom actions.
    assert!(auto::handle_action(&rt, auto::actions::INC_REPEAT_MODE));
    assert_eq!(rt.playback().repeat_mode(), RepeatMode::All);
    assert!(!auto::handle_action(&rt, "nope"));
    auto::add_queue_item(&rt, &MediaSessionUid::Item(lib.song(song(&lib, "Intro")).uid).to_string());
    wait_until("queued", T, || rt.playback().queue().iter().any(|t| t.song().name.raw() == Some("Intro")));
    rt.shutdown();
}

#[test]
fn widget_layouts() {
    use widget::{layout_for, WidgetLayout::*};
    assert_eq!(layout_for(100.0, 40.0), ThinStick);
    assert_eq!(layout_for(180.0, 48.0), ThinStick);
    assert_eq!(layout_for(320.0, 60.0), WideStick);
    assert_eq!(layout_for(250.0, 100.0), ThinWafer);
    assert_eq!(layout_for(310.0, 160.0), WideDocked);
    assert_eq!(layout_for(200.0, 300.0), ThinPane);
    assert_eq!(layout_for(400.0, 400.0), WidePane);
    assert!(WideStick.full_controls() && !ThinPane.full_controls());
    assert!(ThinWafer.shows_cover(Some(31), true) && !ThinWafer.shows_cover(Some(30), true));
}
