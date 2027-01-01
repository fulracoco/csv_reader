use axum::{
    body::Body,
    extract::{DefaultBodyLimit, Multipart, Path as AxumPath, Query, State},
    http::{header, HeaderValue, StatusCode},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use csv_reader::csv_engine::{CsvEngine, OpenResult, SearchResult};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::io::{AsyncWriteExt, BufWriter};
use tokio_util::io::ReaderStream;

const MAX_PAGE_ROWS: u32 = 500;
const MAX_PAGE_COLUMNS: u32 = 80;
const DEFAULT_MAX_UPLOAD_BYTES: u64 = 10 * 1024 * 1024 * 1024;
const UPLOAD_BUFFER_BYTES: usize = 256 * 1024;
static ID_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Clone)]
struct AppState {
    data_dir: Arc<PathBuf>,
    datasets: Arc<Mutex<HashMap<String, Arc<Dataset>>>>,
    exports: Arc<Mutex<HashMap<String, ExportFile>>>,
    max_upload_bytes: u64,
}

struct Dataset {
    id: String,
    disk_path: PathBuf,
    info: OpenResult,
    engine: Mutex<CsvEngine>,
}

struct ExportFile {
    path: PathBuf,
    name: String,
}

#[derive(Debug)]
struct ApiError(StatusCode, String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(serde_json::json!({ "error": self.1 }))).into_response()
    }
}

#[derive(Serialize)]
struct Metadata {
    id: String,
    file_name: String,
    file_size: u64,
    row_count: u32,
    column_count: u32,
    headers: Vec<String>,
    encoding: String,
}

impl Metadata {
    fn from_dataset(dataset: &Dataset) -> Self {
        Self {
            id: dataset.id.clone(),
            file_name: dataset.info.file_name.clone(),
            file_size: dataset.info.file_size,
            row_count: dataset.info.row_count,
            column_count: dataset.info.column_count,
            headers: dataset.info.headers.clone(),
            encoding: dataset.info.encoding.clone(),
        }
    }
}

#[derive(Deserialize)]
struct RowsQuery {
    start: Option<u32>,
    count: Option<u32>,
    col_start: Option<u32>,
    col_count: Option<u32>,
}

#[derive(Deserialize)]
struct EditRequest {
    value: String,
}

#[derive(Deserialize)]
struct SearchRequest {
    query: String,
    column: Option<u32>,
    case_sensitive: Option<bool>,
    max_results: Option<u32>,
}

#[derive(Serialize)]
struct ExportResponse {
    export_id: String,
    download_url: String,
}

#[derive(Deserialize)]
struct ExportRequest {
    columns: Vec<u32>,
    start_row: u32,
    end_row: u32,
}

#[tokio::main]
async fn main() {
    let data_dir = std::env::var_os("CSV_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("./data"));
    if let Err(error) = fs::create_dir_all(&data_dir) {
        eprintln!(
            "Cannot create data directory {}: {error}",
            data_dir.display()
        );
        std::process::exit(1);
    }

    let state = AppState {
        data_dir: Arc::new(data_dir),
        datasets: Arc::new(Mutex::new(HashMap::new())),
        exports: Arc::new(Mutex::new(HashMap::new())),
        max_upload_bytes: std::env::var("CSV_MAX_UPLOAD_BYTES")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(DEFAULT_MAX_UPLOAD_BYTES),
    };
    let app = app_router(state);

    let bind = std::env::var("CSV_SERVER_BIND").unwrap_or_else(|_| "0.0.0.0:8080".to_string());
    let listener = match tokio::net::TcpListener::bind(&bind).await {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("Cannot bind {bind}: {error}");
            std::process::exit(1);
        }
    };
    println!("CSV server listening on http://{bind}");
    if let Err(error) = axum::serve(listener, app).await {
        eprintln!("Server error: {error}");
    }
}

fn app_router(state: AppState) -> Router {
    let upload_limit = usize::try_from(state.max_upload_bytes).unwrap_or(usize::MAX);
    Router::new()
        .route("/", get(index_page))
        .route("/app.js", get(app_javascript))
        .route("/styles.css", get(app_styles))
        .route("/healthz", get(healthz))
        .route(
            "/api/files",
            post(upload_file).layer(DefaultBodyLimit::max(upload_limit)),
        )
        .route("/api/files/{id}", get(file_metadata).delete(delete_file))
        .route("/api/files/{id}/rows", get(get_rows))
        .route(
            "/api/files/{id}/cell/{row}/{col}",
            get(get_cell).post(edit_cell),
        )
        .route("/api/files/{id}/search", post(search_file))
        .route("/api/files/{id}/export", post(export_file))
        .route("/api/exports/{id}", get(download_export))
        .with_state(state)
}

