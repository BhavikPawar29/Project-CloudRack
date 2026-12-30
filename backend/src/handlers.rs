use axum::{
    Json,
    body::Body,
    extract::Path,
    extract::{Multipart, State},
    http::header::{CONTENT_DISPOSITION, CONTENT_TYPE},
    http::{HeaderMap, StatusCode},
    response::Response,
};

use aws_sdk_s3::primitives::ByteStream;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::AppState;

type ApiResult = Result<(StatusCode, Json<Value>), (StatusCode, Json<Value>)>;

fn api_error(status: StatusCode, message: &str) -> (StatusCode, Json<Value>) {
    (status, Json(json!({"error": message})))
}

pub async fn upload_file(
    State(state): State<AppState>,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> ApiResult {
    // This is an devlopment identity.
    // Auth comes later.
    let owner_id = headers
        .get("x-user-id")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| Uuid::parse_str(value).ok())
        .ok_or_else(|| {
            api_error(
                StatusCode::UNAUTHORIZED,
                "A valid x-user-id header is required",
            )
        })?;

    let mut file_name = None;
    let mut content_type = "application/octet-stream".to_string();

    let mut file_bytes = None;
    let mut folder_id: Option<Uuid> = None;

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|_| api_error(StatusCode::BAD_REQUEST, "Invalid multipart request"))?
    {
        let field_name = field.name().map(str::to_owned);

        match field_name.as_deref() {
            Some("file") => {
                let name = field
                    .file_name()
                    .map(str::to_owned)
                    .ok_or_else(|| api_error(StatusCode::BAD_REQUEST, "File name is missing"))?;

                let name = name
                    .rsplit(['/', '\\'])
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_string();

                if name.is_empty() {
                    return Err(api_error(
                        StatusCode::BAD_REQUEST,
                        "File name cannot be empty",
                    ));
                }

                content_type = field
                    .content_type()
                    .unwrap_or("application/octet-stream")
                    .to_string();

                let bytes = field
                    .bytes()
                    .await
                    .map_err(|_| api_error(StatusCode::BAD_REQUEST, "Could not read file"))?;

                file_name = Some(name);
                file_bytes = Some(bytes);
            }

            Some("folder_id") => {
                let value = field
                    .text()
                    .await
                    .map_err(|_| api_error(StatusCode::BAD_REQUEST, "Invalid folder_id"))?;

                folder_id = Some(
                    Uuid::parse_str(value.trim())
                        .map_err(|_| api_error(StatusCode::BAD_REQUEST, "Invalid folder UUID"))?,
                );
            }
            _ => {}
        }
    }

    let name = file_name.ok_or_else(|| {
        api_error(
            StatusCode::BAD_REQUEST,
            "Multipart field 'file' is required",
        )
    })?;

    let bytes =
        file_bytes.ok_or_else(|| api_error(StatusCode::BAD_REQUEST, "File content is missing"))?;

    let size_bytes = i64::try_from(bytes.len())
        .map_err(|_| api_error(StatusCode::BAD_REQUEST, "File is too large"))?;

    let file_id = Uuid::new_v4();
    let object_key = format!("{owner_id}/{file_id}");

    //Now we store the actual file in SeaweedFS.
    state
        .s3
        .put_object()
        .bucket(&state.bucket)
        .key(&object_key)
        .body(ByteStream::from(bytes.to_vec()))
        .content_type(&content_type)
        .send()
        .await
        .map_err(|error| {
            tracing::error!("S3 upload failed: {error}");
            api_error(StatusCode::BAD_GATEWAY, "Object storage upload failed")
        })?;

    let result = sqlx::query(
        r#"
        INSERT INTO files
            (id, owner_id, folder_id, name, object_key, size_bytes, content_type)
        VALUES ($1, $2, $3, $4, $5, $6, $7)
        "#,
    )
    .bind(file_id)
    .bind(owner_id)
    .bind(folder_id)
    .bind(&name)
    .bind(&object_key)
    .bind(size_bytes)
    .bind(&content_type)
    .execute(&state.pool)
    .await;

    if let Err(error) = result {
        tracing::error!("File metadata insert failed: {error}");

        // Here we compensate for the failed database insert.

        if let Err(cleanup_error) = state
            .s3
            .delete_object()
            .bucket(&state.bucket)
            .key(&object_key)
            .send()
            .await
        {
            tracing::error!("Failed to clean up uploaded object: {cleanup_error}");
        }

        return Err(api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not save file metadata",
        ));
    }

    Ok((
        StatusCode::CREATED,
        Json(json!({
            "id": file_id,
            "name": name,
            "size_bytes": size_bytes,
            "content_type": content_type,
            "folder_id": folder_id
        })),
    ))
}

