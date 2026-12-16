use std::collections::{HashMap, HashSet};

use axum::{
    body::Bytes,
    extract::{Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{Html, IntoResponse, Response},
    Json,
};
use axum_extra::extract::cookie::CookieJar;
use chrono::{Datelike, Duration as ChronoDuration, NaiveDate, TimeZone, Utc, Weekday};
use uuid::Uuid;

use crate::{
    auth::{
        build_clear_cookie, build_session_cookie, generate_session_token, hash_password,
        hash_session_token, verify_password, AuthUser, SESSION_COOKIE_NAME, SESSION_TTL_DAYS,
    },
    categorize::{
        categorize_merchant, compute_dedup_hash, normalize_category, parse_bank_csv,
        parse_flexible_datetime,
    },
    error::AppError,
    llm,
    models::{
        AddSmartCartItemRequest, AddSmartCartItemResponse, ApproveSmartCartRequest,
        ApproveSmartCartResponse, AuditLogEntry, AuditTrailQuery, AuditTrailResponse, AuthResponse,
        AutoBuildCartRequest, BudgetAllocationRow,
        BudgetAllocationView, BudgetResponse, CartModificationLog, CategorySpendSummary,
        CleanDuplicatesResponse, CreateExpenseRequest, DeleteCadenceProfileResponse,
        DeleteExpenseQuery, ExpenseFilterQuery, ExpenseListResponse, FailedCartItemDetail,
        GetSmartCartQuery, GuidanceAskRequest, GuidanceContextSnapshot, GuidanceResponse,
        ImportCsvJsonRequest, ImportCsvResponse, LiveZeptoCart, LiveZeptoCartItem, LoginRequest,
        LogoutResponse, OverviewMetricsResponse, PatchCadenceProfileRequest,
        PatchCadenceProfileResponse, PatchExpenseRequest, PatchSmartCartItemRequest,
        PatchSmartCartItemResponse, Profile, ProfileBudgetResponse, RecurringBillItem,
        RecurringBillsResponse, RegisterRequest, SkuCadenceProfile, SmartCartItem,
        SmartCartOrder, SmartCartView, SyncZeptoRequest, SyncZeptoResponse, SyncedCartItemDetail,
        Transaction, UpdateBudgetRequest, UpdateProfileBudgetRequest, UpdateProfileRequest,
        UserPublic, UserRow, ZeptoAccountProofResponse, ZeptoAuthUrlResponse, ZeptoCallbackQuery,
        ZeptoCheckoutLinkRequest, ZeptoCheckoutLinkResponse, ZeptoHandoffLink,
        ZeptoOAuthStateRow, ZeptoOAuthTokenRow, ZeptoOrderStatusQuery, ZeptoOrderStatusResponse,
        ZeptoPastOrderSummary, ZeptoSavedAddressSummary, DEFAULT_ZEPTO_DEVICE_ID,
    },
    zepto_mcp::{
        build_zepto_authorize_url, build_zepto_item_search_url, build_zepto_search_handoff_url,
        discover_zepto_oauth, exchange_zepto_oauth_code, generate_pkce_and_state,
        HistoryCartCandidate, ZeptoMcpSession, ZeptoSyncError, DEFAULT_HOUSEHOLD_STAPLES,
        ZEPTO_CHECKOUT_URL, ZEPTO_DIRECT_URL,
    },
    AppState,
};

pub(crate) fn new_trace_id() -> String {
    let raw = Uuid::new_v4().simple().to_string();
    format!("tr-{}", &raw[..12])
}

pub(crate) async fn record_audit_log(
    state: &AppState,
    user_id: &str,
    trace_id: Option<&str>,
    action: &str,
    details: String,
) {
    let tid = trace_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(new_trace_id);
    let entry = AuditLogEntry {
        id: Uuid::new_v4().to_string(),
        trace_id: tid,
        user_id: user_id.to_string(),
        action: action.to_string(),
        details,
        created_at: Utc::now(),
    };
    if let Err(err) = state.db.insert_audit_log(&entry).await {
        tracing::warn!(user_id = %user_id, action = %action, error = ?err, "Failed to persist audit log");
    }
}

fn normalize_email(raw: &str) -> Result<String, AppError> {
    let email = raw.trim().to_lowercase();
    let Some((local, domain)) = email.split_once('@') else {
        return Err(AppError::Validation("Invalid email address".to_string()));
    };
    if local.is_empty()
        || domain.is_empty()
        || !domain.contains('.')
        || email.chars().any(char::is_whitespace)
    {
        return Err(AppError::Validation("Invalid email address".to_string()));
    }
    Ok(email)
}

fn validate_password(password: &str) -> Result<(), AppError> {
    if password.len() < 8 {
        return Err(AppError::Validation(
            "Password must be at least 8 characters".to_string(),
        ));
    }
    if password.len() > 128 {
        return Err(AppError::Validation(
            "Password must be at most 128 characters".to_string(),
        ));
    }
    Ok(())
}

fn validate_non_negative(value: f64, field: &str) -> Result<f64, AppError> {
    if !value.is_finite() || value < 0.0 {
        return Err(AppError::Validation(format!(
            "{field} must be a non-negative finite number"
        )));
    }
    Ok(value)
}

async fn issue_session(
    state: &AppState,
    jar: CookieJar,
    user_id: &str,
) -> Result<(CookieJar, String), AppError> {
    let now = Utc::now();
    let expires_at = now + ChronoDuration::days(SESSION_TTL_DAYS);
    let session_id = Uuid::new_v4().to_string();
    let (raw_token, token_hash) = generate_session_token();

    state
        .db
        .create_session(&session_id, user_id, &token_hash, expires_at, now)
        .await?;

    let cookie = build_session_cookie(raw_token.clone(), state.cookie_secure);
    Ok((jar.add(cookie), raw_token))
}

pub async fn register(
    State(state): State<AppState>,
    jar: CookieJar,
    Json(payload): Json<RegisterRequest>,
) -> Result<(StatusCode, CookieJar, Json<AuthResponse>), AppError> {
    let email = normalize_email(&payload.email)?;
    validate_password(&payload.password)?;

    let monthly_income = validate_non_negative(
        payload.monthly_income.unwrap_or(0.0),
        "monthly_income",
    )?;
    let weekly_grocery_cap = validate_non_negative(
        payload.weekly_grocery_cap.unwrap_or(0.0),
        "weekly_grocery_cap",
    )?;

    let password_hash = hash_password(payload.password).await?;
    let now = Utc::now();
    let user_id = Uuid::new_v4().to_string();

    let user_row = UserRow {
        id: user_id.clone(),
        email: email.clone(),
        password_hash,
        created_at: now,
    };

    let profile = Profile {
        user_id: user_id.clone(),
        name: payload.name.unwrap_or_default().trim().to_string(),
        email: email.clone(),
        city: payload.city.unwrap_or_default().trim().to_string(),
        monthly_income,
        weekly_grocery_cap,
        zepto_device_id: normalize_zepto_device_id(payload.zepto_device_id),
        updated_at: now,
    };

    state.db.create_user_with_profile(&user_row, &profile).await?;
    let (jar, session_token) = issue_session(&state, jar, &user_id).await?;

    let user = UserPublic {
        id: user_row.id,
        email: user_row.email,
        created_at: user_row.created_at,
    };

    Ok((
        StatusCode::CREATED,
        jar,
        Json(AuthResponse {
            user,
            profile,
            session_token: Some(session_token),
        }),
    ))
}

pub async fn login(
    State(state): State<AppState>,
    jar: CookieJar,
    Json(payload): Json<LoginRequest>,
) -> Result<(StatusCode, CookieJar, Json<AuthResponse>), AppError> {
    let email = normalize_email(&payload.email).map_err(|_| AppError::Unauthorized)?;
    let user_row = state
        .db
        .find_user_by_email(&email)
        .await?
        .ok_or(AppError::Unauthorized)?;

    let valid = verify_password(payload.password, user_row.password_hash).await?;
    if !valid {
        return Err(AppError::Unauthorized);
    }

    let (jar, session_token) = issue_session(&state, jar, &user_row.id).await?;
    let profile = state
        .db
        .get_profile_for_user(&user_row.id)
        .await?
        .ok_or(AppError::NotFound)?;

    let user = UserPublic {
        id: user_row.id,
        email: user_row.email,
        created_at: user_row.created_at,
    };

    Ok((
        StatusCode::OK,
        jar,
        Json(AuthResponse {
            user,
            profile,
            session_token: Some(session_token),
        }),
    ))
}

pub async fn logout(
    State(state): State<AppState>,
    jar: CookieJar,
) -> Result<(StatusCode, CookieJar, Json<LogoutResponse>), AppError> {
    if let Some(cookie) = jar.get(SESSION_COOKIE_NAME) {
        let token = cookie.value().trim();
        if !token.is_empty() {
            let token_hash = hash_session_token(token);
            state.db.delete_session_by_hash(&token_hash).await?;
        }
    }

    let jar = jar.add(build_clear_cookie(state.cookie_secure));
    Ok((
        StatusCode::OK,
        jar,
        Json(LogoutResponse {
            status: "logged_out",
        }),
    ))
}

pub async fn me(auth_user: AuthUser) -> Json<UserPublic> {
    Json(auth_user.user)
}

pub async fn get_profile(
    State(state): State<AppState>,
    auth_user: AuthUser,
) -> Result<Json<Profile>, AppError> {
    let profile = state
        .db
        .get_profile_for_user(&auth_user.user.id)
        .await?
        .ok_or(AppError::NotFound)?;
    Ok(Json(profile))
}

pub async fn update_profile(
    State(state): State<AppState>,
    auth_user: AuthUser,
    Json(payload): Json<UpdateProfileRequest>,
) -> Result<Json<Profile>, AppError> {
    let mut profile = state
        .db
        .get_profile_for_user(&auth_user.user.id)
        .await?
        .ok_or(AppError::NotFound)?;

    if let Some(name) = payload.name {
        profile.name = name.trim().to_string();
    }
    if let Some(email) = payload.email {
        profile.email = normalize_email(&email)?;
    }
    if let Some(city) = payload.city {
        profile.city = city.trim().to_string();
    }
    if let Some(monthly_income) = payload.monthly_income {
        profile.monthly_income = validate_non_negative(monthly_income, "monthly_income")?;
    }
    if let Some(weekly_grocery_cap) = payload.weekly_grocery_cap {
        profile.weekly_grocery_cap =
            validate_non_negative(weekly_grocery_cap, "weekly_grocery_cap")?;
    }
    if let Some(zepto_device_id) = payload.zepto_device_id {
        profile.zepto_device_id = normalize_zepto_device_id(Some(zepto_device_id));
    }
    profile.updated_at = Utc::now();

    let updated = state.db.update_profile_for_user(&profile).await?;
    Ok(Json(updated))
}

fn normalize_zepto_device_id(raw: Option<String>) -> String {
    raw.as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_ZEPTO_DEVICE_ID)
        .to_string()
}

fn normalize_currency(raw: Option<String>) -> Result<String, AppError> {
    let cur = raw.unwrap_or_else(|| "INR".to_string()).trim().to_ascii_uppercase();
    if cur.is_empty() || cur.len() > 8 || !cur.chars().all(|c| c.is_ascii_alphabetic()) {
        return Err(AppError::Validation("Invalid currency code".to_string()));
    }
    Ok(cur)
}

fn month_bounds_utc(raw: &str) -> Result<(chrono::DateTime<Utc>, chrono::DateTime<Utc>), AppError> {
    let trimmed = raw.trim();
    let (year_s, month_s) = trimmed
        .split_once('-')
        .ok_or_else(|| AppError::Validation("month must be formatted as YYYY-MM".to_string()))?;
    let year: i32 = year_s
        .parse()
        .map_err(|_| AppError::Validation("Invalid year in month filter".to_string()))?;
    let month: u32 = month_s
        .parse()
        .map_err(|_| AppError::Validation("Invalid month in month filter".to_string()))?;
    if !(1..=12).contains(&month) {
        return Err(AppError::Validation("month must be between 01 and 12".to_string()));
    }
    let start_date = NaiveDate::from_ymd_opt(year, month, 1)
        .ok_or_else(|| AppError::Validation("Invalid month start date".to_string()))?;
    let (next_year, next_month) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    let end_date = NaiveDate::from_ymd_opt(next_year, next_month, 1)
        .ok_or_else(|| AppError::Validation("Invalid month end date".to_string()))?;
    let start_dt = Utc.from_utc_datetime(&start_date.and_hms_opt(0, 0, 0).unwrap());
    let end_dt = Utc.from_utc_datetime(&end_date.and_hms_opt(0, 0, 0).unwrap())
        - ChronoDuration::microseconds(1);
    Ok((start_dt, end_dt))
}

pub async fn list_expenses(
    State(state): State<AppState>,
    auth_user: AuthUser,
    Query(filter): Query<ExpenseFilterQuery>,
) -> Result<Json<ExpenseListResponse>, AppError> {
    let category = filter
        .category
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(normalize_category);
    let search = filter
        .search
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let month_bounds = filter
        .month
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(month_bounds_utc)
        .transpose()?;
    let from = filter
        .from
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(parse_flexible_datetime)
        .transpose()?
        .or_else(|| month_bounds.map(|b| b.0));
    let to = filter
        .to
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(parse_flexible_datetime)
        .transpose()?
        .or_else(|| month_bounds.map(|b| b.1));
    let limit = filter.limit.unwrap_or(100).clamp(1, 500);
    let offset = filter.offset.unwrap_or(0).max(0);

    let expenses = state
        .db
        .list_expenses_for_user(
            &auth_user.user.id,
            category.as_deref(),
            search.as_deref(),
            from,
            to,
            limit,
            offset,
        )
        .await?;

    let count = expenses.len();
    let total_amount = expenses
        .iter()
        .filter(|e| !e.excluded_from_spend)
        .map(|e| e.amount)
        .sum();

    Ok(Json(ExpenseListResponse {
        expenses,
        count,
        total_amount,
    }))
}

pub async fn create_expense(
    State(state): State<AppState>,
    auth_user: AuthUser,
    Json(payload): Json<CreateExpenseRequest>,
) -> Result<(StatusCode, Json<Transaction>), AppError> {
    let merchant = payload.merchant.trim().to_string();
    if merchant.is_empty() {
        return Err(AppError::Validation("merchant must not be empty".to_string()));
    }
    if !payload.amount.is_finite() || payload.amount <= 0.0 {
        return Err(AppError::Validation(
            "amount must be a finite number greater than 0".to_string(),
        ));
    }

    let description = payload.description.unwrap_or_default().trim().to_string();
    let category = match payload
        .category
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(cat) => normalize_category(cat),
        None => categorize_merchant(&merchant, &description).to_string(),
    };
    let occurred_at = match payload
        .occurred_at
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => parse_flexible_datetime(raw)?,
        None => Utc::now(),
    };
    let currency = normalize_currency(payload.currency)?;

    let tx_row = Transaction {
        id: Uuid::new_v4().to_string(),
        user_id: auth_user.user.id,
        occurred_at,
        merchant,
        description,
        category,
        amount: payload.amount,
        currency,
        source: "manual".to_string(),
        external_ref: None,
        dedup_hash: None,
        excluded_from_spend: false,
        created_at: Utc::now(),
    };

    state.db.insert_expense(&tx_row).await?;
    record_audit_log(
        &state,
        &tx_row.user_id,
        None,
        "transaction_categorization",
        format!(
            "Categorized '{}' (₹{:.2}) as '{}'",
            tx_row.merchant, tx_row.amount, tx_row.category
        ),
    )
    .await;
    Ok((StatusCode::CREATED, Json(tx_row)))
}

async fn delete_expense_inner(
    state: &AppState,
    user_id: &str,
    expense_id: &str,
) -> Result<StatusCode, AppError> {
    let id = expense_id.trim();
    if id.is_empty() {
        return Err(AppError::Validation("expense id is required".to_string()));
    }
    let deleted = state.db.delete_expense_for_user(user_id, id).await?;
    if !deleted {
        return Err(AppError::NotFound);
    }
    Ok(StatusCode::NO_CONTENT)
}

pub async fn delete_expense_by_id(
    State(state): State<AppState>,
    auth_user: AuthUser,
    Path(id): Path<String>,
) -> Result<StatusCode, AppError> {
    delete_expense_inner(&state, &auth_user.user.id, &id).await
}

pub async fn delete_expense_query(
    State(state): State<AppState>,
    auth_user: AuthUser,
    Query(query): Query<DeleteExpenseQuery>,
) -> Result<StatusCode, AppError> {
    delete_expense_inner(&state, &auth_user.user.id, &query.id).await
}

pub async fn patch_expense(
    State(state): State<AppState>,
    auth_user: AuthUser,
    Path(id): Path<String>,
    Json(payload): Json<PatchExpenseRequest>,
) -> Result<Json<Transaction>, AppError> {
    let trimmed = id.trim();
    if trimmed.is_empty() {
        return Err(AppError::Validation("expense id is required".to_string()));
    }
    let excluded = payload.excluded_from_spend.ok_or_else(|| {
        AppError::Validation("excluded_from_spend is required".to_string())
    })?;
    let updated = state
        .db
        .set_expense_excluded_for_user(&auth_user.user.id, trimmed, excluded)
        .await?
        .ok_or(AppError::NotFound)?;
    Ok(Json(updated))
}

pub async fn clean_duplicate_test_expenses(
    State(state): State<AppState>,
    auth_user: AuthUser,
) -> Result<Json<CleanDuplicatesResponse>, AppError> {
    let deleted_count = state
        .db
        .clean_duplicate_test_expenses_for_user(&auth_user.user.id)
        .await?;
    Ok(Json(CleanDuplicatesResponse { deleted_count }))
}

fn is_recurring_bill_category_or_keyword(merchant: &str, category: &str) -> bool {
    if matches!(category, "utilities" | "bills" | "entertainment" | "health") {
        return true;
    }
    let low = merchant.to_ascii_lowercase();
    [
        "netflix",
        "spotify",
        "prime",
        "youtube",
        "hotstar",
        "jiohotstar",
        "airtel",
        "jio",
        "bescom",
        "tatapower",
        "tata power",
        "broadband",
        "fibernet",
        "rent",
        "nobroker",
        "maintenance",
        "mygate",
        "emi",
        "insurance",
        "sip",
        "gym",
        "cult",
        "icloud",
        "google one",
        "apple",
        "electricity",
        "water",
        "gas",
    ]
    .iter()
    .any(|kw| low.contains(kw))
}