async fn index_page() -> Html<&'static str> {
    Html(include_str!("../web/index.html"))
}

async fn app_javascript() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
            (header::CACHE_CONTROL, "no-cache"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        include_str!("../web/app.js"),
    )
}

async fn app_styles() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "text/css; charset=utf-8"),
            (header::CACHE_CONTROL, "no-cache"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        include_str!("../web/styles.css"),
    )
}

async fn healthz() -> &'static str {
    "ok"
}

async fn upload_file(
    State(state): State<AppState>,
    mut multipart: Multipart,
) -> Result<Json<Metadata>, ApiError> {
    let field = multipart
        .next_field()
        .await
        .map_err(|e| {
            ApiError(
                StatusCode::BAD_REQUEST,
                format!("Invalid multipart data: {e}"),
            )
        })?
        .ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, "Missing file field".to_string()))?;
    let original_name = field.file_name().unwrap_or("upload.csv").to_string();
    let id = new_id();
    let path = state.data_dir.join(format!("{id}.csv"));
    let output_file = tokio::fs::File::create(&path).await.map_err(|e| {
        ApiError(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Cannot create upload: {e}"),
        )
    })?;
    let mut output = BufWriter::with_capacity(UPLOAD_BUFFER_BYTES, output_file);
    let mut field = field;
    let upload_result: Result<(), ApiError> = async {
        let mut uploaded_bytes = 0_u64;
        while let Some(chunk) = field
            .chunk()
            .await
            .map_err(|e| ApiError(StatusCode::BAD_REQUEST, format!("Upload failed: {e}")))?
        {
            uploaded_bytes = uploaded_bytes.saturating_add(chunk.len() as u64);
            if uploaded_bytes > state.max_upload_bytes {
                return Err(ApiError(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    format!(
                        "Upload exceeds the configured limit of {} bytes",
                        state.max_upload_bytes
                    ),
                ));
            }
            output.write_all(&chunk).await.map_err(|e| {
                ApiError(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("Cannot write upload: {e}"),
                )
            })?;
        }
        output.flush().await.map_err(|e| {
            ApiError(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Cannot flush upload: {e}"),
            )
        })?;
        output.get_ref().sync_all().await.map_err(|e| {
            ApiError(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Cannot sync upload: {e}"),
            )
        })?;
        Ok(())
    }
    .await;
    if let Err(error) = upload_result {
        drop(output);
        let _ = fs::remove_file(&path);
        return Err(error);
    }

    let open_path = path.clone();
    let info = tokio::task::spawn_blocking(move || {
        let mut engine = CsvEngine::new();
        let info = engine.open(open_path.to_string_lossy().as_ref())?;
        Ok::<_, String>((engine, info))
    })
    .await
    .map_err(|e| {
        let _ = fs::remove_file(&path);
        ApiError(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Open task failed: {e}"),
        )
    })?
    .map_err(|e| {
        let _ = fs::remove_file(&path);
        ApiError(StatusCode::UNPROCESSABLE_ENTITY, e)
    })?;

    let (engine, mut info) = info;
    info.file_name = original_name;
    info.file_path.clear();
    let dataset = Arc::new(Dataset {
        id: id.clone(),
        disk_path: path,
        info,
        engine: Mutex::new(engine),
    });
    let metadata = Metadata::from_dataset(&dataset);
    state
        .datasets
        .lock()
        .map_err(|_| {
            ApiError(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Dataset lock poisoned".to_string(),
            )
        })?
        .insert(id, Arc::clone(&dataset));
    Ok(Json(metadata))
}

fn find_dataset(state: &AppState, id: &str) -> Result<Arc<Dataset>, ApiError> {
    state
        .datasets
        .lock()
        .map_err(|_| {
            ApiError(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Dataset lock poisoned".to_string(),
            )
        })?
        .get(id)
        .cloned()
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "File not found".to_string()))
}

fn validate_cell(dataset: &Dataset, row: u32, col: u32) -> Result<(), ApiError> {
    if row >= dataset.info.row_count || col >= dataset.info.column_count {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "Cell is outside the file".to_string(),
        ));
    }
    Ok(())
}

async fn file_metadata(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Metadata>, ApiError> {
    let dataset = find_dataset(&state, &id)?;
    Ok(Json(Metadata::from_dataset(dataset.as_ref())))
}

async fn delete_file(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<StatusCode, ApiError> {
    let removed = state
        .datasets
        .lock()
        .map_err(|_| {
            ApiError(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Dataset lock poisoned".to_string(),
            )
        })?
        .remove(&id)
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "File not found".to_string()))?;
    if let Ok(mut engine) = removed.engine.lock() {
        engine.close();
    }
    let _ = fs::remove_file(&removed.disk_path);
    Ok(StatusCode::NO_CONTENT)
}