pub async fn download_file(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(file_id): Path<Uuid>,
) -> Result<Response, (StatusCode, Json<Value>)> {
    // Again temporary development identity.
    // Auth comes later.

    let owner_id = headers
        .get("x-user-id")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| Uuid::parse_str(value).ok())
        .ok_or_else(|| {
            api_error(
                StatusCode::UNAUTHORIZED,
                "A valid x-user-id header is required",
            )
        })?;

    let file = sqlx::query_as::<_, (String, String, String)>(
        r#"
        SELECT object_key, name, content_type
        FROM files
        WHERE id = $1 AND owner_id = $2
        "#,
    )
    .bind(file_id)
    .bind(owner_id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|error| {
        tracing::error!("File metadata lookup failed: {error}");
        api_error(StatusCode::INTERNAL_SERVER_ERROR, "Database error")
    })?
    .ok_or_else(|| api_error(StatusCode::NOT_FOUND, "File not found."))?;

    let (object_key, name, content_type) = file;

    // Here we retrieve the actual file bytes from SeaweedFS.
    let object = state
        .s3
        .get_object()
        .bucket(&state.bucket)
        .key(&object_key)
        .send()
        .await
        .map_err(|error| {
            tracing::error!("S3 download failed: {error}");
            api_error(StatusCode::BAD_GATEWAY, "Object storage download failed")
        });

    let bytes = object
        .unwrap()
        .body
        .collect()
        .await
        .map_err(|error| {
            tracing::error!("Could not read stored object: {error}");
            api_error(StatusCode::BAD_GATEWAY, "Could not read stored file")
        })?
        .into_bytes();

    let safe_name = name.replace(['"', '\\', '\r', '\n'], "_");

    // Lets build the reponse now..
    let mut response = Response::new(Body::from(bytes));

    *response.status_mut() = StatusCode::OK;

    response.headers_mut().insert(
        CONTENT_TYPE,
        content_type
            .parse()
            .unwrap_or_else(|_| "application/octet-stream".parse().unwrap()),
    );

    response.headers_mut().insert(
        CONTENT_DISPOSITION,
        format!("attachment; filename=\"{safe_name}\"")
            .parse()
            .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "Invalid filename"))?,
    );

    Ok(response)
}

pub async fn list_files(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    // Devlopment identity.
    // Auth comes later.
    let owner_id = headers
        .get("x-user-id")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| Uuid::parse_str(value).ok())
        .ok_or_else(|| {
            api_error(
                StatusCode::UNAUTHORIZED,
                "A valid x-user-id header is required",
            )
        })?;

    let files = sqlx::query_as::<
        _,
        (
            Uuid,
            String,
            i64,
            String,
            Option<Uuid>,
            chrono::DateTime<chrono::Utc>,
        ),
    >(
        r#"
        SELECT id, name, size_bytes, content_type, folder_id, created_at
        FROM files
        WHERE owner_id = $1
        ORDER BY created_at DESC
        "#,
    )
    .bind(owner_id)
    .fetch_all(&state.pool)
    .await
    .map_err(|error| {
        tracing::error!("File listing failed: {error}");
        api_error(StatusCode::INTERNAL_SERVER_ERROR, "Could not list files.")
    })?;

    let files: Vec<Value> = files
        .into_iter()
        .map(
            |(id, name, size_bytes, content_type, folder_id, created_at)| {
                json! ({
                        "id": id,
                        "name": name,
                        "size_bytes": size_bytes,
                        "content_type": content_type,
                        "folder_id": folder_id,
                        "created_at": created_at,
                })
            },
        )
        .collect();

    Ok(Json(json!({
        "files": files,
        "count": files.len(),
    })))
}

