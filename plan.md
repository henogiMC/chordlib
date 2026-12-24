# Build a Minimal Self-Hosted ChordPro Songbook

## Objective

Develop a small self-hosted web application for managing and viewing a personal ChordPro songbook.

The application should make it easy to browse, read, transpose, create, and edit songs through a web browser.

This is intentionally a small project intended to be completed in a few evenings. Prioritize simplicity, maintainability, and minimal dependencies over architectural sophistication.

**Do not overengineer this project.**

## 1. Technology stack

### Backend
- Rust, using the stable toolchain.
- Axum for HTTP routing.
- Tokio as the async runtime.
- ChordSketch for ChordPro parsing, transposition, and HTML rendering.
- Serde only where JSON serialization is needed.
- Standard Rust filesystem APIs for song storage.
- `thiserror` or simple error types for error handling.

Use the ChordSketch crates:
- `chordsketch-chordpro`
- `chordsketch-render-html`

Consult their current documentation and source code before implementation. Verify the actual APIs and compatible crate versions rather than assuming examples from other versions still apply.

### Frontend
- Plain HTML and CSS.
- Alpine.js for lightweight frontend reactivity and interactions.
- Vanilla JavaScript and Fetch API for HTTP requests.
- No Node.js runtime or frontend build system.

Use CodeMirror only if there is a compelling reason. A regular textarea is sufficient for the initial editor.

Vendor frontend dependencies locally rather than relying on external CDNs.

### Storage
- Plain-text `.cho` files on disk.
- No database.
- No ORM.
- No separate indexing service.

## 2. Project constraints

- Target approximately 500–1,000 lines of Rust for the initial implementation.
- Absolute guideline: avoid exceeding 2,000 lines of Rust unless there is a compelling technical reason.
- Keep the number of dependencies low.
- Avoid unnecessary abstractions, traits, service layers, repositories, and complicated application architecture.
- Do not introduce React, Vue, Svelte, htmx, or other frontend frameworks.
- Do not introduce Docker-specific dependencies or assumptions. The application will be deployed using rootless Podman.
- Do not implement features outside the requested scope without asking first.

A straightforward modular Rust application is sufficient. Avoid splitting every small piece of functionality into its own module.

## 3. Song storage

The songbook is a directory containing `.cho` files.

Example:

```text
songs/
├── amazing-grace.cho
├── house-of-the-rising-sun.cho
├── hallelujah.cho
└── christmas/
    └── silent-night.cho
```

Requirements:

- Support nested directories.
- Preserve the original ChordPro files.
- Files must remain compatible with other ChordPro software and ordinary text editors.
- The filesystem is the single source of truth.
- Do not introduce persistent caches or indexes.
- Song identifiers should be relative paths within the songs directory, without the `.cho` extension in the UI if convenient.
- Prevent path traversal and arbitrary filesystem access.
- Do not follow symlinks when enumerating songs.

Support UTF-8 filenames and file contents.

## 4. ChordPro processing

ChordSketch must handle all parsing, transposition, and HTML rendering.

Do not implement a custom ChordPro parser or chord transposition algorithm.

The server must perform transposition.

Expected processing:

1. Read the original `.cho` file.
2. Parse it using ChordSketch.
3. Apply the requested semitone offset.
4. Render the resulting song as HTML.
5. Return the HTML to the frontend.

Transposition must never modify the original file.

The transpose offset should be relative to the original song and should support positive, negative, and zero values.

Respect existing ChordPro transposition directives as supported by ChordSketch.

Use the ChordSketch HTML renderer initially. Only implement custom HTML rendering if the library's output cannot reasonably support the desired presentation.

## 5. Backend functionality

Implement the following HTTP endpoints:

| Method | Endpoint | Purpose |
|---|---|---|
| GET | `/` | Serve the frontend |
| GET | `/api/songs` | List available songs |
| GET | `/api/songs/{id}` | Retrieve original ChordPro source |
| POST | `/api/songs` | Create a new song |
| PUT | `/api/songs/{id}` | Update an existing song |
| DELETE | `/api/songs/{id}` | Delete a song |
| GET | `/api/songs/{id}/render?transpose=N` | Render a transposed song as HTML |

Use JSON for the song listing and source-management API responses. The render endpoint should return HTML.

The song listing should provide at least:
- Song identifier.
- Filename.
- Song title, if available in the ChordPro metadata.

The API should return appropriate HTTP status codes and useful error messages.

For saving files:
- Avoid leaving partially written files.
- Prefer writing to a temporary file and atomically replacing the original.
- Validate identifiers and paths.
- Do not silently overwrite files that have changed externally if a simple modification-time or content-hash check can prevent it.

