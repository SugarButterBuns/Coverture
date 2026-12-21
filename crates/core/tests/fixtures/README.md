`playback_persistence.db` + `-wal` were generated once with CPython's built-in `sqlite3` module (a
dev-only tool, not part of the build) using the Room schema of the Kotlin app's
`PersistenceDatabase` (version 38). They were copied while the connection was still open: the main
file holds an older save (just "Something"), the un-checkpointed WAL holds the latest one, a
shuffled queue of "An Awesome Wave" that contains a song which no longer exists and a UID in the
older `org.oxycblt.auxio:` form. The other UIDs are those of the songs in `tests/support`.