pub async fn get_recurring_bills(
    State(state): State<AppState>,
    auth_user: AuthUser,
) -> Result<Json<RecurringBillsResponse>, AppError> {
    let txs = state
        .db
        .list_included_expenses_for_user(&auth_user.user.id, 1000)
        .await?;

    let mut by_merchant: HashMap<String, Vec<Transaction>> = HashMap::new();
    for tx in txs {
        if tx.category == "transfers" || tx.amount <= 0.0 {
            continue;
        }
        let key = tx.merchant.trim().to_ascii_lowercase();
        if key.is_empty() {
            continue;
        }
        by_merchant.entry(key).or_default().push(tx);
    }

    let mut bills: Vec<RecurringBillItem> = Vec::new();
    for (_key, mut list) in by_merchant {
        if list.len() < 2 {
            continue;
        }
        list.sort_by_key(|t| t.occurred_at);

        let mut months = HashSet::new();
        let mut min_amt = f64::INFINITY;
        let mut max_amt = 0.0f64;
        let mut sum_amt = 0.0f64;
        for item in &list {
            months.insert(item.occurred_at.format("%Y-%m").to_string());
            min_amt = min_amt.min(item.amount);
            max_amt = max_amt.max(item.amount);
            sum_amt += item.amount;
        }

        let distinct_months = months.len();
        let latest = list.last().unwrap();
        let is_bill_like = is_recurring_bill_category_or_keyword(&latest.merchant, &latest.category);
        let amount_consistent = min_amt > 0.0 && max_amt <= min_amt * 1.45;

        let qualifies =
            (distinct_months >= 2 && (amount_consistent || is_bill_like))
                || (list.len() >= 2 && is_bill_like && amount_consistent);
        if !qualifies {
            continue;
        }

        let mut gaps = Vec::new();
        for win in list.windows(2) {
            let gap = (win[1].occurred_at - win[0].occurred_at).num_days();
            if gap >= 5 {
                gaps.push(gap);
            }
        }
        let cadence_days = if !gaps.is_empty() {
            let avg_gap = gaps.iter().sum::<i64>() / (gaps.len() as i64);
            avg_gap.clamp(7, 90)
        } else {
            30
        };

        let typical_amount = ((sum_amt / list.len() as f64) * 100.0).round() / 100.0;
        let monthly_commitment = if cadence_days < 20 {
            ((typical_amount * (30.0 / cadence_days as f64)) * 100.0).round() / 100.0
        } else {
            typical_amount
        };
        let last_charged_at = latest.occurred_at;
        let next_expected_at = last_charged_at + ChronoDuration::days(cadence_days);
        let confidence = if distinct_months >= 2 || list.len() >= 3 {
            "high"
        } else {
            "medium"
        }
        .to_string();

        bills.push(RecurringBillItem {
            merchant: latest.merchant.clone(),
            category: latest.category.clone(),
            typical_amount,
            monthly_commitment,
            occurrences: list.len(),
            distinct_months,
            cadence_days,
            last_charged_at,
            next_expected_at,
            confidence,
        });
    }

    bills.sort_by(|a, b| {
        b.monthly_commitment
            .partial_cmp(&a.monthly_commitment)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.merchant.cmp(&b.merchant))
    });

    let total_monthly_commitments =
        ((bills.iter().map(|b| b.monthly_commitment).sum::<f64>()) * 100.0).round() / 100.0;
    let bill_count = bills.len();

    Ok(Json(RecurringBillsResponse {
        total_monthly_commitments,
        bill_count,
        bills,
    }))
}

pub async fn import_expenses_csv(
    State(state): State<AppState>,
    auth_user: AuthUser,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<ImportCsvResponse>, AppError> {
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();

    let (csv_text, currency) = if content_type.contains("application/json") {
        let req: ImportCsvJsonRequest = serde_json::from_slice(&body)
            .map_err(|e| AppError::Validation(format!("Invalid JSON payload: {e}")))?;
        (req.csv, normalize_currency(req.currency)?)
    } else {
        let text = String::from_utf8(body.to_vec())
            .map_err(|_| AppError::Validation("CSV body must be valid UTF-8".to_string()))?;
        (text, "INR".to_string())
    };

    let parsed = parse_bank_csv(&csv_text)?;
    let now = Utc::now();

    let candidates: Vec<Transaction> = parsed
        .rows
        .into_iter()
        .map(|row| {
            let dedup_ref = if row.category == "transfers" {
                None
            } else {
                row.external_ref.as_deref()
            };
            let dedup_desc = if row.category == "transfers" {
                ""
            } else {
                row.description.as_str()
            };
            let dedup_hash = compute_dedup_hash(
                &auth_user.user.id,
                row.occurred_at,
                row.amount,
                &row.merchant,
                dedup_desc,
                dedup_ref,
            );
            Transaction {
                id: Uuid::new_v4().to_string(),
                user_id: auth_user.user.id.clone(),
                occurred_at: row.occurred_at,
                merchant: row.merchant,
                description: row.description,
                category: row.category,
                amount: row.amount,
                currency: currency.clone(),
                source: "csv_import".to_string(),
                external_ref: row.external_ref,
                dedup_hash: Some(dedup_hash),
                excluded_from_spend: false,
                created_at: now,
            }
        })
        .collect();

    let (imported, duplicate_count) = state.db.import_expenses_dedup(&candidates).await?;
    let batch_trace_id = new_trace_id();
    record_audit_log(
        &state,
        &auth_user.user.id,
        Some(&batch_trace_id),
        "csv_upload",
        format!(
            "Uploaded CSV: imported {} transaction(s), skipped {} duplicate(s) and {} non-debit row(s)",
            imported.len(),
            duplicate_count,
            parsed.skipped_non_debit
        ),
    )
    .await;
    if !imported.is_empty() {
        let mut by_cat: HashMap<&str, usize> = HashMap::new();
        for tx in &imported {
            *by_cat.entry(tx.category.as_str()).or_insert(0) += 1;
        }
        let mut cat_parts: Vec<String> = by_cat
            .into_iter()
            .map(|(c, n)| format!("{c}: {n}"))
            .collect();
        cat_parts.sort();
        record_audit_log(
            &state,
            &auth_user.user.id,
            Some(&batch_trace_id),
            "transaction_categorization",
            format!(
                "Auto-categorized {} CSV row(s) [{}]",
                imported.len(),
                cat_parts.join(", ")
            ),
        )
        .await;
    }

    Ok(Json(ImportCsvResponse {
        imported_count: imported.len(),
        duplicate_count,
        skipped_count: parsed.skipped_non_debit,
        expenses: imported,
    }))
}

fn current_month_bounds_utc() -> Result<(chrono::DateTime<Utc>, chrono::DateTime<Utc>), AppError> {
    let now = Utc::now();
    let start_date = NaiveDate::from_ymd_opt(now.year(), now.month(), 1)
        .ok_or_else(|| AppError::Internal("invalid month start".to_string()))?;
    let (next_year, next_month) = if now.month() == 12 {
        (now.year() + 1, 1)
    } else {
        (now.year(), now.month() + 1)
    };
    let end_date = NaiveDate::from_ymd_opt(next_year, next_month, 1)
        .ok_or_else(|| AppError::Internal("invalid month end".to_string()))?;

    let start_dt = Utc.from_utc_datetime(&start_date.and_hms_opt(0, 0, 0).unwrap());
    let end_dt = Utc.from_utc_datetime(&end_date.and_hms_opt(0, 0, 0).unwrap());
    Ok((start_dt, end_dt))
}

async fn build_budget_response(state: &AppState, user_id: &str) -> Result<BudgetResponse, AppError> {
    let profile = state
        .db
        .get_profile_for_user(user_id)
        .await?
        .ok_or(AppError::NotFound)?;
    let rows = state.db.get_budget_allocations_for_user(user_id).await?;
    let (month_start, month_end) = current_month_bounds_utc()?;
    let spend_rows = state
        .db
        .get_monthly_spend_by_category(user_id, month_start, month_end)
        .await?;

    let spend_map: HashMap<String, f64> = spend_rows
        .into_iter()
        .map(|s| (s.category, s.total_spent))
        .collect();

    let mut total_allocated = 0.0;
    let allocations = rows
        .into_iter()
        .map(|row| {
            total_allocated += row.monthly_limit;
            let spent_this_month = spend_map.get(&row.category).copied().unwrap_or(0.0);
            BudgetAllocationView {
                id: row.id,
                user_id: row.user_id,
                category: row.category,
                monthly_limit: row.monthly_limit,
                weekly_limit: row.weekly_limit,
                spent_this_month,
                updated_at: row.updated_at,
            }
        })
        .collect();

    Ok(BudgetResponse {
        monthly_income: profile.monthly_income,
        weekly_grocery_cap: profile.weekly_grocery_cap,
        total_allocated,
        allocations,
    })
}

pub async fn get_budget(
    State(state): State<AppState>,
    auth_user: AuthUser,
) -> Result<Json<BudgetResponse>, AppError> {
    let response = build_budget_response(&state, &auth_user.user.id).await?;
    record_audit_log(
        &state,
        &auth_user.user.id,
        None,
        "budget_check",
        format!(
            "Updated {} category budget allocation(s); total allocated ₹{:.2}, weekly grocery cap ₹{:.2}",
            response.allocations.len(),
            response.total_allocated,
            response.weekly_grocery_cap
        ),
    )
    .await;
    Ok(Json(response))
}

fn days_in_month_utc(year: i32, month: u32) -> i64 {
    let (next_year, next_month) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    let start = NaiveDate::from_ymd_opt(year, month, 1).unwrap();
    let end = NaiveDate::from_ymd_opt(next_year, next_month, 1).unwrap();
    (end - start).num_days().max(1)
}

async fn build_overview_metrics(
    state: &AppState,
    user_id: &str,
) -> Result<OverviewMetricsResponse, AppError> {
    let profile = state
        .db
        .get_profile_for_user(user_id)
        .await?
        .ok_or(AppError::NotFound)?;

    let monthly_income = if profile.monthly_income > 0.0 {
        profile.monthly_income
    } else {
        90_000.0
    };

    let (month_start, month_end) = current_month_bounds_utc()?;
    let spend_rows = state
        .db
        .get_monthly_spend_by_category(user_id, month_start, month_end)
        .await?;
    let allocations = state.db.get_budget_allocations_for_user(user_id).await?;

    let mut spend_map: HashMap<String, f64> = HashMap::new();
    let mut month_to_date_spend = 0.0;
    for row in spend_rows {
        month_to_date_spend += row.total_spent;
        spend_map.insert(row.category, row.total_spent);
    }

    let alloc_map: HashMap<String, f64> = allocations
        .iter()
        .map(|a| (a.category.clone(), a.monthly_limit))
        .collect();

    let fixed_bills: f64 = allocations
        .iter()
        .filter(|a| {
            matches!(
                a.category.as_str(),
                "utilities" | "bills" | "rent" | "fixed_bills" | "emi" | "insurance"
            )
        })
        .map(|a| a.monthly_limit)
        .sum();

    let has_savings_row = allocations
        .iter()
        .any(|a| matches!(a.category.as_str(), "savings" | "savings_target" | "investments"));
    let savings_target = if has_savings_row {
        allocations
            .iter()
            .filter(|a| matches!(a.category.as_str(), "savings" | "savings_target" | "investments"))
            .map(|a| a.monthly_limit)
            .sum()
    } else {
        (monthly_income * 0.20).round()
    };

    let now = Utc::now();
    let total_days = days_in_month_utc(now.year(), now.month());
    let remaining_days_in_month = (total_days - i64::from(now.day()) + 1).max(1);

    let safe_pool = monthly_income - fixed_bills - savings_target - month_to_date_spend;
    let safe_to_spend_today =
        ((safe_pool / (remaining_days_in_month as f64)) * 100.0).round() / 100.0;
    let remaining_monthly_income = monthly_income - month_to_date_spend;
    let income_spend_pct = if monthly_income > 0.0 {
        ((month_to_date_spend / monthly_income) * 1000.0).round() / 10.0
    } else {
        0.0
    };

    let (week_start, week_end) = current_week_bounds_utc()?;
    let raw_cap = effective_weekly_grocery_cap(state, user_id).await?;
    let weekly_grocery_cap = if raw_cap > 0.0 { raw_cap } else { 3_000.0 };
    let (weekly_zepto_grocery_spend, weekly_csv_grocery_spend) = state
        .db
        .get_weekly_grocery_spend_breakdown(user_id, week_start, week_end)
        .await?;

    let cart_opt = state
        .db
        .get_smart_cart_for_user(user_id, None)
        .await?
        .filter(|o| matches!(o.status.as_str(), "draft" | "approved" | "synced" | "synced_via_mcp"));
    let (active_cart_status, active_cart_subtotal) = if let Some(cart) = cart_opt {
        let items = state
            .db
            .list_smart_cart_items(user_id, &cart.id, false)
            .await?;
        let sub: f64 = items.iter().map(|i| i.line_total).sum();
        (Some(cart.status), sub)
    } else {
        (None, 0.0)
    };

    let draft_addition = if active_cart_status.as_deref() == Some("draft") {
        active_cart_subtotal
    } else {
        0.0
    };
    let weekly_grocery_total =
        weekly_zepto_grocery_spend + weekly_csv_grocery_spend + draft_addition;
    let weekly_grocery_pct = if weekly_grocery_cap > 0.0 {
        ((weekly_grocery_total / weekly_grocery_cap) * 1000.0).round() / 10.0
    } else {
        0.0
    };

    let mut all_categories: HashSet<String> = spend_map.keys().cloned().collect();
    for k in alloc_map.keys() {
        all_categories.insert(k.clone());
    }
    let mut top_categories: Vec<CategorySpendSummary> = all_categories
        .into_iter()
        .filter(|cat| !matches!(cat.as_str(), "fixed_bills" | "savings_target" | "savings"))
        .map(|cat| CategorySpendSummary {
            spent_this_month: spend_map.get(&cat).copied().unwrap_or(0.0),
            monthly_limit: alloc_map.get(&cat).copied(),
            category: cat,
        })
        .collect();
    top_categories.sort_by(|a, b| {
        b.spent_this_month
            .partial_cmp(&a.spent_this_month)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.category.cmp(&b.category))
    });
    top_categories.truncate(6);

    Ok(OverviewMetricsResponse {
        monthly_income,
        fixed_bills,
        savings_target,
        month_to_date_spend,
        remaining_monthly_income,
        remaining_days_in_month,
        safe_to_spend_today,
        income_spend_pct,
        weekly_grocery_cap,
        weekly_csv_grocery_spend,
        weekly_zepto_grocery_spend,
        active_cart_subtotal,
        active_cart_status,
        weekly_grocery_total,
        weekly_grocery_pct,
        top_categories,
    })
}

pub async fn get_overview(
    State(state): State<AppState>,
    auth_user: AuthUser,
) -> Result<Json<OverviewMetricsResponse>, AppError> {
    let overview = build_overview_metrics(&state, &auth_user.user.id).await?;
    Ok(Json(overview))
}

pub async fn get_audit_trail(
    State(state): State<AppState>,
    auth_user: AuthUser,
    Query(query): Query<AuditTrailQuery>,
) -> Result<Json<AuditTrailResponse>, AppError> {
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let logs = state
        .db
        .list_audit_logs_for_user(&auth_user.user.id, limit)
        .await?;
    Ok(Json(AuditTrailResponse {
        count: logs.len(),
        logs,
    }))
}

pub async fn update_profile_budget(
    State(state): State<AppState>,
    auth_user: AuthUser,
    Json(payload): Json<UpdateProfileBudgetRequest>,
) -> Result<Json<ProfileBudgetResponse>, AppError> {
    let user_id = &auth_user.user.id;
    let now = Utc::now();

    let mut profile = state
        .db
        .get_profile_for_user(user_id)
        .await?
        .ok_or(AppError::NotFound)?;

    if let Some(name) = payload.name {
        profile.name = name.trim().to_string();
    }
    if let Some(email) = payload.email {
        profile.email = normalize_email(&email)?;
    }
    if let Some(city) = payload.city {
        profile.city = city.trim().to_string();
    }
    if let Some(monthly_income) = payload.monthly_income {
        profile.monthly_income = validate_non_negative(monthly_income, "monthly_income")?;
    }
    if let Some(weekly_grocery_cap) = payload.weekly_grocery_cap {
        profile.weekly_grocery_cap =
            validate_non_negative(weekly_grocery_cap, "weekly_grocery_cap")?;
    }
    if let Some(zepto_device_id) = payload.zepto_device_id {
        profile.zepto_device_id = normalize_zepto_device_id(Some(zepto_device_id));
    }
    profile.updated_at = now;

    let updated_profile = state.db.update_profile_for_user(&profile).await?;

    let existing_allocs = state.db.get_budget_allocations_for_user(user_id).await?;
    let mut rows: Vec<BudgetAllocationRow> = if let Some(input_allocs) = payload.allocations {
        let mut seen = HashSet::new();
        let mut built = Vec::with_capacity(input_allocs.len());
        for item in input_allocs {
            let raw_cat = item.category.trim();
            if raw_cat.is_empty() {
                return Err(AppError::Validation(
                    "allocation category must not be empty".to_string(),
                ));
            }
            let category = normalize_category(raw_cat);
            if !seen.insert(category.clone()) {
                return Err(AppError::Validation(format!(
                    "duplicate allocation category: {category}"
                )));
            }
            let monthly_limit = validate_non_negative(item.monthly_limit, "monthly_limit")?;
            let weekly_limit = item
                .weekly_limit
                .map(|w| validate_non_negative(w, "weekly_limit"))
                .transpose()?;
            built.push(BudgetAllocationRow {
                id: Uuid::new_v4().to_string(),
                user_id: user_id.clone(),
                category,
                monthly_limit,
                weekly_limit,
                updated_at: now,
            });
        }
        for prev in &existing_allocs {
            if matches!(prev.category.as_str(), "fixed_bills" | "savings_target")
                && !seen.contains(&prev.category)
            {
                let mut kept = prev.clone();
                kept.updated_at = now;
                built.push(kept);
                seen.insert(prev.category.clone());
            }
        }
        built
    } else {
        existing_allocs
    };

    if let Some(fb) = payload.fixed_bills {
        let fb_valid = validate_non_negative(fb, "fixed_bills")?;
        if let Some(existing) = rows.iter_mut().find(|r| r.category == "fixed_bills") {
            existing.monthly_limit = fb_valid;
            existing.updated_at = now;
        } else {
            rows.push(BudgetAllocationRow {
                id: Uuid::new_v4().to_string(),
                user_id: user_id.clone(),
                category: "fixed_bills".to_string(),
                monthly_limit: fb_valid,
                weekly_limit: None,
                updated_at: now,
            });
        }
    }

    if let Some(sg) = payload.monthly_savings_goal {
        let sg_valid = validate_non_negative(sg, "monthly_savings_goal")?;
        if let Some(existing) = rows
            .iter_mut()
            .find(|r| r.category == "savings_target" || r.category == "savings")
        {
            existing.monthly_limit = sg_valid;
            existing.updated_at = now;
        } else {
            rows.push(BudgetAllocationRow {
                id: Uuid::new_v4().to_string(),
                user_id: user_id.clone(),
                category: "savings_target".to_string(),
                monthly_limit: sg_valid,
                weekly_limit: None,
                updated_at: now,
            });
        }
    }

    if payload.weekly_grocery_cap.is_some() {
        let cap = updated_profile.weekly_grocery_cap;
        if let Some(groc) = rows.iter_mut().find(|r| r.category == "groceries") {
            groc.weekly_limit = Some(cap);
            groc.updated_at = now;
        }
    }

    state
        .db
        .replace_budget_allocations_for_user(user_id, &rows)
        .await?;

    let budget = build_budget_response(&state, user_id).await?;
    let overview = build_overview_metrics(&state, user_id).await?;

    record_audit_log(
        &state,
        user_id,
        None,
        "budget_check",
        format!(
            "Updated budget baselines: monthly income ₹{:.2}, weekly grocery cap ₹{:.2}, safe-to-spend ₹{:.2}/day",
            updated_profile.monthly_income,
            updated_profile.weekly_grocery_cap,
            overview.safe_to_spend_today
        ),
    )
    .await;

    Ok(Json(ProfileBudgetResponse {
        profile: updated_profile,
        budget,
        fixed_bills: overview.fixed_bills,
        monthly_savings_goal: overview.savings_target,
        overview,
    }))
}

