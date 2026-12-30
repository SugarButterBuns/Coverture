//! Importing the original app's SharedPreferences XML and running its migrations.

mod support;

use coverture_core::model::{MusicType, Tab};
use coverture_core::settings::{AppSettings, ListSortKey};
use coverture_core::sort::{Direction, SortMode};
use support::temp_dir;

const PACKAGE: &str = "io.github.sugarbutterbuns.coverture";

#[test]
fn imports_and_migrates_shared_preferences() {
    let root = temp_dir("settings-migration");
    let data = root.join("data");
    let files = data.join("files");
    std::fs::create_dir_all(data.join("shared_prefs")).unwrap();
    // Tabs: albums, songs (hidden), artists, genres, playlists (hidden).
    let tabs = 0b1001_0000_1010_1011_0100;
    let xml = format!(
        r#"<?xml version='1.0' encoding='utf-8' standalone='yes' ?>
<map>
    <int name="KEY_THEME2" value="2" />
    <boolean name="KEY_BLACK_THEME" value="true" />
    <int name="auxio_accent" value="3" />
    <boolean name="KEY_SHOW_COVERS" value="false" />
    <int name="auxio_lib_tabs" value="{tabs}" />
    <int name="auxio_library_playback_mode" value="{albums}" />
    <int name="auxio_detail_playback_mode" value="12345" />
    <string name="auxio_separators">;/</string>
    <boolean name="auxio_auto_sort_names" value="false" />
    <float name="auxio_pre_amp_with" value="-2.5" />
    <boolean name="KEY_KEEP_SHUFFLE" value="false" />
    <int name="auxio_songs_sort" value="{sort}" />
    <string name="auxio_music_locations2">content://com.android.externalstorage.documents/tree/primary%3AMusic</string>
</map>
"#,
        albums = 0xA10A,
        // ByDuration, descending (the low bit clear).
        sort = 0xA114 << 1,
    );
    std::fs::write(data.join("shared_prefs").join(format!("{PACKAGE}_preferences.xml")), xml).unwrap();

    let s = AppSettings::open(&files, Some(&data), PACKAGE, Some(30)).unwrap();
    assert_eq!(s.theme(), 2);
    assert!(s.black_theme());
    // The switch of older versions is an entry of the theme list now.
    assert_eq!(s.theme_choice(), 3);
    // Old accent key moved (kept below Android 12).
    assert_eq!(s.accent().0, 3);
    assert!(!s.prefs().contains("auxio_accent"));
    // Covers off -> cover mode off.
    assert_eq!(s.prefs().get_int("auxio_cover_mode2", 0), 0xA11C);
    assert!(!s.prefs().contains("KEY_SHOW_COVERS"));
    // Old tabs: playlists made visible, order kept.
    assert_eq!(
        s.home_tabs(),
        vec![
            Tab::visible(MusicType::Albums),
            Tab::invisible(MusicType::Songs),
            Tab::visible(MusicType::Artists),
            Tab::visible(MusicType::Genres),
            Tab::visible(MusicType::Playlists),
        ]
    );
    // Playback modes: albums -> "play from album", unknown -> none.
    let p = s.playback();
    assert_eq!(p.play_in_list_with, 0xA120);
    assert_eq!(p.in_parent_playback_mode, None);
    assert!(!p.keep_shuffle);
    assert_eq!(p.replay_gain_pre_amp.with, -2.5);
    assert_eq!(s.separators(), ";/");
    assert!(!s.intelligent_sorting());
    let sort = s.sort(ListSortKey::Songs);
    assert_eq!((sort.mode, sort.direction), (SortMode::ByDuration, Direction::Descending));
    assert_eq!(
        s.saf_locations().sources,
        vec!["content://com.android.externalstorage.documents/tree/primary%3AMusic".to_owned()]
    );

    // The import happens once: later changes to the XML are ignored, our file wins.
    s.set_theme_choice(2);
    assert!(s.theme_choice() == 2 && !s.black_theme());
    s.set_theme(1);
    drop(s);
    std::fs::write(
        data.join("shared_prefs").join(format!("{PACKAGE}_preferences.xml")),
        r#"<map><int name="KEY_THEME2" value="2" /></map>"#,
    )
    .unwrap();
    let s = AppSettings::open(&files, Some(&data), PACKAGE, Some(30)).unwrap();
    assert_eq!(s.theme(), 1);
    assert_eq!(s.accent().0, 3);
}

#[test]
fn accent_reset_to_dynamic_on_android_12() {
    let root = temp_dir("settings-migration-12");
    let data = root.join("data");
    std::fs::create_dir_all(data.join("shared_prefs")).unwrap();
    std::fs::write(
        data.join("shared_prefs").join(format!("{PACKAGE}_preferences.xml")),
        r#"<map><int name="auxio_accent" value="3" /></map>"#,
    )
    .unwrap();
    let s = AppSettings::open(&data.join("files"), Some(&data), PACKAGE, Some(31)).unwrap();
    assert_eq!(s.accent(), coverture_core::model::Accent(coverture_core::model::Accent::DYNAMIC));
}

#[test]
fn fresh_install_defaults() {
    let root = temp_dir("settings-fresh");
    let s = AppSettings::open(&root.join("files"), Some(&root), PACKAGE, None).unwrap();
    assert_eq!(s.theme(), -1);
    assert!(s.round_mode());
    assert!(s.intelligent_sorting());
    assert_eq!(s.home_tabs(), Tab::defaults());
    assert_eq!(s.playback().play_in_list_with, 0xA11F);
    assert!(root.join("files").exists());
}

#[test]
fn failed_import_is_retried_without_overwriting_newer_settings() {
    let root = temp_dir("settings-import-retry");
    let data = root.join("data");
    let files = data.join("files");
    let xml_path = data.join("shared_prefs").join(format!("{PACKAGE}_preferences.xml"));
    std::fs::create_dir_all(xml_path.parent().unwrap()).unwrap();

    // Malformed XML: nothing is imported and the import stays pending, even though a setting
    // changed meanwhile wrote the settings file.
    std::fs::write(&xml_path, "<map><int name=").unwrap();
    let s = AppSettings::open(&files, Some(&data), PACKAGE, Some(30)).unwrap();
    assert!(s.prefs().contains(coverture_core::settings::IMPORT_PENDING_KEY));
    s.set_theme(1);
    drop(s);

    // Readable now: the retry imports keys that are still unset; the newer theme wins.
    std::fs::write(
        &xml_path,
        r#"<map><int name="KEY_THEME2" value="2" /><boolean name="KEY_BLACK_THEME" value="true" /></map>"#,
    )
    .unwrap();
    let s = AppSettings::open(&files, Some(&data), PACKAGE, Some(30)).unwrap();
    assert_eq!(s.theme(), 1);
    assert!(s.black_theme());
    assert!(!s.prefs().contains(coverture_core::settings::IMPORT_PENDING_KEY));
    drop(s);

    // Done: later XML changes are ignored.
    std::fs::write(&xml_path, r#"<map><boolean name="KEY_BLACK_THEME" value="false" /></map>"#).unwrap();
    let s = AppSettings::open(&files, Some(&data), PACKAGE, Some(30)).unwrap();
    assert!(s.black_theme());
}

#[test]
fn no_xml_marks_the_import_done() {
    let root = temp_dir("settings-import-none");
    let s = AppSettings::open(&root.join("files"), Some(&root), PACKAGE, None).unwrap();
    assert!(!s.prefs().contains(coverture_core::settings::IMPORT_PENDING_KEY));
    assert!(root.join("files").join(coverture_core::settings::SETTINGS_FILE_NAME).exists());
}
