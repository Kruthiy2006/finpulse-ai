use std::{future::Future, pin::Pin, sync::Arc};

use axum::{
    body::Body,
    extract::State,
    http::{header, Request, StatusCode},
    routing::post,
    Json, Router,
};
use grocery_auth_api::{
    build_router,
    db::DbPool,
    zepto_mcp::{McpHttpResponse, McpHttpTransport},
    AppState,
};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

async fn setup_app_with_mcp(zepto_mcp_url: &str) -> Router {
    let db = DbPool::connect(Some("sqlite::memory:"))
        .await
        .expect("connect sqlite memory");
    db.migrate().await.expect("run migrations");
    build_router(AppState::with_zepto_mcp_url(
        db,
        false,
        zepto_mcp_url.to_string(),
    ))
}

struct MockAxumMcpTransport(Router);

fn url_path(url: &str) -> String {
    url.split("://")
        .nth(1)
        .and_then(|rest| rest.find('/').map(|idx| rest[idx..].to_string()))
        .unwrap_or_else(|| "/mcp".to_string())
}

impl McpHttpTransport for MockAxumMcpTransport {
    fn get_json<'a>(
        &'a self,
        url: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<McpHttpResponse, String>> + Send + 'a>> {
        let path = url_path(url);
        Box::pin(async move {
            let resp = self
                .0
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
            let content_type = resp
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_ascii_lowercase();
            let bytes = resp.into_body().collect().await.unwrap().to_bytes();
            Ok(McpHttpResponse {
                status,
                session_id: None,
                content_type,
                body: String::from_utf8(bytes.to_vec()).unwrap(),
            })
        })
    }

    fn post_json<'a>(
        &'a self,
        url: &'a str,
        session_id: Option<&'a str>,
        bearer_token: Option<&'a str>,
        payload: &'a Value,
    ) -> Pin<Box<dyn Future<Output = Result<McpHttpResponse, String>> + Send + 'a>> {
        let path = url_path(url);
        Box::pin(async move {
            let mut builder = Request::builder()
                .method("POST")
                .uri(path)
                .header(header::CONTENT_TYPE, "application/json");
            if let Some(sid) = session_id {
                builder = builder.header("Mcp-Session-Id", sid);
            }
            if let Some(tok) = bearer_token {
                builder = builder.header(header::AUTHORIZATION, format!("Bearer {tok}"));
            }
            let resp = self
                .0
                .clone()
                .oneshot(builder.body(Body::from(payload.to_string())).unwrap())
                .await
                .unwrap();

            let status = resp.status().as_u16();
            let sid = resp
                .headers()
                .get("mcp-session-id")
                .and_then(|v| v.to_str().ok())
                .map(str::to_string);
            let content_type = resp
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_ascii_lowercase();
            let bytes = resp.into_body().collect().await.unwrap().to_bytes();
            let body = String::from_utf8(bytes.to_vec()).unwrap();

            Ok(McpHttpResponse {
                status,
                session_id: sid,
                content_type,
                body,
            })
        })
    }

    fn post_form<'a>(
        &'a self,
        url: &'a str,
        form: &'a [(&'a str, &'a str)],
    ) -> Pin<Box<dyn Future<Output = Result<McpHttpResponse, String>> + Send + 'a>> {
        let path = url_path(url);
        let encoded: String = form
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("&");
        Box::pin(async move {
            let resp = self
                .0
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri(path)
                        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                        .body(Body::from(encoded))
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = resp.status().as_u16();
            let content_type = resp
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_ascii_lowercase();
            let bytes = resp.into_body().collect().await.unwrap().to_bytes();
            Ok(McpHttpResponse {
                status,
                session_id: None,
                content_type,
                body: String::from_utf8(bytes.to_vec()).unwrap(),
            })
        })
    }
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