pub async fn update_budget(
    State(state): State<AppState>,
    auth_user: AuthUser,
    Json(payload): Json<UpdateBudgetRequest>,
) -> Result<Json<BudgetResponse>, AppError> {
    let now = Utc::now();
    let mut seen = HashSet::new();
    let mut rows = Vec::with_capacity(payload.allocations.len());

    for item in payload.allocations {
        let raw_cat = item.category.trim();
        if raw_cat.is_empty() {
            return Err(AppError::Validation(
                "allocation category must not be empty".to_string(),
            ));
        }
        let category = normalize_category(raw_cat);
        if !seen.insert(category.clone()) {
            return Err(AppError::Validation(format!(
                "duplicate allocation category: {category}"
            )));
        }

        let monthly_limit = validate_non_negative(item.monthly_limit, "monthly_limit")?;
        let weekly_limit = item
            .weekly_limit
            .map(|w| validate_non_negative(w, "weekly_limit"))
            .transpose()?;

        rows.push(BudgetAllocationRow {
            id: Uuid::new_v4().to_string(),
            user_id: auth_user.user.id.clone(),
            category,
            monthly_limit,
            weekly_limit,
            updated_at: now,
        });
    }

    state
        .db
        .replace_budget_allocations_for_user(&auth_user.user.id, &rows)
        .await?;

    let response = build_budget_response(&state, &auth_user.user.id).await?;
    record_audit_log(
        &state,
        &auth_user.user.id,
        None,
        "budget_check",
        format!(
            "Updated {} category budget allocation(s); total allocated ₹{:.2}, weekly grocery cap ₹{:.2}",
            response.allocations.len(),
            response.total_allocated,
            response.weekly_grocery_cap
        ),
    )
    .await;
    Ok(Json(response))
}

pub(crate) fn current_week_bounds_utc() -> Result<(chrono::DateTime<Utc>, chrono::DateTime<Utc>), AppError> {
    let today = Utc::now().date_naive();
    let monday = today.week(Weekday::Mon).first_day();
    let next_monday = monday + ChronoDuration::days(7);
    let start_ndt = monday
        .and_hms_opt(0, 0, 0)
        .ok_or_else(|| AppError::Internal("invalid week start".to_string()))?;
    let end_ndt = next_monday
        .and_hms_opt(0, 0, 0)
        .ok_or_else(|| AppError::Internal("invalid week end".to_string()))?;
    Ok((
        Utc.from_utc_datetime(&start_ndt),
        Utc.from_utc_datetime(&end_ndt),
    ))
}

pub(crate) async fn effective_weekly_grocery_cap(state: &AppState, user_id: &str) -> Result<f64, AppError> {
    if let Some(limit) = state.db.get_grocery_weekly_cap_override(user_id).await? {
        if limit > 0.0 {
            return Ok(limit);
        }
    }
    let profile = state
        .db
        .get_profile_for_user(user_id)
        .await?
        .ok_or(AppError::NotFound)?;
    Ok(profile.weekly_grocery_cap)
}

pub(crate) fn evaluate_weekly_budget(weekly_cap: f64, projected_week_spend: f64) -> (bool, Option<String>) {
    if weekly_cap > 0.0 && projected_week_spend > weekly_cap {
        let over_by = projected_week_spend - weekly_cap;
        (
            true,
            Some(format!(
                "Projected weekly grocery spend (₹{projected_week_spend:.2}) exceeds weekly cap (₹{weekly_cap:.2}) by ₹{over_by:.2}"
            )),
        )
    } else {
        (false, None)
    }
}

fn parse_optional_json<T: serde::de::DeserializeOwned + Default>(
    body: &Bytes,
) -> Result<T, AppError> {
    if body.iter().all(|b| b.is_ascii_whitespace()) {
        return Ok(T::default());
    }
    serde_json::from_slice(body)
        .map_err(|e| AppError::Validation(format!("Invalid JSON payload: {e}")))
}

async fn build_smart_cart_view(
    state: &AppState,
    user_id: &str,
    mut order: SmartCartOrder,
    include_removed: bool,
) -> Result<SmartCartView, AppError> {
    let items = state
        .db
        .list_smart_cart_items(user_id, &order.id, include_removed)
        .await?;
    let cadence_profiles = state
        .db
        .list_sku_cadence_profiles_for_user(user_id)
        .await?;
    let recent_modifications = state
        .db
        .list_cart_modification_logs(user_id, &order.id, 50)
        .await?;

    if order.status == "draft" {
        let active_subtotal: f64 = if include_removed {
            items
                .iter()
                .filter(|i| !i.is_removed)
                .map(|i| i.line_total)
                .sum()
        } else {
            items.iter().map(|i| i.line_total).sum()
        };
        let (week_start, week_end) = current_week_bounds_utc()?;
        let weekly_cap = effective_weekly_grocery_cap(state, user_id).await?;
        let spent_this_week = state
            .db
            .get_weekly_grocery_spend(user_id, week_start, week_end)
            .await?;
        let projected = spent_this_week + active_subtotal;
        let (budget_warning, warning_message) = evaluate_weekly_budget(weekly_cap, projected);

        order.subtotal = active_subtotal;
        order.weekly_grocery_cap = weekly_cap;
        order.spent_this_week = spent_this_week;
        order.projected_week_spend = projected;
        order.budget_warning = budget_warning;
        order.warning_message = warning_message;
    }

    Ok(SmartCartView {
        id: order.id,
        user_id: order.user_id,
        status: order.status,
        catalog_source: order.source.clone(),
        source: order.source,
        currency: order.currency,
        subtotal: order.subtotal,
        weekly_grocery_cap: order.weekly_grocery_cap,
        spent_this_week: order.spent_this_week,
        projected_week_spend: order.projected_week_spend,
        budget_warning: order.budget_warning,
        warning_message: order.warning_message,
        transaction_id: order.transaction_id,
        approved_at: order.approved_at,
        created_at: order.created_at,
        updated_at: order.updated_at,
        items,
        cadence_profiles,
        recent_modifications,
    })
}

async fn connect_authenticated_zepto_session<'a>(
    state: &'a AppState,
    user_id: &str,
) -> Option<(ZeptoMcpSession<'a>, String, Option<String>)> {
    let token = state
        .db
        .get_zepto_oauth_token_for_user(user_id)
        .await
        .ok()??;
    if token.access_token.trim().is_empty() || is_sandbox_zepto_token(&token) {
        return None;
    }
    if let Some(exp) = token.expires_at {
        if exp <= Utc::now() {
            return None;
        }
    }

    let profile = state.db.get_profile_for_user(user_id).await.ok()??;
    let saved_device_id = if profile.zepto_device_id.trim().is_empty() {
        DEFAULT_ZEPTO_DEVICE_ID.to_string()
    } else {
        profile.zepto_device_id.trim().to_string()
    };
    let city = (!profile.city.trim().is_empty()).then(|| profile.city.clone());

    let session = ZeptoMcpSession::connect_with_token(
        &state.zepto_mcp_url,
        state.mcp_transport.as_ref(),
        Some(&token.access_token),
    )
    .await;
    Some((session, saved_device_id, city))
}

async fn sync_active_cart_with_zepto_best_effort(
    state: &AppState,
    user_id: &str,
    cart_id: &str,
) {
    let Some((mcp_session, saved_device_id, user_city)) =
        connect_authenticated_zepto_session(state, user_id).await
    else {
        return;
    };
    let Ok(active_items) = state.db.list_smart_cart_items(user_id, cart_id, false).await else {
        return;
    };
    if active_items.is_empty() {
        return;
    }
    let _ = mcp_session
        .sync_cart_items(&active_items, user_city.as_deref(), &saved_device_id)
        .await;
}

async fn build_and_persist_cart_from_history(
    state: &AppState,
    user_id: &str,
    candidates: Vec<HistoryCartCandidate>,
    force_rebuild: bool,
    now: chrono::DateTime<Utc>,
) -> Result<SmartCartView, AppError> {
    let mut history_profiles = Vec::with_capacity(candidates.len());
    for cand in &candidates {
        let existing = state
            .db
            .get_sku_cadence_profile_by_key(user_id, &cand.sku_key)
            .await?;
        let profile = match existing {
            Some(mut p) => {
                p.item_name = cand.item_name.clone();
                if !cand.brand.is_empty() {
                    p.brand = cand.brand.clone();
                }
                if !cand.category.is_empty() {
                    p.category = cand.category.clone();
                }
                if !cand.unit.is_empty() {
                    p.unit = cand.unit.clone();
                }
                p.preferred_qty = cand.preferred_qty.max(1);
                p.cadence_days = cand.cadence_days.clamp(1, 90);
                if cand.unit_price > 0.0 {
                    p.estimated_unit_price = cand.unit_price;
                }
                if cand.zepto_sku_id.is_some() {
                    p.zepto_sku_id = cand.zepto_sku_id.clone();
                }
                p.last_purchased_at = Some(now);
                p.next_due_at = Some(now);
                p.active = true;
                p.updated_at = now;
                p
            }
            None => SkuCadenceProfile {
                id: Uuid::new_v4().to_string(),
                user_id: user_id.to_string(),
                sku_key: cand.sku_key.clone(),
                item_name: cand.item_name.clone(),
                brand: cand.brand.clone(),
                category: cand.category.clone(),
                unit: cand.unit.clone(),
                preferred_qty: cand.preferred_qty.max(1),
                cadence_days: cand.cadence_days.clamp(1, 90),
                last_purchased_at: Some(now),
                next_due_at: Some(now),
                estimated_unit_price: cand.unit_price.max(0.0),
                zepto_sku_id: cand.zepto_sku_id.clone(),
                confidence: 0.9,
                active: true,
                created_at: now,
                updated_at: now,
            },
        };
        history_profiles.push(profile);
    }

    state
        .db
        .upsert_sku_cadence_profiles(&history_profiles)
        .await?;

    let cart_id = Uuid::new_v4().to_string();
    let mut items = Vec::with_capacity(candidates.len());
    let mut subtotal = 0.0;
    let mut mcp_hits = 0usize;

    for (cand, profile) in candidates.into_iter().zip(history_profiles.iter()) {
        let unit_price = if cand.unit_price > 0.0 {
            cand.unit_price
        } else if profile.estimated_unit_price > 0.0 {
            profile.estimated_unit_price
        } else {
            50.0
        };
        if cand.source == "zepto_mcp" || cand.zepto_sku_id.is_some() {
            mcp_hits += 1;
        }
        let qty = cand.preferred_qty.max(1);
        let line_total = (qty as f64) * unit_price;
        subtotal += line_total;

        let reason = if cand.frequency > 1 {
            format!(
                "Recurring restock (ordered {}x in Zepto history)",
                cand.frequency
            )
        } else {
            "Past Zepto order restock (live catalog price)".to_string()
        };

        items.push(SmartCartItem {
            id: Uuid::new_v4().to_string(),
            cart_id: cart_id.clone(),
            user_id: user_id.to_string(),
            sku_profile_id: Some(profile.id.clone()),
            sku_key: cand.sku_key,
            zepto_sku_id: cand.zepto_sku_id,
            item_name: cand.item_name,
            brand: cand.brand,
            category: cand.category,
            unit: cand.unit,
            quantity: qty,
            unit_price,
            line_total,
            is_removed: false,
            source: if mcp_hits > 0 {
                "zepto_mcp".to_string()
            } else {
                "zepto_history".to_string()
            },
            reason,
            created_at: now,
            updated_at: now,
        });
    }

    let (week_start, week_end) = current_week_bounds_utc()?;
    let weekly_cap = effective_weekly_grocery_cap(state, user_id).await?;
    let spent_this_week = state
        .db
        .get_weekly_grocery_spend(user_id, week_start, week_end)
        .await?;
    let projected_week_spend = spent_this_week + subtotal;
    let (budget_warning, warning_message) =
        evaluate_weekly_budget(weekly_cap, projected_week_spend);

    let order = SmartCartOrder {
        id: cart_id,
        user_id: user_id.to_string(),
        status: "draft".to_string(),
        source: "zepto_order_history".to_string(),
        currency: "INR".to_string(),
        subtotal,
        weekly_grocery_cap: weekly_cap,
        spent_this_week,
        projected_week_spend,
        budget_warning,
        warning_message,
        transaction_id: None,
        approved_at: None,
        created_at: now,
        updated_at: now,
    };

    state
        .db
        .create_smart_cart_order(&order, &items, force_rebuild)
        .await?;

    build_smart_cart_view(state, user_id, order, false).await
}

pub async fn auto_build_smart_cart(
    State(state): State<AppState>,
    auth_user: AuthUser,
    body: Bytes,
) -> Result<(StatusCode, Json<SmartCartView>), AppError> {
    let payload: AutoBuildCartRequest = parse_optional_json(&body)?;
    let now = Utc::now();
    let user_id = &auth_user.user.id;

    let lookahead_days = payload.include_upcoming_days.unwrap_or(0).clamp(0, 90);
    let cutoff = now + ChronoDuration::days(lookahead_days);
    let force_rebuild = payload.force_rebuild.unwrap_or(true);
    let has_seed_skus = payload
        .seed_skus
        .as_ref()
        .map(|s| !s.is_empty())
        .unwrap_or(false);

    if let Some(seeds) = payload.seed_skus {
        let mut seed_profiles = Vec::with_capacity(seeds.len());
        for seed in seeds {
            let sku_key = seed.sku_key.trim().to_ascii_lowercase();
            if sku_key.is_empty() {
                return Err(AppError::Validation("sku_key must not be empty".to_string()));
            }
            let preferred_qty = seed.preferred_qty.unwrap_or(1);
            if preferred_qty <= 0 {
                return Err(AppError::Validation(
                    "preferred_qty must be greater than 0".to_string(),
                ));
            }
            let cadence_days = seed.cadence_days.unwrap_or(7);
            if cadence_days <= 0 || cadence_days > 365 {
                return Err(AppError::Validation(
                    "cadence_days must be between 1 and 365".to_string(),
                ));
            }
            let estimated_unit_price = validate_non_negative(
                seed.estimated_unit_price.unwrap_or(50.0),
                "estimated_unit_price",
            )?;

            seed_profiles.push(SkuCadenceProfile {
                id: Uuid::new_v4().to_string(),
                user_id: user_id.clone(),
                sku_key: sku_key.clone(),
                item_name: seed
                    .item_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&sku_key)
                    .to_string(),
                brand: seed.brand.unwrap_or_default().trim().to_string(),
                category: seed
                    .category
                    .as_deref()
                    .map(normalize_category)
                    .unwrap_or_else(|| "groceries".to_string()),
                unit: seed
                    .unit
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("unit")
                    .to_string(),
                preferred_qty,
                cadence_days,
                last_purchased_at: None,
                next_due_at: Some(now),
                estimated_unit_price,
                zepto_sku_id: None,
                confidence: 1.0,
                active: true,
                created_at: now,
                updated_at: now,
            });
        }
        if !seed_profiles.is_empty() {
            state
                .db
                .upsert_sku_cadence_profiles(&seed_profiles)
                .await?;
        }
    }

    if !has_seed_skus {
        if let Some((mcp_session, saved_device_id, city)) =
            connect_authenticated_zepto_session(&state, user_id).await
        {
            if let Ok(history_candidates) = mcp_session
                .fetch_history_restock_candidates(city.as_deref(), &saved_device_id)
                .await
            {
                if !history_candidates.is_empty() {
                    let view = build_and_persist_cart_from_history(
                        &state,
                        user_id,
                        history_candidates,
                        force_rebuild,
                        now,
                    )
                    .await?;
                    return Ok((StatusCode::CREATED, Json(view)));
                }
            }
        }
    }

    let mut profiles = state
        .db
        .list_sku_cadence_profiles_for_user(user_id)
        .await?;

    if profiles.is_empty() {
        let defaults: Vec<SkuCadenceProfile> = DEFAULT_HOUSEHOLD_STAPLES
            .iter()
            .map(|s| SkuCadenceProfile {
                id: Uuid::new_v4().to_string(),
                user_id: user_id.clone(),
                sku_key: s.sku_key.to_string(),
                item_name: s.item_name.to_string(),
                brand: s.brand.to_string(),
                category: s.category.to_string(),
                unit: s.unit.to_string(),
                preferred_qty: s.preferred_qty,
                cadence_days: s.cadence_days,
                last_purchased_at: None,
                next_due_at: Some(now),
                estimated_unit_price: s.estimated_unit_price,
                zepto_sku_id: None,
                confidence: 1.0,
                active: true,
                created_at: now,
                updated_at: now,
            })
            .collect();
        state
            .db
            .insert_sku_cadence_profiles_if_missing(&defaults)
            .await?;
        profiles = state
            .db
            .list_sku_cadence_profiles_for_user(user_id)
            .await?;
    }

    let due_profiles: Vec<SkuCadenceProfile> = profiles
        .into_iter()
        .filter(|p| {
            p.active
                && p.preferred_qty > 0
                && p.next_due_at.map_or(true, |due| due <= cutoff)
        })
        .collect();

    let mcp_session = ZeptoMcpSession::connect(&state.zepto_mcp_url, state.mcp_transport.as_ref()).await;
    let cart_id = Uuid::new_v4().to_string();

    let mut items = Vec::with_capacity(due_profiles.len());
    let mut mcp_hits = 0usize;
    let mut fallback_hits = 0usize;
    let mut subtotal = 0.0;

    for profile in due_profiles {
        let resolved = mcp_session.resolve_sku(&profile).await;
        if resolved.source == "zepto_mcp" {
            mcp_hits += 1;
        } else {
            fallback_hits += 1;
        }

        let line_total = (profile.preferred_qty as f64) * resolved.unit_price;
        subtotal += line_total;

        let reason = if profile.last_purchased_at.is_some() {
            format!("Recurring {}-day cadence due", profile.cadence_days)
        } else {
            format!("Household staple ({}-day cadence)", profile.cadence_days)
        };

        items.push(SmartCartItem {
            id: Uuid::new_v4().to_string(),
            cart_id: cart_id.clone(),
            user_id: user_id.clone(),
            sku_profile_id: Some(profile.id.clone()),
            sku_key: profile.sku_key.clone(),
            zepto_sku_id: resolved.zepto_sku_id,
            item_name: resolved.item_name,
            brand: resolved.brand,
            category: profile.category.clone(),
            unit: resolved.unit,
            quantity: profile.preferred_qty,
            unit_price: resolved.unit_price,
            line_total,
            is_removed: false,
            source: resolved.source,
            reason,
            created_at: now,
            updated_at: now,
        });
    }

    let cart_source = match (mcp_hits, fallback_hits) {
        (m, 0) if m > 0 => "zepto_mcp",
        (0, _) => "local_fallback",
        _ => "hybrid",
    }
    .to_string();

    let (week_start, week_end) = current_week_bounds_utc()?;
    let weekly_cap = effective_weekly_grocery_cap(&state, user_id).await?;
    let spent_this_week = state
        .db
        .get_weekly_grocery_spend(user_id, week_start, week_end)
        .await?;
    let projected_week_spend = spent_this_week + subtotal;
    let (budget_warning, warning_message) =
        evaluate_weekly_budget(weekly_cap, projected_week_spend);

    let order = SmartCartOrder {
        id: cart_id,
        user_id: user_id.clone(),
        status: "draft".to_string(),
        source: cart_source,
        currency: "INR".to_string(),
        subtotal,
        weekly_grocery_cap: weekly_cap,
        spent_this_week,
        projected_week_spend,
        budget_warning,
        warning_message,
        transaction_id: None,
        approved_at: None,
        created_at: now,
        updated_at: now,
    };

    state
        .db
        .create_smart_cart_order(&order, &items, force_rebuild)
        .await?;

    let status_note = if order.budget_warning {
        "OVER WEEKLY CAP"
    } else {
        "WITHIN WEEKLY CAP"
    };
    record_audit_log(
        &state,
        user_id,
        None,
        "budget_check",
        format!(
            "Smart cart auto-build ({} items, ₹{:.2}): projected weekly grocery spend ₹{:.2} vs cap ₹{:.2} ({status_note})",
            items.len(),
            order.subtotal,
            order.projected_week_spend,
            order.weekly_grocery_cap
        ),
    )
    .await;

    let view = build_smart_cart_view(&state, user_id, order, false).await?;
    Ok((StatusCode::CREATED, Json(view)))
}

