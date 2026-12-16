use axum::{
    body::Bytes,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use chrono::Utc;
use serde_json::{json, Value};

use crate::{
    error::AppError,
    handlers::{
        current_week_bounds_utc, effective_weekly_grocery_cap, evaluate_weekly_budget,
        record_audit_log,
    },
    models::UserPublic,
    AppState,
};

fn rpc_ok(id: Value, result: Value) -> Response {
    (
        StatusCode::OK,
        Json(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": result
        })),
    )
        .into_response()
}

fn rpc_err(id: Value, code: i64, message: &str) -> Response {
    (
        StatusCode::OK,
        Json(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {
                "code": code,
                "message": message
            }
        })),
    )
        .into_response()
}

fn tool_success(id: Value, payload: Value) -> Response {
    let pretty = serde_json::to_string_pretty(&payload).unwrap_or_else(|_| payload.to_string());
    rpc_ok(
        id,
        json!({
            "content": [
                {
                    "type": "text",
                    "text": pretty
                }
            ],
            "structuredContent": payload,
            "isError": false
        }),
    )
}

fn tool_error(id: Value, message: impl Into<String>) -> Response {
    let msg = message.into();
    rpc_ok(
        id,
        json!({
            "content": [
                {
                    "type": "text",
                    "text": msg
                }
            ],
            "isError": true
        }),
    )
}

async fn resolve_mcp_user(
    state: &AppState,
    user_email: Option<&str>,
) -> Result<Option<UserPublic>, AppError> {
    if let Some(raw) = user_email.map(str::trim).filter(|s| !s.is_empty()) {
        let normalized = raw.to_ascii_lowercase();
        let row = state.db.find_user_by_email(&normalized).await?;
        return Ok(row.map(|u| UserPublic {
            id: u.id,
            email: u.email,
            created_at: u.created_at,
        }));
    }
    state.db.get_most_recent_active_user().await
}

fn mcp_tools_schema() -> Value {
    json!({
        "tools": [
            {
                "name": "get_budget_approved_cart",
                "description": "Retrieve the active user's FinPulse AI smart cart, validate it against their weekly grocery budget cap, and return approved grocery item names, quantities, estimated total, and remaining weekly budget.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "user_email": {
                            "type": "string",
                            "description": "Optional email of the FinPulse AI user. Defaults to the most recent active user if omitted."
                        }
                    },
                    "additionalProperties": false
                }
            },
            {
                "name": "mark_cart_synced",
                "description": "Mark a FinPulse AI smart_cart_orders record as synced_via_mcp with an updated timestamp once the MCP host pushes items to Zepto.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "order_id": {
                            "type": "string",
                            "description": "Optional smart_cart_orders ID to mark synced_via_mcp."
                        },
                        "user_email": {
                            "type": "string",
                            "description": "Optional user email whose active smart cart order should be marked synced_via_mcp."
                        }
                    },
                    "additionalProperties": false
                }
            }
        ]
    })
}