async fn register_user(app: &Router, email: &str, weekly_grocery_cap: f64) -> String {
    let resp = send_req(
        app,
        "POST",
        "/api/auth/register",
        Some(json!({
            "email": email,
            "password": "password1234",
            "name": "Smart Cart User",
            "city": "Bengaluru",
            "monthly_income": 100000.0,
            "weekly_grocery_cap": weekly_grocery_cap
        })),
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    extract_session_cookie(&resp)
}

#[tokio::test]
async fn smart_cart_auth_isolation_and_fallback_auto_build() {
    // Point to an unreachable local URL (or offline) to verify local fallback behavior
    let app = setup_app_with_mcp("http://127.0.0.1:1/mcp").await;

    // Unauthenticated endpoints -> 401
    assert_eq!(
        send_req(&app, "GET", "/api/smart-cart", None, None)
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send_req(&app, "POST", "/api/smart-cart/auto-build", None, None)
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send_req(
            &app,
            "PATCH",
            "/api/smart-cart/items/nonexistent",
            Some(json!({ "quantity": 2 })),
            None
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send_req(&app, "POST", "/api/smart-cart/approve", None, None)
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );

    let cookie_a = register_user(&app, "cart_a@example.com", 3000.0).await;
    let cookie_b = register_user(&app, "cart_b@example.com", 3000.0).await;

    // Auto-build for User A with empty body -> seeds staples & falls back locally
    let build_resp = send_req(&app, "POST", "/api/smart-cart/auto-build", None, Some(&cookie_a)).await;
    assert_eq!(build_resp.status(), StatusCode::CREATED);
    let cart_a = json_body(build_resp).await;
    assert_eq!(cart_a["status"], "draft");
    assert_eq!(cart_a["source"], "local_fallback");
    assert_eq!(cart_a["budget_warning"], false);
    let items = cart_a["items"].as_array().unwrap();
    assert_eq!(items.len(), 8);
    assert!(cart_a["subtotal"].as_f64().unwrap() > 0.0);

    // GET /api/smart-cart returns User A's cart
    let get_a = send_req(&app, "GET", "/api/smart-cart", None, Some(&cookie_a)).await;
    assert_eq!(get_a.status(), StatusCode::OK);
    assert_eq!(json_body(get_a).await["id"], cart_a["id"]);

    // User B cannot see User A's cart or patch User A's item
    let get_b = send_req(&app, "GET", "/api/smart-cart", None, Some(&cookie_b)).await;
    assert_eq!(get_b.status(), StatusCode::NOT_FOUND);

    let first_item_id = items[0]["id"].as_str().unwrap();
    let hijack_patch = send_req(
        &app,
        "PATCH",
        &format!("/api/smart-cart/items/{first_item_id}"),
        Some(json!({ "quantity": 10 })),
        Some(&cookie_b),
    )
    .await;
    assert_eq!(hijack_patch.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn smart_cart_weekly_budget_warning_modifications_learning_and_approve() {
    let app = setup_app_with_mcp("disabled").await;
    let cookie = register_user(&app, "learner@example.com", 500.0).await;

    // Seed specific SKUs so calculations are deterministic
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
                    "unit": "1 L",
                    "preferred_qty": 2,
                    "cadence_days": 3,
                    "estimated_unit_price": 60.0
                },
                {
                    "sku_key": "coffee",
                    "item_name": "Filter Coffee Powder",
                    "brand": "Bru",
                    "unit": "200 g",
                    "preferred_qty": 1,
                    "cadence_days": 14,
                    "estimated_unit_price": 220.0
                }
            ]
        })),
        Some(&cookie),
    )
    .await;
    assert_eq!(build_resp.status(), StatusCode::CREATED);
    let cart = json_body(build_resp).await;
    // milk (2 * 60 = 120) + coffee (1 * 220 = 220) = 340 <= 500 cap
    assert_eq!(cart["subtotal"], 340.0);
    assert_eq!(cart["budget_warning"], false);

    // Log a current-week grocery expense of 250 -> projected becomes 250 + 340 = 590 > 500
    let today = chrono::Utc::now().format("%Y-%m-%d").to_string();
    let exp_resp = send_req(
        &app,
        "POST",
        "/api/expenses",
        Some(json!({
            "merchant": "BigBasket",
            "amount": 250.0,
            "occurred_at": today
        })),
        Some(&cookie),
    )
    .await;
    assert_eq!(exp_resp.status(), StatusCode::CREATED);

    let warn_cart = json_body(send_req(&app, "GET", "/api/smart-cart", None, Some(&cookie)).await).await;
    assert_eq!(warn_cart["spent_this_week"], 250.0);
    assert_eq!(warn_cart["projected_week_spend"], 590.0);
    assert_eq!(warn_cart["budget_warning"], true);
    assert!(warn_cart["warning_message"]
        .as_str()
        .unwrap()
        .contains("exceeds weekly cap"));

    // Find item IDs (ordered by sku_key ASC: coffee, milk)
    let items = warn_cart["items"].as_array().unwrap();
    let coffee_id = items
        .iter()
        .find(|i| i["sku_key"] == "coffee")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let milk_id = items
        .iter()
        .find(|i| i["sku_key"] == "milk")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();

    // 1. Remove coffee -> projected drops to 250 + 120 = 370 <= 500 -> warning clears!
    let remove_resp = send_req(
        &app,
        "PATCH",
        &format!("/api/smart-cart/items/{coffee_id}"),
        Some(json!({ "remove": true, "note": "Still have stock at home" })),
        Some(&cookie),
    )
    .await;
    assert_eq!(remove_resp.status(), StatusCode::OK);
    let remove_body = json_body(remove_resp).await;
    assert_eq!(remove_body["item"]["is_removed"], true);
    assert_eq!(remove_body["cart"]["subtotal"], 120.0);
    assert_eq!(remove_body["cart"]["budget_warning"], false);
    assert_eq!(remove_body["cart"]["items"].as_array().unwrap().len(), 1);
    assert_eq!(
        remove_body["cart"]["recent_modifications"][0]["action"],
        "remove"
    );

    // 2. Swap brand & quantity on milk (qty 3, Nandini @ 50.0 -> 150.0)
    let swap_resp = send_req(
        &app,
        "PATCH",
        &format!("/api/smart-cart/items/{milk_id}"),
        Some(json!({
            "quantity": 3,
            "brand": "Nandini",
            "item_name": "Nandini GoodLife Milk",
            "unit_price": 50.0,
            "note": "Prefer Nandini"
        })),
        Some(&cookie),
    )
    .await;
    assert_eq!(swap_resp.status(), StatusCode::OK);
    let swap_body = json_body(swap_resp).await;
    assert_eq!(swap_body["item"]["brand"], "Nandini");
    assert_eq!(swap_body["item"]["quantity"], 3);
    assert_eq!(swap_body["item"]["line_total"], 150.0);
    assert_eq!(swap_body["cart"]["subtotal"], 150.0);

    let actions: Vec<&str> = swap_body["cart"]["recent_modifications"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["action"].as_str().unwrap())
        .collect();
    assert!(actions.contains(&"qty_change"));
    assert!(actions.contains(&"brand_swap"));
    assert!(actions.contains(&"remove"));

    // Verify cadence profile learned the brand swap, qty, and coffee push-out
    let profiles = swap_body["cart"]["cadence_profiles"].as_array().unwrap();
    let milk_prof = profiles.iter().find(|p| p["sku_key"] == "milk").unwrap();
    assert_eq!(milk_prof["brand"], "Nandini");
    assert_eq!(milk_prof["preferred_qty"], 3);
    assert_eq!(milk_prof["estimated_unit_price"], 50.0);

    let coffee_prof = profiles.iter().find(|p| p["sku_key"] == "coffee").unwrap();
    assert_eq!(coffee_prof["cadence_days"], 17); // 14 + 3 learned push-out

    // 3. Approve cart -> logs order to transactions & advances next_due_at
    let approve_resp =
        send_req(&app, "POST", "/api/smart-cart/approve", None, Some(&cookie)).await;
    assert_eq!(approve_resp.status(), StatusCode::OK);
    let approve_body = json_body(approve_resp).await;
    assert_eq!(approve_body["cart"]["status"], "approved");
    assert_eq!(approve_body["transaction"]["amount"], 150.0);
    assert_eq!(approve_body["transaction"]["category"], "groceries");
    assert_eq!(approve_body["transaction"]["source"], "smart_cart");
    assert_eq!(
        approve_body["cart"]["transaction_id"],
        approve_body["transaction"]["id"]
    );

    // Appears in GET /api/expenses
    let expenses_body =
        json_body(send_req(&app, "GET", "/api/expenses", None, Some(&cookie)).await).await;
    assert_eq!(expenses_body["count"], 2);
    assert_eq!(expenses_body["total_amount"], 400.0); // 250 + 150

    // Re-approving approved cart -> 409 Conflict; patching remains editable (Always-Editable Cart)
    let reapprove =
        send_req(&app, "POST", "/api/smart-cart/approve", None, Some(&cookie)).await;
    assert_eq!(reapprove.status(), StatusCode::CONFLICT);
    let patch_approved = send_req(
        &app,
        "PATCH",
        &format!("/api/smart-cart/items/{milk_id}"),
        Some(json!({ "quantity": 3 })),
        Some(&cookie),
    )
    .await;
    assert_eq!(patch_approved.status(), StatusCode::OK);

    // 4. Rebuilding with lookahead shows learned preferences (Nandini qty 3, price 50)
    let rebuild_now = send_req(
        &app,
        "POST",
        "/api/smart-cart/auto-build",
        Some(json!({ "include_upcoming_days": 0 })),
        Some(&cookie),
    )
    .await;
    assert_eq!(rebuild_now.status(), StatusCode::CREATED);
    assert_eq!(
        json_body(rebuild_now).await["items"]
            .as_array()
            .unwrap()
            .len(),
        0
    );

    let rebuild_future = send_req(
        &app,
        "POST",
        "/api/smart-cart/auto-build",
        Some(json!({ "include_upcoming_days": 5 })),
        Some(&cookie),
    )
    .await;
    assert_eq!(rebuild_future.status(), StatusCode::CREATED);
    let future_cart = json_body(rebuild_future).await;
    let future_items = future_cart["items"].as_array().unwrap();
    // Only milk (3-day cadence) is due within 5 days; coffee (pushed to +17 days) is excluded!
    assert_eq!(future_items.len(), 1);
    assert_eq!(future_items[0]["sku_key"], "milk");
    assert_eq!(future_items[0]["brand"], "Nandini");
    assert_eq!(future_items[0]["quantity"], 3);
    assert_eq!(future_items[0]["unit_price"], 50.0);
}

async fn mock_zepto_mcp_handler(
    State(_): State<()>,
    Json(req): Json<Value>,
) -> Json<Value> {
    let id = req.get("id").cloned().unwrap_or(json!(1));
    let method = req.get("method").and_then(Value::as_str).unwrap_or("");

    match method {
        "initialize" => Json(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "protocolVersion": "2024-11-05",
                "serverInfo": { "name": "mock-zepto-mcp", "version": "1.0.0" }
            }
        })),
        "tools/list" => Json(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "tools": [{ "name": "search_products" }]
            }
        })),
        "tools/call" => {
            let sku_key = req["params"]["arguments"]["sku_key"]
                .as_str()
                .unwrap_or("unknown");
            Json(json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "content": [{
                        "type": "text",
                        "text": json!({
                            "products": [{
                                "id": format!("zpt-{sku_key}-001"),
                                "name": format!("Zepto Live {sku_key}"),
                                "brand": "Amul",
                                "unit": "1 L",
                                "price": 58.5
                            }]
                        }).to_string()
                    }]
                }
            }))
        }
        _ => Json(json!({ "jsonrpc": "2.0", "id": id, "result": {} })),
    }
}

