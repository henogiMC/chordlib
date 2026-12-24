# Chordbook

A small self-hosted ChordPro songbook. Songs remain ordinary UTF-8 `.cho` files in `SONGS_DIR`; ChordSketch parses and renders them on the server.

## Build and run

Requires stable Rust and Cargo. From this directory:

```sh
cargo build --release
SONGS_DIR=./songs LISTEN_ADDR=0.0.0.0:8080 ./target/release/planned-chordlib
```

Defaults are `SONGS_DIR=./songs` and `LISTEN_ADDR=0.0.0.0:8080`.

## Podman

```sh
podman build -t chordbook -f Containerfile .
mkdir -p songs
podman run --rm -p 8080:8080 -e SONGS_DIR=/songs -v "$PWD/songs:/songs:Z" chordbook
```

Open `http://localhost:8080`. There is no authentication; protect access at the network or proxy layer.

## API

`GET /api/songs` lists songs; `GET /api/songs/{id}` reads source; `POST /api/songs` creates `{ "id": "folder/song", "source": "..." }`; `PATCH /api/songs` moves a song with `{ "from": "old/path", "to": "new/path" }`; `PUT /api/songs/{id}` saves `{ "source": "...", "modified": "revision-token" }`; `DELETE /api/songs/{id}` deletes; `GET /api/songs/{id}/render?transpose=N` renders HTML.

## Notes

The server stores only original ChordPro source and uses ChordSketch for parse, transpose, and HTML rendering. Saving uses a temporary file and atomic rename, with a modification-time check to catch edits made after loading. The frontend is plain HTML and JavaScript to avoid a remote runtime dependency.