// DESIGN DETAIL:
// Postgres and SeaweedFS dont share a transaction.
// Right now we this MVP, deletes the object then its metadata.
// If either one fails, the other points to missing data/object.
// We'll improve cross-system failure recovery later.
// For now lets just play it make it run.
pub async fn delete_file(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(file_id): Path<Uuid>,
) -> Result<StatusCode, (StatusCode, Json<Value>)> {
    // Devlopment identity.
    // Auth comes later.
    let owner_id = headers
        .get("x-user-id")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| Uuid::parse_str(value).ok())
        .ok_or_else(|| {
            api_error(
                StatusCode::UNAUTHORIZED,
                "A valid x-user-id header is required",
            )
        })?;

    let object_key = sqlx::query_scalar::<_, String>(
        r#"
        SELECT object_key
        FROM files
        WHERE id = $1 AND owner_id = $2
        "#,
    )
    .bind(file_id)
    .bind(owner_id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|error| {
        tracing::error!("File lookup failed: {error}");
        api_error(StatusCode::INTERNAL_SERVER_ERROR, "Database error")
    })?
    .ok_or_else(|| api_error(StatusCode::NOT_FOUND, "File not found"))?;

    // Here we delete the actual object from SeaweedFS.
    state
        .s3
        .delete_object()
        .bucket(&state.bucket)
        .key(&object_key)
        .send()
        .await
        .map_err(|error| {
            tracing::error!("S3 delete failed: {error}");
            api_error(StatusCode::BAD_GATEWAY, "Object storage deletion failed")
        })?;

    // Now delete meta data from PostgresSQL.
    sqlx::query("DELETE FROM files WHERE id = $1 AND owner_id = $2")
        .bind(file_id)
        .bind(owner_id)
        .fetch_optional(&state.pool)
        .await
        .map_err(|error| {
            tracing::error!("File lookup failed: {error}");
            api_error(StatusCode::INTERNAL_SERVER_ERROR, "Database error")
        })?;

    Ok(StatusCode::NO_CONTENT)
}

pub async fn create_folder(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<Value>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, Json<Value>)> {
    // Devlopment identity.
    // Auth comes later.
    let owner_id = headers
        .get("x-user-id")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| Uuid::parse_str(value).ok())
        .ok_or_else(|| {
            api_error(
                StatusCode::UNAUTHORIZED,
                "A valid x-user-id header is required",
            )
        })?;

    let name = payload
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .ok_or_else(|| api_error(StatusCode::BAD_REQUEST, "A valied folder name is required."))?;

    let parent_id = match payload.get("parent_id") {
        None | Some(Value::Null) => None,
        Some(value) => {
            let id = value
                .as_str()
                .and_then(|value| Uuid::parse_str(value).ok())
                .ok_or_else(|| {
                    api_error(StatusCode::BAD_REQUEST, "Invalied parent folder UUID.")
                })?;

            let parent_exists = sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM folders WHERE id = $1 AND owner_id = $2)",
            )
            .bind(id)
            .bind(owner_id)
            .fetch_one(&state.pool)
            .await
            .map_err(|error| {
                tracing::error!("Parent folder looup failed: {error}");
                api_error(StatusCode::INTERNAL_SERVER_ERROR, "Database Error")
            })?;

            if !parent_exists {
                return Err(api_error(StatusCode::NOT_FOUND, "Parent folder not found"));
            }

            Some(id)
        }
    };

    let folder = sqlx::query_as::<_, (Uuid, String, Option<Uuid>, chrono::DateTime<chrono::Utc>)>(
        r#"
        INSERT INTO folders (owner_id, parent_id, name)
        VALUES ($1, $2, $3)
        RETURNING id, name, parent_id, created_at
        "#,
    )
    .bind(owner_id)
    .bind(parent_id)
    .bind(name)
    .fetch_one(&state.pool)
    .await
    .map_err(|error| {
        tracing::error!("Folder creation failed: {error}");

        if let sqlx::Error::Database(db_error) = &error {
            if db_error.constraint() == Some("folders_sibling_name_unique") {
                return api_error(
                    StatusCode::CONFLICT,
                    "A folder with this name already exists here",
                );
            }
        }
        api_error(StatusCode::INTERNAL_SERVER_ERROR, "Could not create folder")
    })?;

    let (id, name, parent_id, created_at) = folder;

    Ok((
        StatusCode::CREATED,
        Json(json!({
            "id": id,
            "name": name,
            "parent_id": parent_id,
            "created_at": created_at
        })),
    ))
}

