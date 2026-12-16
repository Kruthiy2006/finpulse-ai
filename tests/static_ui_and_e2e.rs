use axum::{
    body::Body,
    http::{header, Request, StatusCode},
    Router,
};
use grocery_auth_api::{build_router, db::DbPool, AppState};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

async fn setup_app() -> Router {
    let db = DbPool::connect(Some("sqlite::memory:"))
        .await
        .expect("connect sqlite memory");
    db.migrate().await.expect("run migrations");
    let state = AppState::with_clients(
        db,
        false,
        "disabled".to_string(),
        "disabled".to_string(),
        None,
    );
    build_router(state)
}

async fn text_body(resp: axum::response::Response) -> String {
    let bytes = resp
        .into_body()
        .collect()
        .await
        .expect("collect body")
        .to_bytes();
    String::from_utf8(bytes.to_vec()).expect("utf8 body")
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

#[tokio::test]
async fn static_assets_and_health_routes_served() {
    let app = setup_app().await;

    let health = send_req(&app, "GET", "/health", None, None).await;
    assert_eq!(health.status(), StatusCode::OK);
    assert_eq!(json_body(health).await["status"], "ok");

    let index = send_req(&app, "GET", "/", None, None).await;
    assert_eq!(index.status(), StatusCode::OK);
    assert!(index
        .headers()
        .get(header::CONTENT_TYPE)
        .unwrap()
        .to_str()
        .unwrap()
        .contains("text/html"));
    let html = text_body(index).await;
    assert!(html.contains("FinPulse AI"));
    assert!(html.contains("/static/manifest.json"));
    assert!(html.contains("/static/styles.css"));
    assert!(html.contains("/static/app.js"));
    assert!(html.contains("add-cart-item-form"));
    assert!(html.contains("cart-sync-zepto-btn"));
    assert!(html.contains("open-zepto-cart-link"));
    assert!(html.contains("zepto-sync-result"));
    assert!(html.contains("overview-audit-card"));
    assert!(html.contains("audit-trail-tbody"));
    assert!(html.contains("refresh-audit-logs-btn"));

    let manifest = send_req(&app, "GET", "/static/manifest.json", None, None).await;
    assert_eq!(manifest.status(), StatusCode::OK);
    let manifest_json = json_body(manifest).await;
    assert_eq!(manifest_json["name"], "FinPulse AI");

    let sw = send_req(&app, "GET", "/static/sw.js", None, None).await;
    assert_eq!(sw.status(), StatusCode::OK);
    assert!(text_body(sw).await.contains("finpulse-ai"));

    let icon = send_req(&app, "GET", "/static/icon.svg", None, None).await;
    assert_eq!(icon.status(), StatusCode::OK);

    let css = send_req(&app, "GET", "/static/styles.css", None, None).await;
    assert_eq!(css.status(), StatusCode::OK);
    assert!(css
        .headers()
        .get(header::CONTENT_TYPE)
        .unwrap()
        .to_str()
        .unwrap()
        .contains("text/css"));
    assert!(text_body(css).await.contains("--primary"));

    let js = send_req(&app, "GET", "/static/app.js", None, None).await;
    assert_eq!(js.status(), StatusCode::OK);
    assert!(js
        .headers()
        .get(header::CONTENT_TYPE)
        .unwrap()
        .to_str()
        .unwrap()
        .contains("application/javascript"));
    let js_text = text_body(js).await;
    assert!(js_text.contains("/api/smart-cart/auto-build"));
    assert!(js_text.contains("/api/money-guidance/chat"));
}

#[tokio::test]
async fn full_ui_user_journey_end_to_end() {
    let app = setup_app().await;

    // 1. Sign up (persists HttpOnly session cookie)
    let signup = send_req(
        &app,
        "POST",
        "/api/auth/register",
        Some(json!({
            "email": "e2e@example.com",
            "password": "password1234",
            "name": "Ananya",
            "city": "Bengaluru",
            "monthly_income": 90000.0,
            "weekly_grocery_cap": 600.0
        })),
        None,
    )
    .await;
    assert_eq!(signup.status(), StatusCode::CREATED);
    let cookie = extract_session_cookie(&signup);

    // 2. Profile settings update
    let prof_put = send_req(
        &app,
        "PUT",
        "/api/profile",
        Some(json!({
            "name": "Ananya Rao",
            "city": "Hyderabad",
            "monthly_income": 95000.0,
            "weekly_grocery_cap": 500.0
        })),
        Some(&cookie),
    )
    .await;
    assert_eq!(prof_put.status(), StatusCode::OK);
    assert_eq!(json_body(prof_put).await["city"], "Hyderabad");

    // 3. One-click sample CSV import
    let sample_csv = "\
Date,Narration,Ref No,Debit,Credit
01/12/2026,UPI/DR/9001/ZEPTO/HDFC/zepto@ybl/Groceries,UTR1001,\"₹1,250.00\",
02/12/2026,UPI/DR/9002/SWIGGY/ICICI/swiggy@icici/Dinner,UTR1002,420.00,
03/12/2026,SALARY CREDIT,SAL001,,95000.00
";
    let import = send_req(
        &app,
        "POST",
        "/api/expenses/import-csv",
        Some(json!({ "csv": sample_csv, "currency": "INR" })),
        Some(&cookie),
    )
    .await;
    assert_eq!(import.status(), StatusCode::OK);
    assert_eq!(json_body(import).await["imported_count"], 2);

    // 4. Auto-build Zepto cart -> triggers weekly budget warning (default staples > 500 cap)
    let cart_resp = send_req(
        &app,
        "POST",
        "/api/smart-cart/auto-build",
        Some(json!({})),
        Some(&cookie),
    )
    .await;
    assert_eq!(cart_resp.status(), StatusCode::CREATED);
    let cart = json_body(cart_resp).await;
    assert_eq!(cart["budget_warning"], true);
    let first_item_id = cart["items"][0]["id"].as_str().unwrap().to_string();

    // 5. Modify item (brand swap) + approve order
    let patch = send_req(
        &app,
        "PATCH",
        &format!("/api/smart-cart/items/{first_item_id}"),
        Some(json!({ "brand": "Nandini", "unit_price": 45.0 })),
        Some(&cookie),
    )
    .await;
    assert_eq!(patch.status(), StatusCode::OK);

    let approve = send_req(
        &app,
        "POST",
        "/api/smart-cart/approve",
        Some(json!({})),
        Some(&cookie),
    )
    .await;
    assert_eq!(approve.status(), StatusCode::OK);
    assert_eq!(json_body(approve).await["cart"]["status"], "approved");

    // 6. Ask Money Guidance chat
    let ask = send_req(
        &app,
        "POST",
        "/api/guidance/ask",
        Some(json!({ "question": "How can I save on groceries and dining?" })),
        Some(&cookie),
    )
    .await;
    assert_eq!(ask.status(), StatusCode::OK);
    let ask_body = json_body(ask).await;
    assert_eq!(ask_body["snapshot"]["monthly_income"], 95000.0);
    assert_eq!(ask_body["snapshot"]["past_cart_brand_swaps"], 1);
    assert!(ask_body["total_potential_monthly_savings"].as_f64().unwrap() > 0.0);

    // 7. Data Traceability & Audit Trail logs CSV upload, categorization, budget check, and Zepto sync
    let _ = send_req(
        &app,
        "POST",
        "/api/smart-cart/items",
        Some(json!({ "item_name": "Amul Curd", "quantity": 1, "unit_price": 45.0 })),
        Some(&cookie),
    )
    .await;
    let _ = send_req(
        &app,
        "POST",
        "/api/smart-cart/sync-to-zepto",
        Some(json!({})),
        Some(&cookie),
    )
    .await;

    let audit_resp = send_req(&app, "GET", "/api/audit-trail", None, Some(&cookie)).await;
    assert_eq!(audit_resp.status(), StatusCode::OK);
    let audit_body = json_body(audit_resp).await;
    let logs = audit_body["logs"].as_array().unwrap();
    let actions: Vec<&str> = logs.iter().filter_map(|l| l["action"].as_str()).collect();
    assert!(actions.contains(&"csv_upload"));
    assert!(actions.contains(&"transaction_categorization"));
    assert!(actions.contains(&"budget_check"));
    assert!(actions.contains(&"zepto_cart_sync"));
    // Ordered newest first (created_at DESC)
    assert_eq!(logs[0]["action"], "zepto_cart_sync");

    // Unauthenticated access to /api/audit-trail is rejected
    let unauth_audit = send_req(&app, "GET", "/api/audit-trail", None, None).await;
    assert_eq!(unauth_audit.status(), StatusCode::UNAUTHORIZED);
}