pub async fn get_smart_cart(
    State(state): State<AppState>,
    auth_user: AuthUser,
    Query(query): Query<GetSmartCartQuery>,
) -> Result<Json<SmartCartView>, AppError> {
    let cart_id_filter = query
        .cart_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let order = state
        .db
        .get_smart_cart_for_user(&auth_user.user.id, cart_id_filter)
        .await?
        .ok_or(AppError::NotFound)?;

    let view = build_smart_cart_view(
        &state,
        &auth_user.user.id,
        order,
        query.include_removed.unwrap_or(false),
    )
    .await?;
    Ok(Json(view))
}

async fn mutate_smart_cart_item(
    state: &AppState,
    user_id: &str,
    item_id: &str,
    payload: PatchSmartCartItemRequest,
) -> Result<PatchSmartCartItemResponse, AppError> {
    let mut item = state
        .db
        .get_smart_cart_item_for_user(user_id, item_id.trim())
        .await?
        .ok_or(AppError::NotFound)?;

    let mut order = state
        .db
        .get_smart_cart_for_user(user_id, Some(&item.cart_id))
        .await?
        .ok_or(AppError::NotFound)?;

    if !matches!(order.status.as_str(), "draft" | "approved" | "synced" | "synced_via_mcp") {
        return Err(AppError::Conflict(
            "Only items in an active smart cart can be modified".to_string(),
        ));
    }

    if let Some(q) = payload.quantity {
        if q < 0 {
            return Err(AppError::Validation(
                "quantity must be non-negative".to_string(),
            ));
        }
    }
    if let Some(price) = payload.unit_price {
        validate_non_negative(price, "unit_price")?;
    }
    if let Some(cd) = payload.cadence_days {
        if cd <= 0 || cd > 365 {
            return Err(AppError::Validation(
                "cadence_days must be between 1 and 365".to_string(),
            ));
        }
    }

    let now = Utc::now();
    let note = payload.note.unwrap_or_default().trim().to_string();

    let mut profile = if let Some(ref pid) = item.sku_profile_id {
        state
            .db
            .get_sku_cadence_profile_by_id(user_id, pid)
            .await?
    } else {
        None
    };

    let mut logs: Vec<CartModificationLog> = Vec::new();
    let remove_flag = payload
        .remove
        .or(payload.is_removed)
        .or_else(|| payload.quantity.map(|q| q == 0));

    let old_qty = item.quantity;
    let old_brand = item.brand.clone();
    let old_item_name = item.item_name.clone();
    let old_unit_price = item.unit_price;
    let was_removed = item.is_removed;

    // 1. Removal or restoration
    if remove_flag == Some(true) && !was_removed {
        item.is_removed = true;
        item.line_total = 0.0;
        logs.push(CartModificationLog {
            id: Uuid::new_v4().to_string(),
            user_id: user_id.to_string(),
            cart_id: order.id.clone(),
            cart_item_id: item.id.clone(),
            sku_profile_id: item.sku_profile_id.clone(),
            action: "remove".to_string(),
            old_qty: Some(old_qty),
            new_qty: Some(0),
            old_brand: Some(old_brand.clone()),
            new_brand: None,
            old_item_name: Some(old_item_name.clone()),
            new_item_name: None,
            old_unit_price: Some(old_unit_price),
            new_unit_price: None,
            note: note.clone(),
            created_at: now,
        });

        if let Some(ref mut p) = profile {
            p.confidence = (p.confidence - 0.25).max(0.1);
            p.cadence_days = (p.cadence_days + 3).min(90);
            p.next_due_at = Some(now + ChronoDuration::days(p.cadence_days));
            if p.confidence <= 0.35 {
                p.active = false;
            }
            p.updated_at = now;
        }
    } else if remove_flag == Some(false) && was_removed {
        let restored_qty = payload
            .quantity
            .filter(|&q| q > 0)
            .unwrap_or_else(|| item.quantity.max(1));
        item.is_removed = false;
        item.quantity = restored_qty;
        item.line_total = (item.quantity as f64) * item.unit_price;

        logs.push(CartModificationLog {
            id: Uuid::new_v4().to_string(),
            user_id: user_id.to_string(),
            cart_id: order.id.clone(),
            cart_item_id: item.id.clone(),
            sku_profile_id: item.sku_profile_id.clone(),
            action: "restore".to_string(),
            old_qty: Some(0),
            new_qty: Some(restored_qty),
            old_brand: None,
            new_brand: Some(item.brand.clone()),
            old_item_name: None,
            new_item_name: Some(item.item_name.clone()),
            old_unit_price: None,
            new_unit_price: Some(item.unit_price),
            note: note.clone(),
            created_at: now,
        });

        if let Some(ref mut p) = profile {
            p.active = true;
            p.confidence = (p.confidence + 0.15).min(1.0);
            p.preferred_qty = restored_qty;
            p.next_due_at = Some(now);
            p.updated_at = now;
        }
    }

    // 2. Quantity change (if not removing)
    if !item.is_removed {
        if let Some(new_qty) = payload.quantity {
            if new_qty > 0 && new_qty != item.quantity {
                let prev_qty = item.quantity;
                item.quantity = new_qty;
                logs.push(CartModificationLog {
                    id: Uuid::new_v4().to_string(),
                    user_id: user_id.to_string(),
                    cart_id: order.id.clone(),
                    cart_item_id: item.id.clone(),
                    sku_profile_id: item.sku_profile_id.clone(),
                    action: "qty_change".to_string(),
                    old_qty: Some(prev_qty),
                    new_qty: Some(new_qty),
                    old_brand: None,
                    new_brand: None,
                    old_item_name: None,
                    new_item_name: None,
                    old_unit_price: None,
                    new_unit_price: None,
                    note: note.clone(),
                    created_at: now,
                });

                if let Some(ref mut p) = profile {
                    p.preferred_qty = new_qty;
                    p.confidence = (p.confidence + 0.05).min(1.0);
                    p.updated_at = now;
                }
            }
        }
    }

    // 3. Brand / SKU swap
    let new_brand_opt = payload
        .brand
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let new_name_opt = payload
        .item_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let new_unit_opt = payload
        .unit
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let new_sku_id_opt = payload
        .zepto_sku_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let brand_changed = new_brand_opt
        .as_ref()
        .map(|b| !b.eq_ignore_ascii_case(&item.brand))
        .unwrap_or(false);
    let name_changed = new_name_opt
        .as_ref()
        .map(|n| n != &item.item_name)
        .unwrap_or(false);
    let price_changed = payload
        .unit_price
        .map(|p| (p - item.unit_price).abs() > f64::EPSILON)
        .unwrap_or(false);
    let sku_id_changed = new_sku_id_opt
        .as_ref()
        .map(|id| item.zepto_sku_id.as_deref() != Some(id.as_str()))
        .unwrap_or(false);

    if brand_changed || name_changed || price_changed || sku_id_changed {
        let prev_brand = item.brand.clone();
        let prev_name = item.item_name.clone();
        let prev_price = item.unit_price;

        if let Some(b) = new_brand_opt {
            item.brand = b;
        }
        if let Some(n) = new_name_opt {
            item.item_name = n;
        }
        if let Some(u) = new_unit_opt {
            item.unit = u;
        }
        if let Some(sid) = new_sku_id_opt {
            item.zepto_sku_id = Some(sid);
        }
        if let Some(p) = payload.unit_price {
            item.unit_price = p;
        }

        logs.push(CartModificationLog {
            id: Uuid::new_v4().to_string(),
            user_id: user_id.to_string(),
            cart_id: order.id.clone(),
            cart_item_id: item.id.clone(),
            sku_profile_id: item.sku_profile_id.clone(),
            action: "brand_swap".to_string(),
            old_qty: None,
            new_qty: None,
            old_brand: Some(prev_brand),
            new_brand: Some(item.brand.clone()),
            old_item_name: Some(prev_name),
            new_item_name: Some(item.item_name.clone()),
            old_unit_price: Some(prev_price),
            new_unit_price: Some(item.unit_price),
            note: note.clone(),
            created_at: now,
        });

        if let Some(ref mut p) = profile {
            p.brand = item.brand.clone();
            p.item_name = item.item_name.clone();
            p.unit = item.unit.clone();
            p.estimated_unit_price = item.unit_price;
            p.zepto_sku_id = item.zepto_sku_id.clone();
            p.updated_at = now;
        }
    }

    if let Some(cd) = payload.cadence_days {
        if let Some(ref mut p) = profile {
            if p.cadence_days != cd {
                let prev_cd = p.cadence_days;
                p.cadence_days = cd;
                p.updated_at = now;
                logs.push(CartModificationLog {
                    id: Uuid::new_v4().to_string(),
                    user_id: user_id.to_string(),
                    cart_id: order.id.clone(),
                    cart_item_id: item.id.clone(),
                    sku_profile_id: item.sku_profile_id.clone(),
                    action: "cadence_update".to_string(),
                    old_qty: Some(prev_cd),
                    new_qty: Some(cd),
                    old_brand: None,
                    new_brand: None,
                    old_item_name: None,
                    new_item_name: None,
                    old_unit_price: None,
                    new_unit_price: None,
                    note: if note.is_empty() {
                        format!("Cadence updated {prev_cd}d -> {cd}d")
                    } else {
                        note.clone()
                    },
                    created_at: now,
                });
            }
        }
    }

    if !item.is_removed {
        item.line_total = (item.quantity as f64) * item.unit_price;
    }
    item.updated_at = now;

    // Recompute order totals across all active items in the cart
    let existing_items = state
        .db
        .list_smart_cart_items(user_id, &order.id, false)
        .await?;
    let mut new_subtotal = if item.is_removed { 0.0 } else { item.line_total };
    for other in existing_items {
        if other.id != item.id && !other.is_removed {
            new_subtotal += other.line_total;
        }
    }

    let (week_start, week_end) = current_week_bounds_utc()?;
    let weekly_cap = effective_weekly_grocery_cap(state, user_id).await?;
    let spent_this_week = state
        .db
        .get_weekly_grocery_spend(user_id, week_start, week_end)
        .await?;
    let projected_week_spend = spent_this_week + new_subtotal;
    let (budget_warning, warning_message) =
        evaluate_weekly_budget(weekly_cap, projected_week_spend);

    order.subtotal = new_subtotal;
    order.weekly_grocery_cap = weekly_cap;
    order.spent_this_week = spent_this_week;
    order.projected_week_spend = projected_week_spend;
    order.budget_warning = budget_warning;
    order.warning_message = warning_message;
    order.updated_at = now;

    state
        .db
        .apply_smart_cart_item_patch(&item, &logs, profile.as_ref(), &order)
        .await?;

    sync_active_cart_with_zepto_best_effort(state, user_id, &order.id).await;

    let cart_view = build_smart_cart_view(state, user_id, order, false).await?;
    Ok(PatchSmartCartItemResponse {
        item,
        cart: cart_view,
    })
}

pub async fn patch_smart_cart_item(
    State(state): State<AppState>,
    auth_user: AuthUser,
    Path(item_id): Path<String>,
    Json(payload): Json<PatchSmartCartItemRequest>,
) -> Result<Json<PatchSmartCartItemResponse>, AppError> {
    let response =
        mutate_smart_cart_item(&state, &auth_user.user.id, &item_id, payload).await?;
    Ok(Json(response))
}

pub async fn delete_smart_cart_item(
    State(state): State<AppState>,
    auth_user: AuthUser,
    Path(item_id): Path<String>,
) -> Result<Json<PatchSmartCartItemResponse>, AppError> {
    let payload = PatchSmartCartItemRequest {
        remove: Some(true),
        ..Default::default()
    };
    let response =
        mutate_smart_cart_item(&state, &auth_user.user.id, &item_id, payload).await?;
    Ok(Json(response))
}

async fn find_matching_cart_item_for_profile(
    state: &AppState,
    user_id: &str,
    cart_id: &str,
    profile: &SkuCadenceProfile,
) -> Result<Option<SmartCartItem>, AppError> {
    let items = state.db.list_smart_cart_items(user_id, cart_id, true).await?;
    Ok(items
        .into_iter()
        .find(|i| i.sku_profile_id.as_deref() == Some(profile.id.as_str()) || i.sku_key == profile.sku_key))
}

pub async fn patch_smart_cart_cadence(
    State(state): State<AppState>,
    auth_user: AuthUser,
    Path(profile_id): Path<String>,
    Json(payload): Json<PatchCadenceProfileRequest>,
) -> Result<Json<PatchCadenceProfileResponse>, AppError> {
    let user_id = &auth_user.user.id;
    let mut profile = state
        .db
        .get_sku_cadence_profile_by_id(user_id, profile_id.trim())
        .await?
        .ok_or(AppError::NotFound)?;

    if let Some(q) = payload.preferred_qty {
        if q <= 0 {
            return Err(AppError::Validation(
                "preferred_qty must be greater than 0".to_string(),
            ));
        }
        profile.preferred_qty = q;
    }
    if let Some(cd) = payload.cadence_days {
        if cd <= 0 || cd > 365 {
            return Err(AppError::Validation(
                "cadence_days must be between 1 and 365".to_string(),
            ));
        }
        profile.cadence_days = cd;
    }
    if let Some(ref b) = payload.brand {
        profile.brand = b.trim().to_string();
    }
    if let Some(p) = payload.estimated_unit_price {
        profile.estimated_unit_price = validate_non_negative(p, "estimated_unit_price")?;
    }
    if let Some(act) = payload.active {
        profile.active = act;
    }

    let now = Utc::now();
    profile.updated_at = now;

    let active_order = state
        .db
        .get_smart_cart_for_user(user_id, None)
        .await?
        .filter(|o| matches!(o.status.as_str(), "draft" | "approved" | "synced" | "synced_via_mcp"));

    let mut updated_cart: Option<SmartCartView> = None;

    if let Some(order) = active_order {
        if let Some(existing_item) =
            find_matching_cart_item_for_profile(&state, user_id, &order.id, &profile).await?
        {
            let remove_override = payload.active.map(|act| !act);
            let mut item_patch = PatchSmartCartItemRequest {
                quantity: payload.preferred_qty,
                remove: remove_override,
                is_removed: None,
                brand: payload.brand.clone(),
                item_name: None,
                unit_price: payload.estimated_unit_price,
                zepto_sku_id: None,
                unit: None,
                cadence_days: payload.cadence_days,
                note: payload.note.clone().or_else(|| Some("Updated via SKU cadence card".to_string())),
            };
            // Ensure un-removed when restoring via active=true without quantity change
            if payload.active == Some(true) && item_patch.quantity.is_none() {
                item_patch.quantity = Some(profile.preferred_qty);
            }
            let patched =
                mutate_smart_cart_item(&state, user_id, &existing_item.id, item_patch).await?;
            // Persist explicit active flag on profile (mutate_smart_cart_item adjusts confidence/remove, keep profile.active accurate)
            if payload.active.is_some() {
                if let Some(mut refreshed_p) = state
                    .db
                    .get_sku_cadence_profile_by_id(user_id, &profile.id)
                    .await?
                {
                    refreshed_p.active = profile.active;
                    refreshed_p.updated_at = now;
                    state.db.update_sku_cadence_profile(&refreshed_p).await?;
                    profile = refreshed_p;
                }
            }
            updated_cart = Some(build_smart_cart_view(&state, user_id, {
                state
                    .db
                    .get_smart_cart_for_user(user_id, Some(&patched.cart.id))
                    .await?
                    .unwrap_or(order)
            }, false).await?);
        } else {
            state.db.update_sku_cadence_profile(&profile).await?;
            if payload.active == Some(true) {
                let unit_price = if profile.estimated_unit_price > 0.0 {
                    profile.estimated_unit_price
                } else {
                    50.0
                };
                let new_item = SmartCartItem {
                    id: Uuid::new_v4().to_string(),
                    cart_id: order.id.clone(),
                    user_id: user_id.clone(),
                    sku_profile_id: Some(profile.id.clone()),
                    sku_key: profile.sku_key.clone(),
                    zepto_sku_id: profile.zepto_sku_id.clone(),
                    item_name: profile.item_name.clone(),
                    brand: profile.brand.clone(),
                    category: profile.category.clone(),
                    unit: profile.unit.clone(),
                    quantity: profile.preferred_qty.max(1),
                    unit_price,
                    line_total: (profile.preferred_qty.max(1) as f64) * unit_price,
                    is_removed: false,
                    source: "cadence".to_string(),
                    reason: "Added from SKU cadence card".to_string(),
                    created_at: now,
                    updated_at: now,
                };
                let log = CartModificationLog {
                    id: Uuid::new_v4().to_string(),
                    user_id: user_id.clone(),
                    cart_id: order.id.clone(),
                    cart_item_id: new_item.id.clone(),
                    sku_profile_id: Some(profile.id.clone()),
                    action: "add".to_string(),
                    old_qty: Some(0),
                    new_qty: Some(new_item.quantity),
                    old_brand: None,
                    new_brand: Some(new_item.brand.clone()),
                    old_item_name: None,
                    new_item_name: Some(new_item.item_name.clone()),
                    old_unit_price: None,
                    new_unit_price: Some(new_item.unit_price),
                    note: "Activated via SKU cadence card".to_string(),
                    created_at: now,
                };
                let existing_items = state
                    .db
                    .list_smart_cart_items(user_id, &order.id, false)
                    .await?;
                let mut new_subtotal = new_item.line_total;
                for other in existing_items {
                    if !other.is_removed {
                        new_subtotal += other.line_total;
                    }
                }
                let (week_start, week_end) = current_week_bounds_utc()?;
                let weekly_cap = effective_weekly_grocery_cap(&state, user_id).await?;
                let spent_this_week = state
                    .db
                    .get_weekly_grocery_spend(user_id, week_start, week_end)
                    .await?;
                let projected_week_spend = spent_this_week + new_subtotal;
                let (budget_warning, warning_message) =
                    evaluate_weekly_budget(weekly_cap, projected_week_spend);
                let mut upd_order = order;
                upd_order.subtotal = new_subtotal;
                upd_order.weekly_grocery_cap = weekly_cap;
                upd_order.spent_this_week = spent_this_week;
                upd_order.projected_week_spend = projected_week_spend;
                upd_order.budget_warning = budget_warning;
                upd_order.warning_message = warning_message;
                upd_order.updated_at = now;
                state
                    .db
                    .add_item_to_smart_cart(&profile, &new_item, false, &log, &upd_order)
                    .await?;
                sync_active_cart_with_zepto_best_effort(&state, user_id, &upd_order.id).await;
                updated_cart = Some(build_smart_cart_view(&state, user_id, upd_order, false).await?);
            } else {
                updated_cart = Some(build_smart_cart_view(&state, user_id, order, false).await?);
            }
        }
    } else {
        state.db.update_sku_cadence_profile(&profile).await?;
    }

    let latest_profile = state
        .db
        .get_sku_cadence_profile_by_id(user_id, &profile.id)
        .await?
        .unwrap_or(profile);

    Ok(Json(PatchCadenceProfileResponse {
        profile: latest_profile,
        cart: updated_cart,
    }))
}

