use std::{collections::HashSet, future::Future, pin::Pin, time::Duration};

use chrono::{Datelike, Utc};
use reqwest::{header, Client};
use serde_json::{json, Value};

use crate::models::{
    CartModificationLog, GuidanceContextSnapshot, GuidanceResponse, ProactiveInsightCard,
    SavingsSuggestion, SkuCadenceProfile, SmartCartItem,
};

pub const DEFAULT_LLM_BASE_URL: &str = "http://127.0.0.1:11434/v1";

pub trait LlmHttpTransport: Send + Sync {
    fn get_json<'a>(
        &'a self,
        url: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(u16, String), String>> + Send + 'a>>;

    fn post_json<'a>(
        &'a self,
        url: &'a str,
        payload: &'a Value,
    ) -> Pin<Box<dyn Future<Output = Result<(u16, String), String>> + Send + 'a>>;
}

pub struct ReqwestLlmTransport {
    probe_client: Client,
    chat_client: Client,
}

impl Default for ReqwestLlmTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl ReqwestLlmTransport {
    pub fn new() -> Self {
        let probe_client = Client::builder()
            .connect_timeout(Duration::from_millis(800))
            .timeout(Duration::from_millis(1500))
            .build()
            .unwrap_or_else(|_| Client::new());

        let chat_client = Client::builder()
            .connect_timeout(Duration::from_millis(1200))
            .timeout(Duration::from_millis(15000))
            .build()
            .unwrap_or_else(|_| Client::new());

        Self {
            probe_client,
            chat_client,
        }
    }
}

impl LlmHttpTransport for ReqwestLlmTransport {
    fn get_json<'a>(
        &'a self,
        url: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(u16, String), String>> + Send + 'a>> {
        Box::pin(async move {
            let resp = self
                .probe_client
                .get(url)
                .header(header::ACCEPT, "application/json")
                .send()
                .await
                .map_err(|e| format!("http get error: {e}"))?;
            let status = resp.status().as_u16();
            let body = resp
                .text()
                .await
                .map_err(|e| format!("body read error: {e}"))?;
            Ok((status, body))
        })
    }

    fn post_json<'a>(
        &'a self,
        url: &'a str,
        payload: &'a Value,
    ) -> Pin<Box<dyn Future<Output = Result<(u16, String), String>> + Send + 'a>> {
        Box::pin(async move {
            let resp = self
                .chat_client
                .post(url)
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::ACCEPT, "application/json")
                .json(payload)
                .send()
                .await
                .map_err(|e| format!("http post error: {e}"))?;
            let status = resp.status().as_u16();
            let body = resp
                .text()
                .await
                .map_err(|e| format!("body read error: {e}"))?;
            Ok((status, body))
        })
    }
}

pub fn derive_ollama_urls(base_url: &str) -> (String, String) {
    let trimmed = base_url.trim().trim_end_matches('/');
    let root = trimmed
        .strip_suffix("/v1")
        .unwrap_or(trimmed)
        .trim_end_matches('/');
    (
        format!("{root}/api/tags"),
        format!("{root}/v1/chat/completions"),
    )
}

pub fn derive_ollama_generate_url(base_url: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    let root = trimmed
        .strip_suffix("/v1")
        .unwrap_or(trimmed)
        .trim_end_matches('/');
    format!("{root}/api/generate")
}

fn round2(val: f64) -> f64 {
    (val * 100.0).round() / 100.0
}