#[tokio::test]
async fn smart_cart_uses_zepto_mcp_when_reachable() {
    let mcp_app = Router::new().route("/mcp", post(mock_zepto_mcp_handler)).with_state(());
    let db = DbPool::connect(Some("sqlite::memory:"))
        .await
        .expect("connect sqlite memory");
    db.migrate().await.expect("run migrations");
    let mut state = AppState::with_zepto_mcp_url(
        db,
        false,
        "http://mock.zepto.local/mcp".to_string(),
    );
    state.mcp_transport = Arc::new(MockAxumMcpTransport(mcp_app));
    let app = build_router(state);
    let cookie = register_user(&app, "mcp_user@example.com", 2000.0).await;

    let build_resp = send_req(
        &app,
        "POST",
        "/api/smart-cart/auto-build",
        Some(json!({
            "seed_skus": [{
                "sku_key": "milk",
                "item_name": "Milk",
                "brand": "Amul",
                "preferred_qty": 2,
                "cadence_days": 3,
                "estimated_unit_price": 50.0
            }]
        })),
        Some(&cookie),
    )
    .await;
    assert_eq!(build_resp.status(), StatusCode::CREATED);
    let cart = json_body(build_resp).await;
    assert_eq!(cart["source"], "zepto_mcp");
    let item = &cart["items"][0];
    assert_eq!(item["source"], "zepto_mcp");
    assert_eq!(item["zepto_sku_id"], "zpt-milk-001");
    assert_eq!(item["item_name"], "Zepto Live milk");
    assert_eq!(item["unit_price"], 58.5);
    assert_eq!(cart["subtotal"], 117.0);
}