async fn get_rows(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<RowsQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let dataset = find_dataset(&state, &id)?;
    let start = query.start.unwrap_or(0);
    let count = query.count.unwrap_or(100).clamp(1, MAX_PAGE_ROWS);
    let col_start = query.col_start.unwrap_or(0);
    let col_count = query
        .col_count
        .unwrap_or(MAX_PAGE_COLUMNS)
        .clamp(1, MAX_PAGE_COLUMNS);
    let result = tokio::task::spawn_blocking(move || {
        dataset
            .engine
            .lock()
            .map_err(|_| "Engine lock poisoned".to_string())?
            .get_rows(start, count, col_start, col_count)
    })
    .await
    .map_err(|e| {
        ApiError(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Read task failed: {e}"),
        )
    })?
    .map_err(|e| ApiError(StatusCode::UNPROCESSABLE_ENTITY, e))?;
    Ok(Json(serde_json::json!({ "start": start, "rows": result })))
}

async fn get_cell(
    State(state): State<AppState>,
    AxumPath((id, row, col)): AxumPath<(String, u32, u32)>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let dataset = find_dataset(&state, &id)?;
    validate_cell(dataset.as_ref(), row, col)?;
    let value = tokio::task::spawn_blocking(move || {
        dataset
            .engine
            .lock()
            .map_err(|_| "Engine lock poisoned".to_string())?
            .get_cell_content(row, col)
    })
    .await
    .map_err(|e| {
        ApiError(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Read task failed: {e}"),
        )
    })?
    .map_err(|e| ApiError(StatusCode::UNPROCESSABLE_ENTITY, e))?;
    Ok(Json(
        serde_json::json!({ "row": row, "column": col, "value": value }),
    ))
}

async fn edit_cell(
    State(state): State<AppState>,
    AxumPath((id, row, col)): AxumPath<(String, u32, u32)>,
    Json(request): Json<EditRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let dataset = find_dataset(&state, &id)?;
    validate_cell(dataset.as_ref(), row, col)?;
    let value = request.value;
    tokio::task::spawn_blocking(move || {
        dataset
            .engine
            .lock()
            .map_err(|_| "Engine lock poisoned".to_string())?
            .update_cell(row, col, &value)
    })
    .await
    .map_err(|e| {
        ApiError(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Edit task failed: {e}"),
        )
    })?
    .map_err(|e| ApiError(StatusCode::UNPROCESSABLE_ENTITY, e))?;
    Ok(Json(
        serde_json::json!({ "row": row, "column": col, "updated": true }),
    ))
}

async fn search_file(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<SearchRequest>,
) -> Result<Json<Vec<SearchResult>>, ApiError> {
    if request.query.trim().is_empty() {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "Query cannot be empty".to_string(),
        ));
    }
    let dataset = find_dataset(&state, &id)?;
    if request
        .column
        .is_some_and(|column| column >= dataset.info.column_count)
    {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "Search column is outside the file".to_string(),
        ));
    }
    let max_results = request.max_results.unwrap_or(500).clamp(1, 5_000);
    let result = tokio::task::spawn_blocking(move || {
        dataset
            .engine
            .lock()
            .map_err(|_| "Engine lock poisoned".to_string())?
            .search_with_progress(
                &request.query,
                request.column,
                request.case_sensitive.unwrap_or(false),
                max_results,
                |_done, _total| {},
            )
    })
    .await
    .map_err(|e| {
        ApiError(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Search task failed: {e}"),
        )
    })?
    .map_err(|e| ApiError(StatusCode::UNPROCESSABLE_ENTITY, e))?;
    Ok(Json(result))
}