pub async fn delete_smart_cart_cadence(
    State(state): State<AppState>,
    auth_user: AuthUser,
    Path(profile_id): Path<String>,
) -> Result<Json<DeleteCadenceProfileResponse>, AppError> {
    let user_id = &auth_user.user.id;
    let profile = state
        .db
        .get_sku_cadence_profile_by_id(user_id, profile_id.trim())
        .await?
        .ok_or(AppError::NotFound)?;

    let active_order = state
        .db
        .get_smart_cart_for_user(user_id, None)
        .await?
        .filter(|o| matches!(o.status.as_str(), "draft" | "approved" | "synced" | "synced_via_mcp"));

    if let Some(ref order) = active_order {
        if let Some(existing_item) =
            find_matching_cart_item_for_profile(&state, user_id, &order.id, &profile).await?
        {
            if !existing_item.is_removed {
                let _ = mutate_smart_cart_item(
                    &state,
                    user_id,
                    &existing_item.id,
                    PatchSmartCartItemRequest {
                        remove: Some(true),
                        note: Some("Removed from SKU cadence card".to_string()),
                        ..Default::default()
                    },
                )
                .await?;
            }
        }
    }

    let deleted = state
        .db
        .delete_sku_cadence_profile(user_id, &profile.id)
        .await?;
    if !deleted {
        return Err(AppError::NotFound);
    }

    let updated_cart = if let Some(order) = active_order {
        let refreshed_order = state
            .db
            .get_smart_cart_for_user(user_id, Some(&order.id))
            .await?
            .unwrap_or(order);
        Some(build_smart_cart_view(&state, user_id, refreshed_order, false).await?)
    } else {
        None
    };

    Ok(Json(DeleteCadenceProfileResponse {
        deleted_id: profile.id,
        cart: updated_cart,
    }))
}

async fn finalize_approved_smart_cart(
    state: &AppState,
    user_id: &str,
    mut order: SmartCartOrder,
    active_items: &[SmartCartItem],
    merchant: String,
    source_tag: &str,
    occurred_at: chrono::DateTime<Utc>,
) -> Result<(SmartCartView, Transaction), AppError> {
    let now = Utc::now();
    let subtotal: f64 = active_items.iter().map(|i| i.line_total).sum();
    if subtotal <= 0.0 {
        return Err(AppError::Validation(
            "Smart cart subtotal must be greater than 0".to_string(),
        ));
    }

    let item_summary: Vec<String> = active_items
        .iter()
        .take(5)
        .map(|i| format!("{} x{}", i.item_name, i.quantity))
        .collect();
    let extra_suffix = if active_items.len() > 5 {
        format!(" (+{} more)", active_items.len() - 5)
    } else {
        String::new()
    };
    let description = format!(
        "Smart Cart order ({} items): {}{}",
        active_items.len(),
        item_summary.join(", "),
        extra_suffix
    );

    let tx_id = Uuid::new_v4().to_string();
    let tx_row = Transaction {
        id: tx_id.clone(),
        user_id: user_id.to_string(),
        occurred_at,
        merchant,
        description,
        category: "groceries".to_string(),
        amount: subtotal,
        currency: order.currency.clone(),
        source: source_tag.to_string(),
        external_ref: Some(order.id.clone()),
        dedup_hash: None,
        excluded_from_spend: false,
        created_at: now,
    };

    let (week_start, week_end) = current_week_bounds_utc()?;
    let weekly_cap = effective_weekly_grocery_cap(state, user_id).await?;
    let spent_before = state
        .db
        .get_weekly_grocery_spend(user_id, week_start, week_end)
        .await?;
    let projected = spent_before + subtotal;
    let (budget_warning, warning_message) = evaluate_weekly_budget(weekly_cap, projected);

    order.status = "approved".to_string();
    order.subtotal = subtotal;
    order.weekly_grocery_cap = weekly_cap;
    order.spent_this_week = spent_before;
    order.projected_week_spend = projected;
    order.budget_warning = budget_warning;
    order.warning_message = warning_message;
    order.transaction_id = Some(tx_id);
    order.approved_at = Some(now);
    order.updated_at = now;

    // Learn from approved cart items: advance next_due_at and reinforce preferences
    let mut profile_updates = Vec::new();
    for item in active_items {
        if let Some(ref pid) = item.sku_profile_id {
            if let Some(mut p) = state
                .db
                .get_sku_cadence_profile_by_id(user_id, pid)
                .await?
            {
                p.item_name = item.item_name.clone();
                p.brand = item.brand.clone();
                p.unit = item.unit.clone();
                p.preferred_qty = item.quantity;
                p.estimated_unit_price = item.unit_price;
                p.zepto_sku_id = item.zepto_sku_id.clone();
                p.last_purchased_at = Some(occurred_at);
                p.next_due_at = Some(occurred_at + ChronoDuration::days(p.cadence_days));
                p.confidence = (p.confidence + 0.1).min(1.0);
                p.updated_at = now;
                profile_updates.push(p);
            }
        }
    }

    state
        .db
        .approve_smart_cart_order(&order, &tx_row, &profile_updates)
        .await?;

    let cart_view = build_smart_cart_view(state, user_id, order, false).await?;
    Ok((cart_view, tx_row))
}

fn slugify_sku_key(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_underscore = false;
    for ch in raw.trim().to_ascii_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
            prev_underscore = false;
        } else if !prev_underscore && !out.is_empty() {
            out.push('_');
            prev_underscore = true;
        }
    }
    out.trim_matches('_').to_string()
}

pub async fn add_smart_cart_item(
    State(state): State<AppState>,
    auth_user: AuthUser,
    Json(payload): Json<AddSmartCartItemRequest>,
) -> Result<(StatusCode, Json<AddSmartCartItemResponse>), AppError> {
    let user_id = &auth_user.user.id;
    let item_name = payload.item_name.trim().to_string();
    if item_name.is_empty() {
        return Err(AppError::Validation(
            "item_name must not be empty".to_string(),
        ));
    }

    let sku_key = payload
        .sku_key
        .as_deref()
        .map(slugify_sku_key)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| slugify_sku_key(&item_name));
    if sku_key.is_empty() {
        return Err(AppError::Validation("sku_key must not be empty".to_string()));
    }

    let quantity = payload.quantity.unwrap_or(1);
    if quantity <= 0 {
        return Err(AppError::Validation(
            "quantity must be greater than 0".to_string(),
        ));
    }

    let cadence_days = payload.cadence_days.unwrap_or(7);
    if cadence_days <= 0 || cadence_days > 365 {
        return Err(AppError::Validation(
            "cadence_days must be between 1 and 365".to_string(),
        ));
    }

    let mut unit_price = match payload.unit_price {
        Some(p) if p > 0.0 => validate_non_negative(p, "unit_price")?,
        Some(p) => {
            validate_non_negative(p, "unit_price")?;
            0.0
        }
        None => 0.0,
    };
    let mut brand = payload.brand.unwrap_or_default().trim().to_string();
    let category = payload
        .category
        .as_deref()
        .map(normalize_category)
        .unwrap_or_else(|| "groceries".to_string());
    let mut unit = payload
        .unit
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("unit")
        .to_string();
    let mut zepto_sku_id = payload
        .zepto_sku_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let mut resolved_item_name = item_name.clone();
    let mut item_source = "manual".to_string();

    if zepto_sku_id.is_none() || unit_price <= 0.0 {
        if let Some((mcp_session, saved_device_id, _city)) =
            connect_authenticated_zepto_session(&state, user_id).await
        {
            if let Some(resolved) = mcp_session
                .search_single_item(&item_name, &brand, &sku_key, &saved_device_id)
                .await
            {
                if zepto_sku_id.is_none() {
                    zepto_sku_id = resolved.zepto_sku_id;
                }
                if unit_price <= 0.0 && resolved.unit_price > 0.0 {
                    unit_price = resolved.unit_price;
                }
                if brand.is_empty() && !resolved.brand.is_empty() {
                    brand = resolved.brand;
                }
                if unit == "unit" && !resolved.unit.is_empty() {
                    unit = resolved.unit;
                }
                if !resolved.item_name.is_empty() {
                    resolved_item_name = resolved.item_name;
                }
                item_source = resolved.source;
            }
        }
    }

    let item_name = resolved_item_name;
    if unit_price <= 0.0 {
        unit_price = 50.0;
    }

    let now = Utc::now();

    // Ensure user has an active draft, approved, or synced smart cart
    let mut order = match state
        .db
        .get_smart_cart_for_user(user_id, None)
        .await?
        .filter(|o| matches!(o.status.as_str(), "draft" | "approved" | "synced"))
    {
        Some(draft) => draft,
        None => {
            let (week_start, week_end) = current_week_bounds_utc()?;
            let weekly_cap = effective_weekly_grocery_cap(&state, user_id).await?;
            let spent_this_week = state
                .db
                .get_weekly_grocery_spend(user_id, week_start, week_end)
                .await?;
            let new_order = SmartCartOrder {
                id: Uuid::new_v4().to_string(),
                user_id: user_id.clone(),
                status: "draft".to_string(),
                source: "local_fallback".to_string(),
                currency: "INR".to_string(),
                subtotal: 0.0,
                weekly_grocery_cap: weekly_cap,
                spent_this_week,
                projected_week_spend: spent_this_week,
                budget_warning: false,
                warning_message: None,
                transaction_id: None,
                approved_at: None,
                created_at: now,
                updated_at: now,
            };
            state
                .db
                .create_smart_cart_order(&new_order, &[], false)
                .await?;
            new_order
        }
    };

    // Upsert/update sku_cadence_profiles so future carts learn this SKU
    let existing_profile = state
        .db
        .get_sku_cadence_profile_by_key(user_id, &sku_key)
        .await?;
    let profile = match existing_profile {
        Some(mut p) => {
            p.item_name = item_name.clone();
            if !brand.is_empty() {
                p.brand = brand.clone();
            }
            p.category = category.clone();
            p.unit = unit.clone();
            p.preferred_qty = quantity;
            p.cadence_days = cadence_days;
            p.estimated_unit_price = unit_price;
            if zepto_sku_id.is_some() {
                p.zepto_sku_id = zepto_sku_id.clone();
            }
            p.next_due_at = Some(now);
            p.confidence = (p.confidence + 0.1).min(1.0);
            p.active = true;
            p.updated_at = now;
            p
        }
        None => SkuCadenceProfile {
            id: Uuid::new_v4().to_string(),
            user_id: user_id.clone(),
            sku_key: sku_key.clone(),
            item_name: item_name.clone(),
            brand: brand.clone(),
            category: category.clone(),
            unit: unit.clone(),
            preferred_qty: quantity,
            cadence_days,
            last_purchased_at: None,
            next_due_at: Some(now),
            estimated_unit_price: unit_price,
            zepto_sku_id: zepto_sku_id.clone(),
            confidence: 1.0,
            active: true,
            created_at: now,
            updated_at: now,
        },
    };

    let existing_item = state
        .db
        .get_smart_cart_item_by_sku_key(user_id, &order.id, &sku_key)
        .await?;

    let (item, is_existing_item, old_qty_for_log) = match existing_item {
        Some(mut ex) => {
            let old_q = if ex.is_removed { 0 } else { ex.quantity };
            let next_q = if ex.is_removed {
                quantity
            } else {
                ex.quantity + quantity
            };
            ex.sku_profile_id = Some(profile.id.clone());
            if zepto_sku_id.is_some() {
                ex.zepto_sku_id = zepto_sku_id.clone();
            }
            ex.item_name = item_name.clone();
            if !brand.is_empty() {
                ex.brand = brand.clone();
            }
            ex.category = category.clone();
            ex.unit = unit.clone();
            ex.quantity = next_q;
            ex.unit_price = unit_price;
            ex.line_total = (next_q as f64) * unit_price;
            ex.is_removed = false;
            ex.reason = "Manually added to smart cart".to_string();
            ex.updated_at = now;
            (ex, true, Some(old_q))
        }
        None => {
            let new_item = SmartCartItem {
                id: Uuid::new_v4().to_string(),
                cart_id: order.id.clone(),
                user_id: user_id.clone(),
                sku_profile_id: Some(profile.id.clone()),
                sku_key: sku_key.clone(),
                zepto_sku_id: zepto_sku_id.clone(),
                item_name: item_name.clone(),
                brand: brand.clone(),
                category: category.clone(),
                unit: unit.clone(),
                quantity,
                unit_price,
                line_total: (quantity as f64) * unit_price,
                is_removed: false,
                source: item_source,
                reason: "Manually added to smart cart".to_string(),
                created_at: now,
                updated_at: now,
            };
            (new_item, false, Some(0))
        }
    };

    let log = CartModificationLog {
        id: Uuid::new_v4().to_string(),
        user_id: user_id.clone(),
        cart_id: order.id.clone(),
        cart_item_id: item.id.clone(),
        sku_profile_id: Some(profile.id.clone()),
        action: "add".to_string(),
        old_qty: old_qty_for_log,
        new_qty: Some(item.quantity),
        old_brand: None,
        new_brand: Some(item.brand.clone()),
        old_item_name: None,
        new_item_name: Some(item.item_name.clone()),
        old_unit_price: None,
        new_unit_price: Some(item.unit_price),
        note: "Added via smart cart + Add Item".to_string(),
        created_at: now,
    };

    let other_items = state
        .db
        .list_smart_cart_items(user_id, &order.id, false)
        .await?;
    let mut new_subtotal = item.line_total;
    for other in other_items {
        if other.id != item.id && !other.is_removed {
            new_subtotal += other.line_total;
        }
    }

    let (week_start, week_end) = current_week_bounds_utc()?;
    let weekly_cap = effective_weekly_grocery_cap(&state, user_id).await?;
    let spent_this_week = state
        .db
        .get_weekly_grocery_spend(user_id, week_start, week_end)
        .await?;
    let projected_week_spend = spent_this_week + new_subtotal;
    let (budget_warning, warning_message) =
        evaluate_weekly_budget(weekly_cap, projected_week_spend);

    order.subtotal = new_subtotal;
    order.weekly_grocery_cap = weekly_cap;
    order.spent_this_week = spent_this_week;
    order.projected_week_spend = projected_week_spend;
    order.budget_warning = budget_warning;
    order.warning_message = warning_message;
    order.updated_at = now;

    state
        .db
        .add_item_to_smart_cart(&profile, &item, is_existing_item, &log, &order)
        .await?;

    sync_active_cart_with_zepto_best_effort(&state, user_id, &order.id).await;

    let cart_view = build_smart_cart_view(&state, user_id, order, false).await?;
    Ok((
        StatusCode::CREATED,
        Json(AddSmartCartItemResponse {
            item,
            cart: cart_view,
        }),
    ))
}

pub async fn approve_smart_cart(
    State(state): State<AppState>,
    auth_user: AuthUser,
    body: Bytes,
) -> Result<Json<ApproveSmartCartResponse>, AppError> {
    let payload: ApproveSmartCartRequest = parse_optional_json(&body)?;
    let user_id = &auth_user.user.id;
    let cart_id_filter = payload
        .cart_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let order = state
        .db
        .get_smart_cart_for_user(user_id, cart_id_filter)
        .await?
        .ok_or(AppError::NotFound)?;

    if order.status != "draft" {
        return Err(AppError::Conflict(
            "Smart cart is already approved or cancelled".to_string(),
        ));
    }

    let active_items = state
        .db
        .list_smart_cart_items(user_id, &order.id, false)
        .await?;
    if active_items.is_empty() {
        return Err(AppError::Validation(
            "Cannot approve an empty smart cart".to_string(),
        ));
    }

    let now = Utc::now();
    let occurred_at = match payload
        .occurred_at
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => parse_flexible_datetime(raw)?,
        None => now,
    };

    let merchant = payload
        .merchant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Zepto")
        .to_string();

    let (cart_view, tx_row) = finalize_approved_smart_cart(
        &state,
        user_id,
        order,
        &active_items,
        merchant,
        "smart_cart",
        occurred_at,
    )
    .await?;

    Ok(Json(ApproveSmartCartResponse {
        cart: cart_view,
        transaction: tx_row,
    }))
}

