use axum::{
    Json, Router,
    body::Body,
    extract::{Path, Request, State},
    http::{HeaderValue, StatusCode, Uri, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::get,
};
use serde::{Deserialize, Serialize};
use std::{
    env, fs,
    io::Write,
    path::{Component, Path as FsPath, PathBuf},
    sync::Arc,
    time::{Instant, SystemTime},
};
use thiserror::Error;
use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;

#[derive(Clone)]
struct App {
    songs: Arc<PathBuf>,
}
#[derive(Serialize)]
struct Song {
    id: String,
    filename: String,
    title: Option<String>,
}
#[derive(Serialize)]
struct Source {
    id: String,
    source: String,
    modified: String,
}
#[derive(Deserialize)]
struct Save {
    source: String,
    modified: Option<String>,
}
#[derive(Serialize)]
struct Message {
    error: String,
}
#[derive(Debug, Error)]
enum AppError {
    #[error("song not found")]
    Missing,
    #[error("invalid song identifier")]
    Invalid,
    #[error("song changed since it was loaded; reload before saving")]
    Conflict,
    #[error("song already exists")]
    Exists,
    #[error("{0}")]
    Other(String),
}
impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let status = match self {
            Self::Missing => StatusCode::NOT_FOUND,
            Self::Invalid => StatusCode::BAD_REQUEST,
            Self::Conflict | Self::Exists => StatusCode::CONFLICT,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        };
        if status.is_server_error() {
            error!(error = %self, "request failed");
        } else {
            warn!(status = status.as_u16(), error = %self, "request rejected");
        }
        (
            status,
            Json(Message {
                error: self.to_string(),
            }),
        )
            .into_response()
    }
}
type Result<T> = std::result::Result<T, AppError>;

async fn log_request(request: Request, next: Next) -> Response {
    let method = request.method().clone();
    let path = request.uri().path().to_owned();
    let started = Instant::now();
    let response = next.run(request).await;
    info!(
        %method,
        %path,
        status = response.status().as_u16(),
        elapsed_ms = started.elapsed().as_millis() as u64,
        "request"
    );
    response
}

