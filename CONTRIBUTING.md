# Contributing

Bug reports and pull requests are welcome. For a larger change, open an issue first.

## Working on the code

With [rustup](https://rustup.rs), the right toolchain is chosen by `rust-toolchain.toml`. You also need a C compiler, for SQLite.

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run
```

Without Rust on your computer:

```sh
docker run --rm -it -v "$PWD:/src" -w /src rust:1.100.1 cargo test --workspace
```

To try the container image: `docker build --tag sublign:test . && scripts/smoke-test.sh sublign:test`.

## Rules

- Read [docs/architecture.md](docs/architecture.md) first. Dependencies point inwards: the domain knows nothing about HTTP, and the use cases nothing about a certain site.
- Every change in behaviour has a test. Tests never call real services: use `wiremock`, as the other adapters do.
- Do not copy code from projects with another license. In particular, AIOStreams is AGPL-3.0 and cannot be used here.
- Never put keys, real file names from your library or links to files in code, tests or issues.
- A decision that is hard to change gets a short record in `docs/adr`.

## A new subtitle site

1. Implement `SubtitleSource` in `crates/infrastructure/src/sources`. Name its hosts, check IDs before they become part of an address, and turn its errors into `SourceError`.
2. Test the search, the download and the failures with a mocked server.
3. Read its key in `config.rs` and add it in `composition.rs`, both in `crates/server`.
4. Add it to the tables in the README and to `.env.example`.

## Video files for tests

`scripts/make-fixtures.sh` makes the small files in `crates/infrastructure/tests/fixtures` with ffmpeg and mkvmerge. `scripts/make-fixtures.sh large` makes the files behind the measurements, and `cargo run --release --example measure_reader` measures them.