async fn persist_smart_cart_order(
    state: &AppState,
    user_id: &str,
    mut order: SmartCartOrder,
    active_items: &[SmartCartItem],
    merchant: String,
    tx_source: &str,
    target_status: &str,
    occurred_at: chrono::DateTime<Utc>,
) -> Result<(SmartCartView, Transaction), AppError> {
    let now = Utc::now();
    let subtotal: f64 = active_items.iter().map(|i| i.line_total).sum();
    if subtotal <= 0.0 {
        return Err(AppError::Validation(
            "Smart cart subtotal must be greater than 0".to_string(),
        ));
    }

    let item_summary: Vec<String> = active_items
        .iter()
        .take(5)
        .map(|i| format!("{} x{}", i.item_name, i.quantity))
        .collect();
    let extra_suffix = if active_items.len() > 5 {
        format!(" (+{} more)", active_items.len() - 5)
    } else {
        String::new()
    };
    let description = format!(
        "Zepto order ({} items): {}{}",
        active_items.len(),
        item_summary.join(", "),
        extra_suffix
    );

    let (week_start, week_end) = current_week_bounds_utc()?;
    let weekly_cap = effective_weekly_grocery_cap(state, user_id).await?;
    let mut spent_before = state
        .db
        .get_weekly_grocery_spend(user_id, week_start, week_end)
        .await?;

    let tx_id = if let Some(ref existing_tx_id) = order.transaction_id {
        if let Some(existing_tx) = state
            .db
            .get_transaction_by_id_for_user(user_id, existing_tx_id)
            .await?
        {
            if existing_tx.category == "groceries"
                && existing_tx.occurred_at >= week_start
                && existing_tx.occurred_at < week_end
            {
                spent_before = (spent_before - existing_tx.amount).max(0.0);
            }
            existing_tx.id
        } else {
            Uuid::new_v4().to_string()
        }
    } else {
        Uuid::new_v4().to_string()
    };

    let tx_row = Transaction {
        id: tx_id.clone(),
        user_id: user_id.to_string(),
        occurred_at,
        merchant,
        description,
        category: "groceries".to_string(),
        amount: subtotal,
        currency: order.currency.clone(),
        source: tx_source.to_string(),
        external_ref: Some(order.id.clone()),
        dedup_hash: None,
        excluded_from_spend: false,
        created_at: now,
    };

    let projected = spent_before + subtotal;
    let (budget_warning, warning_message) = evaluate_weekly_budget(weekly_cap, projected);

    order.status = target_status.to_string();
    order.subtotal = subtotal;
    order.weekly_grocery_cap = weekly_cap;
    order.spent_this_week = spent_before;
    order.projected_week_spend = projected;
    order.budget_warning = budget_warning;
    order.warning_message = warning_message;
    order.transaction_id = Some(tx_id);
    if order.approved_at.is_none() {
        order.approved_at = Some(now);
    }
    order.updated_at = now;

    let mut profile_updates = Vec::new();
    for item in active_items {
        if let Some(ref pid) = item.sku_profile_id {
            if let Some(mut p) = state
                .db
                .get_sku_cadence_profile_by_id(user_id, pid)
                .await?
            {
                p.item_name = item.item_name.clone();
                p.brand = item.brand.clone();
                p.unit = item.unit.clone();
                p.preferred_qty = item.quantity;
                p.estimated_unit_price = item.unit_price;
                p.zepto_sku_id = item.zepto_sku_id.clone();
                p.last_purchased_at = Some(occurred_at);
                p.next_due_at = Some(occurred_at + ChronoDuration::days(p.cadence_days));
                p.confidence = (p.confidence + 0.1).min(1.0);
                p.updated_at = now;
                profile_updates.push(p);
            }
        }
    }

    state
        .db
        .confirm_smart_cart_order(&order, &tx_row, &profile_updates)
        .await?;

    let cart_view = build_smart_cart_view(state, user_id, order, false).await?;
    Ok((cart_view, tx_row))
}

pub async fn confirm_smart_cart(
    State(state): State<AppState>,
    auth_user: AuthUser,
    body: Bytes,
) -> Result<Json<ApproveSmartCartResponse>, AppError> {
    let payload: ApproveSmartCartRequest = parse_optional_json(&body)?;
    let user_id = &auth_user.user.id;
    let cart_id_filter = payload
        .cart_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let order = state
        .db
        .get_smart_cart_for_user(user_id, cart_id_filter)
        .await?
        .ok_or(AppError::NotFound)?;

    if !matches!(order.status.as_str(), "draft" | "approved" | "synced" | "synced_via_mcp") {
        return Err(AppError::Conflict(
            "Smart cart must be active to confirm".to_string(),
        ));
    }

    let active_items = state
        .db
        .list_smart_cart_items(user_id, &order.id, false)
        .await?;
    if active_items.is_empty() {
        return Err(AppError::Validation(
            "Cannot confirm an empty smart cart".to_string(),
        ));
    }

    let now = Utc::now();
    let occurred_at = match payload
        .occurred_at
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => parse_flexible_datetime(raw)?,
        None => now,
    };

    let merchant = payload
        .merchant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Zepto")
        .to_string();

    if state.db.get_zepto_oauth_token_for_user(user_id).await?.is_none() {
        let _ = upsert_sandbox_zepto_token(&state, user_id, now).await?;
    }

    let (cart_view, tx_row) = persist_smart_cart_order(
        &state,
        user_id,
        order,
        &active_items,
        merchant,
        "smart_cart",
        "approved",
        occurred_at,
    )
    .await?;

    let cap_status = if cart_view.budget_warning {
        "WARNING (over cap)"
    } else {
        "PASS (within cap)"
    };
    record_audit_log(
        &state,
        user_id,
        None,
        "budget_check",
        format!(
            "Order confirm budget validation: ₹{:.2} projected vs ₹{:.2} cap -> {cap_status}",
            cart_view.projected_week_spend, cart_view.weekly_grocery_cap
        ),
    )
    .await;

    Ok(Json(ApproveSmartCartResponse {
        cart: cart_view,
        transaction: tx_row,
    }))
}

fn resolve_zepto_redirect_uri(headers: &HeaderMap) -> String {
    if let Ok(ep) = std::env::var("ZEPTO_REDIRECT_URI") {
        let trimmed = ep.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    if let Ok(base) = std::env::var("PUBLIC_BASE_URL") {
        let trimmed = base.trim().trim_end_matches('/');
        if !trimmed.is_empty() {
            return format!("{trimmed}/api/zepto/callback");
        }
    }
    let proto = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("http");
    let host = headers
        .get("x-forwarded-host")
        .or_else(|| headers.get(header::HOST))
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("127.0.0.1:3000");
    format!("{proto}://{host}/api/zepto/callback")
}

fn is_sandbox_zepto_token(token: &ZeptoOAuthTokenRow) -> bool {
    token.access_token.trim().starts_with("zepto-sandbox-")
        || token.scope.as_deref() == Some("sandbox")
}

async fn upsert_sandbox_zepto_token(
    state: &AppState,
    user_id: &str,
    now: chrono::DateTime<Utc>,
) -> Result<ZeptoOAuthTokenRow, AppError> {
    let row = ZeptoOAuthTokenRow {
        user_id: user_id.to_string(),
        access_token: format!("zepto-sandbox-{}", Uuid::new_v4()),
        refresh_token: Some(format!("zepto-sandbox-refresh-{}", Uuid::new_v4())),
        token_type: "Bearer".to_string(),
        scope: Some("sandbox".to_string()),
        expires_at: Some(now + ChronoDuration::days(30)),
        updated_at: now,
    };
    state.db.upsert_zepto_oauth_token(&row).await?;
    Ok(row)
}

async fn resolve_user_zepto_city(state: &AppState, user_id: &str) -> String {
    state
        .db
        .get_profile_for_user(user_id)
        .await
        .ok()
        .flatten()
        .map(|p| p.city.trim().to_string())
        .filter(|c| !c.is_empty() && !c.eq_ignore_ascii_case("india"))
        .unwrap_or_else(|| "Bengaluru".to_string())
}

async fn build_sandbox_account_proof(
    state: &AppState,
    user: &UserPublic,
) -> Result<ZeptoAccountProofResponse, AppError> {
    let profile_opt = state.db.get_profile_for_user(&user.id).await.ok().flatten();
    let city = profile_opt
        .as_ref()
        .map(|p| p.city.trim().to_string())
        .filter(|c| !c.is_empty() && !c.eq_ignore_ascii_case("india"))
        .unwrap_or_else(|| "Bengaluru".to_string());
    let user_name = profile_opt
        .as_ref()
        .map(|p| p.name.trim().to_string())
        .filter(|n| !n.is_empty());
    let tx_rows = state
        .db
        .list_expenses_for_user(&user.id, None, None, None, None, 20, 0)
        .await?;

    let mut recent_orders: Vec<ZeptoPastOrderSummary> = tx_rows
        .into_iter()
        .filter(|t| {
            matches!(t.source.as_str(), "zepto_sync" | "smart_cart")
                || t.merchant.to_ascii_lowercase().contains("zepto")
        })
        .take(3)
        .map(|t| ZeptoPastOrderSummary {
            order_id: t.external_ref.unwrap_or_else(|| t.id.clone()),
            status: Some("Synced".to_string()),
            ordered_at: Some(t.occurred_at.format("%Y-%m-%d %H:%M UTC").to_string()),
            total_amount: Some(t.amount),
            item_count: None,
            summary: Some(t.description),
        })
        .collect();

    if recent_orders.is_empty() {
        if let Some(order) = state
            .db
            .get_smart_cart_for_user(&user.id, None)
            .await?
            .filter(|o| matches!(o.status.as_str(), "synced" | "approved" | "synced_via_mcp"))
        {
            recent_orders.push(ZeptoPastOrderSummary {
                order_id: order.id.clone(),
                status: Some("Synced".to_string()),
                ordered_at: Some(order.updated_at.format("%Y-%m-%d %H:%M UTC").to_string()),
                total_amount: Some(order.subtotal),
                item_count: None,
                summary: Some(format!("Zepto Cart ({})", order.status)),
            });
        }
    }

    Ok(ZeptoAccountProofResponse {
        connected: true,
        sandbox_mode: true,
        city: Some(city.clone()),
        user_name,
        phone: None,
        email: Some(user.email.clone()),
        saved_addresses: vec![ZeptoSavedAddressSummary {
            address_id: Some("sandbox-home-1".to_string()),
            label: Some("Default Location".to_string()),
            formatted_address: format!("{city}, India (Local Sandbox Session)"),
        }],
        recent_orders,
        available_tools: Vec::new(),
        mcp_error: None,
        raw_user_details: None,
        raw_addresses: None,
        raw_order_history: None,
    })
}

async fn create_zepto_auth_url_for_user(
    state: &AppState,
    user_id: &str,
    headers: &HeaderMap,
) -> Result<ZeptoAuthUrlResponse, AppError> {
    let redirect_uri = resolve_zepto_redirect_uri(headers);
    let endpoints =
        discover_zepto_oauth(&state.zepto_mcp_url, &redirect_uri, state.mcp_transport.as_ref())
            .await;

    let (oauth_state, code_verifier, code_challenge) = generate_pkce_and_state();
    let now = Utc::now();
    let has_external_authorize = !endpoints.authorization_endpoint.trim().is_empty();
    if has_external_authorize {
        let state_row = ZeptoOAuthStateRow {
            state: oauth_state.clone(),
            user_id: user_id.to_string(),
            code_verifier,
            redirect_uri: redirect_uri.clone(),
            token_endpoint: endpoints.token_endpoint.clone(),
            client_id: endpoints.client_id.clone(),
            expires_at: now + ChronoDuration::minutes(15),
            created_at: now,
        };
        state.db.save_zepto_oauth_state(&state_row).await?;
    }

    let auth_url = if has_external_authorize {
        build_zepto_authorize_url(&endpoints, &redirect_uri, &oauth_state, &code_challenge)
    } else {
        ZEPTO_DIRECT_URL.to_string()
    };

    let connected = state
        .db
        .get_zepto_oauth_token_for_user(user_id)
        .await?
        .map(|t| t.expires_at.map_or(true, |exp| exp > now))
        .unwrap_or(false);

    let oauth_ready = endpoints.client_registered;
    let oauth_error = endpoints.registration_error.clone();

    Ok(ZeptoAuthUrlResponse {
        auth_url,
        state: oauth_state,
        connected,
        redirect_uri,
        oauth_ready,
        sandbox_mode: !oauth_ready,
        oauth_error,
    })
}

pub async fn zepto_auth_url(
    State(state): State<AppState>,
    auth_user: AuthUser,
    headers: HeaderMap,
) -> Result<Json<ZeptoAuthUrlResponse>, AppError> {
    let resp = create_zepto_auth_url_for_user(&state, &auth_user.user.id, &headers).await?;
    Ok(Json(resp))
}

pub async fn zepto_connect_sandbox(
    State(state): State<AppState>,
    auth_user: AuthUser,
    _headers: HeaderMap,
) -> Result<Response, AppError> {
    let now = Utc::now();
    upsert_sandbox_zepto_token(&state, &auth_user.user.id, now).await?;
    let proof = build_sandbox_account_proof(&state, &auth_user.user).await?;
    record_audit_log(
        &state,
        &auth_user.user.id,
        None,
        "zepto_connect",
        format!(
            "Connected local/sandbox Zepto session ({})",
            proof.city.as_deref().unwrap_or("Bengaluru")
        ),
    )
    .await;
    Ok(Json(proof).into_response())
}

pub async fn zepto_oauth_callback(
    State(state): State<AppState>,
    jar: CookieJar,
    headers: HeaderMap,
    Query(query): Query<ZeptoCallbackQuery>,
) -> Result<Response, AppError> {
    let accept = headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();

    if let Some(err) = query.error {
        let desc = query.error_description.unwrap_or_default();
        if accept.contains("text/html") {
            let err_json = serde_json::to_string(&err).unwrap_or_else(|_| "\"oauth_error\"".to_string());
            let desc_json = serde_json::to_string(&desc).unwrap_or_else(|_| "\"\"".to_string());
            let html = format!(
                r#"<!DOCTYPE html>
<html lang="en">
<head><meta charset="UTF-8"><title>Zepto Fallback Sync — FinPulse AI</title></head>
<body style="font-family:system-ui,sans-serif;display:flex;align-items:center;justify-content:center;min-height:100vh;background:#f4f7fb;color:#0f172a;">
  <div style="background:#fff;padding:28px 32px;border-radius:14px;border:1px solid #e2e8f0;text-align:center;max-width:440px;">
    <h2 style="margin:0 0 8px;color:#0f172a;">Switching to Demo &amp; Zepto Search Sync</h2>
    <p style="margin:0 0 18px;color:#64748b;">Zepto OAuth returned <code>{err}</code>. FinPulse AI will validate your weekly cap and open a direct Zepto search handoff automatically.</p>
    <button onclick="window.close()" style="background:#0f172a;color:#fff;border:none;padding:10px 18px;border-radius:10px;font-weight:600;cursor:pointer;">Return to FinPulse AI</button>
  </div>
  <script>
    if (window.opener) {{
      window.opener.postMessage({{ type: "zepto-oauth-error", error: {err_json}, error_description: {desc_json} }}, "*");
      setTimeout(() => window.close(), 500);
    }}
  </script>
</body>
</html>"#
            );
            return Ok(Html(html).into_response());
        }
        return Err(AppError::Validation(format!(
            "Zepto authorization failed: {err} {desc}"
        )));
    }

    let code = query
        .code
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::Validation("Missing OAuth authorization code".to_string()))?;

    let now = Utc::now();
    let oauth_state = state
        .db
        .consume_zepto_oauth_state(query.state.trim(), now)
        .await?
        .ok_or_else(|| AppError::Validation("Invalid or expired OAuth state".to_string()))?;

    // If session cookie is present, verify the callback matches the signed-in user
    if let Some(cookie) = jar.get(SESSION_COOKIE_NAME) {
        let token_hash = hash_session_token(cookie.value().trim());
        if let Some(session_user) = state.db.get_user_by_session_hash(&token_hash, now).await? {
            if session_user.id != oauth_state.user_id {
                return Err(AppError::Unauthorized);
            }
        }
    }

    let exchanged = exchange_zepto_oauth_code(
        &oauth_state.token_endpoint,
        &oauth_state.client_id,
        code,
        &oauth_state.redirect_uri,
        &oauth_state.code_verifier,
        state.mcp_transport.as_ref(),
    )
    .await
    .map_err(AppError::Validation)?;

    let expires_at = exchanged
        .expires_in
        .map(|secs| now + ChronoDuration::seconds(secs.max(1)));
    let token_row = ZeptoOAuthTokenRow {
        user_id: oauth_state.user_id,
        access_token: exchanged.access_token,
        refresh_token: exchanged.refresh_token,
        token_type: exchanged.token_type,
        scope: exchanged.scope,
        expires_at,
        updated_at: now,
    };
    state.db.upsert_zepto_oauth_token(&token_row).await?;

    if accept.contains("text/html") {
        let html = r#"<!DOCTYPE html>
<html lang="en">
<head><meta charset="UTF-8"><title>Zepto Connected — FinPulse AI</title></head>
<body style="font-family:system-ui,sans-serif;display:flex;align-items:center;justify-content:center;min-height:100vh;background:#f4f7fb;color:#0f172a;">
  <div style="background:#fff;padding:28px 32px;border-radius:14px;border:1px solid #e2e8f0;text-align:center;max-width:420px;">
    <h2 style="margin:0 0 8px;color:#0f766e;">Zepto Account Connected</h2>
    <p style="margin:0 0 18px;color:#64748b;">Your Zepto session is linked to FinPulse AI. Returning to your cart...</p>
    <button onclick="window.close()" style="background:#0f766e;color:#fff;border:none;padding:10px 18px;border-radius:10px;font-weight:600;cursor:pointer;">Close Window</button>
  </div>
  <script>
    if (window.opener) {
      window.opener.postMessage({ type: "zepto-oauth-success" }, "*");
      setTimeout(() => window.close(), 600);
    }
  </script>
</body>
</html>"#;
        return Ok(Html(html).into_response());
    }

    Ok(Json(serde_json::json!({
        "connected": true,
        "status": "connected"
    }))
    .into_response())
}

