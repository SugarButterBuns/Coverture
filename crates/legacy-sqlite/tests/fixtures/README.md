Fixtures here were generated once with CPython's built-in `sqlite3` module (a dev-only tool,
not part of the build) using the Room schema of `user_music.db` (PlaylistDatabase v75).
`room_wal.db` + `room_wal.db-wal` were copied while the connection was still open, so the
second transaction (new playlist with a 6000-char name, rename via delete+insert, refs)
exists only in the un-checkpointed WAL. `room_plain.db` holds the same data in rollback mode.
