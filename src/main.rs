use axum::{
    Json, Router,
    extract::{Path, State},
    http::{StatusCode, Uri},
    response::{Html, IntoResponse},
    routing::get,
};
use serde::{Deserialize, Serialize};
use std::{
    env, fs,
    io::Write,
    path::{Component, Path as FsPath, PathBuf},
    sync::Arc,
    time::SystemTime,
};
use thiserror::Error;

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
    fn into_response(self) -> axum::response::Response {
        let status = match self {
            Self::Missing => StatusCode::NOT_FOUND,
            Self::Invalid => StatusCode::BAD_REQUEST,
            Self::Conflict | Self::Exists => StatusCode::CONFLICT,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        };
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
async fn get_any(
    State(app): State<App>,
    Path(path): Path<String>,
    uri: Uri,
) -> Result<axum::response::Response> {
    if let Some(id) = path.strip_suffix("/render") {
        let transpose = uri
            .query()
            .and_then(|q| {
                q.split('&')
                    .find_map(|p| p.strip_prefix("transpose=")?.parse::<i8>().ok())
            })
            .unwrap_or(0);
        let (source, _) = read_song(&app.songs, id)?;
        let song = chordsketch_chordpro::parse(&source)
            .map_err(|e| AppError::Other(format!("Could not parse song: {e}")))?;
        let transposed = chordsketch_chordpro::transpose::transpose(&song, transpose);
        return Ok(Html(chordsketch_render_html::render_song(&transposed)).into_response());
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
    Ok(StatusCode::NO_CONTENT)
}
#[tokio::main]
async fn main() {
    let root = PathBuf::from(env::var("SONGS_DIR").unwrap_or_else(|_| "./songs".into()));
    if let Err(e) = fs::create_dir_all(&root) {
        eprintln!("Cannot access songs directory: {e}");
        std::process::exit(1);
    }
    if !root.is_dir() {
        eprintln!("SONGS_DIR must be a directory");
        std::process::exit(1);
    }
    let app = App {
        songs: Arc::new(fs::canonicalize(root).expect("songs directory is accessible")),
    };
    let router = Router::new()
        .route("/", get(index))
        .route("/api/songs", get(list).post(create_song).patch(move_song))
        .route("/api/songs/{*id}", get(get_any).put(save).delete(remove))
        .with_state(app);
    let addr = env::var("LISTEN_ADDR").unwrap_or_else(|_| "0.0.0.0:8080".into());
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .expect("could not bind LISTEN_ADDR");
    eprintln!("Listening on {addr}");
    axum::serve(listener, router).await.expect("server failed");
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
}
