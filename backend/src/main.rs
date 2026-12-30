use std::{env, error::Error};

use axum::{Json, Router, extract::State, http::StatusCode, routing::get};

use sqlx::{PgPool, postgres::PgPoolOptions};

use serde_json::{Value, json};
use tokio::net::TcpListener;
use tracing::{info, warn};

mod handlers;
mod storage;

/*
    Architectural decision: both PostgreSQL and S3 clients
    should live in shared application state.
    Axum can then inject that state into whichever handler needs it.

    I'll use Arc later if I need to share additional mutable application resources,
    but the SQLx pool and S3 client are already designed to be cheaply cloned.
*/
#[derive(Clone)]
pub(crate) struct AppState {
    pub(crate) pool: PgPool,
    pub(crate) s3: aws_sdk_s3::Client,
    pub(crate) bucket: String,
}

async fn health_check() -> Json<serde_json::Value> {
    Json(json!({
        "status": "healthy",
        "service": "cloudrack-api",
        "version": "0.1.0"
    }))
}

async fn readiness_check(
    State(state): State<AppState>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    match sqlx::query_scalar::<_, i32>("SELECT 1")
        .fetch_one(&state.pool)
        .await
    {
        Ok(_) => Ok(Json(json!({
            "status": "ready",
            "database": "connected"
        }))),

        Err(error) => {
            warn!("Database readiness check failed: {error}");

            Err((
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({
                    "status": "not_ready",
                    "database": "unavailable"
                })),
            ))
        }
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error + Send + Sync>> {
    dotenvy::dotenv().ok();
    tracing_subscriber::fmt::init();

    let database_url = env::var("DATABASE_URL")?;

    let pool = PgPoolOptions::new()
        .max_connections(5)
        .connect(&database_url)
        .await?;

    info!("Connected to Postgres");

    let s3 = storage::create_s3_client().await?;
    info!("Initialized SeaweedFS S3 client");

    let bucket = env::var("S3_BUCKET")?;

    storage::verify_bucket(&s3, &bucket).await?;

    info!("SeaweedFS bucket verified: {bucket}");

    let app = Router::new()
        .route(
            "/folders",
            get(handlers::list_folders).post(handlers::create_folder),
        )
        .route(
            "/folders/{folder_id}",
            axum::routing::patch(handlers::rename_folder),
        )
        .route(
            "/files",
            get(handlers::list_files).post(handlers::upload_file),
        )
        .route("/health", get(health_check))
        .route("/ready", get(readiness_check))
        .route(
            "/files/{file_id}",
            axum::routing::delete(handlers::delete_file),
        )
        .route("/files/{file_id}/download", get(handlers::download_file))
        .with_state(AppState { pool, s3, bucket });

    let listener = TcpListener::bind("0.0.0.0:8080")
        .await
        .expect("Failed to bind TCP listener");

    info!("CloudRack API listening on port 8080");

    axum::serve(listener, app).await.expect("Server failed");

    Ok(())
}