#[tokio::test]
async fn smart_cart_add_item_updates_cadence_and_zepto_oauth_sync() {
    use axum::{http::HeaderMap, response::IntoResponse, routing::get};
    use tokio::sync::Mutex;

    #[derive(Clone)]
    struct MockZeptoState {
        methods_seen: Arc<Mutex<Vec<String>>>,
        tool_calls_order: Arc<Mutex<Vec<String>>>,
        session_ids_seen: Arc<Mutex<Vec<String>>>,
        search_queries: Arc<Mutex<Vec<String>>>,
        pushed_items: Arc<Mutex<Vec<Value>>>,
        auth_headers: Arc<Mutex<Vec<String>>>,
    }

    let mock_state = MockZeptoState {
        methods_seen: Arc::new(Mutex::new(Vec::new())),
        tool_calls_order: Arc::new(Mutex::new(Vec::new())),
        session_ids_seen: Arc::new(Mutex::new(Vec::new())),
        search_queries: Arc::new(Mutex::new(Vec::new())),
        pushed_items: Arc::new(Mutex::new(Vec::new())),
        auth_headers: Arc::new(Mutex::new(Vec::new())),
    };

    let mock_zepto_router = Router::new()
        .route(
            "/.well-known/oauth-protected-resource",
            get(|| async {
                Json(json!({
                    "authorization_servers": ["http://mock.zepto.local"],
                    "scopes_supported": ["cart:write", "catalog:read"]
                }))
            }),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(|| async {
                Json(json!({
                    "authorization_endpoint": "http://mock.zepto.local/authorize",
                    "token_endpoint": "http://mock.zepto.local/token",
                    "registration_endpoint": "http://mock.zepto.local/register"
                }))
            }),
        )
        .route(
            "/register",
            post(|| async { Json(json!({ "client_id": "zepto-dyn-client" })) }),
        )
        .route(
            "/token",
            post(|body: String| async move {
                assert!(body.contains("code=zepto-auth-code-123"));
                assert!(body.contains("code_verifier="));
                Json(json!({
                    "access_token": "zpt-oauth-token-xyz",
                    "refresh_token": "zpt-refresh-xyz",
                    "token_type": "Bearer",
                    "expires_in": 3600
                }))
            }),
        )
        .route(
            "/mcp",
            post(
                |State(st): State<MockZeptoState>, headers: HeaderMap, Json(req): Json<Value>| async move {
                    if let Some(auth) = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()) {
                        st.auth_headers.lock().await.push(auth.to_string());
                    }
                    if let Some(sid) = headers.get("mcp-session-id").and_then(|v| v.to_str().ok()) {
                        st.session_ids_seen.lock().await.push(sid.to_string());
                    }
                    let id = req.get("id").cloned().unwrap_or(json!(1));
                    let method = req.get("method").and_then(Value::as_str).unwrap_or("").to_string();
                    st.methods_seen.lock().await.push(method.clone());

                    match method.as_str() {
                        "initialize" => (
                            [("Mcp-Session-Id", "sess-zepto-001")],
                            Json(json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": { "protocolVersion": "2024-11-05" }
                            })),
                        )
                            .into_response(),
                        "notifications/initialized" => StatusCode::ACCEPTED.into_response(),
                        "tools/list" => Json(json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "tools": [
                                    {
                                        "name": "list_saved_addresses",
                                        "inputSchema": { "type": "object", "properties": {} }
                                    },
                                    {
                                        "name": "select_saved_address",
                                        "inputSchema": {
                                            "type": "object",
                                            "properties": { "address_id": { "type": "string" } },
                                            "required": ["address_id"]
                                        }
                                    },
                                    {
                                        "name": "search_products",
                                        "inputSchema": {
                                            "type": "object",
                                            "properties": {
                                                "query": { "type": "string" },
                                                "store_id": { "type": "string" }
                                            },
                                            "required": ["query"]
                                        }
                                    },
                                    {
                                        "name": "update_cart",
                                        "inputSchema": {
                                            "type": "object",
                                            "properties": {
                                                "product_id": { "type": "string" },
                                                "variant_id": { "type": "string" },
                                                "quantity": { "type": "integer" },
                                                "store_id": { "type": "string" }
                                            },
                                            "required": ["product_id", "variant_id", "quantity"]
                                        }
                                    },
                                    {
                                        "name": "view_cart",
                                        "inputSchema": {
                                            "type": "object",
                                            "properties": { "store_id": { "type": "string" } }
                                        }
                                    },
                                    {
                                        "name": "place_cod_order",
                                        "inputSchema": { "type": "object", "properties": {} }
                                    },
                                    {
                                        "name": "create_online_payment_order",
                                        "inputSchema": {
                                            "type": "object",
                                            "properties": { "store_id": { "type": "string" } }
                                        }
                                    }
                                ]
                            }
                        }))
                        .into_response(),
                        "tools/call" => {
                            let tool = req["params"]["name"].as_str().unwrap_or("").to_string();
                            st.tool_calls_order.lock().await.push(tool.clone());
                            if tool == "list_saved_addresses" {
                                Json(json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "result": {
                                        "addresses": [
                                            { "address_id": "addr-blr-1", "store_id": "dark-store-42", "label": "Home" },
                                            { "address_id": "addr-blr-2", "store_id": "dark-store-99", "label": "Work" }
                                        ]
                                    }
                                }))
                                .into_response()
                            } else if tool == "select_saved_address" {
                                assert_eq!(req["params"]["arguments"]["address_id"], "addr-blr-1");
                                Json(json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "result": { "selected": true, "store_id": "dark-store-42" }
                                }))
                                .into_response()
                            } else if tool == "search_products" {
                                assert_eq!(req["params"]["arguments"]["store_id"], "dark-store-42");
                                let q = req["params"]["arguments"]["query"]
                                    .as_str()
                                    .unwrap_or("")
                                    .to_string();
                                st.search_queries.lock().await.push(q.clone());
                                let products = if q.contains("Paneer") {
                                    json!([{
                                        "product_id": "prod-paneer-1",
                                        "variant_id": "var-paneer-200g",
                                        "name": "Milky Mist Organic Paneer 200g",
                                        "brand": "Milky Mist",
                                        "price": 120.0
                                    }])
                                } else if q.contains("Coffee") {
                                    json!([{
                                        "product_id": "prod-coffee-1",
                                        "variant_id": "var-coffee-250ml",
                                        "name": "Blue Tokai Cold Brew Coffee",
                                        "brand": "Blue Tokai",
                                        "price": 180.0
                                    }])
                                } else {
                                    json!([])
                                };
                                Json(json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "result": {
                                        "content": [{
                                            "type": "text",
                                            "text": json!({ "products": products }).to_string()
                                        }]
                                    }
                                }))
                                .into_response()
                            } else if tool == "update_cart" {
                                st.pushed_items.lock().await.push(req["params"]["arguments"].clone());
                                Json(json!({ "jsonrpc": "2.0", "id": id, "result": { "ok": true } }))
                                    .into_response()
                            } else if tool == "view_cart" {
                                Json(json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "result": {
                                        "items": [
                                            { "product_id": "prod-paneer-1", "quantity": 2 },
                                            { "product_id": "prod-coffee-1", "quantity": 1 }
                                        ]
                                    }
                                }))
                                .into_response()
                            } else if tool == "create_online_payment_order" {
                                assert_eq!(req["params"]["arguments"]["store_id"], "dark-store-42");
                                Json(json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "result": {
                                        "payment_url": "https://www.zeptonow.com/pay/order-999"
                                    }
                                }))
                                .into_response()
                            } else if tool == "place_cod_order" {
                                panic!("COD tool must never be called!");
                            } else {
                                Json(json!({ "jsonrpc": "2.0", "id": id, "result": {} }))
                                    .into_response()
                            }
                        }
                        _ => Json(json!({ "jsonrpc": "2.0", "id": id, "result": {} })).into_response(),
                    }
                },
            ),
        )
        .with_state(mock_state.clone());

    let db = DbPool::connect(Some("sqlite::memory:"))
        .await
        .expect("connect sqlite memory");
    db.migrate().await.expect("run migrations");
    let mut app_state = AppState::with_zepto_mcp_url(
        db,
        false,
        "http://mock.zepto.local/mcp".to_string(),
    );
    app_state.mcp_transport = Arc::new(MockAxumMcpTransport(mock_zepto_router));
    let app = build_router(app_state);

    // Unauthenticated POST /api/smart-cart/items -> 401
    assert_eq!(
        send_req(
            &app,
            "POST",
            "/api/smart-cart/items",
            Some(json!({ "item_name": "Paneer" })),
            None
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED
    );

    let cookie_a = register_user(&app, "sync_a@example.com", 200.0).await;
    let cookie_b = register_user(&app, "sync_b@example.com", 2000.0).await;

    // 1. Add Item directly to smart cart (creates draft cart & updates sku_cadence_profiles)
    let add_resp = send_req(
        &app,
        "POST",
        "/api/smart-cart/items",
        Some(json!({
            "item_name": "Organic Paneer",
            "brand": "Milky Mist",
            "quantity": 2,
            "unit_price": 120.0,
            "cadence_days": 5
        })),
        Some(&cookie_a),
    )
    .await;
    assert_eq!(add_resp.status(), StatusCode::CREATED);
    let add_body = json_body(add_resp).await;
    assert_eq!(add_body["item"]["sku_key"], "organic_paneer");
    assert_eq!(add_body["item"]["quantity"], 2);
    assert_eq!(add_body["cart"]["subtotal"], 240.0);
    assert_eq!(add_body["cart"]["budget_warning"], true); // 240 > 200 cap
    assert_eq!(add_body["cart"]["recent_modifications"][0]["action"], "add");
    assert_eq!(add_body["cart"]["cadence_profiles"][0]["sku_key"], "organic_paneer");
    assert_eq!(add_body["cart"]["cadence_profiles"][0]["cadence_days"], 5);

    // Adding another item
    let add2 = send_req(
        &app,
        "POST",
        "/api/smart-cart/items",
        Some(json!({
            "item_name": "Cold Brew Coffee",
            "brand": "Blue Tokai",
            "quantity": 1,
            "unit_price": 180.0,
            "cadence_days": 7
        })),
        Some(&cookie_a),
    )
    .await;
    assert_eq!(add2.status(), StatusCode::CREATED);
    assert_eq!(json_body(add2).await["cart"]["subtotal"], 420.0);

    // 2. Sync to Zepto before OAuth login -> 401 with auth_required & auth_url
    let sync_unlinked = send_req(
        &app,
        "POST",
        "/api/smart-cart/sync-to-zepto",
        Some(json!({})),
        Some(&cookie_a),
    )
    .await;
    assert_eq!(sync_unlinked.status(), StatusCode::UNAUTHORIZED);
    let unlinked_body = json_body(sync_unlinked).await;
    assert_eq!(unlinked_body["auth_required"], true);
    let auth_url = unlinked_body["auth_url"].as_str().unwrap();
    assert!(auth_url.starts_with("http://mock.zepto.local/authorize?"));
    assert!(auth_url.contains("code_challenge_method=S256"));
    assert!(auth_url.contains("client_id=zepto-dyn-client"));

    // 3. Explicit GET /api/zepto/auth-url -> complete OAuth via /api/zepto/callback
    let auth_url_resp = send_req(&app, "GET", "/api/zepto/auth-url", None, Some(&cookie_a)).await;
    assert_eq!(auth_url_resp.status(), StatusCode::OK);
    let auth_url_json = json_body(auth_url_resp).await;
    assert_eq!(auth_url_json["connected"], false);
    let oauth_state = auth_url_json["state"].as_str().unwrap();

    let cb_resp = send_req(
        &app,
        "GET",
        &format!("/api/zepto/callback?code=zepto-auth-code-123&state={oauth_state}"),
        None,
        Some(&cookie_a),
    )
    .await;
    assert_eq!(cb_resp.status(), StatusCode::OK);
    assert_eq!(json_body(cb_resp).await["connected"], true);

    // User B still does NOT have User A's Zepto OAuth token
    let b_auth = json_body(send_req(&app, "GET", "/api/zepto/auth-url", None, Some(&cookie_b)).await).await;
    assert_eq!(b_auth["connected"], false);

    // 4. Sync to Zepto performs initialize -> notifications/initialized -> tools/list -> search -> add_to_cart
    let sync_ok = send_req(
        &app,
        "POST",
        "/api/smart-cart/sync-to-zepto",
        Some(json!({})),
        Some(&cookie_a),
    )
    .await;
    assert_eq!(sync_ok.status(), StatusCode::OK);
    let sync_body = json_body(sync_ok).await;
    assert_eq!(sync_body["synced"], true);
    assert_eq!(sync_body["sync_mode"], "zepto_mcp");
    assert_eq!(sync_body["pushed_items"], 2);
    assert_eq!(sync_body["verified_cart_count"], 2);
    assert_eq!(sync_body["synced_items"].as_array().unwrap().len(), 2);
    assert_eq!(sync_body["failed_items"].as_array().unwrap().len(), 0);
    assert_eq!(sync_body["synced_items"][0]["zepto_product_id"], "prod-paneer-1");
    assert_eq!(sync_body["synced_items"][0]["zepto_variant_id"], "var-paneer-200g");
    assert_eq!(sync_body["cart"]["status"], "approved");
    assert_eq!(sync_body["transaction"]["source"], "zepto_sync");
    assert_eq!(sync_body["transaction"]["amount"], 420.0);

    let methods = mock_state.methods_seen.lock().await.clone();
    assert_eq!(methods[0], "initialize");
    assert_eq!(methods[1], "notifications/initialized");
    assert_eq!(methods[2], "tools/list");

    let calls = mock_state.tool_calls_order.lock().await.clone();
    assert_eq!(
        calls,
        vec![
            "list_saved_addresses",
            "select_saved_address",
            "search_products",
            "search_products",
            "update_cart",
            "update_cart",
            "view_cart",
        ]
    );

    let sids = mock_state.session_ids_seen.lock().await.clone();
    assert!(sids.len() >= 5 && sids.iter().all(|s| s == "sess-zepto-001"));

    let searches = mock_state.search_queries.lock().await.clone();
    assert_eq!(searches.len(), 2);
    assert!(searches[0].contains("Organic Paneer") && searches[0].contains("Milky Mist"));
    assert!(searches[1].contains("Cold Brew Coffee") && searches[1].contains("Blue Tokai"));

    let pushed = mock_state.pushed_items.lock().await.clone();
    assert_eq!(pushed.len(), 2);
    assert_eq!(pushed[0]["product_id"], "prod-paneer-1");
    assert_eq!(pushed[0]["variant_id"], "var-paneer-200g");
    assert_eq!(pushed[0]["quantity"], 2);
    assert_eq!(pushed[0]["store_id"], "dark-store-42");
    assert_eq!(pushed[1]["product_id"], "prod-coffee-1");
    assert_eq!(pushed[1]["variant_id"], "var-coffee-250ml");
    assert_eq!(pushed[1]["quantity"], 1);
    assert_eq!(pushed[1]["store_id"], "dark-store-42");

    let auths = mock_state.auth_headers.lock().await;
    assert!(auths.iter().all(|h| h == "Bearer zpt-oauth-token-xyz"));
    drop(auths);

    // 4b. Explicit checkout link call invokes create_online_payment_order
    let checkout_resp = send_req(
        &app,
        "POST",
        "/api/smart-cart/zepto-checkout-link",
        Some(json!({ "confirm_order": true })),
        Some(&cookie_a),
    )
    .await;
    assert_eq!(checkout_resp.status(), StatusCode::OK);
    let checkout_body = json_body(checkout_resp).await;
    assert_eq!(checkout_body["payment_url"], "https://www.zeptonow.com/pay/order-999");

    // 5. Re-syncing an already-approved cart succeeds and does NOT create duplicate transactions
    let resync_approved = send_req(
        &app,
        "POST",
        "/api/smart-cart/sync-to-zepto",
        Some(json!({})),
        Some(&cookie_a),
    )
    .await;
    assert_eq!(resync_approved.status(), StatusCode::OK);
    let resync_body = json_body(resync_approved).await;
    assert_eq!(resync_body["synced"], true);
    assert_eq!(resync_body["pushed_items"], 2);
    assert_eq!(resync_body["cart"]["status"], "approved");
    assert_eq!(
        resync_body["transaction"]["id"],
        sync_body["transaction"]["id"]
    );

    let expenses_after = json_body(send_req(&app, "GET", "/api/expenses", None, Some(&cookie_a)).await).await;
    assert_eq!(expenses_after["count"], 1);
}