async fn export_file(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<ExportRequest>,
) -> Result<Json<ExportResponse>, ApiError> {
    if request.columns.is_empty() || request.start_row > request.end_row {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "Invalid export range or columns".to_string(),
        ));
    }
    let dataset = find_dataset(&state, &id)?;
    if request.end_row >= dataset.info.row_count
        || request
            .columns
            .iter()
            .any(|column| *column >= dataset.info.column_count)
    {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "Export range or columns are outside the file".to_string(),
        ));
    }
    let export_id = new_id();
    let export_name = sanitized_export_name(&dataset.info.file_name, &id);
    let path = state.data_dir.join(format!("{id}-{export_id}.csv"));
    let output_path = path.clone();
    let export_result = tokio::task::spawn_blocking(move || {
        dataset
            .engine
            .lock()
            .map_err(|_| "Engine lock poisoned".to_string())?
            .export_csv(
                output_path.to_string_lossy().as_ref(),
                &request.columns,
                request.start_row,
                request.end_row,
            )
    })
    .await
    .map_err(|e| {
        let _ = fs::remove_file(&path);
        ApiError(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Export task failed: {e}"),
        )
    })?;
    if let Err(error) = export_result {
        let _ = fs::remove_file(&path);
        return Err(ApiError(StatusCode::UNPROCESSABLE_ENTITY, error));
    }
    state
        .exports
        .lock()
        .map_err(|_| {
            ApiError(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Export lock poisoned".to_string(),
            )
        })?
        .insert(
            export_id.clone(),
            ExportFile {
                path,
                name: export_name,
            },
        );
    Ok(Json(ExportResponse {
        download_url: format!("/api/exports/{export_id}"),
        export_id,
    }))
}

async fn download_export(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Response, ApiError> {
    let export = state
        .exports
        .lock()
        .map_err(|_| {
            ApiError(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Export lock poisoned".to_string(),
            )
        })?
        .get(&id)
        .map(|e| (e.path.clone(), e.name.clone()))
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "Export not found".to_string()))?;
    let file = tokio::fs::File::open(&export.0)
        .await
        .map_err(|_| ApiError(StatusCode::NOT_FOUND, "Export not found".to_string()))?;
    let stream = ReaderStream::new(file);
    let mut response = Response::new(Body::from_stream(stream));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/csv; charset=utf-8"),
    );
    response.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&format!("attachment; filename=\"{}\"", export.1))
            .unwrap_or_else(|_| HeaderValue::from_static("attachment")),
    );
    Ok(response)
}