async fn call_get_budget_approved_cart(state: &AppState, id: Value, args: &Value) -> Response {
    let user_email = args.get("user_email").and_then(Value::as_str);
    let user = match resolve_mcp_user(state, user_email).await {
        Ok(Some(u)) => u,
        Ok(None) => {
            return tool_error(
                id,
                "No matching FinPulse AI user found (create an account or pass a valid user_email).",
            );
        }
        Err(err) => return rpc_err(id, -32603, &format!("Database error: {err:?}")),
    };

    let order = match state.db.get_smart_cart_for_user(&user.id, None).await {
        Ok(Some(o)) => o,
        Ok(None) => {
            return tool_error(
                id,
                format!(
                    "User {} does not have an active smart cart order yet.",
                    user.email
                ),
            );
        }
        Err(err) => return rpc_err(id, -32603, &format!("Database error: {err:?}")),
    };

    let active_items = match state
        .db
        .list_smart_cart_items(&user.id, &order.id, false)
        .await
    {
        Ok(items) => items,
        Err(err) => return rpc_err(id, -32603, &format!("Database error: {err:?}")),
    };

    let estimated_total: f64 =
        ((active_items.iter().map(|i| i.line_total).sum::<f64>()) * 100.0).round() / 100.0;
    let total_quantity: i64 = active_items.iter().map(|i| i.quantity).sum();

    let (week_start, week_end) = match current_week_bounds_utc() {
        Ok(bounds) => bounds,
        Err(err) => return rpc_err(id, -32603, &format!("Calendar error: {err:?}")),
    };
    let weekly_cap = match effective_weekly_grocery_cap(state, &user.id).await {
        Ok(cap) => (cap * 100.0).round() / 100.0,
        Err(err) => return rpc_err(id, -32603, &format!("Database error: {err:?}")),
    };
    let mut spent_before = match state
        .db
        .get_weekly_grocery_spend(&user.id, week_start, week_end)
        .await
    {
        Ok(spent) => spent,
        Err(err) => return rpc_err(id, -32603, &format!("Database error: {err:?}")),
    };

    if let Some(ref existing_tx_id) = order.transaction_id {
        if let Ok(Some(existing_tx)) = state
            .db
            .get_transaction_by_id_for_user(&user.id, existing_tx_id)
            .await
        {
            if existing_tx.category == "groceries"
                && existing_tx.occurred_at >= week_start
                && existing_tx.occurred_at < week_end
            {
                spent_before = (spent_before - existing_tx.amount).max(0.0);
            }
        }
    }

    let spent_before_round = (spent_before * 100.0).round() / 100.0;
    let projected_week_spend = ((spent_before + estimated_total) * 100.0).round() / 100.0;
    let (budget_warning, warning_message) = evaluate_weekly_budget(weekly_cap, projected_week_spend);
    let within_budget = !budget_warning;
    let remaining_weekly_budget = if weekly_cap > 0.0 {
        ((weekly_cap - projected_week_spend) * 100.0).round() / 100.0
    } else {
        0.0
    };

    let items_json: Vec<Value> = active_items
        .iter()
        .map(|i| {
            json!({
                "item_id": i.id,
                "sku_key": i.sku_key,
                "item_name": i.item_name,
                "brand": i.brand,
                "unit": i.unit,
                "quantity": i.quantity,
                "unit_price": (i.unit_price * 100.0).round() / 100.0,
                "line_total": (i.line_total * 100.0).round() / 100.0
            })
        })
        .collect();

    record_audit_log(
        state,
        &user.id,
        None,
        "budget_check",
        format!(
            "MCP get_budget_approved_cart checked {} item(s) totaling ₹{:.2} vs weekly cap ₹{:.2} (within_budget={within_budget})",
            active_items.len(),
            estimated_total,
            weekly_cap
        ),
    )
    .await;

    tool_success(
        id,
        json!({
            "user_email": user.email,
            "user_id": user.id,
            "order_id": order.id,
            "status": order.status,
            "currency": order.currency,
            "item_count": active_items.len(),
            "total_quantity": total_quantity,
            "items": items_json,
            "estimated_total": estimated_total,
            "weekly_grocery_cap": weekly_cap,
            "spent_this_week_before_cart": spent_before_round,
            "projected_week_spend": projected_week_spend,
            "remaining_weekly_budget": remaining_weekly_budget,
            "within_budget": within_budget,
            "budget_warning": budget_warning,
            "warning_message": warning_message
        }),
    )
}