fn song_path(root: &FsPath, id: &str) -> Result<PathBuf> {
    if id.is_empty() || id.contains('\\') || id.contains('\0') {
        return Err(AppError::Invalid);
    }
    let rel = FsPath::new(id);
    if rel.components().any(|c| !matches!(c, Component::Normal(_))) {
        return Err(AppError::Invalid);
    }
    let mut p = root.to_path_buf();
    for c in rel.components() {
        p.push(c);
    }
    match p.extension().and_then(|x| x.to_str()) {
        None => {
            p.set_extension("cho");
        }
        Some("cho") => {}
        Some(_) => return Err(AppError::Invalid),
    }
    if p.components().count() <= root.components().count() {
        return Err(AppError::Invalid);
    }
    Ok(p)
}
fn reject_symlink_components(root: &FsPath, path: &FsPath) -> Result<()> {
    let rel = path.strip_prefix(root).map_err(|_| AppError::Invalid)?;
    let mut cursor = root.to_path_buf();
    for component in rel.components() {
        cursor.push(component);
        match fs::symlink_metadata(&cursor) {
            Ok(meta) if meta.file_type().is_symlink() => return Err(AppError::Invalid),
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(AppError::Missing),
        }
    }
    Ok(())
}
fn create_parent_dirs(root: &FsPath, path: &FsPath) -> Result<()> {
    let parent = path.parent().ok_or(AppError::Invalid)?;
    let rel = parent.strip_prefix(root).map_err(|_| AppError::Invalid)?;
    let mut cursor = root.to_path_buf();
    for component in rel.components() {
        cursor.push(component);
        match fs::symlink_metadata(&cursor) {
            Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => {
                return Err(AppError::Invalid);
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir(&cursor).map_err(|e| AppError::Other(e.to_string()))?
            }
            Err(error) => return Err(AppError::Other(error.to_string())),
        }
    }
    Ok(())
}
fn file_modified(path: &FsPath) -> Result<u128> {
    Ok(fs::metadata(path)
        .map_err(|_| AppError::Missing)?
        .modified()
        .map_err(|e| AppError::Other(e.to_string()))?
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos())
}
fn read_song(root: &FsPath, id: &str) -> Result<(String, u128)> {
    let path = song_path(root, id)?;
    reject_symlink_components(root, &path)?;
    if fs::symlink_metadata(&path)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
    {
        return Err(AppError::Missing);
    }
    let source = fs::read_to_string(&path).map_err(|_| AppError::Missing)?;
    Ok((source, file_modified(&path)?))
}
fn enumerate(root: &FsPath) -> Vec<Song> {
    fn walk(root: &FsPath, dir: &FsPath, out: &mut Vec<Song>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            let Ok(meta) = fs::symlink_metadata(&p) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                walk(root, &p, out);
            } else if p.extension().and_then(|v| v.to_str()) == Some("cho") {
                let Ok(rel) = p.strip_prefix(root) else {
                    continue;
                };
                let id = rel.with_extension("").to_string_lossy().replace('\\', "/");
                let title = fs::read_to_string(&p).ok().and_then(|s| {
                    s.lines().find_map(|l| {
                        let t = l.trim();
                        let low = t.to_ascii_lowercase();
                        if low.starts_with("{title:") {
                            Some(t[7..].trim().trim_end_matches('}').trim().to_owned())
                        } else {
                            None
                        }
                    })
                });
                out.push(Song {
                    filename: p.file_name().unwrap_or_default().to_string_lossy().into(),
                    id,
                    title,
                });
            }
        }
    }
    let mut songs = Vec::new();
    walk(root, root, &mut songs);
    songs.sort_by(|a, b| a.id.to_lowercase().cmp(&b.id.to_lowercase()));
    songs
}
async fn index() -> impl IntoResponse {
    Html(include_str!("../static/index.html"))
}
async fn list(State(app): State<App>) -> Json<Vec<Song>> {
    Json(enumerate(&app.songs))
}
fn convert_note_german_to_english(s: &str) -> String {
    let mut chars = s.chars().peekable();
    match chars.next() {
        Some('H') => {
            let mut out = String::from("B");
            out.extend(chars);
            out
        }
        Some('B') => match chars.peek() {
            Some('b') => s.to_owned(),
            Some('#') => {
                chars.next();
                let mut out = String::from("B");
                out.extend(chars);
                out
            }
            _ => {
                let mut out = String::from("Bb");
                out.extend(chars);
                out
            }
        },
        _ => s.to_owned(),
    }
}
fn convert_note_english_to_german(s: &str) -> String {
    let mut chars = s.chars().peekable();
    match chars.next() {
        Some('B') => match chars.peek() {
            Some('b') => {
                chars.next();
                let mut out = String::from("B");
                out.extend(chars);
                out
            }
            _ => {
                let mut out = String::from("H");
                out.extend(chars);
                out
            }
        },
        _ => s.to_owned(),
    }
}
fn convert_chord_name(name: &str, convert_part: fn(&str) -> String) -> String {
    match name.split_once('/') {
        Some((chord, bass)) => format!("{}/{}", convert_part(chord), convert_part(bass)),
        None => convert_part(name),
    }
}
fn convert_song_notation(
    song: &chordsketch_chordpro::ast::Song,
    convert_part: fn(&str) -> String,
) -> chordsketch_chordpro::ast::Song {
    use chordsketch_chordpro::ast::{
        Chord, Directive, DirectiveKind, Line, LyricsLine, LyricsSegment, Metadata, Song,
    };
    let mut metadata: Metadata = song.metadata.clone();
    metadata.key = metadata
        .key
        .as_deref()
        .map(|k| convert_chord_name(k, convert_part));
    let lines = song
        .lines
        .iter()
        .map(|line| match line {
            Line::Lyrics(lyrics) => Line::Lyrics(LyricsLine {
                segments: lyrics
                    .segments
                    .iter()
                    .map(|seg| LyricsSegment {
                        chord: seg.chord.as_ref().map(|c| {
                            let converted = convert_chord_name(&c.name, convert_part);
                            let mut next = Chord::new(converted);
                            next.display = c
                                .display
                                .as_deref()
                                .map(|d| convert_chord_name(d, convert_part));
                            next
                        }),
                        text: seg.text.clone(),
                        spans: seg.spans.clone(),
                        source_column: seg.source_column,
                    })
                    .collect(),
            }),
            Line::Directive(d) => {
                let value = match (&d.kind, d.value.as_deref()) {
                    (DirectiveKind::Key, Some(v)) => Some(convert_chord_name(v, convert_part)),
                    (DirectiveKind::Define | DirectiveKind::ChordDirective, Some(v))
                        if v.starts_with('[') && v.ends_with(']') =>
                    {
                        let inner = &v[1..v.len() - 1];
                        Some(format!("[{}]", convert_chord_name(inner, convert_part)))
                    }
                    _ => d.value.clone(),
                };
                Line::Directive(Directive {
                    name: d.name.clone(),
                    value,
                    kind: d.kind.clone(),
                    selector: d.selector.clone(),
                })
            }
            other => other.clone(),
        })
        .collect();
    Song { metadata, lines }
}
fn transposed_song(
    source: &str,
    transpose: i8,
    german: bool,
) -> Result<chordsketch_chordpro::ast::Song> {
    let song = chordsketch_chordpro::parse(source)
        .map_err(|e| AppError::Other(format!("Could not parse song: {e}")))?;
    if german {
        let english = convert_song_notation(&song, convert_note_german_to_english);
        let transposed = chordsketch_chordpro::transpose::transpose(&english, transpose);
        Ok(convert_song_notation(
            &transposed,
            convert_note_english_to_german,
        ))
    } else {
        Ok(chordsketch_chordpro::transpose::transpose(&song, transpose))
    }
}
fn render_song_html(source: &str, transpose: i8, german: bool) -> Result<String> {
    let song = transposed_song(source, transpose, german)?;
    Ok(chordsketch_render_html::render_song(&song))
}
fn render_song_pdf(source: &str, transpose: i8, german: bool) -> Result<Vec<u8>> {
    let song = transposed_song(source, transpose, german)?;
    Ok(chordsketch_render_pdf::render_song(&song))
}
fn render_options(uri: &Uri) -> (i8, bool) {
    let mut transpose = 0i8;
    let mut german = false;
    let Some(query) = uri.query() else {
        return (transpose, german);
    };
    for pair in query.split('&') {
        if let Some(value) = pair.strip_prefix("transpose=") {
            if let Ok(n) = value.parse::<i8>() {
                transpose = n;
            }
        } else if let Some(value) = pair.strip_prefix("notation=") {
            german = value.eq_ignore_ascii_case("german");
        }
    }
    (transpose, german)
}
fn download_name(id: &str, extension: &str) -> String {
    let stem = id.rsplit('/').next().unwrap_or(id);
    format!("{stem}.{extension}")
}
fn percent_encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}
fn content_disposition(name: &str) -> HeaderValue {
    let fallback: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let value = format!(
        "attachment; filename=\"{fallback}\"; filename*=UTF-8''{}",
        percent_encode(name)
    );
    HeaderValue::from_str(&value).unwrap_or_else(|_| HeaderValue::from_static("attachment"))
}
fn attachment(body: Vec<u8>, content_type: &'static str, filename: &str) -> Response {
    let mut response = Response::new(Body::from(body));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(header::CONTENT_DISPOSITION, content_disposition(filename));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}
