use std::{future::Future, pin::Pin, sync::Arc};

use axum::{
    body::Body,
    extract::State,
    http::{header, Request, StatusCode},
    routing::{get, post},
    Json, Router,
};
use grocery_auth_api::{
    build_router,
    db::DbPool,
    llm::{derive_ollama_urls, LlmHttpTransport},
    zepto_mcp::ReqwestMcpTransport,
    AppState,
};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tokio::sync::Mutex;
use tower::ServiceExt;

async fn setup_app_with_llm(
    llm_base_url: &str,
    llm_transport: Option<Arc<dyn LlmHttpTransport>>,
) -> Router {
    let db = DbPool::connect(Some("sqlite::memory:"))
        .await
        .expect("connect sqlite memory");
    db.migrate().await.expect("run migrations");

    let mut state = AppState::with_clients(
        db,
        false,
        "disabled".to_string(),
        llm_base_url.to_string(),
        None,
    );
    state.mcp_transport = Arc::new(ReqwestMcpTransport::new());
    if let Some(t) = llm_transport {
        state.llm_transport = t;
    }
    build_router(state)
}

async fn json_body(resp: axum::response::Response) -> Value {
    let bytes = resp
        .into_body()
        .collect()
        .await
        .expect("collect body")
        .to_bytes();
    serde_json::from_slice(&bytes).expect("parse json")
}

fn extract_session_cookie(resp: &axum::response::Response) -> String {
    resp.headers()
        .get(header::SET_COOKIE)
        .expect("missing Set-Cookie header")
        .to_str()
        .expect("valid header str")
        .split(';')
        .next()
        .expect("cookie key=val")
        .to_string()
}

async fn send_req(
    app: &Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
    cookie: Option<&str>,
) -> axum::response::Response {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(c) = cookie {
        builder = builder.header(header::COOKIE, c);
    }
    let body = if let Some(b) = body {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
        Body::from(b.to_string())
    } else {
        Body::empty()
    };
    app.clone()
        .oneshot(builder.body(body).unwrap())
        .await
        .unwrap()
}

async fn register_user(app: &Router, email: &str, income: f64, weekly_cap: f64) -> String {
    let resp = send_req(
        app,
        "POST",
        "/api/auth/register",
        Some(json!({
            "email": email,
            "password": "password1234",
            "name": "Guidance User",
            "city": "Bengaluru",
            "monthly_income": income,
            "weekly_grocery_cap": weekly_cap
        })),
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    extract_session_cookie(&resp)
}

struct MockOllamaTransport {
    router: Router,
}

impl LlmHttpTransport for MockOllamaTransport {
    fn get_json<'a>(
        &'a self,
        url: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(u16, String), String>> + Send + 'a>> {
        let path = url
            .split("://")
            .nth(1)
            .and_then(|rest| rest.find('/').map(|idx| &rest[idx..]))
            .unwrap_or("/")
            .to_string();
        Box::pin(async move {
            let resp = self
                .router
                .clone()
                .oneshot(
                    Request::builder()
                        .method("GET")
                        .uri(path)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = resp.status().as_u16();
            let bytes = resp.into_body().collect().await.unwrap().to_bytes();
            Ok((status, String::from_utf8_lossy(&bytes).to_string()))
        })
    }

    fn post_json<'a>(
        &'a self,
        url: &'a str,
        payload: &'a Value,
    ) -> Pin<Box<dyn Future<Output = Result<(u16, String), String>> + Send + 'a>> {
        let path = url
            .split("://")
            .nth(1)
            .and_then(|rest| rest.find('/').map(|idx| &rest[idx..]))
            .unwrap_or("/")
            .to_string();
        Box::pin(async move {
            let resp = self
                .router
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri(path)
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(payload.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = resp.status().as_u16();
            let bytes = resp.into_body().collect().await.unwrap().to_bytes();
            Ok((status, String::from_utf8_lossy(&bytes).to_string()))
        })
    }
}

