//! `EmbeddingGemma 2` for several installations on one computer: one process holds the model, the
//! others ask it with `embed.backend = "embeddinggemma2_remote"`. Speaks the part of the OpenAI
//! embeddings API they use. Loopback only and without sign-in, like a local database.

use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::{DefaultBodyLimit, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use monoharness_gateway::ready_gemma;
use serde::Deserialize;
use serde_json::{Value, json};

const MOST_BODY: usize = 1024 * 1024;
const MOST_TEXTS: usize = 64;

/// Gives the vector of one text.
pub type Vectors = Arc<dyn Fn(&str) -> Result<Vec<f32>, String> + Send + Sync>;

#[derive(Deserialize)]
#[serde(untagged)]
enum Texts {
    One(String),
    Many(Vec<String>),
}

#[derive(Deserialize)]
struct Asked {
    input: Texts,
}

type Answer = Result<Json<Value>, (StatusCode, Json<Value>)>;

fn refused(status: StatusCode, message: impl Into<String>) -> (StatusCode, Json<Value>) {
    (
        status,
        Json(json!({ "error": { "message": message.into() } })),
    )
}

async fn embed(State(vectors): State<Vectors>, Json(asked): Json<Asked>) -> Answer {
    let texts = match asked.input {
        Texts::One(text) => vec![text],
        Texts::Many(texts) => texts,
    };
    if texts.is_empty() || texts.len() > MOST_TEXTS {
        let message = format!("input takes 1 to {MOST_TEXTS} texts");
        return Err(refused(StatusCode::BAD_REQUEST, message));
    }
    let work = move || -> Result<Vec<Value>, String> {
        (texts.iter().enumerate())
            .map(|(index, text)| {
                let embedding = vectors(text)?;
                Ok(json!({ "object": "embedding", "index": index, "embedding": embedding }))
            })
            .collect()
    };
    let data = (tokio::task::spawn_blocking(work).await)
        .map_err(|e| e.to_string())
        .flatten()
        .map_err(|e| refused(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(
        json!({ "object": "list", "model": "embeddinggemma2", "data": data }),
    ))
}

/// Routes: `POST /v1/embeddings` and `GET /health`.
pub fn app(vectors: Vectors) -> Router {
    Router::new()
        .route("/v1/embeddings", post(embed))
        .route("/health", get(async || Json(json!({ "ok": true }))))
        .layer(DefaultBodyLimit::max(MOST_BODY))
        .with_state(vectors)
}

/// Gets the model ready, fetching its files once when they are not there, then answers on
/// `127.0.0.1:<port>` until the process ends. `ready` gets the address.
pub async fn serve(
    folder: Option<PathBuf>,
    port: u16,
    ready: impl FnOnce(String),
) -> Result<(), String> {
    let gemma = ready_gemma(folder).await?;
    let vectors: Vectors = Arc::new(move |text| gemma.vector(text).map_err(|e| e.to_string()));
    let listener = (tokio::net::TcpListener::bind(("127.0.0.1", port)).await)
        .map_err(|e| format!("port {port}: {e}"))?;
    let address = listener.local_addr().map_err(|e| e.to_string())?;
    ready(format!("http://{address}/v1/embeddings"));
    (axum::serve(listener, app(vectors)).await).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::{Request, header};
    use tower::ServiceExt;

    async fn ask(body: &str) -> (StatusCode, Value) {
        let vectors: Vectors = Arc::new(|text| match text {
            "broken" => Err("the model failed".to_owned()),
            text => Ok(vec![text.len() as f32, 0.5]),
        });
        let request = Request::post("/v1/embeddings")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_owned()))
            .expect("request");
        let answer = app(vectors).oneshot(request).await.expect("answer");
        let status = answer.status();
        let bytes = to_bytes(answer.into_body(), MOST_BODY).await.expect("body");
        let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, value)
    }

    #[tokio::test]
    async fn every_text_gets_its_vector_in_order() {
        let (status, one) = ask(r#"{"model":"x","dimensions":256,"input":"abc"}"#).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(one["data"][0]["embedding"], json!([3.0, 0.5]));
        let (_, two) = ask(r#"{"input":["a","abcd"]}"#).await;
        assert_eq!(two["data"][0]["embedding"][0], json!(1.0));
        assert_eq!(two["data"][1]["embedding"][0], json!(4.0));
        assert_eq!(two["data"][1]["index"], json!(1));
    }

    #[tokio::test]
    async fn too_many_texts_and_a_failing_model_are_errors() {
        assert_eq!(ask(r#"{"input":[]}"#).await.0, StatusCode::BAD_REQUEST);
        let many = json!({ "input": vec!["a"; MOST_TEXTS + 1] }).to_string();
        assert_eq!(ask(&many).await.0, StatusCode::BAD_REQUEST);
        let (status, answer) = ask(r#"{"input":"broken"}"#).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(answer["error"]["message"], json!("the model failed"));
    }
}