async fn get_any(State(app): State<App>, Path(path): Path<String>, uri: Uri) -> Result<Response> {
    if let Some(id) = path.strip_suffix("/render") {
        let (transpose, german) = render_options(&uri);
        let (source, _) = read_song(&app.songs, id)?;
        return Ok(Html(render_song_html(&source, transpose, german)?).into_response());
    }
    if let Some(id) = path.strip_suffix("/pdf") {
        let (transpose, german) = render_options(&uri);
        let (source, _) = read_song(&app.songs, id)?;
        let pdf = render_song_pdf(&source, transpose, german)?;
        return Ok(attachment(
            pdf,
            "application/pdf",
            &download_name(id, "pdf"),
        ));
    }
    if let Some(id) = path.strip_suffix("/download") {
        let (source, _) = read_song(&app.songs, id)?;
        return Ok(attachment(
            source.into_bytes(),
            "text/plain; charset=utf-8",
            &download_name(id, "cho"),
        ));
    }
    let (source, modified) = read_song(&app.songs, &path)?;
    Ok(Json(Source {
        id: path,
        source,
        modified: modified.to_string(),
    })
    .into_response())
}
#[derive(Deserialize)]
struct Create {
    id: String,
    source: String,
}
#[derive(Deserialize)]
struct MoveSong {
    from: String,
    to: String,
}
fn normalized_id(root: &FsPath, path: &FsPath) -> Result<String> {
    let relative = path.strip_prefix(root).map_err(|_| AppError::Invalid)?;
    Ok(relative
        .with_extension("")
        .to_string_lossy()
        .replace('\\', "/"))
}
async fn move_song(State(app): State<App>, Json(body): Json<MoveSong>) -> Result<Json<Source>> {
    let old_path = song_path(&app.songs, &body.from)?;
    let new_path = song_path(&app.songs, &body.to)?;
    if old_path == new_path {
        return Err(AppError::Invalid);
    }
    reject_symlink_components(&app.songs, &old_path)?;
    reject_symlink_components(&app.songs, &new_path)?;
    let source = fs::read_to_string(&old_path).map_err(|_| AppError::Missing)?;
    create_parent_dirs(&app.songs, &new_path)?;
    fs::hard_link(&old_path, &new_path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            AppError::Exists
        } else {
            AppError::Other(e.to_string())
        }
    })?;
    if let Err(error) = fs::remove_file(&old_path) {
        let _ = fs::remove_file(&new_path);
        return Err(AppError::Other(error.to_string()));
    }
    let id = normalized_id(&app.songs, &new_path)?;
    info!(from = %body.from, to = %id, "moved song");
    Ok(Json(Source {
        id,
        source,
        modified: file_modified(&new_path)?.to_string(),
    }))
}
async fn create_song(
    State(app): State<App>,
    Json(body): Json<Create>,
) -> Result<(StatusCode, Json<Source>)> {
    let path = song_path(&app.songs, &body.id)?;
    reject_symlink_components(&app.songs, &path)?;
    if path.exists() {
        return Err(AppError::Exists);
    }
    create_parent_dirs(&app.songs, &path)?;
    atomic_create(&path, &body.source)?;
    let modified = file_modified(&path)?;
    info!(id = %body.id, "created song");
    Ok((
        StatusCode::CREATED,
        Json(Source {
            id: body.id,
            source: body.source,
            modified: modified.to_string(),
        }),
    ))
}
async fn save(
    State(app): State<App>,
    Path(id): Path<String>,
    Json(body): Json<Save>,
) -> Result<Json<Source>> {
    let path = song_path(&app.songs, &id)?;
    reject_symlink_components(&app.songs, &path)?;
    let current = file_modified(&path)?;
    if body.modified.as_deref() != Some(current.to_string().as_str()) {
        return Err(AppError::Conflict);
    }
    atomic_write(&path, &body.source)?;
    info!(%id, "saved song");
    Ok(Json(Source {
        id,
        source: body.source,
        modified: file_modified(&path)?.to_string(),
    }))
}
fn atomic_write(path: &FsPath, source: &str) -> Result<()> {
    let parent = path.parent().ok_or(AppError::Invalid)?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let temp = parent.join(format!(".{name}.{}.tmp", std::process::id()));
    let result = (|| {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
            .map_err(|e| AppError::Other(e.to_string()))?;
        f.write_all(source.as_bytes())
            .map_err(|e| AppError::Other(e.to_string()))?;
        f.sync_all().map_err(|e| AppError::Other(e.to_string()))?;
        fs::rename(&temp, path).map_err(|e| AppError::Other(e.to_string()))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}
fn atomic_create(path: &FsPath, source: &str) -> Result<()> {
    let parent = path.parent().ok_or(AppError::Invalid)?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let temp = parent.join(format!(".{name}.{}.tmp", std::process::id()));
    let result = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
            .map_err(|e| AppError::Other(e.to_string()))?;
        file.write_all(source.as_bytes())
            .map_err(|e| AppError::Other(e.to_string()))?;
        file.sync_all()
            .map_err(|e| AppError::Other(e.to_string()))?;
        fs::hard_link(&temp, path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                AppError::Exists
            } else {
                AppError::Other(e.to_string())
            }
        })?;
        fs::remove_file(&temp).map_err(|e| AppError::Other(e.to_string()))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}
