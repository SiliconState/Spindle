# Other software in Spindle's native binary

Spindle is MIT licensed. The `spindle` binary a release carries is built from this
repository alone and holds software by others, each part under its own license.

| Part | License | Source |
| --- | --- | --- |
| Rust crates compiled into the binary | Each crate's own: MIT, Apache-2.0 and the other permissive licenses `deny.toml` allows | crates.io, at the versions in `Cargo.lock` |
| SQLite | Public domain | <https://sqlite.org>, the version `rusqlite` bundles |
| Rust's standard library | MIT or Apache-2.0 | <https://github.com/rust-lang/rust>, the toolchain the release was built with |

It links the C library of the machine it runs on and carries none of it. Commands a
thread runs are the machine's own programs (bubblewrap among them), not part of the
binary.