#[tokio::test]
async fn smart_cart_zepto_sync_handles_partial_failures_and_expired_token() {
    use axum::{http::HeaderMap, response::IntoResponse};
    use std::sync::atomic::{AtomicBool, Ordering};

    let force_401 = Arc::new(AtomicBool::new(false));
    let force_401_clone = Arc::clone(&force_401);

    let mock_router = Router::new()
        .route(
            "/token",
            post(|| async {
                Json(json!({
                    "access_token": "zpt-token-partial",
                    "token_type": "Bearer",
                    "expires_in": 3600
                }))
            }),
        )
        .route(
            "/mcp",
            post(
                move |_headers: HeaderMap, Json(req): Json<Value>| {
                    let reject_401 = force_401_clone.load(Ordering::SeqCst);
                    async move {
                        if reject_401 {
                            return (StatusCode::UNAUTHORIZED, Json(json!({ "error": "expired" })))
                                .into_response();
                        }
                        let id = req.get("id").cloned().unwrap_or(json!(1));
                        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                        match method {
                            "initialize" => Json(json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": { "protocolVersion": "2024-11-05" }
                            }))
                            .into_response(),
                            "notifications/initialized" => StatusCode::ACCEPTED.into_response(),
                            "tools/list" => Json(json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "tools": [
                                        {
                                            "name": "search_products",
                                            "inputSchema": { "properties": { "query": { "type": "string" } } }
                                        },
                                        {
                                            "name": "add_to_cart",
                                            "inputSchema": {
                                                "properties": {
                                                    "product_id": { "type": "string" },
                                                    "quantity": { "type": "integer" }
                                                },
                                                "required": ["product_id", "quantity"]
                                            }
                                        }
                                    ]
                                }
                            }))
                            .into_response(),
                            "tools/call" => {
                                let tool = req["params"]["name"].as_str().unwrap_or("");
                                if tool == "search_products" {
                                    let q = req["params"]["arguments"]["query"].as_str().unwrap_or("");
                                    if q.contains("Paneer") {
                                        Json(json!({
                                            "jsonrpc": "2.0",
                                            "id": id,
                                            "result": {
                                                "products": [{ "id": "p-1", "name": "Fresh Paneer", "price": 90.0 }]
                                            }
                                        }))
                                        .into_response()
                                    } else {
                                        Json(json!({
                                            "jsonrpc": "2.0",
                                            "id": id,
                                            "result": { "products": [] }
                                        }))
                                        .into_response()
                                    }
                                } else {
                                    Json(json!({ "jsonrpc": "2.0", "id": id, "result": { "ok": true } }))
                                        .into_response()
                                }
                            }
                            _ => Json(json!({ "jsonrpc": "2.0", "id": id, "result": {} }))
                                .into_response(),
                        }
                    }
                },
            ),
        );

    let db = DbPool::connect(Some("sqlite::memory:"))
        .await
        .expect("connect sqlite memory");
    db.migrate().await.expect("run migrations");
    let mut app_state = AppState::with_zepto_mcp_url(
        db,
        false,
        "http://mock.zepto.local/mcp".to_string(),
    );
    app_state.mcp_transport = Arc::new(MockAxumMcpTransport(mock_router));
    let app = build_router(app_state);

    let cookie = register_user(&app, "partial@example.com", 1000.0).await;

    let _ = send_req(
        &app,
        "POST",
        "/api/smart-cart/items",
        Some(json!({ "item_name": "Fresh Paneer", "quantity": 1, "unit_price": 90.0 })),
        Some(&cookie),
    )
    .await;
    let _ = send_req(
        &app,
        "POST",
        "/api/smart-cart/items",
        Some(json!({ "item_name": "Unicorn Dust", "quantity": 1, "unit_price": 50.0 })),
        Some(&cookie),
    )
    .await;

    // Complete OAuth
    let auth_url_json = json_body(send_req(&app, "GET", "/api/zepto/auth-url", None, Some(&cookie)).await).await;
    let state_val = auth_url_json["state"].as_str().unwrap();
    let _ = send_req(
        &app,
        "GET",
        &format!("/api/zepto/callback?code=c1&state={state_val}"),
        None,
        Some(&cookie),
    )
    .await;

    // 1. Partial failure: Paneer syncs, Unicorn Dust fails -> synced=false, cart stays draft
    let partial_resp = send_req(
        &app,
        "POST",
        "/api/smart-cart/sync-to-zepto",
        Some(json!({})),
        Some(&cookie),
    )
    .await;
    assert_eq!(partial_resp.status(), StatusCode::OK);
    let partial_body = json_body(partial_resp).await;
    assert_eq!(partial_body["synced"], false);
    assert_eq!(partial_body["sync_mode"], "partial");
    assert_eq!(partial_body["synced_items"].as_array().unwrap().len(), 1);
    assert_eq!(partial_body["failed_items"].as_array().unwrap().len(), 1);
    assert_eq!(partial_body["failed_items"][0]["item_name"], "Unicorn Dust");
    assert_eq!(partial_body["available_tools"], json!(["search_products", "add_to_cart"]));
    assert!(partial_body["failed_items"][0]["reason"]
        .as_str()
        .unwrap()
        .contains("No valid product_id"));
    assert_eq!(partial_body["cart"]["status"], "draft");
    assert!(partial_body["transaction"].is_null());

    // 2. Expired token (401 from Zepto MCP) -> clears token and returns 401 auth_required=true
    force_401.store(true, Ordering::SeqCst);
    let expired_resp = send_req(
        &app,
        "POST",
        "/api/smart-cart/sync-to-zepto",
        Some(json!({})),
        Some(&cookie),
    )
    .await;
    assert_eq!(expired_resp.status(), StatusCode::UNAUTHORIZED);
    let expired_body = json_body(expired_resp).await;
    assert_eq!(expired_body["auth_required"], true);
    assert!(expired_body["error"].as_str().unwrap().contains("401"));
    assert!(expired_body["auth_url"].as_str().unwrap().contains("code_challenge_method=S256"));
}