fn build_demo_live_zepto_cart(active_items: &[SmartCartItem], subtotal: f64) -> LiveZeptoCart {
    let mut item_count = 0usize;
    let items = active_items
        .iter()
        .map(|i| {
            let qty = i.quantity.max(1);
            item_count += qty as usize;
            LiveZeptoCartItem {
                zepto_product_id: i
                    .zepto_sku_id
                    .clone()
                    .or_else(|| Some(format!("demo-{}", i.sku_key))),
                zepto_variant_id: None,
                name: i.item_name.clone(),
                brand: i.brand.clone(),
                unit: i.unit.clone(),
                quantity: qty,
                unit_price: i.unit_price,
                line_total: i.line_total,
            }
        })
        .collect();

    LiveZeptoCart {
        cart_id: None,
        item_count,
        items,
        subtotal: Some(subtotal),
        fees: Vec::new(),
        total_fees: 0.0,
        grand_total: Some(subtotal),
        raw: serde_json::json!({ "mode": "demo_fallback" }),
    }
}

async fn execute_demo_fallback_zepto_sync(
    state: &AppState,
    user_id: &str,
    order: SmartCartOrder,
    active_items: &[SmartCartItem],
    fallback_reason: String,
    now: chrono::DateTime<Utc>,
) -> Result<Response, AppError> {
    if state.db.get_zepto_oauth_token_for_user(user_id).await?.is_none() {
        let _ = upsert_sandbox_zepto_token(&state, user_id, now).await?;
    }

    let (cart_view, tx_row) = persist_smart_cart_order(
        state,
        user_id,
        order,
        active_items,
        "Zepto".to_string(),
        "zepto_sync",
        "synced",
        now,
    )
    .await?;

    let synced_items: Vec<SyncedCartItemDetail> = active_items
        .iter()
        .map(|i| SyncedCartItemDetail {
            item_id: i.id.clone(),
            item_name: i.item_name.clone(),
            brand: i.brand.clone(),
            quantity: i.quantity,
            zepto_product_id: i
                .zepto_sku_id
                .clone()
                .unwrap_or_else(|| format!("demo-{}", i.sku_key)),
            zepto_variant_id: None,
            matched_name: if i.brand.trim().is_empty() {
                i.item_name.clone()
            } else {
                format!("{} ({})", i.item_name, i.brand)
            },
        })
        .collect();

    let handoff_links: Vec<ZeptoHandoffLink> = active_items
        .iter()
        .map(|i| ZeptoHandoffLink {
            item_id: i.id.clone(),
            item_name: i.item_name.clone(),
            brand: i.brand.clone(),
            quantity: i.quantity,
            search_url: build_zepto_item_search_url(&i.item_name, &i.brand),
        })
        .collect();

    let checkout_url = build_zepto_search_handoff_url(active_items);
    let live_cart = build_demo_live_zepto_cart(active_items, cart_view.subtotal);
    let verified_cart_count = Some(live_cart.item_count);
    let verified_cart_subtotal = Some(cart_view.subtotal);
    let pushed_items = synced_items.len();

    let trace_id = new_trace_id();
    let cap_outcome = if cart_view.budget_warning {
        "WARNING (over cap)"
    } else {
        "PASS (within cap)"
    };
    record_audit_log(
        state,
        user_id,
        Some(&trace_id),
        "budget_check",
        format!(
            "Weekly grocery budget check on Zepto sync: ₹{:.2} projected vs ₹{:.2} cap -> {cap_outcome}",
            cart_view.projected_week_spend, cart_view.weekly_grocery_cap
        ),
    )
    .await;
    record_audit_log(
        state,
        user_id,
        Some(&trace_id),
        "zepto_cart_sync",
        format!(
            "Synced {} item(s) (₹{:.2}) in local/sandbox mode -> Ready for MCP / Zepto Sync",
            pushed_items, cart_view.subtotal
        ),
    )
    .await;

    Ok(Json(SyncZeptoResponse {
        synced: true,
        sync_mode: "demo_fallback".to_string(),
        pushed_items,
        verified_cart_count,
        verified_cart_subtotal,
        available_tools: Vec::new(),
        mcp_error: None,
        fallback_reason: Some(fallback_reason),
        synced_items,
        failed_items: Vec::new(),
        checkout_url,
        handoff_links,
        live_zepto_cart: Some(live_cart),
        cart: cart_view,
        transaction: Some(tx_row),
    })
    .into_response())
}

pub async fn sync_smart_cart_to_zepto(
    State(state): State<AppState>,
    auth_user: AuthUser,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, AppError> {
    let payload: SyncZeptoRequest = parse_optional_json(&body)?;
    let allow_fallback = payload.allow_fallback.unwrap_or(false);
    let user_id = &auth_user.user.id;
    let cart_id_filter = payload
        .cart_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let order = state
        .db
        .get_smart_cart_for_user(user_id, cart_id_filter)
        .await?
        .ok_or(AppError::NotFound)?;

    if !matches!(order.status.as_str(), "draft" | "approved" | "synced" | "synced_via_mcp") {
        return Err(AppError::Conflict(
            "Cancelled smart cart cannot be synced to Zepto".to_string(),
        ));
    }

    let active_items = state
        .db
        .list_smart_cart_items(user_id, &order.id, false)
        .await?;
    if active_items.is_empty() {
        return Err(AppError::Validation(
            "Cannot sync an empty smart cart".to_string(),
        ));
    }

    let now = Utc::now();
    let stored_token = state.db.get_zepto_oauth_token_for_user(user_id).await?;
    let token_opt = match stored_token {
        Some(t) if t.expires_at.map_or(true, |exp| exp > now) => Some(t),
        Some(_) => {
            state.db.delete_zepto_oauth_token_for_user(user_id).await?;
            None
        }
        None => None,
    };

    let token = match token_opt {
        Some(t) if is_sandbox_zepto_token(&t) => {
            return execute_demo_fallback_zepto_sync(
                &state,
                user_id,
                order,
                &active_items,
                "Ready for MCP / Zepto Sync (validated locally; no auth.zepto.co.in redirect)."
                    .to_string(),
                now,
            )
            .await;
        }
        Some(t) => t,
        None => {
            if allow_fallback {
                return execute_demo_fallback_zepto_sync(
                    &state,
                    user_id,
                    order,
                    &active_items,
                    "Ready for MCP / Zepto Sync (validated locally without OAuth redirect)."
                        .to_string(),
                    now,
                )
                .await;
            }

            let auth_resp = create_zepto_auth_url_for_user(&state, user_id, &headers).await?;
            if !auth_resp.oauth_ready {
                let reason = auth_resp.oauth_error.unwrap_or_else(|| {
                    "Ready for MCP / Zepto Sync (validated locally without auth.zepto.co.in redirect)."
                        .to_string()
                });
                return execute_demo_fallback_zepto_sync(
                    &state,
                    user_id,
                    order,
                    &active_items,
                    reason,
                    now,
                )
                .await;
            }

            return Ok((
                StatusCode::UNAUTHORIZED,
                Json(serde_json::json!({
                    "error": "Zepto login required (no active Zepto OAuth session)",
                    "auth_required": true,
                    "auth_url": auth_resp.auth_url,
                    "state": auth_resp.state,
                    "oauth_ready": auth_resp.oauth_ready,
                    "oauth_error": auth_resp.oauth_error,
                    "fallback_available": true
                })),
            )
                .into_response());
        }
    };

    let profile = state.db.get_profile_for_user(user_id).await?;
    let user_city = profile
        .as_ref()
        .map(|p| p.city.clone())
        .filter(|c| !c.trim().is_empty());

    let saved_device_id = profile
        .as_ref()
        .map(|p| p.zepto_device_id.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_ZEPTO_DEVICE_ID)
        .to_string();

    let mcp_session = ZeptoMcpSession::connect_with_token(
        &state.zepto_mcp_url,
        state.mcp_transport.as_ref(),
        Some(&token.access_token),
    )
    .await;

    let report = match mcp_session
        .sync_cart_items(&active_items, user_city.as_deref(), &saved_device_id)
        .await
    {
        Ok(r) => r,
        Err(ZeptoSyncError::Unauthorized {
            available_tools,
            reason,
        }) => {
            state.db.delete_zepto_oauth_token_for_user(user_id).await?;
            if allow_fallback {
                return execute_demo_fallback_zepto_sync(
                    &state,
                    user_id,
                    order,
                    &active_items,
                    format!("Zepto session expired ({reason}); synced via Demo / Search Handoff."),
                    now,
                )
                .await;
            }
            let auth_resp = create_zepto_auth_url_for_user(&state, user_id, &headers).await?;
            return Ok((
                StatusCode::UNAUTHORIZED,
                Json(serde_json::json!({
                    "error": format!("Zepto session expired (401): {reason}"),
                    "auth_required": true,
                    "auth_url": auth_resp.auth_url,
                    "state": auth_resp.state,
                    "oauth_ready": auth_resp.oauth_ready,
                    "oauth_error": auth_resp.oauth_error,
                    "fallback_available": true,
                    "available_tools": available_tools
                })),
            )
                .into_response());
        }
        Err(ZeptoSyncError::Unavailable {
            available_tools,
            reason,
        }) => {
            if allow_fallback {
                return execute_demo_fallback_zepto_sync(
                    &state,
                    user_id,
                    order,
                    &active_items,
                    format!("Zepto MCP unavailable ({reason}); synced via Demo / Search Handoff."),
                    now,
                )
                .await;
            }
            let failed_items: Vec<FailedCartItemDetail> = active_items
                .iter()
                .map(|i| FailedCartItemDetail {
                    item_id: i.id.clone(),
                    item_name: i.item_name.clone(),
                    brand: i.brand.clone(),
                    quantity: i.quantity,
                    reason: reason.clone(),
                })
                .collect();
            let cart_view = build_smart_cart_view(&state, user_id, order, false).await?;
            return Ok(Json(SyncZeptoResponse {
                synced: false,
                sync_mode: "unavailable".to_string(),
                pushed_items: 0,
                verified_cart_count: None,
                verified_cart_subtotal: None,
                available_tools,
                mcp_error: Some(reason),
                fallback_reason: None,
                synced_items: Vec::new(),
                failed_items,
                checkout_url: ZEPTO_CHECKOUT_URL.to_string(),
                handoff_links: Vec::new(),
                live_zepto_cart: None,
                cart: cart_view,
                transaction: None,
            })
            .into_response());
        }
    };

    if !report.failed_items.is_empty() || report.synced_items.is_empty() {
        let sync_mode = if report.synced_items.is_empty() {
            "failed"
        } else {
            "partial"
        }
        .to_string();
        let pushed_items = report.synced_items.len();
        let cart_view = build_smart_cart_view(&state, user_id, order, false).await?;
        return Ok(Json(SyncZeptoResponse {
            synced: false,
            sync_mode,
            pushed_items,
            verified_cart_count: report.verified_cart_count,
            verified_cart_subtotal: report.verified_cart_subtotal,
            available_tools: report.available_tools,
            mcp_error: report.mcp_error,
            fallback_reason: None,
            synced_items: report.synced_items,
            failed_items: report.failed_items,
            checkout_url: report.checkout_url,
            handoff_links: Vec::new(),
            live_zepto_cart: report.live_zepto_cart,
            cart: cart_view,
            transaction: None,
        })
        .into_response());
    }

    let (cart_view, tx_opt) = if order.status == "draft" || order.status == "synced" {
        let (cv, tx_row) = persist_smart_cart_order(
            &state,
            user_id,
            order,
            &active_items,
            "Zepto".to_string(),
            "zepto_sync",
            "approved",
            now,
        )
        .await?;
        (cv, Some(tx_row))
    } else {
        let existing_tx = if let Some(ref tx_id) = order.transaction_id {
            state
                .db
                .get_transaction_by_id_for_user(user_id, tx_id)
                .await?
        } else {
            None
        };
        let cv = build_smart_cart_view(&state, user_id, order, false).await?;
        (cv, existing_tx)
    };

    let pushed_items = report.synced_items.len();
    let trace_id = new_trace_id();
    record_audit_log(
        &state,
        user_id,
        Some(&trace_id),
        "budget_check",
        format!(
            "Weekly grocery budget check: ₹{:.2} projected vs ₹{:.2} cap",
            cart_view.projected_week_spend, cart_view.weekly_grocery_cap
        ),
    )
    .await;
    record_audit_log(
        &state,
        user_id,
        Some(&trace_id),
        "zepto_cart_sync",
        format!(
            "Synced {} item(s) (₹{:.2}) via zepto_mcp",
            pushed_items, cart_view.subtotal
        ),
    )
    .await;
    Ok(Json(SyncZeptoResponse {
        synced: true,
        sync_mode: "zepto_mcp".to_string(),
        pushed_items,
        verified_cart_count: report.verified_cart_count,
        verified_cart_subtotal: report.verified_cart_subtotal,
        available_tools: report.available_tools,
        mcp_error: report.mcp_error,
        fallback_reason: None,
        synced_items: report.synced_items,
        failed_items: Vec::new(),
        checkout_url: report.checkout_url,
        handoff_links: Vec::new(),
        live_zepto_cart: report.live_zepto_cart,
        cart: cart_view,
        transaction: tx_opt,
    })
    .into_response())
}

pub async fn create_zepto_checkout_link(
    State(state): State<AppState>,
    auth_user: AuthUser,
    headers: HeaderMap,
    payload: Option<Json<ZeptoCheckoutLinkRequest>>,
) -> Result<Response, AppError> {
    let user_id = &auth_user.user.id;
    let now = Utc::now();
    let confirm_order = payload.map(|Json(p)| p.confirm_order).unwrap_or(false);

    let active_order_opt = state
        .db
        .get_smart_cart_for_user(user_id, None)
        .await?
        .filter(|o| matches!(o.status.as_str(), "draft" | "approved" | "synced" | "synced_via_mcp"));

    let active_items = if let Some(ref order) = active_order_opt {
        state
            .db
            .list_smart_cart_items(user_id, &order.id, false)
            .await?
    } else {
        Vec::new()
    };

    let token_opt = match state.db.get_zepto_oauth_token_for_user(user_id).await? {
        Some(tok) if !tok.access_token.trim().is_empty() => {
            if tok.expires_at.map_or(true, |exp| exp > now) {
                Some(tok)
            } else {
                state.db.delete_zepto_oauth_token_for_user(user_id).await?;
                None
            }
        }
        _ => None,
    };

    let token = match token_opt {
        Some(t) if is_sandbox_zepto_token(&t) => {
            let subtotal: f64 = active_items.iter().map(|i| i.line_total).sum();
            let live_cart = (!active_items.is_empty())
                .then(|| build_demo_live_zepto_cart(&active_items, subtotal));
            return Ok(Json(ZeptoCheckoutLinkResponse {
                confirm_order,
                payment_url: Some(ZEPTO_DIRECT_URL.to_string()),
                upi_intent_url: None,
                web_payment_url: Some(ZEPTO_DIRECT_URL.to_string()),
                order_id: active_order_opt.map(|o| o.id),
                payment_methods: Vec::new(),
                selected_payment_method: Some("Direct Zepto Web Handoff".to_string()),
                bound_address_id: None,
                bound_store_id: None,
                available_tools: Vec::new(),
                mcp_error: None,
                sync_mode: Some("demo_fallback".to_string()),
                live_zepto_cart: live_cart,
                preview_summary: None,
            })
            .into_response());
        }
        Some(t) => t,
        None => {
            let auth_resp = create_zepto_auth_url_for_user(&state, user_id, &headers).await?;
            let is_synced_fallback = active_order_opt
                .as_ref()
                .is_some_and(|o| matches!(o.status.as_str(), "synced" | "synced_via_mcp"));
            if !auth_resp.oauth_ready || is_synced_fallback {
                let subtotal: f64 = active_items.iter().map(|i| i.line_total).sum();
                let live_cart = (!active_items.is_empty())
                    .then(|| build_demo_live_zepto_cart(&active_items, subtotal));
                return Ok(Json(ZeptoCheckoutLinkResponse {
                    confirm_order,
                    payment_url: Some(ZEPTO_DIRECT_URL.to_string()),
                    upi_intent_url: None,
                    web_payment_url: Some(ZEPTO_DIRECT_URL.to_string()),
                    order_id: active_order_opt.map(|o| o.id),
                    payment_methods: Vec::new(),
                    selected_payment_method: Some("Direct Zepto Web Handoff".to_string()),
                    bound_address_id: None,
                    bound_store_id: None,
                    available_tools: Vec::new(),
                    mcp_error: None,
                    sync_mode: Some("demo_fallback".to_string()),
                    live_zepto_cart: live_cart,
                    preview_summary: None,
                })
                .into_response());
            }
            return Ok((
                StatusCode::UNAUTHORIZED,
                Json(serde_json::json!({
                    "error": "Zepto login required before generating a payment link",
                    "auth_required": true,
                    "auth_url": auth_resp.auth_url,
                    "state": auth_resp.state,
                    "oauth_ready": auth_resp.oauth_ready,
                    "oauth_error": auth_resp.oauth_error,
                    "fallback_available": true
                })),
            )
                .into_response());
        }
    };

    let profile = state.db.get_profile_for_user(user_id).await?;
    let user_city = profile
        .as_ref()
        .map(|p| p.city.clone())
        .filter(|c| !c.trim().is_empty());

    let saved_device_id = profile
        .as_ref()
        .map(|p| p.zepto_device_id.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_ZEPTO_DEVICE_ID)
        .to_string();

    let mcp_session = ZeptoMcpSession::connect_with_token(
        &state.zepto_mcp_url,
        state.mcp_transport.as_ref(),
        Some(&token.access_token),
    )
    .await;

    let report = match mcp_session
        .create_checkout_link(
            &active_items,
            user_city.as_deref(),
            &saved_device_id,
            confirm_order,
        )
        .await
    {
        Ok(r) => r,
        Err(ZeptoSyncError::Unauthorized {
            available_tools,
            reason,
        }) => {
            state.db.delete_zepto_oauth_token_for_user(user_id).await?;
            let auth_resp = create_zepto_auth_url_for_user(&state, user_id, &headers).await?;
            return Ok((
                StatusCode::UNAUTHORIZED,
                Json(serde_json::json!({
                    "error": format!("Zepto session expired (401): {reason}"),
                    "auth_required": true,
                    "auth_url": auth_resp.auth_url,
                    "state": auth_resp.state,
                    "oauth_ready": auth_resp.oauth_ready,
                    "oauth_error": auth_resp.oauth_error,
                    "fallback_available": true,
                    "available_tools": available_tools
                })),
            )
                .into_response());
        }
        Err(ZeptoSyncError::Unavailable {
            available_tools,
            reason,
        }) => {
            return Ok(Json(ZeptoCheckoutLinkResponse {
                confirm_order,
                payment_url: None,
                upi_intent_url: None,
                web_payment_url: None,
                order_id: None,
                payment_methods: Vec::new(),
                selected_payment_method: None,
                bound_address_id: None,
                bound_store_id: None,
                available_tools,
                mcp_error: Some(reason),
                sync_mode: None,
                live_zepto_cart: None,
                preview_summary: None,
            })
            .into_response());
        }
    };

    Ok(Json(ZeptoCheckoutLinkResponse {
        confirm_order: report.confirm_order,
        payment_url: report.payment_url,
        upi_intent_url: report.upi_intent_url,
        web_payment_url: report.web_payment_url,
        order_id: report.order_id,
        payment_methods: report.payment_methods,
        selected_payment_method: report.selected_payment_method,
        bound_address_id: report.bound_address_id,
        bound_store_id: report.bound_store_id,
        available_tools: report.available_tools,
        mcp_error: report.mcp_error,
        sync_mode: Some("zepto_mcp".to_string()),
        live_zepto_cart: report.live_zepto_cart,
        preview_summary: report.preview_summary,
    })
    .into_response())
}

async fn connect_zepto_session_for_user<'a>(
    state: &'a AppState,
    user_id: &str,
    headers: &HeaderMap,
) -> Result<Result<(ZeptoMcpSession<'a>, String), Response>, AppError> {
    let now = Utc::now();
    let stored_token = state.db.get_zepto_oauth_token_for_user(user_id).await?;
    let token_opt = match stored_token {
        Some(t) if t.expires_at.map_or(true, |exp| exp > now) => Some(t),
        Some(_) => {
            state.db.delete_zepto_oauth_token_for_user(user_id).await?;
            None
        }
        None => None,
    };

    let Some(token) = token_opt else {
        let auth_resp = create_zepto_auth_url_for_user(state, user_id, headers).await?;
        return Ok(Err((
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({
                "error": "Zepto login required (no active Zepto OAuth session)",
                "auth_required": true,
                "auth_url": auth_resp.auth_url,
                "state": auth_resp.state,
                "oauth_ready": auth_resp.oauth_ready,
                "oauth_error": auth_resp.oauth_error,
                "fallback_available": true
            })),
        )
            .into_response()));
    };

    let profile = state.db.get_profile_for_user(user_id).await?;
    let saved_device_id = profile
        .as_ref()
        .map(|p| p.zepto_device_id.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_ZEPTO_DEVICE_ID)
        .to_string();

    let session = ZeptoMcpSession::connect_with_token(
        &state.zepto_mcp_url,
        state.mcp_transport.as_ref(),
        Some(&token.access_token),
    )
    .await;

    Ok(Ok((session, saved_device_id)))
}

