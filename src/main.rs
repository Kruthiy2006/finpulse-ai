use std::net::SocketAddr;

use grocery_auth_api::{
    build_router, db::DbPool, llm::DEFAULT_LLM_BASE_URL, zepto_mcp::DEFAULT_ZEPTO_MCP_URL,
    AppState,
};
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "grocery_auth_api=info,tower_http=info".into()),
        )
        .with(tracing_subscriber::fmt::layer())
        .init();

    let database_url = std::env::var("DATABASE_URL").ok();
    let cookie_secure = std::env::var("COOKIE_SECURE")
        .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
        .unwrap_or(false);
    let zepto_mcp_url = std::env::var("ZEPTO_MCP_URL")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| DEFAULT_ZEPTO_MCP_URL.to_string());
    let llm_base_url = std::env::var("LLM_BASE_URL")
        .or_else(|_| std::env::var("OLLAMA_URL"))
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| DEFAULT_LLM_BASE_URL.to_string());
    let llm_model = std::env::var("LLM_MODEL")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty());

    let db = DbPool::connect(database_url.as_deref()).await?;
    db.migrate().await?;

    let state = AppState::with_clients(db, cookie_secure, zepto_mcp_url, llm_base_url, llm_model);
    let app = build_router(state);

    let port: u16 = std::env::var("PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(3000);
    let addr = SocketAddr::from(([0, 0, 0, 0], port));

    tracing::info!(%addr, "listening");
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app).await?;

    Ok(())
}
