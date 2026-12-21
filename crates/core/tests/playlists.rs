//! Playlist actions through the runtime and the view models: create, add, rename, export, delete,
//! import, detail editing, and persistence across runtimes.

mod support;

use coverture_core::vm::detail::{DetailKind, DetailViewModel};
use coverture_core::vm::music::{NewReason, PlaylistDecision, PlaylistMessage, RenameReason};
use coverture_core::vm::picker::export_file_name;
use coverture_core::vm::{Item, MusicViewModel};
use musikr::playlist::m3u::ExportConfig;
use musikr::Uid;
use support::*;

fn playlist_uid(rt: &coverture_core::runtime::AppRuntime, name: &str) -> Option<Uid> {
    rt.library()?.playlists().iter().find(|p| p.name.raw() == Some(name)).map(|p| p.uid)
}

fn playlist_songs(rt: &coverture_core::runtime::AppRuntime, uid: &Uid) -> Vec<String> {
    let lib = rt.library().unwrap();
    song_names(&lib, &lib.find_playlist(uid).unwrap().songs)
}

#[test]
fn playlist_lifecycle() {
    let env = Env::new("playlists");
    let (rt, _p) = env.started();
    let lib = rt.library().unwrap();
    let uid_of = |t: &str| lib.song(song(&lib, t)).uid;
    let vm = MusicViewModel::new(&rt);

    // Create without a name asks for the dialog; with a name it creates.
    vm.create_playlist(None, &[uid_of("Intro")], NewReason::New);
    assert!(matches!(vm.playlist_decision.consume(), Some(PlaylistDecision::New { .. })));
    vm.create_playlist(Some("Road Trip"), &[uid_of("Come Together"), uid_of("Intro")], NewReason::New);
    assert_eq!(vm.playlist_message.consume(), Some(PlaylistMessage::NewPlaylistSuccess));
    let p = playlist_uid(&rt, "Road Trip").expect("created");
    assert_eq!(playlist_songs(&rt, &p), ["Come Together", "Intro"]);

    // Add (duplicates allowed).
    vm.add_to_playlist(&[uid_of("Burn the Witch"), uid_of("Intro")], Some(&p));
    assert_eq!(vm.playlist_message.consume(), Some(PlaylistMessage::AddSuccess));
    assert_eq!(playlist_songs(&rt, &p), ["Come Together", "Intro", "Burn the Witch", "Intro"]);

    // Rename keeps the UID.
    vm.rename_playlist(&p, Some("Highway"), &[], RenameReason::Action);
    assert_eq!(vm.playlist_message.consume(), Some(PlaylistMessage::RenameSuccess));
    assert_eq!(playlist_uid(&rt, "Highway"), Some(p));

    // Detail editing (adapter positions, header first): swap the first two, drop the last, save.
    let detail = DetailViewModel::new(&rt);
    assert!(detail.set_playlist(&p));
    detail.start_playlist_edit();
    assert!(detail.is_editing());
    let first_song_item = detail
        .view(DetailKind::Playlist)
        .unwrap()
        .items
        .iter()
        .position(|i| matches!(i, Item::Music(_)))
        .unwrap();
    assert_eq!(first_song_item, 1);
    assert!(detail.move_playlist_songs(1, 2));
    detail.remove_playlist_song(4);
    assert!(!detail.move_playlist_songs(1, 9));
    detail.save_playlist_edit();
    assert!(!detail.is_editing());
    assert_eq!(playlist_songs(&rt, &p), ["Intro", "Come Together", "Burn the Witch"]);

    // Export as relative M3U next to the music.
    vm.add_to_playlist(&[uid_of("Café del Mar")], Some(&p));
    vm.playlist_message.consume();
    assert_eq!(export_file_name("Highway"), "Highway.m3u");
    assert_eq!(export_file_name("a/b: c"), "a_b__c.m3u");
    let m3u = env.music.join(export_file_name("Highway"));
    vm.export_playlist(&p, &m3u.to_string_lossy(), ExportConfig { absolute: false, windows_paths: false });
    assert_eq!(vm.playlist_message.consume(), Some(PlaylistMessage::ExportSuccess));
    let text = std::fs::read_to_string(&m3u).unwrap();
    assert!(text.contains("altj/01.wav"), "{text}");
    assert!(text.contains("misc/cafe.wav"), "{text}");

    // Delete asks first unless rude.
    vm.delete_playlist(&p, false);
    assert_eq!(vm.playlist_decision.consume(), Some(PlaylistDecision::Delete(p)));
    vm.delete_playlist(&p, true);
    assert_eq!(vm.playlist_message.consume(), Some(PlaylistMessage::DeleteSuccess));
    assert_eq!(playlist_uid(&rt, "Highway"), None);

    // Import: no target -> the new playlist dialog with the resolved songs.
    vm.import_playlist(&m3u.to_string_lossy(), None);
    let Some(PlaylistDecision::New { songs, template, reason }) = vm.playlist_decision.consume() else {
        panic!("expected a new playlist decision")
    };
    assert_eq!(reason, NewReason::Import);
    assert_eq!(songs.len(), 4);
    vm.create_playlist(Some(template.as_deref().unwrap_or("Imported")), &songs, NewReason::Import);
    assert_eq!(vm.playlist_message.consume(), Some(PlaylistMessage::ImportSuccess));
    let name = template.unwrap_or_else(|| "Imported".into());
    let imported = playlist_uid(&rt, &name).unwrap();
    assert_eq!(playlist_songs(&rt, &imported), ["Intro", "Come Together", "Burn the Witch", "Café del Mar"]);

    // Import onto an existing playlist with the same name rewrites it.
    let lib = rt.library().unwrap();
    rt.music().rewrite_playlist(&imported, &[song(&lib, "Something")]).unwrap();
    vm.import_playlist(&m3u.to_string_lossy(), Some(imported));
    match vm.playlist_decision.consume() {
        // The M3U carried a different name: the rename dialog is offered.
        Some(PlaylistDecision::Rename { playlist, reason, apply_songs, .. }) => {
            assert_eq!(playlist, imported);
            assert_eq!(reason, RenameReason::Import);
            assert_eq!(apply_songs.len(), 4);
        }
        None => {
            assert_eq!(vm.playlist_message.consume(), Some(PlaylistMessage::ImportSuccess));
            assert_eq!(playlist_songs(&rt, &imported).len(), 4);
        }
        other => panic!("unexpected {other:?}"),
    }
    vm.import_playlist(&env.music.join("missing.m3u").to_string_lossy(), None);
    assert_eq!(vm.playlist_message.consume(), Some(PlaylistMessage::ImportFailed));
    rt.shutdown();
    drop(rt);

    // Playlists persist across runtimes with the same UID.
    let (rt, _p) = env.started();
    assert_eq!(playlist_uid(&rt, &name), Some(imported));
    rt.shutdown();
}