async fn remove(State(app): State<App>, Path(id): Path<String>) -> Result<StatusCode> {
    let path = song_path(&app.songs, &id)?;
    reject_symlink_components(&app.songs, &path)?;
    if fs::symlink_metadata(&path)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
    {
        return Err(AppError::Missing);
    }
    fs::remove_file(path).map_err(|_| AppError::Missing)?;
    info!(%id, "deleted song");
    Ok(StatusCode::NO_CONTENT)
}

fn init_logging() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();
}

async fn shutdown_signal() {
    let interrupt = async {
        if tokio::signal::ctrl_c().await.is_ok() {
            info!("received interrupt, shutting down");
        }
    };
    #[cfg(unix)]
    let terminate = async {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut stream) => {
                stream.recv().await;
                info!("received SIGTERM, shutting down");
            }
            Err(error) => {
                warn!("could not install SIGTERM handler: {error}");
                std::future::pending::<()>().await;
            }
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = interrupt => {}
        _ = terminate => {}
    }
}

#[tokio::main]
async fn main() {
    init_logging();
    let root = PathBuf::from(env::var("SONGS_DIR").unwrap_or_else(|_| "./songs".into()));
    if let Err(e) = fs::create_dir_all(&root) {
        error!("Cannot access songs directory {}: {e}", root.display());
        std::process::exit(1);
    }
    if !root.is_dir() {
        error!("SONGS_DIR {} must be a directory", root.display());
        std::process::exit(1);
    }
    let songs = match fs::canonicalize(&root) {
        Ok(path) => path,
        Err(e) => {
            error!("Cannot resolve songs directory {}: {e}", root.display());
            std::process::exit(1);
        }
    };
    info!(dir = %songs.display(), "serving songs");
    let app = App {
        songs: Arc::new(songs),
    };
    let router = Router::new()
        .route("/", get(index))
        .route("/api/songs", get(list).post(create_song).patch(move_song))
        .route("/api/songs/{*id}", get(get_any).put(save).delete(remove))
        .layer(middleware::from_fn(log_request))
        .with_state(app);
    let addr = env::var("LISTEN_ADDR").unwrap_or_else(|_| "0.0.0.0:8080".into());
    let listener = match tokio::net::TcpListener::bind(&addr).await {
        Ok(listener) => listener,
        Err(e) => {
            error!("could not bind LISTEN_ADDR {addr}: {e}");
            std::process::exit(1);
        }
    };
    info!(%addr, "listening");
    if let Err(e) = axum::serve(listener, router)
        .with_graceful_shutdown(shutdown_signal())
        .await
    {
        error!("server failed: {e}");
        std::process::exit(1);
    }
    info!("server stopped");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(label: &str) -> PathBuf {
        let p = env::temp_dir().join(format!("planned-chordlib-{label}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn enumerates_nested_songs_and_reads_source() {
        let root = temp_dir("enumerate");
        fs::create_dir_all(root.join("folk")).unwrap();
        fs::write(root.join("folk/song.cho"), "{title: Folk Song}\n[G]Hello").unwrap();
        let songs = enumerate(&root);
        assert_eq!(songs.len(), 1);
        assert_eq!(songs[0].id, "folk/song");
        assert_eq!(songs[0].title.as_deref(), Some("Folk Song"));
        let (source, _) = read_song(&root, "folk/song").unwrap();
        assert!(source.contains("[G]Hello"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rejects_path_traversal_and_non_song_paths() {
        let root = temp_dir("paths");
        assert!(song_path(&root, "../secret").is_err());
        assert!(song_path(&root, "nested/../../secret").is_err());
        assert!(song_path(&root, "\\secret").is_err());
        assert!(song_path(&root, "notes.txt").is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn refuses_symlinked_song_directories() {
        use std::os::unix::fs::symlink;
        let root = temp_dir("symlink-root");
        let outside = temp_dir("symlink-outside");
        fs::write(outside.join("song.cho"), "[C]outside").unwrap();
        symlink(&outside, root.join("linked")).unwrap();
        assert!(read_song(&root, "linked/song").is_err());
        assert!(create_parent_dirs(&root, &song_path(&root, "linked/new").unwrap()).is_err());
        assert!(enumerate(&root).is_empty());
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(outside).unwrap();
    }

    #[test]
    fn atomic_write_replaces_source_and_delete_removes_file() {
        let root = temp_dir("write");
        let path = song_path(&root, "new/song").unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        atomic_write(&path, "{title: First}").unwrap();
        atomic_write(&path, "{title: Updated}").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "{title: Updated}");
        fs::remove_file(path).unwrap();
        assert!(enumerate(&root).is_empty());
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn moving_song_changes_its_relative_path_without_changing_source() {
        let root = temp_dir("move");
        fs::create_dir_all(root.join("old")).unwrap();
        let original = "{title: Moved Song}\n[C]Keep this source";
        fs::write(root.join("old/song.cho"), original).unwrap();
        let response = move_song(
            State(App {
                songs: Arc::new(root.clone()),
            }),
            Json(MoveSong {
                from: "old/song".into(),
                to: "new/folder/song".into(),
            }),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(response.id, "new/folder/song");
        assert_eq!(response.source, original);
        assert!(!root.join("old/song.cho").exists());
        assert_eq!(
            fs::read_to_string(root.join("new/folder/song.cho")).unwrap(),
            original
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn transposes_rendered_output_without_changing_original_source() {
        let source = "{title: Sample}\n{key: C}\n[C]Hello [Am]world [C/E]bass [Cmaj7]color";
        let song = chordsketch_chordpro::parse(source).unwrap();
        let up = chordsketch_chordpro::transpose::transpose(&song, 2);
        let down = chordsketch_chordpro::transpose::transpose(&song, -2);
        let up_html = chordsketch_render_html::render_song(&up);
        let down_html = chordsketch_render_html::render_song(&down);
        assert!(up_html.contains("D"));
        assert!(down_html.contains("Bb") || down_html.contains("B♭"));
        assert!(source.contains("[C]Hello"));
        assert!(!source.contains("[D]Hello"));
    }

    #[test]
    fn german_notation_round_trips_and_transposes_h_and_b() {
        let source = "{title: German}\n{key: Hm}\n[H]one [Hm]two [B]three [G/H]four [F/B]five";
        let same = render_song_html(source, 0, true).unwrap();
        assert!(same.contains("<span class=\"chord\">H</span>"));
        assert!(same.contains("<span class=\"chord\">Hm</span>"));
        assert!(same.contains("<span class=\"chord\">B</span>"));
        assert!(same.contains("<span class=\"chord\">G/H</span>"));
        assert!(same.contains("<span class=\"chord\">F/B</span>"));

        let up_one = render_song_html(source, 1, true).unwrap();
        assert!(up_one.contains("<span class=\"chord\">C</span>"));
        assert!(up_one.contains("<span class=\"chord\">Cm</span>"));
        assert!(up_one.contains("<span class=\"chord\">H</span>"));
        assert!(
            up_one.contains("<span class=\"chord\">A♭/C</span>"),
            "got: {up_one}"
        );
        assert!(
            up_one.contains("<span class=\"chord\">G♭/H</span>"),
            "got: {up_one}"
        );

        let down_two = render_song_html(source, -2, true).unwrap();
        assert!(down_two.contains("<span class=\"chord\">A</span>"));
        assert!(down_two.contains("<span class=\"chord\">Am</span>"));
        assert!(
            down_two.contains("<span class=\"chord\">G♯</span>")
                || down_two.contains("<span class=\"chord\">A♭</span>")
        );
    }

    #[test]
    fn fbm_chord_renders_with_flat_intact_at_zero_and_transposes() {
        let source = "{title: Test}\n[Fbm]Hello [Fb]World";
        let zero = render_song_html(source, 0, false).unwrap();
        let up = render_song_html(source, 1, false).unwrap();
        assert!(
            zero.contains("<span class=\"chord\">F♭m</span>"),
            "got: {zero}"
        );
        assert!(
            zero.contains("<span class=\"chord\">F♭</span>"),
            "got: {zero}"
        );
        assert!(up.contains("<span class=\"chord\">Fm</span>"), "got: {up}");
        assert!(up.contains("<span class=\"chord\">F</span>"), "got: {up}");
    }

    #[test]
    fn pdf_export_returns_a_pdf_document() {
        let source = "{title: Export}\n{key: C}\n[C]Hello [Am]world [F]again";
        let pdf = render_song_pdf(source, 1, false).unwrap();
        assert!(pdf.starts_with(b"%PDF-"), "expected a PDF header");
        assert!(pdf.len() > 200, "expected a non-trivial document");
    }

    #[test]
    fn download_names_and_headers_are_safe() {
        assert_eq!(download_name("folk/song", "cho"), "song.cho");
        assert_eq!(download_name("song", "pdf"), "song.pdf");
        let header = content_disposition("Caf\u{e9} \"song\".pdf");
        let value = header.to_str().unwrap();
        assert!(value.starts_with("attachment;"));
        assert!(value.contains("filename*=UTF-8''Caf%C3%A9%20%22song%22.pdf"));
        assert!(!value.contains('\n'));
    }
}