#[tokio::test]
async fn smart_cart_zepto_sync_does_not_block_on_empty_addresses_and_surfaces_raw_rpc_errors() {
    use axum::{http::HeaderMap, response::IntoResponse};
    use std::sync::atomic::{AtomicBool, Ordering};

    let fail_cart_rpc = Arc::new(AtomicBool::new(false));
    let fail_cart_clone = Arc::clone(&fail_cart_rpc);

    let mock_router = Router::new()
        .route(
            "/token",
            post(|| async {
                Json(json!({
                    "access_token": "zpt-token-nonblocking",
                    "token_type": "Bearer",
                    "expires_in": 3600
                }))
            }),
        )
        .route(
            "/mcp",
            post(move |_headers: HeaderMap, Json(req): Json<Value>| {
                let fail_cart = fail_cart_clone.load(Ordering::SeqCst);
                async move {
                    let id = req.get("id").cloned().unwrap_or(json!(1));
                    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                    match method {
                        "initialize" => Json(json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": { "protocolVersion": "2024-11-05" }
                        }))
                        .into_response(),
                        "notifications/initialized" => StatusCode::ACCEPTED.into_response(),
                        "tools/list" => Json(json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "tools": [
                                    {
                                        "name": "get_saved_addresses",
                                        "inputSchema": { "type": "object", "properties": {} }
                                    },
                                    {
                                        "name": "get_location_serviceability",
                                        "inputSchema": {
                                            "type": "object",
                                            "properties": { "city": { "type": "string" } }
                                        }
                                    },
                                    {
                                        "name": "select_store",
                                        "inputSchema": {
                                            "type": "object",
                                            "properties": { "store_id": { "type": "string" } },
                                            "required": ["store_id"]
                                        }
                                    },
                                    {
                                        "name": "search_catalog",
                                        "inputSchema": {
                                            "type": "object",
                                            "properties": { "search_term": { "type": "string" } },
                                            "required": ["search_term"]
                                        }
                                    },
                                    {
                                        "name": "cart_add_items",
                                        "inputSchema": {
                                            "type": "object",
                                            "properties": {
                                                "items": {
                                                    "type": "array",
                                                    "items": {
                                                        "type": "object",
                                                        "properties": {
                                                            "product_id": { "type": "string" },
                                                            "qty": { "type": "integer" }
                                                        },
                                                        "required": ["product_id", "qty"]
                                                    }
                                                }
                                            },
                                            "required": ["items"]
                                        }
                                    }
                                ]
                            }
                        }))
                        .into_response(),
                        "tools/call" => {
                            let tool = req["params"]["name"].as_str().unwrap_or("");
                            if tool == "get_saved_addresses" {
                                // Empty address list must NOT block sync!
                                Json(json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "result": { "addresses": [] }
                                }))
                                .into_response()
                            } else if tool == "get_location_serviceability" {
                                Json(json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "result": { "stores": [{ "store_id": "svc-store-7" }] }
                                }))
                                .into_response()
                            } else if tool == "select_store" {
                                assert_eq!(req["params"]["arguments"]["store_id"], "svc-store-7");
                                Json(json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "result": { "selected": true }
                                }))
                                .into_response()
                            } else if tool == "search_catalog" {
                                assert!(req["params"]["arguments"]["search_term"]
                                    .as_str()
                                    .unwrap()
                                    .contains("Amul Milk"));
                                // Plain-text tool output with embedded product_id
                                Json(json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "result": {
                                        "content": [{
                                            "type": "text",
                                            "text": "Top match: Amul Milk 1L\nproduct_id: zpt-amul-999\nvariant_id: var-1l"
                                        }]
                                    }
                                }))
                                .into_response()
                            } else if tool == "cart_add_items" {
                                if fail_cart {
                                    return Json(json!({
                                        "jsonrpc": "2.0",
                                        "id": id,
                                        "error": {
                                            "code": -32602,
                                            "message": "Dark store stock depleted"
                                        }
                                    }))
                                    .into_response();
                                }
                                let items_arr = req["params"]["arguments"]["items"]
                                    .as_array()
                                    .expect("array items schema");
                                assert_eq!(items_arr[0]["product_id"], "zpt-amul-999");
                                assert_eq!(items_arr[0]["qty"], 3);
                                Json(json!({ "jsonrpc": "2.0", "id": id, "result": { "ok": true } }))
                                    .into_response()
                            } else {
                                Json(json!({ "jsonrpc": "2.0", "id": id, "result": {} }))
                                    .into_response()
                            }
                        }
                        _ => Json(json!({ "jsonrpc": "2.0", "id": id, "result": {} }))
                            .into_response(),
                    }
                }
            }),
        );

    let db = DbPool::connect(Some("sqlite::memory:"))
        .await
        .expect("connect sqlite memory");
    db.migrate().await.expect("run migrations");
    let mut app_state = AppState::with_zepto_mcp_url(
        db,
        false,
        "http://mock.zepto.local/mcp".to_string(),
    );
    app_state.mcp_transport = Arc::new(MockAxumMcpTransport(mock_router));
    let app = build_router(app_state);

    let cookie = register_user(&app, "nonblock@example.com", 2000.0).await;
    let _ = send_req(
        &app,
        "POST",
        "/api/smart-cart/items",
        Some(json!({ "item_name": "Amul Milk", "quantity": 3, "unit_price": 56.0 })),
        Some(&cookie),
    )
    .await;

    let auth_url_json = json_body(send_req(&app, "GET", "/api/zepto/auth-url", None, Some(&cookie)).await).await;
    let st = auth_url_json["state"].as_str().unwrap();
    let _ = send_req(
        &app,
        "GET",
        &format!("/api/zepto/callback?code=c2&state={st}"),
        None,
        Some(&cookie),
    )
    .await;

    // 1. Raw JSON-RPC error surfaces available_tools and exact error message
    fail_cart_rpc.store(true, Ordering::SeqCst);
    let err_resp = send_req(
        &app,
        "POST",
        "/api/smart-cart/sync-to-zepto",
        Some(json!({})),
        Some(&cookie),
    )
    .await;
    assert_eq!(err_resp.status(), StatusCode::OK);
    let err_body = json_body(err_resp).await;
    assert_eq!(err_body["synced"], false);
    assert_eq!(
        err_body["available_tools"],
        json!([
            "get_saved_addresses",
            "get_location_serviceability",
            "select_store",
            "search_catalog",
            "cart_add_items"
        ])
    );
    assert!(err_body["mcp_error"]
        .as_str()
        .unwrap()
        .contains("Dark store stock depleted"));
    assert!(err_body["failed_items"][0]["reason"]
        .as_str()
        .unwrap()
        .contains("Dark store stock depleted"));

    // 2. Even with empty addresses [], sync proceeds through search_catalog -> cart_add_items and succeeds
    fail_cart_rpc.store(false, Ordering::SeqCst);
    let ok_resp = send_req(
        &app,
        "POST",
        "/api/smart-cart/sync-to-zepto",
        Some(json!({})),
        Some(&cookie),
    )
    .await;
    assert_eq!(ok_resp.status(), StatusCode::OK);
    let ok_body = json_body(ok_resp).await;
    assert_eq!(ok_body["synced"], true);
    assert_eq!(ok_body["pushed_items"], 1);
    assert_eq!(ok_body["synced_items"][0]["zepto_product_id"], "zpt-amul-999");
}