fn pick_ollama_model(tags_json: &Value) -> Option<String> {
    let models = tags_json.get("models")?.as_array()?;
    let mut names: Vec<String> = models
        .iter()
        .filter_map(|m| {
            m.get("name")
                .or_else(|| m.get("model"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
        .collect();

    if names.is_empty() {
        return None;
    }

    if let Some(chat_model) = names.iter().find(|n| {
        let low = n.to_ascii_lowercase();
        !low.contains("embed") && !low.contains("rerank")
    }) {
        return Some(chat_model.clone());
    }

    Some(names.remove(0))
}

pub fn generate_rule_based_guidance(
    snapshot: &GuidanceContextSnapshot,
    active_items: &[SmartCartItem],
    modifications: &[CartModificationLog],
    cadence_profiles: &[SkuCadenceProfile],
    question: Option<&str>,
) -> GuidanceResponse {
    let mut suggestions: Vec<SavingsSuggestion> = Vec::new();

    // 1. Weekly grocery cap & active Zepto cart analysis
    if snapshot.weekly_budget_warning && snapshot.weekly_grocery_cap > 0.0 {
        let overrun = round2(snapshot.projected_week_grocery_spend - snapshot.weekly_grocery_cap);
        let mut sorted_items = active_items.to_vec();
        sorted_items.sort_by(|a, b| {
            b.line_total
                .partial_cmp(&a.line_total)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        let trim_candidates: Vec<String> = sorted_items
            .iter()
            .take(2)
            .map(|i| format!("{} (₹{:.2})", i.item_name, i.line_total))
            .collect();
        let action = if trim_candidates.is_empty() {
            format!(
                "Reduce active Zepto cart by ₹{overrun:.2} to stay within your ₹{:.2} weekly grocery cap.",
                snapshot.weekly_grocery_cap
            )
        } else {
            format!(
                "Trim or defer {} from your active Zepto cart to cut this week's overrun of ₹{overrun:.2} against your ₹{:.2} weekly cap.",
                trim_candidates.join(" or "),
                snapshot.weekly_grocery_cap
            )
        };
        suggestions.push(SavingsSuggestion {
            title: "Bring active Zepto cart within weekly grocery cap".to_string(),
            category: "groceries".to_string(),
            estimated_monthly_savings: round2(overrun * 4.0),
            action,
        });
    } else if snapshot.active_cart_subtotal > 0.0 && !active_items.is_empty() {
        let mut sorted_items = active_items.to_vec();
        sorted_items.sort_by(|a, b| {
            b.line_total
                .partial_cmp(&a.line_total)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        if let Some(top_item) = sorted_items.first() {
            let weekly_trim = round2((top_item.line_total * 0.25).max(15.0));
            suggestions.push(SavingsSuggestion {
                title: "Optimize top recurring Zepto cart item".to_string(),
                category: "groceries".to_string(),
                estimated_monthly_savings: round2(weekly_trim * 4.0),
                action: format!(
                    "Compare value packs or alternative brands for '{}' (currently ₹{:.2} in your active cart) to save ~₹{weekly_trim:.2}/week.",
                    top_item.item_name, top_item.line_total
                ),
            });
        }
    }

    // 2. Past cart edits learning: brand swaps & removals
    let mut swap_savings_per_cycle = 0.0;
    let mut swap_examples: Vec<String> = Vec::new();
    let mut removed_items: HashSet<String> = HashSet::new();
    let mut removed_value_sum = 0.0;

    for log in modifications {
        match log.action.as_str() {
            "brand_swap" => {
                if let (Some(old_p), Some(new_p)) = (log.old_unit_price, log.new_unit_price) {
                    if old_p > new_p {
                        swap_savings_per_cycle += old_p - new_p;
                        if swap_examples.len() < 2 {
                            let old_b = log.old_brand.as_deref().unwrap_or("previous brand");
                            let new_b = log.new_brand.as_deref().unwrap_or("new brand");
                            swap_examples.push(format!(
                                "{old_b} → {new_b} (saves ₹{:.2}/unit)",
                                old_p - new_p
                            ));
                        }
                    }
                }
            }
            "remove" => {
                if let Some(ref name) = log.old_item_name {
                    if removed_items.insert(name.clone()) {
                        let unit_p = log.old_unit_price.unwrap_or(0.0);
                        let qty = log.old_qty.unwrap_or(1).max(1) as f64;
                        removed_value_sum += unit_p * qty;
                    }
                }
            }
            _ => {}
        }
    }

    if !removed_items.is_empty() {
        let paused_count = cadence_profiles.iter().filter(|p| !p.active).count();
        let names: Vec<String> = removed_items.iter().take(3).cloned().collect();
        let est = if removed_value_sum > 0.0 {
            round2(removed_value_sum)
        } else {
            100.0
        };
        suggestions.push(SavingsSuggestion {
            title: "Keep skipped items paused in recurring cadence".to_string(),
            category: "groceries".to_string(),
            estimated_monthly_savings: est,
            action: format!(
                "You previously removed {} from smart carts ({paused_count} SKU(s) auto-paused). Keep these cadences stretched or paused to avoid ₹{est:.2}/month in unused stock.",
                names.join(", ")
            ),
        });
    }

    if swap_savings_per_cycle > 0.0 {
        let monthly_swap = round2(swap_savings_per_cycle * 4.0);
        suggestions.push(SavingsSuggestion {
            title: "Lock in lower-cost brand swaps".to_string(),
            category: "groceries".to_string(),
            estimated_monthly_savings: monthly_swap,
            action: format!(
                "Your past brand swaps ({}) are saved in your SKU cadence profiles; keeping these defaults saves ~₹{monthly_swap:.2}/month.",
                swap_examples.join("; ")
            ),
        });
    }

    // 3. Monthly category budget overruns
    for cat in &snapshot.categories {
        if let Some(limit) = cat.monthly_limit {
            if limit > 0.0 && cat.spent_this_month > limit {
                let over = round2(cat.spent_this_month - limit);
                suggestions.push(SavingsSuggestion {
                    title: format!("Reign in '{}' monthly budget overrun", cat.category),
                    category: cat.category.clone(),
                    estimated_monthly_savings: over,
                    action: format!(
                        "You have spent ₹{:.2} on {} against a ₹{limit:.2} monthly limit. Cutting discretionary {} spend by ₹{over:.2} brings the category back on budget.",
                        cat.spent_this_month, cat.category, cat.category
                    ),
                });
            }
        }
    }

    // 4. Dining / food delivery shift to groceries
    if let Some(dining) = snapshot
        .categories
        .iter()
        .find(|c| c.category == "dining" && c.spent_this_month > 0.0)
    {
        let shift_savings = round2(dining.spent_this_month * 0.25);
        if shift_savings >= 25.0 {
            suggestions.push(SavingsSuggestion {
                title: "Shift 25% of dining/delivery orders to grocery staples".to_string(),
                category: "dining".to_string(),
                estimated_monthly_savings: shift_savings,
                action: format!(
                    "Your dining spend this month is ₹{:.2}. Redirecting a quarter of food-delivery orders into quick-prep Zepto staples can save ~₹{shift_savings:.2}/month.",
                    dining.spent_this_month
                ),
            });
        }
    }

    // 5. High top-merchant concentration
    if let Some(top_merchant) = snapshot.top_merchants_this_month.first() {
        if top_merchant.total_spent >= 500.0 && suggestions.len() < 4 {
            let trim = round2(top_merchant.total_spent * 0.10);
            suggestions.push(SavingsSuggestion {
                title: format!("Cap spend at {}", top_merchant.merchant),
                category: top_merchant.category.clone(),
                estimated_monthly_savings: trim,
                action: format!(
                    "{} is your top merchant this month (₹{:.2} across {} transaction(s)). A 10% reduction saves ₹{trim:.2}/month.",
                    top_merchant.merchant, top_merchant.total_spent, top_merchant.tx_count
                ),
            });
        }
    }

    suggestions.sort_by(|a, b| {
        b.estimated_monthly_savings
            .partial_cmp(&a.estimated_monthly_savings)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    suggestions.truncate(5);

    let total_potential_monthly_savings = round2(
        suggestions
            .iter()
            .map(|s| s.estimated_monthly_savings)
            .sum(),
    );

    let headline = if snapshot.weekly_budget_warning {
        format!(
            "Weekly grocery alert: projected ₹{:.2} exceeds ₹{:.2} cap; ~₹{:.2}/mo savings identified",
            snapshot.projected_week_grocery_spend,
            snapshot.weekly_grocery_cap,
            total_potential_monthly_savings
        )
    } else {
        format!(
            "Monthly spend ₹{:.2} of ₹{:.2} income; ~₹{:.2}/mo in concrete savings available",
            snapshot.spent_this_month, snapshot.monthly_income, total_potential_monthly_savings
        )
    };

    let answer = build_rule_based_answer(
        snapshot,
        active_items,
        &suggestions,
        total_potential_monthly_savings,
        question,
    );

    let insight_cards = build_proactive_insight_cards(
        snapshot,
        active_items,
        modifications,
        cadence_profiles,
        &suggestions,
    );

    GuidanceResponse {
        source: "rule_based_fallback".to_string(),
        model: None,
        question: question.map(str::to_string),
        headline,
        answer,
        total_potential_monthly_savings,
        suggestions,
        insight_cards,
        snapshot: snapshot.clone(),
    }
}

pub fn build_proactive_insight_cards(
    snapshot: &GuidanceContextSnapshot,
    active_items: &[SmartCartItem],
    modifications: &[CartModificationLog],
    cadence_profiles: &[SkuCadenceProfile],
    suggestions: &[SavingsSuggestion],
) -> Vec<ProactiveInsightCard> {
    // 1. Weekly Grocery Pacing
    let pacing_status = if snapshot.weekly_budget_warning {
        "warning"
    } else {
        "positive"
    };
    let pacing_summary = if snapshot.weekly_grocery_cap <= 0.0 {
        format!(
            "Spent ₹{:.0} this week + ₹{:.0} active cart.",
            snapshot.spent_this_week_groceries, snapshot.active_cart_subtotal
        )
    } else if snapshot.weekly_budget_warning {
        let over = round2(snapshot.projected_week_grocery_spend - snapshot.weekly_grocery_cap);
        format!(
            "Projected ₹{:.0} (₹{:.0} spent + ₹{:.0} cart) exceeds your ₹{:.0} weekly cap by ₹{:.0}.",
            snapshot.projected_week_grocery_spend,
            snapshot.spent_this_week_groceries,
            snapshot.active_cart_subtotal,
            snapshot.weekly_grocery_cap,
            over
        )
    } else {
        let headroom = round2(snapshot.weekly_grocery_cap - snapshot.projected_week_grocery_spend);
        format!(
            "₹{:.0} headroom left against your ₹{:.0} weekly cap (₹{:.0} spent + ₹{:.0} cart).",
            headroom,
            snapshot.weekly_grocery_cap,
            snapshot.spent_this_week_groceries,
            snapshot.active_cart_subtotal
        )
    };
    let weekly_card = ProactiveInsightCard {
        key: "weekly_grocery_pacing".to_string(),
        title: "Weekly Grocery Pacing".to_string(),
        metric: format!(
            "₹{:.0} / ₹{:.0}",
            snapshot.projected_week_grocery_spend, snapshot.weekly_grocery_cap
        ),
        status: pacing_status.to_string(),
        summary: pacing_summary,
    };

    // 2. Repeat SKU Savings
    let grocery_savings: f64 = suggestions
        .iter()
        .filter(|s| s.category == "groceries")
        .map(|s| s.estimated_monthly_savings)
        .sum();
    let active_cadence_count = cadence_profiles.iter().filter(|p| p.active).count();
    let zepto_order_count = snapshot.zepto_past_orders.len();
    let swap_or_edit_count = modifications.len();
    let repeat_savings = if grocery_savings > 0.0 {
        round2(grocery_savings)
    } else if !active_items.is_empty() {
        round2(active_items.iter().map(|i| i.line_total).sum::<f64>() * 0.12 * 4.0)
    } else {
        0.0
    };
    let top_skus: Vec<String> = cadence_profiles
        .iter()
        .filter(|p| p.active)
        .take(2)
        .map(|p| p.item_name.clone())
        .collect();
    let repeat_summary = if top_skus.is_empty() && zepto_order_count == 0 {
        "Auto-build your Zepto cart or tweak brand swaps to unlock repeat SKU savings.".to_string()
    } else {
        format!(
            "{active_cadence_count} active SKU(s) ({}), {zepto_order_count} past Zepto order(s), and {swap_or_edit_count} edit(s) tracked.",
            if top_skus.is_empty() {
                "restock list".to_string()
            } else {
                top_skus.join(", ")
            }
        )
    };
    let repeat_card = ProactiveInsightCard {
        key: "repeat_sku_savings".to_string(),
        title: "Repeat SKU Savings".to_string(),
        metric: format!("+₹{repeat_savings:.0} / mo"),
        status: if repeat_savings > 0.0 { "positive" } else { "ok" }.to_string(),
        summary: repeat_summary,
    };

    // 3. Category Burn Alerts
    let mut alerts: Vec<String> = Vec::new();
    for cat in &snapshot.categories {
        if let Some(limit) = cat.monthly_limit {
            if limit > 0.0 && cat.spent_this_month >= limit * 0.85 {
                let pct = ((cat.spent_this_month / limit) * 100.0).round();
                alerts.push(format!(
                    "{} ({pct:.0}% of ₹{limit:.0})",
                    cat.category
                ));
            }
        }
    }
    let (burn_metric, burn_status, burn_summary) = if !alerts.is_empty() {
        (
            format!(
                "{} Alert{}",
                alerts.len(),
                if alerts.len() == 1 { "" } else { "s" }
            ),
            "warning".to_string(),
            format!("Near or over monthly limit: {}.", alerts.into_iter().take(3).collect::<Vec<_>>().join(", ")),
        )
    } else if let Some(top_cat) = snapshot.categories.iter().find(|c| c.spent_this_month > 0.0) {
        (
            format!("Top: ₹{:.0}", top_cat.spent_this_month),
            "ok".to_string(),
            format!(
                "No category caps breached. Highest monthly spend is {} (₹{:.0}).",
                top_cat.category, top_cat.spent_this_month
            ),
        )
    } else {
        (
            "0 Alerts".to_string(),
            "ok".to_string(),
            "All spending categories are within monthly targets.".to_string(),
        )
    };
    let burn_card = ProactiveInsightCard {
        key: "category_burn_alerts".to_string(),
        title: "Category Burn Alerts".to_string(),
        metric: burn_metric,
        status: burn_status,
        summary: burn_summary,
    };

    // 4. Projected Monthly Surplus
    let day_of_month = Utc::now().day().max(1) as f64;
    let projected_month_spend = if snapshot.spent_this_month > 0.0 {
        round2((snapshot.spent_this_month / day_of_month * 30.0).max(snapshot.spent_this_month))
    } else {
        0.0
    };
    let projected_surplus = round2(snapshot.monthly_income - projected_month_spend);
    let surplus_status = if projected_surplus >= 0.0 {
        "positive"
    } else {
        "warning"
    };
    let surplus_metric = if projected_surplus >= 0.0 {
        format!("₹{projected_surplus:.0}")
    } else {
        format!("-₹{:.0}", projected_surplus.abs())
    };
    let surplus_summary = format!(
        "₹{:.0} income minus ₹{:.0} spent so far (₹{:.0} remaining; pacing ~₹{projected_month_spend:.0}/mo).",
        snapshot.monthly_income,
        snapshot.spent_this_month,
        snapshot.remaining_monthly_income
    );
    let surplus_card = ProactiveInsightCard {
        key: "projected_monthly_surplus".to_string(),
        title: "Projected Monthly Surplus".to_string(),
        metric: surplus_metric,
        status: surplus_status.to_string(),
        summary: surplus_summary,
    };

    vec![weekly_card, repeat_card, burn_card, surplus_card]
}

fn build_rule_based_answer(
    snapshot: &GuidanceContextSnapshot,
    active_items: &[SmartCartItem],
    suggestions: &[SavingsSuggestion],
    total_savings: f64,
    question: Option<&str>,
) -> String {
    let mut parts: Vec<String> = Vec::new();

    if let Some(q) = question {
        let q_low = q.to_ascii_lowercase();
        if q_low.contains("cart") || q_low.contains("zepto") || q_low.contains("week") {
            if snapshot.active_cart_item_count > 0 {
                parts.push(format!(
                    "Your active Zepto cart has {} item(s) totaling ₹{:.2}. Combined with ₹{:.2} already spent on groceries this week, projected weekly grocery spend is ₹{:.2} against your ₹{:.2} weekly cap{}.",
                    snapshot.active_cart_item_count,
                    snapshot.active_cart_subtotal,
                    snapshot.spent_this_week_groceries,
                    snapshot.projected_week_grocery_spend,
                    snapshot.weekly_grocery_cap,
                    if snapshot.weekly_budget_warning {
                        " (OVER CAP)"
                    } else {
                        " (within cap)"
                    }
                ));
            } else {
                parts.push(format!(
                    "You have ₹{:.2} spent on groceries this week against a ₹{:.2} weekly cap, and no active draft Zepto cart items.",
                    snapshot.spent_this_week_groceries, snapshot.weekly_grocery_cap
                ));
            }
        } else if q_low.contains("edit")
            || q_low.contains("swap")
            || q_low.contains("remov")
            || q_low.contains("history")
        {
            parts.push(format!(
                "You have {} recorded smart-cart edit(s) ({} removal(s), {} brand swap(s), {} quantity change(s)), which are applied to your recurring SKU cadence profiles.",
                snapshot.past_cart_edit_count,
                snapshot.past_cart_removals,
                snapshot.past_cart_brand_swaps,
                snapshot.past_cart_qty_changes
            ));
        }
    }

    parts.push(format!(
        "This month you have spent ₹{:.2} out of ₹{:.2} monthly income (remaining: ₹{:.2}).",
        snapshot.spent_this_month, snapshot.monthly_income, snapshot.remaining_monthly_income
    ));

    if snapshot.active_cart_item_count > 0 && question.is_none() {
        let top_names: Vec<String> = active_items
            .iter()
            .take(3)
            .map(|i| format!("{} (₹{:.2})", i.item_name, i.line_total))
            .collect();
        parts.push(format!(
            "Active Zepto cart ({} items, ₹{:.2}, projected weekly grocery spend ₹{:.2} vs ₹{:.2} cap): {}.",
            snapshot.active_cart_item_count,
            snapshot.active_cart_subtotal,
            snapshot.projected_week_grocery_spend,
            snapshot.weekly_grocery_cap,
            top_names.join(", ")
        ));
    }

    if !suggestions.is_empty() {
        let bullets: Vec<String> = suggestions
            .iter()
            .enumerate()
            .map(|(idx, s)| {
                format!(
                    "{}. {} (~₹{:.2}/mo): {}",
                    idx + 1,
                    s.title,
                    s.estimated_monthly_savings,
                    s.action
                )
            })
            .collect();
        parts.push(format!(
            "Top concrete savings (~₹{total_savings:.2}/month total):\n{}",
            bullets.join("\n")
        ));
    }

    parts.join("\n\n")
}

pub async fn generate_guidance(
    llm_base_url: &str,
    preferred_model: Option<&str>,
    transport: &dyn LlmHttpTransport,
    snapshot: &GuidanceContextSnapshot,
    active_items: &[SmartCartItem],
    modifications: &[CartModificationLog],
    cadence_profiles: &[SkuCadenceProfile],
    question: Option<&str>,
) -> GuidanceResponse {
    generate_guidance_internal(
        llm_base_url,
        preferred_model,
        transport,
        snapshot,
        active_items,
        modifications,
        cadence_profiles,
        question,
        false,
    )
    .await
}

/// Calls Ollama's `/api/generate` endpoint (with automatic `/api/tags` model detection and
/// rule-based offline fallback) using SQLite expenses, monthly income, weekly grocery cap,
/// active Zepto cart, and real Zepto order history.
pub async fn generate_money_guidance(
    llm_base_url: &str,
    preferred_model: Option<&str>,
    transport: &dyn LlmHttpTransport,
    snapshot: &GuidanceContextSnapshot,
    active_items: &[SmartCartItem],
    modifications: &[CartModificationLog],
    cadence_profiles: &[SkuCadenceProfile],
    question: Option<&str>,
) -> GuidanceResponse {
    generate_guidance_internal(
        llm_base_url,
        preferred_model,
        transport,
        snapshot,
        active_items,
        modifications,
        cadence_profiles,
        question,
        true,
    )
    .await
}

async fn detect_ollama_model(
    tags_url: &str,
    preferred_model: Option<&str>,
    transport: &dyn LlmHttpTransport,
) -> Option<String> {
    match transport.get_json(tags_url).await {
        Ok((status, body)) if (200..300).contains(&status) => {
            if let Ok(tags_val) = serde_json::from_str::<Value>(&body) {
                if let Some(pref) = preferred_model.map(str::trim).filter(|s| !s.is_empty()) {
                    let exists = tags_val
                        .get("models")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter().any(|m| {
                                m.get("name").and_then(Value::as_str) == Some(pref)
                                    || m.get("model").and_then(Value::as_str) == Some(pref)
                            })
                        })
                        .unwrap_or(false);
                    if exists {
                        return Some(pref.to_string());
                    }
                }
                return pick_ollama_model(&tags_val);
            }
            None
        }
        Ok((status, _)) => {
            tracing::debug!(status, url = %tags_url, "Ollama /api/tags returned non-success; using rule-based fallback");
            None
        }
        Err(err) => {
            tracing::debug!(error = %err, url = %tags_url, "Ollama unreachable; using rule-based fallback");
            None
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn generate_guidance_internal(
    llm_base_url: &str,
    preferred_model: Option<&str>,
    transport: &dyn LlmHttpTransport,
    snapshot: &GuidanceContextSnapshot,
    active_items: &[SmartCartItem],
    modifications: &[CartModificationLog],
    cadence_profiles: &[SkuCadenceProfile],
    question: Option<&str>,
    use_generate_api: bool,
) -> GuidanceResponse {
    let mut fallback = generate_rule_based_guidance(
        snapshot,
        active_items,
        modifications,
        cadence_profiles,
        question,
    );

    if !snapshot.zepto_past_orders.is_empty()
        && !fallback
            .suggestions
            .iter()
            .any(|s| s.title.to_ascii_lowercase().contains("zepto order"))
    {
        let order_count = snapshot.zepto_past_orders.len();
        let total_hist: f64 = snapshot
            .zepto_past_orders
            .iter()
            .filter_map(|o| o.total_amount)
            .sum();
        if total_hist > 0.0 {
            let avg = round2(total_hist / order_count as f64);
            let est_saving = round2((total_hist * 0.08).clamp(75.0, 600.0));
            fallback.suggestions.push(SavingsSuggestion {
                title: "Consolidate recurring Zepto orders".to_string(),
                category: "groceries".to_string(),
                estimated_monthly_savings: est_saving,
                action: format!(
                    "Across {order_count} recent Zepto orders (avg ₹{avg:.2}/order), batching staples weekly cuts delivery/handling fees and keeps groceries within your ₹{:.2} weekly cap.",
                    snapshot.weekly_grocery_cap
                ),
            });
            fallback.total_potential_monthly_savings = round2(
                fallback
                    .suggestions
                    .iter()
                    .map(|s| s.estimated_monthly_savings)
                    .sum(),
            );
        }
    }

    let trimmed_url = llm_base_url.trim();
    if trimmed_url.is_empty()
        || trimmed_url.eq_ignore_ascii_case("disabled")
        || trimmed_url.eq_ignore_ascii_case("offline")
    {
        return fallback;
    }

    let (tags_url, chat_url) = derive_ollama_urls(trimmed_url);
    let generate_url = derive_ollama_generate_url(trimmed_url);

    let Some(model_name) = detect_ollama_model(&tags_url, preferred_model, transport).await else {
        return fallback;
    };

    // Build grounded prompt with real financial context & Zepto history
    let cart_items_brief: Vec<Value> = active_items
        .iter()
        .map(|i| {
            json!({
                "item_name": i.item_name,
                "brand": i.brand,
                "quantity": i.quantity,
                "unit_price": i.unit_price,
                "line_total": i.line_total
            })
        })
        .collect();

    let recent_edits_brief: Vec<Value> = modifications
        .iter()
        .take(15)
        .map(|m| {
            json!({
                "action": m.action,
                "old_item_name": m.old_item_name,
                "new_item_name": m.new_item_name,
                "old_brand": m.old_brand,
                "new_brand": m.new_brand,
                "old_qty": m.old_qty,
                "new_qty": m.new_qty,
                "old_unit_price": m.old_unit_price,
                "new_unit_price": m.new_unit_price
            })
        })
        .collect();

    let context_json = json!({
        "snapshot": snapshot,
        "proactive_insight_cards": fallback.insight_cards,
        "active_zepto_cart_items": cart_items_brief,
        "recent_cart_edits": recent_edits_brief,
        "zepto_past_orders": snapshot.zepto_past_orders,
        "baseline_savings_analysis": fallback.suggestions
    });

    let user_task = match question {
        Some(q) => format!(
            "User question: {q}\n\nFinancial context (INR):\n{}",
            serde_json::to_string_pretty(&context_json).unwrap_or_default()
        ),
        None => format!(
            "Provide a concise monthly and weekly grocery savings summary based on this financial context (INR):\n{}",
            serde_json::to_string_pretty(&context_json).unwrap_or_default()
        ),
    };

    let system_prompt = "You are a practical personal grocery and household budget advisor. \
Using ONLY the provided INR figures, active Zepto cart items, Zepto order history, and past cart edits, suggest concrete savings. \
Respond with valid JSON matching: \
{\"headline\":\"...\",\"answer\":\"...\",\"suggestions\":[{\"title\":\"...\",\"category\":\"...\",\"estimated_monthly_savings\":0.0,\"action\":\"...\"}]}.";

    let target_url = if use_generate_api {
        &generate_url
    } else {
        &chat_url
    };
    let payload = if use_generate_api {
        json!({
            "model": model_name,
            "prompt": format!("{system_prompt}\n\n{user_task}"),
            "format": "json",
            "stream": false,
            "options": { "temperature": 0.2 }
        })
    } else {
        json!({
            "model": model_name,
            "messages": [
                { "role": "system", "content": system_prompt },
                { "role": "user", "content": user_task }
            ],
            "temperature": 0.2,
            "stream": false
        })
    };

    match transport.post_json(target_url, &payload).await {
        Ok((status, body)) if (200..300).contains(&status) => {
            if let Ok(resp_json) = serde_json::from_str::<Value>(&body) {
                let raw_content = resp_json
                    .get("response")
                    .or_else(|| resp_json.pointer("/choices/0/message/content"))
                    .or_else(|| resp_json.pointer("/message/content"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");

                if !raw_content.is_empty() {
                    return merge_llm_output(raw_content, model_name, fallback);
                }
            }
        }
        Ok((status, _)) => {
            tracing::debug!(status, url = %target_url, "Ollama returned non-success; using rule-based fallback");
        }
        Err(err) => {
            tracing::debug!(error = %err, url = %target_url, "Ollama failed; using rule-based fallback");
        }
    }

    fallback
}

fn strip_markdown_json_fence(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("```json") {
        if let Some(inner) = rest.strip_suffix("```") {
            return inner.trim();
        }
    } else if let Some(rest) = trimmed.strip_prefix("```") {
        if let Some(inner) = rest.strip_suffix("```") {
            return inner.trim();
        }
    }
    trimmed
}

fn merge_llm_output(
    raw_content: &str,
    model_name: String,
    mut base: GuidanceResponse,
) -> GuidanceResponse {
    base.source = "ollama".to_string();
    base.model = Some(model_name);

    let candidate_json = strip_markdown_json_fence(raw_content);
    if let Ok(parsed) = serde_json::from_str::<Value>(candidate_json) {
        if let Some(h) = parsed
            .get("headline")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            base.headline = h.to_string();
        }
        if let Some(a) = parsed
            .get("answer")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            base.answer = a.to_string();
        }
        if let Some(arr) = parsed.get("suggestions").and_then(Value::as_array) {
            let parsed_suggestions: Vec<SavingsSuggestion> = arr
                .iter()
                .filter_map(|item| serde_json::from_value::<SavingsSuggestion>(item.clone()).ok())
                .filter(|s| {
                    !s.title.trim().is_empty()
                        && !s.action.trim().is_empty()
                        && s.estimated_monthly_savings.is_finite()
                        && s.estimated_monthly_savings >= 0.0
                })
                .collect();
            if !parsed_suggestions.is_empty() {
                base.total_potential_monthly_savings = round2(
                    parsed_suggestions
                        .iter()
                        .map(|s| s.estimated_monthly_savings)
                        .sum(),
                );
                base.suggestions = parsed_suggestions;
            }
        }
    } else {
        // Model answered in freeform text rather than JSON; preserve quantitative fallback suggestions
        base.answer = raw_content.to_string();
    }

    base
}