fn sanitized_export_name(original_name: &str, fallback_id: &str) -> String {
    let stem = Path::new(original_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(fallback_id);
    let cleaned: String = stem
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
        .take(64)
        .collect();
    let base = if cleaned.is_empty() {
        fallback_id
    } else {
        cleaned.as_str()
    };
    format!("{base}_export.csv")
}

fn new_id() -> String {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!(
        "{:x}{:x}",
        timestamp,
        ID_COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::to_bytes, http::Request};
    use tower::ServiceExt;

    #[tokio::test]
    async fn upload_read_search_and_export() {
        let data_dir = std::env::temp_dir().join(format!("csv-reader-api-{}", new_id()));
        fs::create_dir_all(&data_dir).expect("test data directory should be created");
        let state = AppState {
            data_dir: Arc::new(data_dir.clone()),
            datasets: Arc::new(Mutex::new(HashMap::new())),
            exports: Arc::new(Mutex::new(HashMap::new())),
            max_upload_bytes: DEFAULT_MAX_UPLOAD_BYTES,
        };
        let app = app_router(state);
        let index = app
            .clone()
            .oneshot(
                Request::get("/")
                    .body(Body::empty())
                    .expect("index request should build"),
            )
            .await
            .expect("index request should complete");
        assert_eq!(index.status(), StatusCode::OK);
        let index_body = to_bytes(index.into_body(), usize::MAX)
            .await
            .expect("index body should be readable");
        assert!(index_body
            .windows("CSV Reader Web".len())
            .any(|window| window == b"CSV Reader Web"));
        let javascript = app
            .clone()
            .oneshot(
                Request::get("/app.js")
                    .body(Body::empty())
                    .expect("JavaScript request should build"),
            )
            .await
            .expect("JavaScript request should complete");
        assert_eq!(javascript.status(), StatusCode::OK);
        assert_eq!(
            javascript.headers().get(header::CONTENT_TYPE),
            Some(&HeaderValue::from_static("text/javascript; charset=utf-8"))
        );
        let boundary = "csv-reader-test-boundary";
        let multipart = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"people.csv\"\r\nContent-Type: text/csv\r\n\r\nname,age\r\nAlice,30\r\nBob,40\r\n\r\n--{boundary}--\r\n"
        );
        let upload = app
            .clone()
            .oneshot(
                Request::post("/api/files")
                    .header(
                        header::CONTENT_TYPE,
                        format!("multipart/form-data; boundary={boundary}"),
                    )
                    .body(Body::from(multipart))
                    .expect("upload request should build"),
            )
            .await
            .expect("upload request should complete");
        assert_eq!(upload.status(), StatusCode::OK);
        let upload_body = to_bytes(upload.into_body(), usize::MAX)
            .await
            .expect("upload body should be readable");
        let upload_json: serde_json::Value =
            serde_json::from_slice(&upload_body).expect("upload body should be JSON");
        let id = upload_json["id"]
            .as_str()
            .expect("upload response should contain an id");

        let rows = app
            .clone()
            .oneshot(
                Request::get(format!(
                    "/api/files/{id}/rows?start=0&count=2&col_start=0&col_count=2"
                ))
                .body(Body::empty())
                .expect("rows request should build"),
            )
            .await
            .expect("rows request should complete");
        assert_eq!(rows.status(), StatusCode::OK);
        let rows_body = to_bytes(rows.into_body(), usize::MAX)
            .await
            .expect("rows body should be readable");
        let rows_json: serde_json::Value =
            serde_json::from_slice(&rows_body).expect("rows body should be JSON");
        assert_eq!(rows_json["rows"].as_array().map(Vec::len), Some(2));

        let edit = app
            .clone()
            .oneshot(
                Request::post(format!("/api/files/{id}/cell/0/1"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"value":"31"}"#))
                    .expect("edit request should build"),
            )
            .await
            .expect("edit request should complete");
        assert_eq!(edit.status(), StatusCode::OK);
        let cell = app
            .clone()
            .oneshot(
                Request::get(format!("/api/files/{id}/cell/0/1"))
                    .body(Body::empty())
                    .expect("cell request should build"),
            )
            .await
            .expect("cell request should complete");
        let cell_body = to_bytes(cell.into_body(), usize::MAX)
            .await
            .expect("cell body should be readable");
        let cell_json: serde_json::Value =
            serde_json::from_slice(&cell_body).expect("cell body should be JSON");
        assert_eq!(cell_json["value"], "31");

        let search = app
            .clone()
            .oneshot(
                Request::post(format!("/api/files/{id}/search"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"query":"Alice","case_sensitive":false,"max_results":10}"#,
                    ))
                    .expect("search request should build"),
            )
            .await
            .expect("search request should complete");
        assert_eq!(search.status(), StatusCode::OK);
        let search_body = to_bytes(search.into_body(), usize::MAX)
            .await
            .expect("search body should be readable");
        let search_json: serde_json::Value =
            serde_json::from_slice(&search_body).expect("search body should be JSON");
        assert_eq!(search_json.as_array().map(Vec::len), Some(1));

        let export = app
            .clone()
            .oneshot(
                Request::post(format!("/api/files/{id}/export"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"columns":[0,1],"start_row":0,"end_row":1}"#))
                    .expect("export request should build"),
            )
            .await
            .expect("export request should complete");
        assert_eq!(export.status(), StatusCode::OK);
        let export_body = to_bytes(export.into_body(), usize::MAX)
            .await
            .expect("export body should be readable");
        let export_json: serde_json::Value =
            serde_json::from_slice(&export_body).expect("export body should be JSON");
        let download_url = export_json["download_url"]
            .as_str()
            .expect("export response should contain a download URL");

        let download = app
            .clone()
            .oneshot(
                Request::get(download_url)
                    .body(Body::empty())
                    .expect("download request should build"),
            )
            .await
            .expect("download request should complete");
        assert_eq!(download.status(), StatusCode::OK);
        assert_eq!(
            download.headers().get(header::CONTENT_DISPOSITION),
            Some(&HeaderValue::from_static(
                "attachment; filename=\"people_export.csv\""
            ))
        );
        let download_body = to_bytes(download.into_body(), usize::MAX)
            .await
            .expect("download body should be readable");
        assert!(download_body.starts_with(&[0xEF, 0xBB, 0xBF]));

        let delete = app
            .clone()
            .oneshot(
                Request::delete(format!("/api/files/{id}"))
                    .body(Body::empty())
                    .expect("delete request should build"),
            )
            .await
            .expect("delete request should complete");
        assert_eq!(delete.status(), StatusCode::NO_CONTENT);

        let after_delete = app
            .oneshot(
                Request::get(format!("/api/files/{id}"))
                    .body(Body::empty())
                    .expect("metadata request should build"),
            )
            .await
            .expect("metadata request should complete");
        assert_eq!(after_delete.status(), StatusCode::NOT_FOUND);

        fs::remove_dir_all(data_dir).expect("test data directory should be removable");
    }

    #[test]
    fn sanitized_export_name_strips_unsafe_characters() {
        assert_eq!(
            sanitized_export_name("people.csv", "id1"),
            "people_export.csv"
        );
        assert_eq!(
            sanitized_export_name("../bad\"name?.csv", "id2"),
            "badname_export.csv"
        );
        assert_eq!(sanitized_export_name("中文.csv", "id3"), "id3_export.csv");
    }
}
