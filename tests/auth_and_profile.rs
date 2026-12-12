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
    build_router(AppState::new(db, false))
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
    let set_cookie = resp
        .headers()
        .get(header::SET_COOKIE)
        .expect("missing Set-Cookie header")
        .to_str()
        .expect("valid header str");
    assert!(
        set_cookie.to_ascii_lowercase().contains("httponly"),
        "expected HttpOnly cookie, got: {set_cookie}"
    );
    set_cookie
        .split(';')
        .next()
        .expect("cookie key=val")
        .to_string()
}

async fn post_json(app: &Router, uri: &str, body: Value, cookie: Option<&str>) -> axum::response::Response {
    let mut builder = Request::builder()
        .method("POST")
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(c) = cookie {
        builder = builder.header(header::COOKIE, c);
    }
    app.clone()
        .oneshot(builder.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap()
}

async fn send_with_cookie(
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
async fn auth_lifecycle_and_cookie_invalidation() {
    let app = setup_app().await;

    // Unauthenticated /api/auth/me -> 401
    let resp = send_with_cookie(&app, "GET", "/api/auth/me", None, None).await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // Register
    let resp = post_json(
        &app,
        "/api/auth/register",
        json!({
            "email": "Alice@Example.com",
            "password": "supersecretpassword",
            "name": "Alice",
            "city": "Bengaluru",
            "monthly_income": 120000.0,
            "weekly_grocery_cap": 3500.0
        }),
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let cookie = extract_session_cookie(&resp);
    let body = json_body(resp).await;
    assert_eq!(body["user"]["email"], "alice@example.com");
    assert_eq!(body["profile"]["city"], "Bengaluru");
    assert_eq!(body["profile"]["weekly_grocery_cap"], 3500.0);

    // Duplicate email -> 409
    let dup = post_json(
        &app,
        "/api/auth/register",
        json!({
            "email": "alice@example.com",
            "password": "anotherpassword"
        }),
        None,
    )
    .await;
    assert_eq!(dup.status(), StatusCode::CONFLICT);

    // /api/auth/me with session cookie -> 200
    let me = send_with_cookie(&app, "GET", "/api/auth/me", None, Some(&cookie)).await;
    assert_eq!(me.status(), StatusCode::OK);
    let me_body = json_body(me).await;
    assert_eq!(me_body["email"], "alice@example.com");

    // Logout clears cookie and deletes server session
    let logout = post_json(&app, "/api/auth/logout", json!({}), Some(&cookie)).await;
    assert_eq!(logout.status(), StatusCode::OK);
    let set_cookie = logout
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .to_ascii_lowercase();
    assert!(set_cookie.contains("max-age=0"));

    // Reusing old cookie after logout -> 401
    let me_after = send_with_cookie(&app, "GET", "/api/auth/me", None, Some(&cookie)).await;
    assert_eq!(me_after.status(), StatusCode::UNAUTHORIZED);

    // Login with wrong password -> 401
    let bad_login = post_json(
        &app,
        "/api/auth/login",
        json!({
            "email": "alice@example.com",
            "password": "wrongpassword"
        }),
        None,
    )
    .await;
    assert_eq!(bad_login.status(), StatusCode::UNAUTHORIZED);

    // Login with right password -> 200 and fresh HttpOnly cookie
    let good_login = post_json(
        &app,
        "/api/auth/login",
        json!({
            "email": "alice@example.com",
            "password": "supersecretpassword"
        }),
        None,
    )
    .await;
    assert_eq!(good_login.status(), StatusCode::OK);
    let new_cookie = extract_session_cookie(&good_login);
    assert_ne!(cookie, new_cookie);
}

#[tokio::test]
async fn strict_per_user_profile_isolation() {
    let app = setup_app().await;

    // Register User A
    let resp_a = post_json(
        &app,
        "/api/auth/register",
        json!({
            "email": "usera@example.com",
            "password": "password1234",
            "name": "User A",
            "city": "Mumbai",
            "monthly_income": 80000.0,
            "weekly_grocery_cap": 2000.0
        }),
        None,
    )
    .await;
    assert_eq!(resp_a.status(), StatusCode::CREATED);
    let cookie_a = extract_session_cookie(&resp_a);
    let body_a = json_body(resp_a).await;
    let user_a_id = body_a["user"]["id"].as_str().unwrap().to_string();

    // Register User B
    let resp_b = post_json(
        &app,
        "/api/auth/register",
        json!({
            "email": "userb@example.com",
            "password": "password5678",
            "name": "User B",
            "city": "Delhi",
            "monthly_income": 95000.0,
            "weekly_grocery_cap": 2500.0
        }),
        None,
    )
    .await;
    assert_eq!(resp_b.status(), StatusCode::CREATED);
    let cookie_b = extract_session_cookie(&resp_b);
    let body_b = json_body(resp_b).await;
    let user_b_id = body_b["user"]["id"].as_str().unwrap().to_string();
    assert_ne!(user_a_id, user_b_id);

    // User B tries to pass User A's user_id in PUT /api/profile; only User B's profile is updated
    let update_b = send_with_cookie(
        &app,
        "PUT",
        "/api/profile",
        Some(json!({
            "user_id": user_a_id,
            "name": "User B Updated",
            "city": "Pune",
            "monthly_income": 100000.0,
            "weekly_grocery_cap": 3000.0
        })),
        Some(&cookie_b),
    )
    .await;
    assert_eq!(update_b.status(), StatusCode::OK);
    let updated_b = json_body(update_b).await;
    assert_eq!(updated_b["user_id"], user_b_id);
    assert_eq!(updated_b["city"], "Pune");

    // User A's profile remains completely untouched and isolated
    let get_a = send_with_cookie(&app, "GET", "/api/profile", None, Some(&cookie_a)).await;
    assert_eq!(get_a.status(), StatusCode::OK);
    let profile_a = json_body(get_a).await;
    assert_eq!(profile_a["user_id"], user_a_id);
    assert_eq!(profile_a["name"], "User A");
    assert_eq!(profile_a["city"], "Mumbai");
    assert_eq!(profile_a["monthly_income"], 80000.0);
    assert_eq!(profile_a["weekly_grocery_cap"], 2000.0);

    // User A cannot overwrite email to User B's email -> 409 Conflict
    let email_hijack = send_with_cookie(
        &app,
        "PATCH",
        "/api/profile",
        Some(json!({ "email": "userb@example.com" })),
        Some(&cookie_a),
    )
    .await;
    assert_eq!(email_hijack.status(), StatusCode::CONFLICT);
}

async fn register_user(app: &Router, email: &str) -> String {
    let resp = post_json(
        app,
        "/api/auth/register",
        json!({
            "email": email,
            "password": "password1234",
            "name": "Test User",
            "city": "Bengaluru",
            "monthly_income": 100000.0,
            "weekly_grocery_cap": 3000.0
        }),
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    extract_session_cookie(&resp)
}

#[tokio::test]
async fn expenses_crud_and_per_user_isolation() {
    let app = setup_app().await;

    // Unauthenticated -> 401
    let unauth = send_with_cookie(&app, "GET", "/api/expenses", None, None).await;
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    let cookie_a = register_user(&app, "exp_a@example.com").await;
    let cookie_b = register_user(&app, "exp_b@example.com").await;

    // User A creates expense without category -> auto-categorized to groceries
    let create_a1 = post_json(
        &app,
        "/api/expenses",
        json!({
            "merchant": "Zepto",
            "amount": 480.50,
            "description": "Milk and veggies",
            "occurred_at": "2026-12-01"
        }),
        Some(&cookie_a),
    )
    .await;
    assert_eq!(create_a1.status(), StatusCode::CREATED);
    let exp_a1 = json_body(create_a1).await;
    let exp_a1_id = exp_a1["id"].as_str().unwrap().to_string();
    assert_eq!(exp_a1["category"], "groceries");
    assert_eq!(exp_a1["currency"], "INR");

    // User A creates second expense
    let create_a2 = post_json(
        &app,
        "/api/expenses",
        json!({
            "merchant": "Uber India",
            "amount": 220.0,
            "occurred_at": "2026-12-02"
        }),
        Some(&cookie_a),
    )
    .await;
    assert_eq!(create_a2.status(), StatusCode::CREATED);
    let exp_a2 = json_body(create_a2).await;
    let exp_a2_id = exp_a2["id"].as_str().unwrap().to_string();
    assert_eq!(exp_a2["category"], "transport");

    // User A lists all expenses and filtered by category
    let list_a = send_with_cookie(&app, "GET", "/api/expenses", None, Some(&cookie_a)).await;
    assert_eq!(list_a.status(), StatusCode::OK);
    let list_a_body = json_body(list_a).await;
    assert_eq!(list_a_body["count"], 2);
    assert_eq!(list_a_body["total_amount"], 700.5);

    let list_a_groceries = send_with_cookie(
        &app,
        "GET",
        "/api/expenses?category=groceries",
        None,
        Some(&cookie_a),
    )
    .await;
    let list_a_g_body = json_body(list_a_groceries).await;
    assert_eq!(list_a_g_body["count"], 1);
    assert_eq!(list_a_g_body["expenses"][0]["merchant"], "Zepto");

    // User B sees 0 expenses and cannot delete User A's expense (gets 404)
    let list_b = send_with_cookie(&app, "GET", "/api/expenses", None, Some(&cookie_b)).await;
    let list_b_body = json_body(list_b).await;
    assert_eq!(list_b_body["count"], 0);

    let hijack_del = send_with_cookie(
        &app,
        "DELETE",
        &format!("/api/expenses/{exp_a1_id}"),
        None,
        Some(&cookie_b),
    )
    .await;
    assert_eq!(hijack_del.status(), StatusCode::NOT_FOUND);

    // User A deletes via path param and via query param
    let del_a1 = send_with_cookie(
        &app,
        "DELETE",
        &format!("/api/expenses/{exp_a1_id}"),
        None,
        Some(&cookie_a),
    )
    .await;
    assert_eq!(del_a1.status(), StatusCode::NO_CONTENT);

    let del_a2 = send_with_cookie(
        &app,
        "DELETE",
        &format!("/api/expenses?id={exp_a2_id}"),
        None,
        Some(&cookie_a),
    )
    .await;
    assert_eq!(del_a2.status(), StatusCode::NO_CONTENT);

    let list_a_after = send_with_cookie(&app, "GET", "/api/expenses", None, Some(&cookie_a)).await;
    assert_eq!(json_body(list_a_after).await["count"], 0);
}

#[tokio::test]
async fn csv_import_categorization_dedup_and_isolation() {
    let app = setup_app().await;
    let cookie_a = register_user(&app, "csv_a@example.com").await;
    let cookie_b = register_user(&app, "csv_b@example.com").await;

    // Bank/UPI CSV with Debit/Credit columns, UPI narration, intra-batch duplicate, and a credit row
    let bank_csv = "\
Date,Narration,Ref No,Debit,Credit
01/12/2026,UPI/DR/9001/ZEPTO/HDFC/zepto@ybl/Groceries,UTR1001,\"₹1,250.00\",
01/12/2026,UPI/DR/9001/ZEPTO/HDFC/zepto@ybl/Groceries,UTR1001,\"₹1,250.00\",
02/12/2026,UPI/DR/9002/SWIGGY/ICICI/swiggy@icici/Dinner,UTR1002,420.00,
03/12/2026,SALARY CREDIT,SAL001,,95000.00
04/12/2026,BESCOM ELECTRICITY BILL,BILL99,1800.00,
05/12/2026,APOLLO PHARMACY,MED55,350.00,
";

    // Upload raw text/csv
    let req = Request::builder()
        .method("POST")
        .uri("/api/expenses/import-csv")
        .header(header::CONTENT_TYPE, "text/csv")
        .header(header::COOKIE, &cookie_a)
        .body(Body::from(bank_csv))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    assert_eq!(body["imported_count"], 4);
    assert_eq!(body["duplicate_count"], 1);
    assert_eq!(body["skipped_count"], 1);

    let expenses = body["expenses"].as_array().unwrap();
    assert_eq!(expenses[0]["merchant"], "ZEPTO");
    assert_eq!(expenses[0]["category"], "groceries");
    assert_eq!(expenses[0]["amount"], 1250.0);
    assert_eq!(expenses[1]["merchant"], "SWIGGY");
    assert_eq!(expenses[1]["category"], "dining");
    assert_eq!(expenses[2]["category"], "utilities");
    assert_eq!(expenses[3]["category"], "health");

    // Re-importing the exact same CSV for User A via JSON skips all 4 as duplicates
    let reimport = post_json(
        &app,
        "/api/expenses/import-csv",
        json!({ "csv": bank_csv, "currency": "INR" }),
        Some(&cookie_a),
    )
    .await;
    assert_eq!(reimport.status(), StatusCode::OK);
    let reimport_body = json_body(reimport).await;
    assert_eq!(reimport_body["imported_count"], 0);
    assert_eq!(reimport_body["duplicate_count"], 5);
    assert_eq!(reimport_body["skipped_count"], 1);

    // User B importing the same CSV gets all 4 imported in User B's own isolated scope
    let import_b = post_json(
        &app,
        "/api/expenses/import-csv",
        json!({ "csv": bank_csv }),
        Some(&cookie_b),
    )
    .await;
    assert_eq!(import_b.status(), StatusCode::OK);
    assert_eq!(json_body(import_b).await["imported_count"], 4);
}

#[tokio::test]
async fn budget_allocations_and_monthly_spend_isolation() {
    let app = setup_app().await;
    let cookie_a = register_user(&app, "budget_a@example.com").await;
    let cookie_b = register_user(&app, "budget_b@example.com").await;

    let today = chrono::Utc::now().format("%Y-%m-%d").to_string();

    // User A logs current-month expenses
    let _ = post_json(
        &app,
        "/api/expenses",
        json!({
            "merchant": "BigBasket",
            "amount": 1500.0,
            "occurred_at": today
        }),
        Some(&cookie_a),
    )
    .await;
    let _ = post_json(
        &app,
        "/api/expenses",
        json!({
            "merchant": "Blinkit",
            "amount": 500.0,
            "occurred_at": today
        }),
        Some(&cookie_a),
    )
    .await;

    // User B logs current-month grocery expense (must not affect User A's spent_this_month)
    let _ = post_json(
        &app,
        "/api/expenses",
        json!({
            "merchant": "Zepto",
            "amount": 9999.0,
            "occurred_at": today
        }),
        Some(&cookie_b),
    )
    .await;

    // User A sets budget allocations via PUT /api/budget
    let put_a = send_with_cookie(
        &app,
        "PUT",
        "/api/budget",
        Some(json!({
            "allocations": [
                { "category": "Groceries", "monthly_limit": 12000.0, "weekly_limit": 3000.0 },
                { "category": "Dining", "monthly_limit": 4000.0 }
            ]
        })),
        Some(&cookie_a),
    )
    .await;
    assert_eq!(put_a.status(), StatusCode::OK);
    let budget_a = json_body(put_a).await;
    assert_eq!(budget_a["monthly_income"], 100000.0);
    assert_eq!(budget_a["weekly_grocery_cap"], 3000.0);
    assert_eq!(budget_a["total_allocated"], 16000.0);

    let allocs = budget_a["allocations"].as_array().unwrap();
    assert_eq!(allocs.len(), 2);
    // Ordered alphabetically: dining, groceries
    assert_eq!(allocs[0]["category"], "dining");
    assert_eq!(allocs[0]["spent_this_month"], 0.0);
    assert_eq!(allocs[1]["category"], "groceries");
    assert_eq!(allocs[1]["monthly_limit"], 12000.0);
    assert_eq!(allocs[1]["weekly_limit"], 3000.0);
    assert_eq!(allocs[1]["spent_this_month"], 2000.0);

    // User B's budget has 0 allocations
    let get_b = send_with_cookie(&app, "GET", "/api/budget", None, Some(&cookie_b)).await;
    assert_eq!(get_b.status(), StatusCode::OK);
    let budget_b = json_body(get_b).await;
    assert_eq!(budget_b["total_allocated"], 0.0);
    assert_eq!(budget_b["allocations"].as_array().unwrap().len(), 0);

    // Duplicate category in PUT /api/budget -> 400 Bad Request
    let dup_cat = send_with_cookie(
        &app,
        "PUT",
        "/api/budget",
        Some(json!({
            "allocations": [
                { "category": "groceries", "monthly_limit": 5000.0 },
                { "category": "Groceries", "monthly_limit": 6000.0 }
            ]
        })),
        Some(&cookie_a),
    )
    .await;
    assert_eq!(dup_cat.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn expenses_filtering_and_csv_type_column_zero_amount() {
    let app = setup_app().await;

    assert_eq!(
        send_with_cookie(&app, "GET", "/api/budget", None, None)
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        post_json(&app, "/api/expenses/import-csv", json!({ "csv": "Date,Merchant,Amount\n" }), None)
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );

    let cookie = register_user(&app, "filter_user@example.com").await;

    let csv_payload = "\
Date,Merchant,Type,Amount
2026-12-01,Zepto,DR,100.00
2026-12-02,Swiggy,DR,0.00
2026-12-03,Refund,CR,50.00
2026-12-04,Uber,DR,250.00
";
    let import_resp = post_json(
        &app,
        "/api/expenses/import-csv",
        json!({ "csv": csv_payload }),
        Some(&cookie),
    )
    .await;
    assert_eq!(import_resp.status(), StatusCode::OK);
    let import_body = json_body(import_resp).await;
    assert_eq!(import_body["imported_count"], 2);
    assert_eq!(import_body["skipped_count"], 2);

    let filtered = send_with_cookie(
        &app,
        "GET",
        "/api/expenses?from=2026-12-02&to=2026-12-05&limit=1&offset=0",
        None,
        Some(&cookie),
    )
    .await;
    assert_eq!(filtered.status(), StatusCode::OK);
    let filtered_body = json_body(filtered).await;
    assert_eq!(filtered_body["count"], 1);
    assert_eq!(filtered_body["expenses"][0]["merchant"], "Uber");
}