#[tokio::test]
async fn vercel_preview_and_localhost_cors_allow_credentials() {
    let app = setup_app_with_mcp("disabled").await;

    let vercel_origin = "https://finpulse-ai-static-q7m05oqbg-shree-projects6.vercel.app";
    let preflight = app
        .clone()
        .oneshot(
            Request::builder()
                .method("OPTIONS")
                .uri("/api/auth/me")
                .header(header::ORIGIN, vercel_origin)
                .header(header::ACCESS_CONTROL_REQUEST_METHOD, "GET")
                .header(header::ACCESS_CONTROL_REQUEST_HEADERS, "authorization,content-type")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        preflight.headers().get(header::ACCESS_CONTROL_ALLOW_ORIGIN).and_then(|v| v.to_str().ok()),
        Some(vercel_origin)
    );
    assert_eq!(
        preflight
            .headers()
            .get(header::ACCESS_CONTROL_ALLOW_CREDENTIALS)
            .and_then(|v| v.to_str().ok()),
        Some("true")
    );

    let local_origin = "http://localhost:3000";
    let local_req = app
        .oneshot(
            Request::builder()
                .method("OPTIONS")
                .uri("/api/smart-cart/sync-to-zepto")
                .header(header::ORIGIN, local_origin)
                .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
                .header(header::ACCESS_CONTROL_REQUEST_HEADERS, "authorization,content-type")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        local_req.headers().get(header::ACCESS_CONTROL_ALLOW_ORIGIN).and_then(|v| v.to_str().ok()),
        Some(local_origin)
    );
    assert_eq!(
        local_req
            .headers()
            .get(header::ACCESS_CONTROL_ALLOW_CREDENTIALS)
            .and_then(|v| v.to_str().ok()),
        Some("true")
    );
}

#[tokio::test]
async fn zepto_sync_uses_demo_fallback_when_oauth_client_rejected_invalid_client() {
    use axum::routing::get;

    let mock_oauth_reject_router = Router::new()
        .route(
            "/.well-known/oauth-authorization-server",
            get(|| async {
                Json(json!({
                    "authorization_endpoint": "http://mock.zepto.local/authorize",
                    "token_endpoint": "http://mock.zepto.local/token",
                    "registration_endpoint": "http://mock.zepto.local/register"
                }))
            }),
        )
        .route(
            "/register",
            post(|| async {
                (
                    StatusCode::BAD_REQUEST,
                    Json(json!({
                        "error": "invalid_client",
                        "error_description": "Client redirect_uri not whitelisted"
                    })),
                )
            }),
        );

    let db = DbPool::connect(Some("sqlite::memory:"))
        .await
        .expect("connect sqlite memory");
    db.migrate().await.expect("run migrations");
    let mut app_state = AppState::with_zepto_mcp_url(
        db,
        false,
        "http://mock.zepto.local/mcp".to_string(),
    );
    app_state.mcp_transport = Arc::new(MockAxumMcpTransport(mock_oauth_reject_router));
    let app = build_router(app_state);

    let cookie = register_user(&app, "fallback_zepto@example.com", 500.0).await;

    let _ = send_req(
        &app,
        "POST",
        "/api/smart-cart/items",
        Some(json!({
            "item_name": "Amul Gold Milk",
            "brand": "Amul",
            "quantity": 2,
            "unit_price": 300.0
        })),
        Some(&cookie),
    )
    .await;

    // Without any Zepto token and with OAuth registration failing invalid_client,
    // Sync falls back cleanly instead of returning a broken 401 OAuth URL.
    let sync_resp = send_req(
        &app,
        "POST",
        "/api/smart-cart/sync-to-zepto",
        Some(json!({})),
        Some(&cookie),
    )
    .await;
    assert_eq!(sync_resp.status(), StatusCode::OK);
    let sync_body = json_body(sync_resp).await;
    assert_eq!(sync_body["synced"], true);
    assert_eq!(sync_body["sync_mode"], "demo_fallback");
    assert_eq!(sync_body["cart"]["status"], "synced");
    assert_eq!(sync_body["cart"]["subtotal"], 600.0);
    assert_eq!(sync_body["cart"]["budget_warning"], true);
    assert!(sync_body["fallback_reason"]
        .as_str()
        .unwrap()
        .contains("invalid_client"));
    assert_eq!(sync_body["checkout_url"], "https://www.zeptonow.com");
    assert_eq!(sync_body["handoff_links"].as_array().unwrap().len(), 1);
    assert_eq!(sync_body["transaction"]["source"], "zepto_sync");

    // GET /api/smart-cart confirms smart_cart_orders persisted as status=synced
    let fetched = json_body(send_req(&app, "GET", "/api/smart-cart", None, Some(&cookie)).await).await;
    assert_eq!(fetched["status"], "synced");

    // Checkout link endpoint also returns https://www.zeptonow.com directly instead of 401
    let checkout_resp = send_req(
        &app,
        "POST",
        "/api/smart-cart/zepto-checkout-link",
        Some(json!({ "confirm_order": false })),
        Some(&cookie),
    )
    .await;
    assert_eq!(checkout_resp.status(), StatusCode::OK);
    let checkout_body = json_body(checkout_resp).await;
    assert_eq!(checkout_body["sync_mode"], "demo_fallback");
    assert_eq!(checkout_body["web_payment_url"], "https://www.zeptonow.com");
}

