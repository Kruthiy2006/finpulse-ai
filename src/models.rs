use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;

#[derive(Debug, Clone, FromRow)]
pub struct UserRow {
    pub id: String,
    pub email: String,
    pub password_hash: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct UserPublic {
    pub id: String,
    pub email: String,
    pub created_at: DateTime<Utc>,
}

pub const DEFAULT_ZEPTO_DEVICE_ID: &str = "5316414682344553";

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct Profile {
    pub user_id: String,
    pub name: String,
    pub email: String,
    pub city: String,
    pub monthly_income: f64,
    pub weekly_grocery_cap: f64,
    pub zepto_device_id: String,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
pub struct RegisterRequest {
    pub email: String,
    pub password: String,
    pub name: Option<String>,
    pub city: Option<String>,
    pub monthly_income: Option<f64>,
    pub weekly_grocery_cap: Option<f64>,
    pub zepto_device_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct LoginRequest {
    pub email: String,
    pub password: String,
}

#[derive(Debug, Deserialize)]
pub struct UpdateProfileRequest {
    pub name: Option<String>,
    pub email: Option<String>,
    pub city: Option<String>,
    pub monthly_income: Option<f64>,
    pub weekly_grocery_cap: Option<f64>,
    pub zepto_device_id: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct AuthResponse {
    pub user: UserPublic,
    pub profile: Profile,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_token: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct LogoutResponse {
    pub status: &'static str,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct Transaction {
    pub id: String,
    pub user_id: String,
    pub occurred_at: DateTime<Utc>,
    pub merchant: String,
    pub description: String,
    pub category: String,
    pub amount: f64,
    pub currency: String,
    pub source: String,
    pub external_ref: Option<String>,
    #[serde(skip_serializing)]
    pub dedup_hash: Option<String>,
    #[serde(default)]
    pub excluded_from_spend: bool,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
pub struct PatchExpenseRequest {
    pub excluded_from_spend: Option<bool>,
}

#[derive(Debug, Serialize)]
pub struct CleanDuplicatesResponse {
    pub deleted_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct RecurringBillItem {
    pub merchant: String,
    pub category: String,
    pub typical_amount: f64,
    pub monthly_commitment: f64,
    pub occurrences: usize,
    pub distinct_months: usize,
    pub cadence_days: i64,
    pub last_charged_at: DateTime<Utc>,
    pub next_expected_at: DateTime<Utc>,
    pub confidence: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct RecurringBillsResponse {
    pub total_monthly_commitments: f64,
    pub bill_count: usize,
    pub bills: Vec<RecurringBillItem>,
}

#[derive(Debug, Deserialize)]
pub struct CreateExpenseRequest {
    pub merchant: String,
    pub amount: f64,
    pub category: Option<String>,
    pub description: Option<String>,
    pub occurred_at: Option<String>,
    pub currency: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
pub struct ExpenseFilterQuery {
    pub category: Option<String>,
    pub month: Option<String>,
    pub search: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct DeleteExpenseQuery {
    pub id: String,
}

#[derive(Debug, Serialize)]
pub struct ExpenseListResponse {
    pub expenses: Vec<Transaction>,
    pub count: usize,
    pub total_amount: f64,
}

#[derive(Debug, Deserialize)]
pub struct ImportCsvJsonRequest {
    pub csv: String,
    pub currency: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ImportCsvResponse {
    pub imported_count: usize,
    pub duplicate_count: usize,
    pub skipped_count: usize,
    pub expenses: Vec<Transaction>,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct BudgetAllocationRow {
    pub id: String,
    pub user_id: String,
    pub category: String,
    pub monthly_limit: f64,
    pub weekly_limit: Option<f64>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BudgetAllocationView {
    pub id: String,
    pub user_id: String,
    pub category: String,
    pub monthly_limit: f64,
    pub weekly_limit: Option<f64>,
    pub spent_this_month: f64,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
pub struct BudgetResponse {
    pub monthly_income: f64,
    pub weekly_grocery_cap: f64,
    pub total_allocated: f64,
    pub allocations: Vec<BudgetAllocationView>,
}

#[derive(Debug, Clone, Serialize)]
pub struct OverviewMetricsResponse {
    pub monthly_income: f64,
    pub fixed_bills: f64,
    pub savings_target: f64,
    pub month_to_date_spend: f64,
    pub remaining_monthly_income: f64,
    pub remaining_days_in_month: i64,
    pub safe_to_spend_today: f64,
    pub income_spend_pct: f64,
    pub weekly_grocery_cap: f64,
    pub weekly_csv_grocery_spend: f64,
    pub weekly_zepto_grocery_spend: f64,
    pub active_cart_subtotal: f64,
    pub active_cart_status: Option<String>,
    pub weekly_grocery_total: f64,
    pub weekly_grocery_pct: f64,
    pub top_categories: Vec<CategorySpendSummary>,
}

#[derive(Debug, Deserialize)]
pub struct BudgetAllocationInput {
    pub category: String,
    pub monthly_limit: f64,
    pub weekly_limit: Option<f64>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateBudgetRequest {
    pub allocations: Vec<BudgetAllocationInput>,
}

#[derive(Debug, Default, Deserialize)]
pub struct UpdateProfileBudgetRequest {
    pub name: Option<String>,
    pub city: Option<String>,
    pub email: Option<String>,
    pub monthly_income: Option<f64>,
    pub weekly_grocery_cap: Option<f64>,
    pub fixed_bills: Option<f64>,
    pub monthly_savings_goal: Option<f64>,
    pub zepto_device_id: Option<String>,
    pub allocations: Option<Vec<BudgetAllocationInput>>,
}

#[derive(Debug, Serialize)]
pub struct ProfileBudgetResponse {
    pub profile: Profile,
    pub budget: BudgetResponse,
    pub fixed_bills: f64,
    pub monthly_savings_goal: f64,
    pub overview: OverviewMetricsResponse,
}

#[derive(Debug, FromRow)]
pub struct CategorySpendRow {
    pub category: String,
    pub total_spent: f64,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct SkuCadenceProfile {
    pub id: String,
    pub user_id: String,
    pub sku_key: String,
    pub item_name: String,
    pub brand: String,
    pub category: String,
    pub unit: String,
    pub preferred_qty: i64,
    pub cadence_days: i64,
    pub last_purchased_at: Option<DateTime<Utc>>,
    pub next_due_at: Option<DateTime<Utc>>,
    pub estimated_unit_price: f64,
    pub zepto_sku_id: Option<String>,
    pub confidence: f64,
    pub active: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct SmartCartOrder {
    pub id: String,
    pub user_id: String,
    pub status: String,
    pub source: String,
    pub currency: String,
    pub subtotal: f64,
    pub weekly_grocery_cap: f64,
    pub spent_this_week: f64,
    pub projected_week_spend: f64,
    pub budget_warning: bool,
    pub warning_message: Option<String>,
    pub transaction_id: Option<String>,
    pub approved_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct SmartCartItem {
    pub id: String,
    pub cart_id: String,
    pub user_id: String,
    pub sku_profile_id: Option<String>,
    pub sku_key: String,
    pub zepto_sku_id: Option<String>,
    pub item_name: String,
    pub brand: String,
    pub category: String,
    pub unit: String,
    pub quantity: i64,
    pub unit_price: f64,
    pub line_total: f64,
    pub is_removed: bool,
    pub source: String,
    pub reason: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct CartModificationLog {
    pub id: String,
    pub user_id: String,
    pub cart_id: String,
    pub cart_item_id: String,
    pub sku_profile_id: Option<String>,
    pub action: String,
    pub old_qty: Option<i64>,
    pub new_qty: Option<i64>,
    pub old_brand: Option<String>,
    pub new_brand: Option<String>,
    pub old_item_name: Option<String>,
    pub new_item_name: Option<String>,
    pub old_unit_price: Option<f64>,
    pub new_unit_price: Option<f64>,
    pub note: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
pub struct SeedSkuInput {
    pub sku_key: String,
    pub item_name: Option<String>,
    pub brand: Option<String>,
    pub category: Option<String>,
    pub unit: Option<String>,
    pub preferred_qty: Option<i64>,
    pub cadence_days: Option<i64>,
    pub estimated_unit_price: Option<f64>,
}

#[derive(Debug, Deserialize, Default)]
pub struct AutoBuildCartRequest {
    pub force_rebuild: Option<bool>,
    pub include_upcoming_days: Option<i64>,
    pub seed_skus: Option<Vec<SeedSkuInput>>,
}

#[derive(Debug, Deserialize, Default)]
pub struct GetSmartCartQuery {
    pub cart_id: Option<String>,
    pub include_removed: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
pub struct PatchSmartCartItemRequest {
    pub quantity: Option<i64>,
    pub remove: Option<bool>,
    pub is_removed: Option<bool>,
    pub brand: Option<String>,
    pub item_name: Option<String>,
    pub unit_price: Option<f64>,
    pub zepto_sku_id: Option<String>,
    pub unit: Option<String>,
    pub cadence_days: Option<i64>,
    pub note: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
pub struct ApproveSmartCartRequest {
    pub cart_id: Option<String>,
    pub merchant: Option<String>,
    pub occurred_at: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct SmartCartView {
    pub id: String,
    pub user_id: String,
    pub status: String,
    pub source: String,
    pub catalog_source: String,
    pub currency: String,
    pub subtotal: f64,
    pub weekly_grocery_cap: f64,
    pub spent_this_week: f64,
    pub projected_week_spend: f64,
    pub budget_warning: bool,
    pub warning_message: Option<String>,
    pub transaction_id: Option<String>,
    pub approved_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub items: Vec<SmartCartItem>,
    pub cadence_profiles: Vec<SkuCadenceProfile>,
    pub recent_modifications: Vec<CartModificationLog>,
}

#[derive(Debug, Default, Deserialize)]
pub struct PatchCadenceProfileRequest {
    pub preferred_qty: Option<i64>,
    pub cadence_days: Option<i64>,
    pub brand: Option<String>,
    pub estimated_unit_price: Option<f64>,
    pub active: Option<bool>,
    pub note: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct PatchCadenceProfileResponse {
    pub profile: SkuCadenceProfile,
    pub cart: Option<SmartCartView>,
}

#[derive(Debug, Serialize)]
pub struct DeleteCadenceProfileResponse {
    pub deleted_id: String,
    pub cart: Option<SmartCartView>,
}

#[derive(Debug, Serialize)]
pub struct PatchSmartCartItemResponse {
    pub item: SmartCartItem,
    pub cart: SmartCartView,
}

#[derive(Debug, Serialize)]
pub struct ApproveSmartCartResponse {
    pub cart: SmartCartView,
    pub transaction: Transaction,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct MerchantSpendRow {
    pub merchant: String,
    pub category: String,
    pub total_spent: f64,
    pub tx_count: i64,
}

#[derive(Debug, Deserialize)]
pub struct GuidanceAskRequest {
    pub question: String,
    pub cart_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavingsSuggestion {
    pub title: String,
    pub category: String,
    pub estimated_monthly_savings: f64,
    pub action: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct CategorySpendSummary {
    pub category: String,
    pub spent_this_month: f64,
    pub monthly_limit: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GuidanceContextSnapshot {
    pub monthly_income: f64,
    pub spent_this_month: f64,
    pub remaining_monthly_income: f64,
    pub weekly_grocery_cap: f64,
    pub spent_this_week_groceries: f64,
    pub active_cart_id: Option<String>,
    pub active_cart_status: Option<String>,
    pub active_cart_subtotal: f64,
    pub active_cart_item_count: usize,
    pub projected_week_grocery_spend: f64,
    pub weekly_budget_warning: bool,
    pub categories: Vec<CategorySpendSummary>,
    pub top_merchants_this_month: Vec<MerchantSpendRow>,
    pub past_cart_edit_count: usize,
    pub past_cart_removals: usize,
    pub past_cart_brand_swaps: usize,
    pub past_cart_qty_changes: usize,
    #[serde(default)]
    pub zepto_past_orders: Vec<ZeptoPastOrderSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProactiveInsightCard {
    pub key: String,
    pub title: String,
    pub metric: String,
    pub status: String,
    pub summary: String,
}

#[derive(Debug, Serialize)]
pub struct GuidanceResponse {
    pub source: String,
    pub model: Option<String>,
    pub question: Option<String>,
    pub headline: String,
    pub answer: String,
    pub total_potential_monthly_savings: f64,
    pub suggestions: Vec<SavingsSuggestion>,
    #[serde(default)]
    pub insight_cards: Vec<ProactiveInsightCard>,
    pub snapshot: GuidanceContextSnapshot,
}

#[derive(Debug, Deserialize)]
pub struct AddSmartCartItemRequest {
    pub item_name: String,
    pub sku_key: Option<String>,
    pub brand: Option<String>,
    pub category: Option<String>,
    pub unit: Option<String>,
    pub quantity: Option<i64>,
    pub unit_price: Option<f64>,
    pub cadence_days: Option<i64>,
    pub zepto_sku_id: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct AddSmartCartItemResponse {
    pub item: SmartCartItem,
    pub cart: SmartCartView,
}

#[derive(Debug, Clone, FromRow)]
pub struct ZeptoOAuthStateRow {
    pub state: String,
    pub user_id: String,
    pub code_verifier: String,
    pub redirect_uri: String,
    pub token_endpoint: String,
    pub client_id: String,
    pub expires_at: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, FromRow)]
pub struct ZeptoOAuthTokenRow {
    pub user_id: String,
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub token_type: String,
    pub scope: Option<String>,
    pub expires_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
pub struct ZeptoAuthUrlResponse {
    pub auth_url: String,
    pub state: String,
    pub connected: bool,
    pub redirect_uri: String,
    pub oauth_ready: bool,
    pub sandbox_mode: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub oauth_error: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ZeptoCallbackQuery {
    pub code: Option<String>,
    pub state: String,
    pub error: Option<String>,
    pub error_description: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
pub struct SyncZeptoRequest {
    pub cart_id: Option<String>,
    #[serde(default)]
    pub allow_fallback: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ZeptoHandoffLink {
    pub item_id: String,
    pub item_name: String,
    pub brand: String,
    pub quantity: i64,
    pub search_url: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SyncedCartItemDetail {
    pub item_id: String,
    pub item_name: String,
    pub brand: String,
    pub quantity: i64,
    pub zepto_product_id: String,
    pub zepto_variant_id: Option<String>,
    pub matched_name: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct FailedCartItemDetail {
    pub item_id: String,
    pub item_name: String,
    pub brand: String,
    pub quantity: i64,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct LiveZeptoCartItem {
    pub zepto_product_id: Option<String>,
    pub zepto_variant_id: Option<String>,
    pub name: String,
    pub brand: String,
    pub unit: String,
    pub quantity: i64,
    pub unit_price: f64,
    pub line_total: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct LiveZeptoCartFee {
    pub label: String,
    pub amount: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct LiveZeptoCart {
    pub cart_id: Option<String>,
    pub item_count: usize,
    pub items: Vec<LiveZeptoCartItem>,
    pub subtotal: Option<f64>,
    pub fees: Vec<LiveZeptoCartFee>,
    pub total_fees: f64,
    pub grand_total: Option<f64>,
    pub raw: serde_json::Value,
}

#[derive(Debug, Clone, Serialize)]
pub struct ZeptoPaymentMethodInfo {
    pub id: Option<String>,
    pub name: String,
    pub payment_type: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
pub struct ZeptoCheckoutLinkRequest {
    #[serde(default)]
    pub confirm_order: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ZeptoOrderPreview {
    pub item_count: Option<usize>,
    pub subtotal: Option<f64>,
    pub total_fees: Option<f64>,
    pub discount: Option<f64>,
    pub grand_total: Option<f64>,
    pub payment_method: Option<String>,
    pub delivery_address: Option<String>,
    pub message: Option<String>,
    pub fees: Vec<LiveZeptoCartFee>,
    pub items: Vec<LiveZeptoCartItem>,
    pub raw: serde_json::Value,
}

#[derive(Debug, Serialize)]
pub struct ZeptoCheckoutLinkResponse {
    pub confirm_order: bool,
    pub payment_url: Option<String>,
    pub upi_intent_url: Option<String>,
    pub web_payment_url: Option<String>,
    pub order_id: Option<String>,
    pub payment_methods: Vec<ZeptoPaymentMethodInfo>,
    pub selected_payment_method: Option<String>,
    pub bound_address_id: Option<String>,
    pub bound_store_id: Option<String>,
    pub available_tools: Vec<String>,
    pub mcp_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sync_mode: Option<String>,
    pub live_zepto_cart: Option<LiveZeptoCart>,
    pub preview_summary: Option<ZeptoOrderPreview>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ZeptoSavedAddressSummary {
    pub address_id: Option<String>,
    pub label: Option<String>,
    pub formatted_address: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ZeptoPastOrderSummary {
    pub order_id: String,
    pub status: Option<String>,
    pub ordered_at: Option<String>,
    pub total_amount: Option<f64>,
    pub item_count: Option<usize>,
    pub summary: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ZeptoAccountProofResponse {
    pub connected: bool,
    pub sandbox_mode: bool,
    pub city: Option<String>,
    pub user_name: Option<String>,
    pub phone: Option<String>,
    pub email: Option<String>,
    pub saved_addresses: Vec<ZeptoSavedAddressSummary>,
    pub recent_orders: Vec<ZeptoPastOrderSummary>,
    pub available_tools: Vec<String>,
    pub mcp_error: Option<String>,
    pub raw_user_details: Option<serde_json::Value>,
    pub raw_addresses: Option<serde_json::Value>,
    pub raw_order_history: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize, Default)]
pub struct ZeptoOrderStatusQuery {
    pub order_id: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ZeptoOrderStatusResponse {
    pub order_id: Option<String>,
    pub payment_status: Option<String>,
    pub order_status: Option<String>,
    pub fulfillment_stage: String,
    pub eta: Option<String>,
    pub rider_info: Option<String>,
    pub total_paid: Option<f64>,
    pub items: Vec<LiveZeptoCartItem>,
    pub fees: Vec<LiveZeptoCartFee>,
    pub tracking_url: String,
    pub tracking_note: String,
    pub available_tools: Vec<String>,
    pub mcp_error: Option<String>,
    pub raw_payment_status: Option<serde_json::Value>,
    pub raw_order_detail: Option<serde_json::Value>,
}

#[derive(Debug, Serialize)]
pub struct SyncZeptoResponse {
    pub synced: bool,
    pub sync_mode: String,
    pub pushed_items: usize,
    pub verified_cart_count: Option<usize>,
    pub verified_cart_subtotal: Option<f64>,
    pub available_tools: Vec<String>,
    pub mcp_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback_reason: Option<String>,
    pub synced_items: Vec<SyncedCartItemDetail>,
    pub failed_items: Vec<FailedCartItemDetail>,
    pub checkout_url: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub handoff_links: Vec<ZeptoHandoffLink>,
    pub live_zepto_cart: Option<LiveZeptoCart>,
    pub cart: SmartCartView,
    pub transaction: Option<Transaction>,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct AuditLogEntry {
    pub id: String,
    pub trace_id: String,
    pub user_id: String,
    pub action: String,
    pub details: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize, Default)]
pub struct AuditTrailQuery {
    pub limit: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct AuditTrailResponse {
    pub count: usize,
    pub logs: Vec<AuditLogEntry>,
}