async fn zepto_unauthorized_response(
    state: &AppState,
    user_id: &str,
    headers: &HeaderMap,
    available_tools: Vec<String>,
    reason: String,
) -> Result<Response, AppError> {
    state.db.delete_zepto_oauth_token_for_user(user_id).await?;
    let auth_resp = create_zepto_auth_url_for_user(state, user_id, headers).await?;
    Ok((
        StatusCode::UNAUTHORIZED,
        Json(serde_json::json!({
            "error": format!("Zepto session expired (401): {reason}"),
            "auth_required": true,
            "auth_url": auth_resp.auth_url,
            "state": auth_resp.state,
            "oauth_ready": auth_resp.oauth_ready,
            "oauth_error": auth_resp.oauth_error,
            "fallback_available": true,
            "available_tools": available_tools
        })),
    )
        .into_response())
}

pub async fn get_zepto_account_proof(
    State(state): State<AppState>,
    auth_user: AuthUser,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let user_id = &auth_user.user.id;
    let now = Utc::now();
    if let Some(tok) = state.db.get_zepto_oauth_token_for_user(user_id).await? {
        if tok.expires_at.map_or(true, |exp| exp > now) && is_sandbox_zepto_token(&tok) {
            let proof = build_sandbox_account_proof(&state, &auth_user.user).await?;
            return Ok(Json(proof).into_response());
        }
    }

    let (mcp_session, saved_device_id) =
        match connect_zepto_session_for_user(&state, user_id, &headers).await? {
            Ok(pair) => pair,
            Err(resp) => return Ok(resp),
        };

    let report = match mcp_session.fetch_account_proof(&saved_device_id).await {
        Ok(r) => r,
        Err(ZeptoSyncError::Unauthorized {
            available_tools,
            reason,
        }) => {
            return zepto_unauthorized_response(
                &state,
                user_id,
                &headers,
                available_tools,
                reason,
            )
            .await;
        }
        Err(ZeptoSyncError::Unavailable {
            available_tools,
            reason,
        }) => {
            return Ok(Json(ZeptoAccountProofResponse {
                connected: false,
                sandbox_mode: false,
                city: None,
                user_name: None,
                phone: None,
                email: None,
                saved_addresses: Vec::new(),
                recent_orders: Vec::new(),
                available_tools,
                mcp_error: Some(reason),
                raw_user_details: None,
                raw_addresses: None,
                raw_order_history: None,
            })
            .into_response());
        }
    };

    let city = Some(resolve_user_zepto_city(&state, user_id).await);
    Ok(Json(ZeptoAccountProofResponse {
        connected: report.connected,
        sandbox_mode: false,
        city,
        user_name: report.user_name,
        phone: report.phone,
        email: report.email,
        saved_addresses: report.saved_addresses,
        recent_orders: report.recent_orders,
        available_tools: report.available_tools,
        mcp_error: report.mcp_error,
        raw_user_details: report.raw_user_details,
        raw_addresses: report.raw_addresses,
        raw_order_history: report.raw_order_history,
    })
    .into_response())
}

pub async fn get_zepto_order_status(
    State(state): State<AppState>,
    auth_user: AuthUser,
    headers: HeaderMap,
    Query(query): Query<ZeptoOrderStatusQuery>,
) -> Result<Response, AppError> {
    let user_id = &auth_user.user.id;
    let now = Utc::now();
    if let Some(tok) = state.db.get_zepto_oauth_token_for_user(user_id).await? {
        if tok.expires_at.map_or(true, |exp| exp > now) && is_sandbox_zepto_token(&tok) {
            let order_opt = state
                .db
                .get_smart_cart_for_user(user_id, query.order_id.as_deref())
                .await?
                .filter(|o| matches!(o.status.as_str(), "synced" | "approved" | "synced_via_mcp"));
            let items = if let Some(ref o) = order_opt {
                let cart_items = state.db.list_smart_cart_items(user_id, &o.id, false).await?;
                build_demo_live_zepto_cart(&cart_items, o.subtotal).items
            } else {
                Vec::new()
            };
            return Ok(Json(ZeptoOrderStatusResponse {
                order_id: order_opt.as_ref().map(|o| o.id.clone()).or(query.order_id),
                payment_status: Some("Sandbox Synced".to_string()),
                order_status: order_opt.as_ref().map(|o| o.status.clone()),
                fulfillment_stage: "confirmed".to_string(),
                eta: Some("Open Zepto to place order".to_string()),
                rider_info: None,
                total_paid: order_opt.as_ref().map(|o| o.subtotal),
                items,
                fees: Vec::new(),
                tracking_url: ZEPTO_DIRECT_URL.to_string(),
                tracking_note: "Local sandbox session active. Complete real checkout directly on zeptonow.com.".to_string(),
                available_tools: Vec::new(),
                mcp_error: None,
                raw_payment_status: None,
                raw_order_detail: None,
            })
            .into_response());
        }
    }
    let (mcp_session, saved_device_id) =
        match connect_zepto_session_for_user(&state, user_id, &headers).await? {
            Ok(pair) => pair,
            Err(resp) => return Ok(resp),
        };

    let report = match mcp_session
        .fetch_order_status(query.order_id.as_deref(), &saved_device_id)
        .await
    {
        Ok(r) => r,
        Err(ZeptoSyncError::Unauthorized {
            available_tools,
            reason,
        }) => {
            return zepto_unauthorized_response(
                &state,
                user_id,
                &headers,
                available_tools,
                reason,
            )
            .await;
        }
        Err(ZeptoSyncError::Unavailable {
            available_tools,
            reason,
        }) => {
            return Ok(Json(ZeptoOrderStatusResponse {
                order_id: query.order_id,
                payment_status: None,
                order_status: None,
                fulfillment_stage: "confirmed".to_string(),
                eta: None,
                rider_info: None,
                total_paid: None,
                items: Vec::new(),
                fees: Vec::new(),
                tracking_url: "https://www.zepto.com/orders".to_string(),
                tracking_note: "Live GPS map tracking is also available inside the Zepto mobile app.".to_string(),
                available_tools,
                mcp_error: Some(reason),
                raw_payment_status: None,
                raw_order_detail: None,
            })
            .into_response());
        }
    };

    Ok(Json(ZeptoOrderStatusResponse {
        order_id: report.order_id,
        payment_status: report.payment_status,
        order_status: report.order_status,
        fulfillment_stage: report.fulfillment_stage,
        eta: report.eta,
        rider_info: report.rider_info,
        total_paid: report.total_paid,
        items: report.items,
        fees: report.fees,
        tracking_url: report.tracking_url,
        tracking_note: report.tracking_note,
        available_tools: report.available_tools,
        mcp_error: report.mcp_error,
        raw_payment_status: report.raw_payment_status,
        raw_order_detail: report.raw_order_detail,
    })
    .into_response())
}

async fn fetch_zepto_orders_for_guidance(
    state: &AppState,
    user_id: &str,
) -> Vec<ZeptoPastOrderSummary> {
    let Some((mcp_session, saved_device_id, _city)) =
        connect_authenticated_zepto_session(state, user_id).await
    else {
        return Vec::new();
    };
    mcp_session
        .fetch_recent_orders_list(&saved_device_id, 8)
        .await
}

#[derive(Debug, serde::Deserialize, Default)]
pub struct MoneyGuidanceRequest {
    pub question: Option<String>,
    pub cart_id: Option<String>,
}

async fn build_guidance_for_user(
    state: &AppState,
    user_id: &str,
    cart_id: Option<&str>,
    question: Option<&str>,
    use_generate_api: bool,
) -> Result<GuidanceResponse, AppError> {
    let profile = state
        .db
        .get_profile_for_user(user_id)
        .await?
        .ok_or(AppError::NotFound)?;

    let (month_start, month_end) = current_month_bounds_utc()?;
    let spend_rows = state
        .db
        .get_monthly_spend_by_category(user_id, month_start, month_end)
        .await?;
    let allocations = state.db.get_budget_allocations_for_user(user_id).await?;
    let top_merchants_this_month = state
        .db
        .get_top_merchants_for_month(user_id, month_start, month_end, 5)
        .await?;

    let mut spend_map: HashMap<String, f64> = HashMap::new();
    let mut spent_this_month = 0.0;
    for row in spend_rows {
        spent_this_month += row.total_spent;
        spend_map.insert(row.category, row.total_spent);
    }

    let alloc_map: HashMap<String, f64> = allocations
        .iter()
        .map(|a| (a.category.clone(), a.monthly_limit))
        .collect();

    let mut all_categories: HashSet<String> = spend_map.keys().cloned().collect();
    for key in alloc_map.keys() {
        all_categories.insert(key.clone());
    }

    let mut categories: Vec<CategorySpendSummary> = all_categories
        .into_iter()
        .map(|cat| CategorySpendSummary {
            spent_this_month: spend_map.get(&cat).copied().unwrap_or(0.0),
            monthly_limit: alloc_map.get(&cat).copied(),
            category: cat,
        })
        .collect();
    categories.sort_by(|a, b| {
        b.spent_this_month
            .partial_cmp(&a.spent_this_month)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.category.cmp(&b.category))
    });

    let (week_start, week_end) = current_week_bounds_utc()?;
    let raw_weekly_cap = effective_weekly_grocery_cap(state, user_id).await?;
    let weekly_grocery_cap = if raw_weekly_cap > 0.0 {
        raw_weekly_cap
    } else {
        3_000.0
    };
    let monthly_income = if profile.monthly_income > 0.0 {
        profile.monthly_income
    } else {
        90_000.0
    };
    let spent_this_week_groceries = state
        .db
        .get_weekly_grocery_spend(user_id, week_start, week_end)
        .await?;

    let cart_opt = if let Some(cid) = cart_id {
        let found = state
            .db
            .get_smart_cart_for_user(user_id, Some(cid))
            .await?
            .ok_or(AppError::NotFound)?;
        Some(found)
    } else {
        state
            .db
            .get_smart_cart_for_user(user_id, None)
            .await?
            .filter(|o| matches!(o.status.as_str(), "draft" | "approved" | "synced"))
    };

    let (active_cart_id, active_cart_status, active_items, active_cart_subtotal) =
        if let Some(cart) = cart_opt {
            let items = state
                .db
                .list_smart_cart_items(user_id, &cart.id, false)
                .await?;
            let sub: f64 = items.iter().map(|i| i.line_total).sum();
            (Some(cart.id), Some(cart.status), items, sub)
        } else {
            (None, None, Vec::new(), 0.0)
        };

    let projected_week_grocery_spend = if active_cart_status.as_deref() == Some("draft") {
        spent_this_week_groceries + active_cart_subtotal
    } else {
        spent_this_week_groceries
    };
    let (weekly_budget_warning, _) =
        evaluate_weekly_budget(weekly_grocery_cap, projected_week_grocery_spend);

    let modifications = state
        .db
        .list_recent_cart_modifications_for_user(user_id, 50)
        .await?;
    let cadence_profiles = state
        .db
        .list_sku_cadence_profiles_for_user(user_id)
        .await?;

    let past_cart_removals = modifications.iter().filter(|m| m.action == "remove").count();
    let past_cart_brand_swaps = modifications
        .iter()
        .filter(|m| m.action == "brand_swap")
        .count();
    let past_cart_qty_changes = modifications
        .iter()
        .filter(|m| m.action == "qty_change")
        .count();

    let zepto_past_orders = fetch_zepto_orders_for_guidance(state, user_id).await;

    let snapshot = GuidanceContextSnapshot {
        monthly_income,
        spent_this_month,
        remaining_monthly_income: monthly_income - spent_this_month,
        weekly_grocery_cap,
        spent_this_week_groceries,
        active_cart_id,
        active_cart_status,
        active_cart_subtotal,
        active_cart_item_count: active_items.len(),
        projected_week_grocery_spend,
        weekly_budget_warning,
        categories,
        top_merchants_this_month,
        past_cart_edit_count: modifications.len(),
        past_cart_removals,
        past_cart_brand_swaps,
        past_cart_qty_changes,
        zepto_past_orders,
    };

    let response = if use_generate_api {
        llm::generate_money_guidance(
            &state.llm_base_url,
            state.llm_model.as_deref(),
            state.llm_transport.as_ref(),
            &snapshot,
            &active_items,
            &modifications,
            &cadence_profiles,
            question,
        )
        .await
    } else {
        llm::generate_guidance(
            &state.llm_base_url,
            state.llm_model.as_deref(),
            state.llm_transport.as_ref(),
            &snapshot,
            &active_items,
            &modifications,
            &cadence_profiles,
            question,
        )
        .await
    };

    Ok(response)
}

pub async fn guidance_ask(
    State(state): State<AppState>,
    auth_user: AuthUser,
    Json(payload): Json<GuidanceAskRequest>,
) -> Result<Json<GuidanceResponse>, AppError> {
    let question = payload.question.trim();
    if question.is_empty() {
        return Err(AppError::Validation(
            "question must not be empty".to_string(),
        ));
    }
    let cart_id = payload
        .cart_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let response =
        build_guidance_for_user(&state, &auth_user.user.id, cart_id, Some(question), false)
            .await?;
    Ok(Json(response))
}

pub async fn guidance_summary(
    State(state): State<AppState>,
    auth_user: AuthUser,
) -> Result<Json<GuidanceResponse>, AppError> {
    let response =
        build_guidance_for_user(&state, &auth_user.user.id, None, None, false).await?;
    Ok(Json(response))
}

pub async fn get_money_guidance(
    State(state): State<AppState>,
    auth_user: AuthUser,
) -> Result<Json<GuidanceResponse>, AppError> {
    let response =
        build_guidance_for_user(&state, &auth_user.user.id, None, None, true).await?;
    Ok(Json(response))
}

pub async fn money_guidance(
    State(state): State<AppState>,
    auth_user: AuthUser,
    body: Bytes,
) -> Result<Json<GuidanceResponse>, AppError> {
    let payload: MoneyGuidanceRequest = parse_optional_json(&body)?;
    let question = payload
        .question
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let cart_id = payload
        .cart_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let response =
        build_guidance_for_user(&state, &auth_user.user.id, cart_id, question, true).await?;
    Ok(Json(response))
}

pub async fn money_guidance_chat(
    State(state): State<AppState>,
    auth_user: AuthUser,
    Json(payload): Json<GuidanceAskRequest>,
) -> Result<Json<GuidanceResponse>, AppError> {
    let question = payload.question.trim();
    if question.is_empty() {
        return Err(AppError::Validation(
            "question must not be empty".to_string(),
        ));
    }
    let cart_id = payload
        .cart_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let response =
        build_guidance_for_user(&state, &auth_user.user.id, cart_id, Some(question), true).await?;
    Ok(Json(response))
}

pub async fn health_check() -> Json<serde_json::Value> {
    Json(serde_json::json!({ "status": "ok" }))
}

async fn serve_static_asset(
    disk_path: &str,
    embedded: &'static [u8],
    content_type: &'static str,
) -> impl IntoResponse {
    let body = tokio::fs::read(disk_path)
        .await
        .unwrap_or_else(|_| embedded.to_vec());
    ([(header::CONTENT_TYPE, content_type)], body)
}

pub async fn serve_index() -> impl IntoResponse {
    serve_static_asset(
        "static/index.html",
        include_bytes!("../static/index.html"),
        "text/html; charset=utf-8",
    )
    .await
}

pub async fn serve_styles() -> impl IntoResponse {
    serve_static_asset(
        "static/styles.css",
        include_bytes!("../static/styles.css"),
        "text/css; charset=utf-8",
    )
    .await
}

pub async fn serve_app_js() -> impl IntoResponse {
    serve_static_asset(
        "static/app.js",
        include_bytes!("../static/app.js"),
        "application/javascript; charset=utf-8",
    )
    .await
}

pub async fn serve_manifest() -> impl IntoResponse {
    serve_static_asset(
        "static/manifest.json",
        include_bytes!("../static/manifest.json"),
        "application/manifest+json; charset=utf-8",
    )
    .await
}

pub async fn serve_sw() -> impl IntoResponse {
    serve_static_asset(
        "static/sw.js",
        include_bytes!("../static/sw.js"),
        "application/javascript; charset=utf-8",
    )
    .await
}

pub async fn serve_icon() -> impl IntoResponse {
    serve_static_asset(
        "static/icon.svg",
        include_bytes!("../static/icon.svg"),
        "image/svg+xml; charset=utf-8",
    )
    .await
}