pub async fn list_folders(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let owner_id = headers
        .get("x-user-id")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| Uuid::parse_str(value).ok())
        .ok_or_else(|| {
            api_error(
                StatusCode::UNAUTHORIZED,
                "A valid x-user-id header is required",
            )
        })?;

    let folders = sqlx::query_as::<_, (Uuid, String, Option<Uuid>, chrono::DateTime<chrono::Utc>)>(
        r#"
        SELECT id, name, parent_id, created_at
        FROM folders
        WHERE owner_id = $1
        ORDER BY created_at ASC
        "#,
    )
    .bind(owner_id)
    .fetch_all(&state.pool)
    .await
    .map_err(|error| {
        tracing::error!("Folder listing failed: {error}");
        api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not retrive folder.",
        )
    })?;

    let folders: Vec<Value> = folders
        .into_iter()
        .map(|(id, name, parent_id, created_at)| {
            json!({
                "id": id,
                "name": name,
                "parent_id": parent_id,
                "created_at": created_at
            })
        })
        .collect();

    Ok(Json(json!({

    "folders": folders,
    "count": folders.len()
    })))
}

pub async fn rename_folder(
    State(state): State<AppState>,
    Path(folder_id): Path<Uuid>,
    headers: HeaderMap,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {

    let owner_id = headers
        .get("x-user-id")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| Uuid::parse_str(value).ok())
        .ok_or_else(|| {
            api_error(
                StatusCode::UNAUTHORIZED,
                "A valid x-user-id header is required",
            )
        })?;

    let name = payload.get("name").and_then(Value::as_str).map(str::trim).filter(|name| !name.is_empty()).ok_or_else(||{api_error(StatusCode::BAD_REQUEST, "A valid folder name is required.")})?;

    let folder = sqlx::query_as::<_, (Uuid, String, Option<Uuid>, chrono::DateTime::<chrono::Utc>)>(
        r#"
        UPDATE folders
        SET name = $1, updated_at = NOW()
        WHERE id = $2 AND owner_id = $3
        RETURNING id, name, parent_id, created_at
        "#,
        ).bind(name).bind(folder_id).bind(owner_id).fetch_optional(&state.pool).await.map_err(|error|{

    tracing::error!("Folder rename failed: {error}");

        if let sqlx::Error::Database(db_error) = &error {
            if db_error.constraint() == Some("folders_sibling_name_unique") {
                return api_error(
                    StatusCode::CONFLICT,
                    "A folder with this name already exists here",
                );
            }
        }

        api_error(StatusCode::INTERNAL_SERVER_ERROR, "Could not rename folder")
    })?
    .ok_or_else(||{api_error(StatusCode::NOT_FOUND, "Folder not found")})?;

    let (id, name, parent_id, created_at) = folder;

    Ok(Json(json!({
        "id": id,
        "name": name,
        "parent_id": parent_id,
        "created_at": created_at
    })))
}

