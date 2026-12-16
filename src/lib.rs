pub mod auth;
pub mod categorize;
pub mod db;
pub mod error;
pub mod handlers;
pub mod llm;
pub mod mcp_server;
pub mod models;
pub mod zepto_mcp;

use std::sync::Arc;

use axum::{
    http::Method,
    routing::{get, patch, post, put},
    Router,
};
use tower_http::{
    cors::{AllowHeaders, AllowOrigin, CorsLayer},
    trace::TraceLayer,
};

use crate::{
    db::DbPool,
    llm::{LlmHttpTransport, ReqwestLlmTransport, DEFAULT_LLM_BASE_URL},
    zepto_mcp::{McpHttpTransport, ReqwestMcpTransport, DEFAULT_ZEPTO_MCP_URL},
};

#[derive(Clone)]
pub struct AppState {
    pub db: DbPool,
    pub cookie_secure: bool,
    pub zepto_mcp_url: String,
    pub mcp_transport: Arc<dyn McpHttpTransport>,
    pub llm_base_url: String,
    pub llm_model: Option<String>,
    pub llm_transport: Arc<dyn LlmHttpTransport>,
}

impl AppState {
    pub fn new(db: DbPool, cookie_secure: bool) -> Self {
        Self::with_zepto_mcp_url(db, cookie_secure, DEFAULT_ZEPTO_MCP_URL.to_string())
    }

    pub fn with_zepto_mcp_url(db: DbPool, cookie_secure: bool, zepto_mcp_url: String) -> Self {
        Self {
            db,
            cookie_secure,
            zepto_mcp_url,
            mcp_transport: Arc::new(ReqwestMcpTransport::new()),
            llm_base_url: DEFAULT_LLM_BASE_URL.to_string(),
            llm_model: None,
            llm_transport: Arc::new(ReqwestLlmTransport::new()),
        }
    }

    pub fn with_clients(
        db: DbPool,
        cookie_secure: bool,
        zepto_mcp_url: String,
        llm_base_url: String,
        llm_model: Option<String>,
    ) -> Self {
        Self {
            db,
            cookie_secure,
            zepto_mcp_url,
            mcp_transport: Arc::new(ReqwestMcpTransport::new()),
            llm_base_url,
            llm_model,
            llm_transport: Arc::new(ReqwestLlmTransport::new()),
        }
    }
}

pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/", get(handlers::serve_index))
        .route("/index.html", get(handlers::serve_index))
        .route("/styles.css", get(handlers::serve_styles))
        .route("/static/styles.css", get(handlers::serve_styles))
        .route("/app.js", get(handlers::serve_app_js))
        .route("/static/app.js", get(handlers::serve_app_js))
        .route("/manifest.json", get(handlers::serve_manifest))
        .route("/static/manifest.json", get(handlers::serve_manifest))
        .route("/sw.js", get(handlers::serve_sw))
        .route("/static/sw.js", get(handlers::serve_sw))
        .route("/icon.svg", get(handlers::serve_icon))
        .route("/static/icon.svg", get(handlers::serve_icon))
        .route("/health", get(handlers::health_check))
        .route("/api/auth/register", post(handlers::register))
        .route("/api/auth/login", post(handlers::login))
        .route("/api/auth/logout", post(handlers::logout))
        .route("/api/auth/me", get(handlers::me))
        .route(
            "/api/profile",
            get(handlers::get_profile)
                .put(handlers::update_profile)
                .patch(handlers::update_profile),
        )
        .route(
            "/api/profile/budget",
            put(handlers::update_profile_budget).patch(handlers::update_profile_budget),
        )
        .route(
            "/api/expenses",
            get(handlers::list_expenses)
                .post(handlers::create_expense)
                .delete(handlers::delete_expense_query),
        )
        .route(
            "/api/expenses/{id}",
            patch(handlers::patch_expense).delete(handlers::delete_expense_by_id),
        )
        .route(
            "/api/expenses/clean-duplicates",
            post(handlers::clean_duplicate_test_expenses),
        )
        .route(
            "/api/expenses/import-csv",
            post(handlers::import_expenses_csv),
        )
        .route("/api/recurring-bills", get(handlers::get_recurring_bills))
        .route(
            "/api/budget",
            get(handlers::get_budget).put(handlers::update_budget),
        )
        .route("/api/overview", get(handlers::get_overview))
        .route("/api/audit-trail", get(handlers::get_audit_trail))
        .route("/api/smart-cart", get(handlers::get_smart_cart))
        .route(
            "/api/smart-cart/auto-build",
            post(handlers::auto_build_smart_cart),
        )
        .route(
            "/api/smart-cart/items",
            post(handlers::add_smart_cart_item),
        )
        .route(
            "/api/smart-cart/items/{id}",
            patch(handlers::patch_smart_cart_item).delete(handlers::delete_smart_cart_item),
        )
        .route(
            "/api/smart-cart/cadences/{id}",
            patch(handlers::patch_smart_cart_cadence).delete(handlers::delete_smart_cart_cadence),
        )
        .route(
            "/api/smart-cart/approve",
            post(handlers::approve_smart_cart),
        )
        .route(
            "/api/smart-cart/confirm",
            post(handlers::confirm_smart_cart),
        )
        .route(
            "/api/smart-cart/sync-to-zepto",
            post(handlers::sync_smart_cart_to_zepto),
        )
        .route(
            "/api/smart-cart/zepto-checkout-link",
            post(handlers::create_zepto_checkout_link),
        )
        .route(
            "/api/smart-cart/zepto-account-proof",
            get(handlers::get_zepto_account_proof),
        )
        .route(
            "/api/smart-cart/zepto-order-status",
            get(handlers::get_zepto_order_status),
        )
        .route("/api/zepto/auth-url", get(handlers::zepto_auth_url))
        .route("/api/zepto/connect", post(handlers::zepto_connect_sandbox))
        .route("/api/zepto/callback", get(handlers::zepto_oauth_callback))
        .route("/callback", get(handlers::zepto_oauth_callback))
        .route("/mcp", post(mcp_server::handle_mcp_request))
        .route("/api/guidance/ask", post(handlers::guidance_ask))
        .route("/api/guidance/summary", get(handlers::guidance_summary))
        .route(
            "/api/money-guidance",
            get(handlers::get_money_guidance).post(handlers::money_guidance),
        )
        .route("/api/money-guidance/chat", post(handlers::money_guidance_chat))
        .layer(build_cors_layer())
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