#[tokio::test]
async fn guidance_rule_based_fallback_and_per_user_isolation() {
    let (tags_url, chat_url) = derive_ollama_urls("http://127.0.0.1:11434/v1");
    assert_eq!(tags_url, "http://127.0.0.1:11434/api/tags");
    assert_eq!(chat_url, "http://127.0.0.1:11434/v1/chat/completions");

    // Unreachable local Ollama -> falls back cleanly to rule-based suggestions
    let app = setup_app_with_llm("http://127.0.0.1:1/v1", None).await;

    // Unauthenticated -> 401
    assert_eq!(
        send_req(&app, "GET", "/api/guidance/summary", None, None)
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send_req(
            &app,
            "POST",
            "/api/guidance/ask",
            Some(json!({ "question": "How can I save?" })),
            None
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED
    );

    let cookie_a = register_user(&app, "guide_a@example.com", 90000.0, 1000.0).await;
    let cookie_b = register_user(&app, "guide_b@example.com", 50000.0, 5000.0).await;

    // Empty question -> 400
    assert_eq!(
        send_req(
            &app,
            "POST",
            "/api/guidance/ask",
            Some(json!({ "question": "   " })),
            Some(&cookie_a)
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );

    // User A sets dining monthly budget limit to 1000 and spends 2400 on Swiggy + 800 on groceries
    let _ = send_req(
        &app,
        "PUT",
        "/api/budget",
        Some(json!({
            "allocations": [
                { "category": "dining", "monthly_limit": 1000.0 },
                { "category": "groceries", "monthly_limit": 4000.0, "weekly_limit": 1000.0 }
            ]
        })),
        Some(&cookie_a),
    )
    .await;

    let today = chrono::Utc::now().format("%Y-%m-%d").to_string();
    let _ = send_req(
        &app,
        "POST",
        "/api/expenses",
        Some(json!({
            "merchant": "Swiggy",
            "amount": 2400.0,
            "occurred_at": today
        })),
        Some(&cookie_a),
    )
    .await;
    let _ = send_req(
        &app,
        "POST",
        "/api/expenses",
        Some(json!({
            "merchant": "BigBasket",
            "amount": 800.0,
            "occurred_at": today
        })),
        Some(&cookie_a),
    )
    .await;

    // User A builds a smart cart and performs a brand swap + removal
    let build_resp = send_req(
        &app,
        "POST",
        "/api/smart-cart/auto-build",
        Some(json!({
            "seed_skus": [
                {
                    "sku_key": "milk",
                    "item_name": "Amul Taaza Milk",
                    "brand": "Amul",
                    "preferred_qty": 2,
                    "cadence_days": 3,
                    "estimated_unit_price": 65.0
                },
                {
                    "sku_key": "olive_oil",
                    "item_name": "Imported Olive Oil",
                    "brand": "Figaro",
                    "preferred_qty": 1,
                    "cadence_days": 30,
                    "estimated_unit_price": 450.0
                },
                {
                    "sku_key": "snacks",
                    "item_name": "Kettle Chips",
                    "brand": "Kettle",
                    "preferred_qty": 1,
                    "cadence_days": 7,
                    "estimated_unit_price": 120.0
                }
            ]
        })),
        Some(&cookie_a),
    )
    .await;
    assert_eq!(build_resp.status(), StatusCode::CREATED);
    let cart_a = json_body(build_resp).await;
    let items_a = cart_a["items"].as_array().unwrap();
    let milk_id = items_a
        .iter()
        .find(|i| i["sku_key"] == "milk")
        .unwrap()["id"]
        .as_str()
        .unwrap();
    let snacks_id = items_a
        .iter()
        .find(|i| i["sku_key"] == "snacks")
        .unwrap()["id"]
        .as_str()
        .unwrap();

    // Brand swap milk from 65 -> 50 (saves 15/unit), remove snacks
    let _ = send_req(
        &app,
        "PATCH",
        &format!("/api/smart-cart/items/{milk_id}"),
        Some(json!({ "brand": "Nandini", "unit_price": 50.0 })),
        Some(&cookie_a),
    )
    .await;
    let _ = send_req(
        &app,
        "PATCH",
        &format!("/api/smart-cart/items/{snacks_id}"),
        Some(json!({ "remove": true })),
        Some(&cookie_a),
    )
    .await;

    // GET /api/guidance/summary for User A -> rule_based_fallback with real numbers & savings
    let summary_a = json_body(
        send_req(&app, "GET", "/api/guidance/summary", None, Some(&cookie_a)).await,
    )
    .await;
    assert_eq!(summary_a["source"], "rule_based_fallback");
    assert!(summary_a["model"].is_null());
    assert_eq!(summary_a["snapshot"]["monthly_income"], 90000.0);
    assert_eq!(summary_a["snapshot"]["spent_this_month"], 3200.0);
    assert_eq!(summary_a["snapshot"]["weekly_grocery_cap"], 1000.0);
    assert_eq!(summary_a["snapshot"]["spent_this_week_groceries"], 800.0);
    // Active cart has milk (2*50 = 100) + olive_oil (450) = 550; projected = 800 + 550 = 1350 > 1000
    assert_eq!(summary_a["snapshot"]["active_cart_subtotal"], 550.0);
    assert_eq!(summary_a["snapshot"]["projected_week_grocery_spend"], 1350.0);
    assert_eq!(summary_a["snapshot"]["weekly_budget_warning"], true);
    assert_eq!(summary_a["snapshot"]["past_cart_edit_count"], 2);
    assert_eq!(summary_a["snapshot"]["past_cart_removals"], 1);
    assert_eq!(summary_a["snapshot"]["past_cart_brand_swaps"], 1);
    assert!(summary_a["total_potential_monthly_savings"].as_f64().unwrap() > 0.0);
    assert!(!summary_a["suggestions"].as_array().unwrap().is_empty());

    // POST /api/guidance/ask referencing Zepto cart
    let ask_resp = send_req(
        &app,
        "POST",
        "/api/guidance/ask",
        Some(json!({ "question": "How do I bring my Zepto cart under my weekly cap?" })),
        Some(&cookie_a),
    )
    .await;
    assert_eq!(ask_resp.status(), StatusCode::OK);
    let ask_body = json_body(ask_resp).await;
    assert_eq!(ask_body["source"], "rule_based_fallback");
    assert!(ask_body["answer"]
        .as_str()
        .unwrap()
        .contains("projected weekly grocery spend is ₹1350.00"));

    // User B summary is completely isolated from User A
    let summary_b = json_body(
        send_req(&app, "GET", "/api/guidance/summary", None, Some(&cookie_b)).await,
    )
    .await;
    assert_eq!(summary_b["snapshot"]["monthly_income"], 50000.0);
    assert_eq!(summary_b["snapshot"]["spent_this_month"], 0.0);
    assert_eq!(summary_b["snapshot"]["past_cart_edit_count"], 0);
    assert!(summary_b["snapshot"]["active_cart_id"].is_null());
}

#[tokio::test]
async fn guidance_auto_detects_ollama_model_and_grounds_context() {
    let captured_req: Arc<Mutex<Option<Value>>> = Arc::new(Mutex::new(None));
    let captured_clone = Arc::clone(&captured_req);

    let mock_ollama = Router::new()
        .route(
            "/api/tags",
            get(|| async {
                Json(json!({
                    "models": [
                        { "name": "nomic-embed-text:latest", "model": "nomic-embed-text:latest" },
                        { "name": "llama3.2:latest", "model": "llama3.2:latest" }
                    ]
                }))
            }),
        )
        .route(
            "/v1/chat/completions",
            post(
                |State(store): State<Arc<Mutex<Option<Value>>>>, Json(body): Json<Value>| async move {
                    *store.lock().await = Some(body);
                    Json(json!({
                        "id": "chatcmpl-1",
                        "model": "llama3.2:latest",
                        "choices": [{
                            "index": 0,
                            "message": {
                                "role": "assistant",
                                "content": json!({
                                    "headline": "Trim Swiggy and defer olive oil to save ₹1,650/mo",
                                    "answer": "Based on your ₹75,000 income, ₹1,200 Swiggy spend, and ₹450 olive oil in your active Zepto cart, defer olive oil until next week.",
                                    "suggestions": [{
                                        "title": "Defer Olive Oil in active Zepto cart",
                                        "category": "groceries",
                                        "estimated_monthly_savings": 450.0,
                                        "action": "Remove Imported Olive Oil from this week's cart to stay below your ₹1,500 weekly cap."
                                    }]
                                }).to_string()
                            }
                        }]
                    }))
                },
            ),
        )
        .with_state(captured_clone);

    let app = setup_app_with_llm(
        "http://127.0.0.1:11434/v1",
        Some(Arc::new(MockOllamaTransport {
            router: mock_ollama,
        })),
    )
    .await;

    let cookie = register_user(&app, "ollama_user@example.com", 75000.0, 1500.0).await;

    let today = chrono::Utc::now().format("%Y-%m-%d").to_string();
    let _ = send_req(
        &app,
        "POST",
        "/api/expenses",
        Some(json!({
            "merchant": "Swiggy",
            "amount": 1200.0,
            "occurred_at": today
        })),
        Some(&cookie),
    )
    .await;

    let _ = send_req(
        &app,
        "POST",
        "/api/smart-cart/auto-build",
        Some(json!({
            "seed_skus": [{
                "sku_key": "olive_oil",
                "item_name": "Imported Olive Oil",
                "brand": "Figaro",
                "preferred_qty": 1,
                "cadence_days": 30,
                "estimated_unit_price": 450.0
            }]
        })),
        Some(&cookie),
    )
    .await;

    let ask_resp = send_req(
        &app,
        "POST",
        "/api/guidance/ask",
        Some(json!({ "question": "Where can I cut grocery and food spend?" })),
        Some(&cookie),
    )
    .await;
    assert_eq!(ask_resp.status(), StatusCode::OK);
    let body = json_body(ask_resp).await;
    assert_eq!(body["source"], "ollama");
    assert_eq!(body["model"], "llama3.2:latest");
    assert_eq!(
        body["headline"],
        "Trim Swiggy and defer olive oil to save ₹1,650/mo"
    );
    assert_eq!(body["total_potential_monthly_savings"], 450.0);

    // Verify the request sent to Ollama auto-selected non-embedding model and included real user context
    let sent = captured_req.lock().await.clone().expect("ollama called");
    assert_eq!(sent["model"], "llama3.2:latest");
    let user_msg = sent["messages"][1]["content"].as_str().unwrap();
    assert!(user_msg.contains("75000.0"));
    assert!(user_msg.contains("Swiggy"));
    assert!(user_msg.contains("Imported Olive Oil"));
}
