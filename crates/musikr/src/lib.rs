//! # musikr
//!
//! The music library layer of Coverture: a pure-Rust port of Auxio's `musikr` module.
//!
//! ## Overview
//!
//! * [`fs`] – platform abstractions: [`fs::Explorer`] finds audio files, [`fs::FileOpener`]
//!   opens them, [`fs::VolumeManager`] lists storage volumes. Android implements
//!   [`fs::saf::DocumentProvider`] (Storage Access Framework) or
//!   [`fs::mediastore::MediaStoreProvider`] (MediaStore); desktop/tests use [`fs::std_fs`].
//! * [`metadata`] – tag extraction with `lofty` (MP3, FLAC, Ogg Vorbis, Opus, WAV, MP4/M4A).
//! * [`tag`] – tag field interpretation: dates, discs, release types, ReplayGain, separators and
//!   name tokenization ("intelligent sorting").
//! * [`uid`] – music UIDs, bit-compatible with the Kotlin app's `Music.UID`.
//! * [`cache`] – the scan cache.
//! * [`covers`] – embedded, folder and stored (transcoded) cover art.
//! * [`pipeline`] – the scan entry point [`pipeline::run`].
//! * [`model`] – the resulting [`Library`].
//! * [`playlist`] – playlist storage, M3U import/export and the Room database migration.

pub mod cache;
pub mod covers;
pub mod fs;
mod graph;
#[cfg(test)]
mod graph_tests;
pub mod interpret;
pub mod metadata;
pub mod model;
pub mod pipeline;
pub mod playlist;
pub mod tag;
pub mod uid;
mod util;

pub use interpret::Interpretation;
pub use model::{
    Album, AlbumId, Artist, ArtistId, Genre, GenreId, Library, MusicRef, Playlist, Song, SongId,
};
pub use pipeline::{CancelToken, Config, IndexingProgress, LibraryResult, ScanError, run};
pub use tag::{Name, Naming, Separators};
pub use uid::{Uid, UidItem};