## 6. Frontend functionality

The interface should be simple, clean, responsive, and usable on desktop and mobile.

### Song library
- Display available songs.
- Support nested directory organization.
- Provide a simple search/filter field.
- Clicking a song opens it in the viewer.

### Song viewer
- Render the ChordPro document as HTML.
- Display chords above their corresponding lyrics.
- Provide transpose controls:
  - One semitone down.
  - One semitone up.
  - Reset to original key.
- Display the current transpose offset.
- Transposition should request freshly rendered HTML from the backend.
- Preserve the current transpose offset while navigating the interface where appropriate.

### Song editor
- Provide a textarea-based ChordPro editor.
- Load the original `.cho` source.
- Allow editing and saving.
- Provide a create-song function.
- Provide a delete function with confirmation.
- Make it easy to switch between editing and viewing.
- Warn the user about unsaved changes before navigating away.
- Do not save transposed output; always save the original source.

A live preview while editing is optional, not a requirement for the initial version.

## 7. Configuration

Keep configuration minimal.

Use environment variables:

| Variable | Default | Purpose |
|---|---|---|
| `SONGS_DIR` | `./songs` | Song directory |
| `LISTEN_ADDR` | `0.0.0.0:8080` | HTTP listen address |

The application should fail clearly at startup if the song directory is inaccessible or invalid.

## 8. Security and reliability

Although this is a personal application, implement basic safeguards:

- Prevent path traversal.
- Validate song identifiers.
- Restrict file operations to `.cho` files.
- Avoid following symlinks.
- Avoid arbitrary file reads or writes.
- Handle malformed ChordPro documents gracefully.
- Do not expose filesystem paths in API error responses.
- Avoid destructive operations without explicit user action.

Authentication is out of scope for v1. The application will initially be protected by network-level restrictions or an external authentication proxy.

## 9. Deployment

The application should be suitable for deployment as a single rootless Podman container.

Target:
- Single Rust executable.
- Minimal runtime image, preferably distroless or scratch if practical.
- Static frontend assets packaged with the executable or included in the container image.
- Songs directory provided through a bind mount.
- No database or additional services.

The application should run without requiring Node.js, Perl, or another runtime besides the Rust executable.

Document how to build the executable and container image.

Do not create a complicated deployment system or Kubernetes configuration.

## 10. Testing

Keep testing proportional to the project.

At minimum, test:
- Song enumeration, including nested directories.
- Reading and saving songs.
- Path traversal prevention.
- Creating and deleting songs.
- Positive and negative transposition.
- Transposition without modifying the original file.
- Rendering a song with typical ChordPro syntax.

Use a handful of representative test songs, including:
- Basic major and minor chords.
- Slash chords, e.g. `C/E`.
- Extended chords, e.g. `Am7`, `Cmaj7`.
- Sharp and flat keys.
- Section directives.
- Inline lyrics and chords.
- Songs without a `{key:}` directive.

Do not build an elaborate testing framework.

## 11. Implementation process

Work incrementally.

### Phase 1: Verify dependencies
- Check current ChordSketch crate APIs.
- Verify that server-side parsing, transposition, and HTML rendering work.
- Create a minimal proof of concept.
- Confirm that the HTML output is usable.

### Phase 2: Backend
- Implement configuration.
- Implement song enumeration and filesystem operations.
- Implement the Axum API.
- Implement server-side rendering and transposition.

### Phase 3: Frontend
- Implement the song library.
- Implement the viewer and transpose controls.
- Implement the editor and save functionality.
- Make the interface responsive.

### Phase 4: Deployment
- Build and test the release binary.
- Create a minimal Podman image.
- Verify persistent storage through a bind mount.
- Document configuration and deployment.

## 12. Agent behavior and deliverables

Before implementing, briefly inspect the ChordSketch documentation and verify the actual APIs.

Do not spend excessive time researching alternative libraries. ChordSketch is the chosen starting point.

Make reasonable implementation decisions independently. Ask questions only when a decision materially affects functionality or requires information that cannot reasonably be inferred.

Do not add speculative features.

When finished, provide:
1. Complete source code.
2. Cargo manifest and lockfile.
3. Frontend assets.
4. A Containerfile.
5. A concise README with build, configuration, and deployment instructions.
6. A summary of implemented functionality and known limitations.

**Success criterion:** A lightweight, working personal ChordPro songbook that can be built and deployed as one small Rust application, with server-side transposition and ordinary `.cho` files remaining the source of truth.

Keep it small. Prefer working functionality over architectural perfection.