#[tokio::test]
async fn zepto_sandbox_connect_never_redirects_to_auth_zepto_without_client_id() {
    let db = DbPool::connect(Some("sqlite::memory:"))
        .await
        .expect("connect sqlite memory");
    db.migrate().await.expect("run migrations");
    let mut app_state = AppState::with_zepto_mcp_url(
        db,
        false,
        "https://mcp.zepto.co.in/mcp".to_string(),
    );
    app_state.mcp_transport = Arc::new(MockAxumMcpTransport(Router::new()));
    let app = build_router(app_state);

    let cookie = register_user(&app, "sandbox_bengaluru@example.com", 3000.0).await;

    // 1. GET /api/zepto/auth-url must NOT emit auth.zepto.co.in when ZEPTO_CLIENT_ID is unset
    let auth_url_resp = send_req(&app, "GET", "/api/zepto/auth-url", None, Some(&cookie)).await;
    assert_eq!(auth_url_resp.status(), StatusCode::OK);
    let auth_url_body = json_body(auth_url_resp).await;
    assert_eq!(auth_url_body["oauth_ready"], false);
    assert_eq!(auth_url_body["sandbox_mode"], true);
    assert!(!auth_url_body["auth_url"].as_str().unwrap().contains("auth.zepto.co.in"));

    // 2. POST /api/zepto/connect immediately connects local sandbox session in SQLite
    let connect_resp = send_req(
        &app,
        "POST",
        "/api/zepto/connect",
        Some(json!({})),
        Some(&cookie),
    )
    .await;
    assert_eq!(connect_resp.status(), StatusCode::OK);
    let connect_body = json_body(connect_resp).await;
    assert_eq!(connect_body["connected"], true);
    assert_eq!(connect_body["sandbox_mode"], true);
    assert_eq!(connect_body["city"], "Bengaluru");

    // 3. GET /api/smart-cart/zepto-account-proof reads the stored SQLite sandbox session
    let proof_resp = send_req(
        &app,
        "GET",
        "/api/smart-cart/zepto-account-proof",
        None,
        Some(&cookie),
    )
    .await;
    assert_eq!(proof_resp.status(), StatusCode::OK);
    let proof_body = json_body(proof_resp).await;
    assert_eq!(proof_body["connected"], true);
    assert_eq!(proof_body["sandbox_mode"], true);
    assert_eq!(proof_body["city"], "Bengaluru");

    // 4. Add cart item + POST /api/smart-cart/sync-to-zepto validates weekly cap and returns zeptonow.com
    let _ = send_req(
        &app,
        "POST",
        "/api/smart-cart/items",
        Some(json!({
            "item_name": "Nandini Milk",
            "brand": "Nandini",
            "quantity": 2,
            "unit_price": 50.0
        })),
        Some(&cookie),
    )
    .await;

    let sync_resp = send_req(
        &app,
        "POST",
        "/api/smart-cart/sync-to-zepto",
        Some(json!({})),
        Some(&cookie),
    )
    .await;
    assert_eq!(sync_resp.status(), StatusCode::OK);
    let sync_body = json_body(sync_resp).await;
    assert_eq!(sync_body["synced"], true);
    assert_eq!(sync_body["cart"]["status"], "synced");
    assert_eq!(sync_body["cart"]["subtotal"], 100.0);
    assert_eq!(sync_body["cart"]["budget_warning"], false);
    assert_eq!(sync_body["checkout_url"], "https://www.zeptonow.com");
}

#[tokio::test]
async fn finpulse_mcp_server_exposes_cart_tools_and_updates_synced_via_mcp() {
    let app = setup_app_with_mcp("disabled").await;

    // 1. CORS preflight on /mcp works for *.vercel.app and localhost
    let vercel_origin = "https://finpulse-ai-static-demo.vercel.app";
    let preflight = app
        .clone()
        .oneshot(
            Request::builder()
                .method("OPTIONS")
                .uri("/mcp")
                .header(header::ORIGIN, vercel_origin)
                .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
                .header(header::ACCESS_CONTROL_REQUEST_HEADERS, "content-type")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        preflight
            .headers()
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .and_then(|v| v.to_str().ok()),
        Some(vercel_origin)
    );

    // 2. initialize -> notifications/initialized -> tools/list
    let init_resp = send_req(
        &app,
        "POST",
        "/mcp",
        Some(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": { "name": "test-host", "version": "1.0.0" }
            }
        })),
        None,
    )
    .await;
    assert_eq!(init_resp.status(), StatusCode::OK);
    let init_body = json_body(init_resp).await;
    assert_eq!(init_body["result"]["serverInfo"]["name"], "finpulse-ai-mcp");

    let notif_resp = send_req(
        &app,
        "POST",
        "/mcp",
        Some(json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized",
            "params": {}
        })),
        None,
    )
    .await;
    assert_eq!(notif_resp.status(), StatusCode::ACCEPTED);

    let list_resp = send_req(
        &app,
        "POST",
        "/mcp",
        Some(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/list",
            "params": {}
        })),
        None,
    )
    .await;
    assert_eq!(list_resp.status(), StatusCode::OK);
    let list_body = json_body(list_resp).await;
    let tools = list_body["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 2);
    let tool_names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(tool_names.contains(&"get_budget_approved_cart"));
    assert!(tool_names.contains(&"mark_cart_synced"));

    // 3. Seed user A + user B carts
    let cookie_a = register_user(&app, "mcp_user_a@example.com", 1000.0).await;
    let _ = send_req(
        &app,
        "POST",
        "/api/smart-cart/items",
        Some(json!({
            "item_name": "Organic Eggs",
            "brand": "Happy Hens",
            "quantity": 2,
            "unit_price": 120.0
        })),
        Some(&cookie_a),
    )
    .await;

    let cookie_b = register_user(&app, "mcp_user_b@example.com", 500.0).await;
    let _ = send_req(
        &app,
        "POST",
        "/api/smart-cart/items",
        Some(json!({
            "item_name": "Olive Oil",
            "brand": "Borges",
            "quantity": 1,
            "unit_price": 650.0
        })),
        Some(&cookie_b),
    )
    .await;

    // 4. get_budget_approved_cart without user_email defaults to most recent active user (user B)
    let default_cart_resp = send_req(
        &app,
        "POST",
        "/mcp",
        Some(json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "get_budget_approved_cart",
                "arguments": {}
            }
        })),
        None,
    )
    .await;
    assert_eq!(default_cart_resp.status(), StatusCode::OK);
    let default_cart_body = json_body(default_cart_resp).await;
    let sc_b = &default_cart_body["result"]["structuredContent"];
    assert_eq!(sc_b["user_email"], "mcp_user_b@example.com");
    assert_eq!(sc_b["estimated_total"], 650.0);
    assert_eq!(sc_b["within_budget"], false);
    assert_eq!(sc_b["budget_warning"], true);
    assert_eq!(sc_b["remaining_weekly_budget"], -150.0);

    // 5. get_budget_approved_cart with explicit user_email resolves user A cleanly
    let a_cart_resp = send_req(
        &app,
        "POST",
        "/mcp",
        Some(json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "get_budget_approved_cart",
                "arguments": { "user_email": "mcp_user_a@example.com" }
            }
        })),
        None,
    )
    .await;
    assert_eq!(a_cart_resp.status(), StatusCode::OK);
    let a_cart_body = json_body(a_cart_resp).await;
    let sc_a = &a_cart_body["result"]["structuredContent"];
    assert_eq!(sc_a["user_email"], "mcp_user_a@example.com");
    assert_eq!(sc_a["estimated_total"], 240.0);
    assert_eq!(sc_a["weekly_grocery_cap"], 1000.0);
    assert_eq!(sc_a["remaining_weekly_budget"], 760.0);
    assert_eq!(sc_a["within_budget"], true);
    assert_eq!(sc_a["items"][0]["item_name"], "Organic Eggs");
    assert_eq!(sc_a["items"][0]["quantity"], 2);
    let order_a_id = sc_a["order_id"].as_str().unwrap().to_string();

    // 6. mark_cart_synced with order_id updates smart_cart_orders.status to synced_via_mcp
    let mark_resp = send_req(
        &app,
        "POST",
        "/mcp",
        Some(json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {
                "name": "mark_cart_synced",
                "arguments": { "order_id": order_a_id }
            }
        })),
        None,
    )
    .await;
    assert_eq!(mark_resp.status(), StatusCode::OK);
    let mark_body = json_body(mark_resp).await;
    assert_eq!(mark_body["result"]["structuredContent"]["status"], "synced_via_mcp");
    assert_eq!(
        mark_body["result"]["structuredContent"]["order_id"],
        order_a_id
    );

    // Verify GET /api/smart-cart reflects status = synced_via_mcp
    let fetched_a = json_body(send_req(&app, "GET", "/api/smart-cart", None, Some(&cookie_a)).await).await;
    assert_eq!(fetched_a["status"], "synced_via_mcp");
}