async fn call_mark_cart_synced(state: &AppState, id: Value, args: &Value) -> Response {
    let order_id_arg = args
        .get("order_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let user_email_arg = args
        .get("user_email")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let (target_user, target_order) = if let Some(oid) = order_id_arg {
        let ord = match state.db.get_smart_cart_by_id(oid).await {
            Ok(Some(o)) => o,
            Ok(None) => return tool_error(id, format!("Smart cart order '{oid}' not found.")),
            Err(err) => return rpc_err(id, -32603, &format!("Database error: {err:?}")),
        };
        let user = match state.db.get_user_by_id(&ord.user_id).await {
            Ok(Some(u)) => u,
            Ok(None) => return tool_error(id, "Owner of smart cart order not found."),
            Err(err) => return rpc_err(id, -32603, &format!("Database error: {err:?}")),
        };
        if let Some(expected_email) = user_email_arg {
            if !user.email.eq_ignore_ascii_case(expected_email) {
                return tool_error(
                    id,
                    format!(
                        "Order '{oid}' does not belong to user '{expected_email}'."
                    ),
                );
            }
        }
        (user, ord)
    } else {
        let user = match resolve_mcp_user(state, user_email_arg).await {
            Ok(Some(u)) => u,
            Ok(None) => return tool_error(id, "No matching FinPulse AI user found."),
            Err(err) => return rpc_err(id, -32603, &format!("Database error: {err:?}")),
        };
        let ord = match state.db.get_smart_cart_for_user(&user.id, None).await {
            Ok(Some(o)) => o,
            Ok(None) => {
                return tool_error(
                    id,
                    format!("No smart cart order found for user {}.", user.email),
                );
            }
            Err(err) => return rpc_err(id, -32603, &format!("Database error: {err:?}")),
        };
        (user, ord)
    };

    let now = Utc::now();
    let updated = match state
        .db
        .mark_smart_cart_synced_mcp(&target_user.id, &target_order.id, now)
        .await
    {
        Ok(Some(o)) => o,
        Ok(None) => return tool_error(id, "Failed to update smart cart order status."),
        Err(err) => return rpc_err(id, -32603, &format!("Database error: {err:?}")),
    };

    record_audit_log(
        state,
        &target_user.id,
        None,
        "zepto_cart_sync",
        format!(
            "MCP mark_cart_synced updated order {} (₹{:.2}) to status='synced_via_mcp'",
            updated.id, updated.subtotal
        ),
    )
    .await;

    tool_success(
        id,
        json!({
            "order_id": updated.id,
            "user_id": updated.user_id,
            "user_email": target_user.email,
            "status": updated.status,
            "subtotal": (updated.subtotal * 100.0).round() / 100.0,
            "synced_at": updated.updated_at.to_rfc3339()
        }),
    )
}

pub async fn handle_mcp_request(State(state): State<AppState>, body: Bytes) -> Response {
    let req: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => {
            return rpc_err(Value::Null, -32700, &format!("Invalid JSON-RPC payload: {e}"));
        }
    };

    let id_opt = req.get("id").cloned();
    let id = id_opt.clone().unwrap_or(Value::Null);
    let Some(method) = req.get("method").and_then(Value::as_str) else {
        return rpc_err(id, -32600, "Missing JSON-RPC 'method' field");
    };
    let params = req.get("params").cloned().unwrap_or(Value::Null);

    match method {
        "initialize" => rpc_ok(
            id,
            json!({
                "protocolVersion": "2024-11-05",
                "capabilities": {
                    "tools": {
                        "listChanged": false
                    }
                },
                "serverInfo": {
                    "name": "finpulse-ai-mcp",
                    "version": env!("CARGO_PKG_VERSION")
                }
            }),
        ),
        "notifications/initialized" => {
            if id_opt.is_none() {
                StatusCode::ACCEPTED.into_response()
            } else {
                rpc_ok(id, json!({}))
            }
        }
        "ping" => rpc_ok(id, json!({})),
        "tools/list" => rpc_ok(id, mcp_tools_schema()),
        "tools/call" => {
            let Some(tool_name) = params.get("name").and_then(Value::as_str) else {
                return rpc_err(id, -32602, "Missing tool 'name' in tools/call params");
            };
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            match tool_name {
                "get_budget_approved_cart" => call_get_budget_approved_cart(&state, id, &args).await,
                "mark_cart_synced" => call_mark_cart_synced(&state, id, &args).await,
                other => rpc_err(id, -32601, &format!("Unknown MCP tool: {other}")),
            }
        }
        other => rpc_err(id, -32601, &format!("Method not found: {other}")),
    }
}