fn origin_matches_rule(origin: &str, rule: &str) -> bool {
    let norm_origin = origin.trim().trim_end_matches('/').to_ascii_lowercase();
    let norm_rule = rule.trim().trim_end_matches('/').to_ascii_lowercase();
    if norm_rule.is_empty() {
        return false;
    }
    if norm_origin == norm_rule {
        return true;
    }
    if let Some(domain_pattern) = norm_rule
        .strip_prefix("https://*.")
        .or_else(|| norm_rule.strip_prefix("http://*."))
        .or_else(|| norm_rule.strip_prefix("*."))
    {
        if let Some(rest) = norm_origin
            .strip_prefix("https://")
            .or_else(|| norm_origin.strip_prefix("http://"))
        {
            let host = rest.split('/').next().unwrap_or("").split(':').next().unwrap_or("");
            return host == domain_pattern || host.ends_with(&format!(".{domain_pattern}"));
        }
    }
    false
}

fn is_allowed_cors_origin(origin: &str, extra_allowed: &[String]) -> bool {
    if extra_allowed
        .iter()
        .any(|rule| origin_matches_rule(origin, rule))
    {
        return true;
    }

    let normalized = origin.trim().trim_end_matches('/').to_ascii_lowercase();
    let Some(rest) = normalized
        .strip_prefix("https://")
        .or_else(|| normalized.strip_prefix("http://"))
    else {
        return false;
    };

    let host_port = rest.split('/').next().unwrap_or("");
    let host = if host_port.starts_with('[') {
        host_port
            .split(']')
            .next()
            .unwrap_or("")
            .trim_start_matches('[')
    } else {
        host_port.split(':').next().unwrap_or("")
    };

    host == "localhost"
        || host == "127.0.0.1"
        || host == "::1"
        || host == "vercel.app"
        || host.ends_with(".vercel.app")
}

fn build_cors_layer() -> CorsLayer {
    let extra_allowed: Vec<String> = std::env::var("ALLOWED_ORIGINS")
        .unwrap_or_default()
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    CorsLayer::new()
        .allow_origin(AllowOrigin::predicate(move |origin, _req| {
            origin
                .to_str()
                .map(|raw| is_allowed_cors_origin(raw, &extra_allowed))
                .unwrap_or(false)
        }))
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers(AllowHeaders::mirror_request())
        .allow_credentials(true)
}
