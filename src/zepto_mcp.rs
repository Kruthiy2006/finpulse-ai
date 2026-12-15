use std::{
    collections::HashMap,
    future::Future,
    pin::Pin,
    sync::Once,
    time::Duration,
};

use rand::RngCore;
use reqwest::{header, Client};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::models::{
    FailedCartItemDetail, LiveZeptoCart, LiveZeptoCartFee, LiveZeptoCartItem, SkuCadenceProfile,
    SmartCartItem, SyncedCartItemDetail, ZeptoOrderPreview, ZeptoPastOrderSummary,
    ZeptoPaymentMethodInfo, ZeptoSavedAddressSummary, DEFAULT_ZEPTO_DEVICE_ID,
};

pub const DEFAULT_ZEPTO_MCP_URL: &str = "https://mcp.zepto.co.in/mcp";
pub const ZEPTO_CHECKOUT_URL: &str = "https://www.zepto.com/?cart=open";
pub const ZEPTO_DIRECT_URL: &str = "https://www.zeptonow.com";

#[derive(Debug, Clone)]
pub struct McpHttpResponse {
    pub status: u16,
    pub session_id: Option<String>,
    pub content_type: String,
    pub body: String,
}

pub trait McpHttpTransport: Send + Sync {
    fn get_json<'a>(
        &'a self,
        url: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<McpHttpResponse, String>> + Send + 'a>>;

    fn post_json<'a>(
        &'a self,
        url: &'a str,
        session_id: Option<&'a str>,
        bearer_token: Option<&'a str>,
        payload: &'a Value,
    ) -> Pin<Box<dyn Future<Output = Result<McpHttpResponse, String>> + Send + 'a>>;

    fn post_form<'a>(
        &'a self,
        url: &'a str,
        form: &'a [(&'a str, &'a str)],
    ) -> Pin<Box<dyn Future<Output = Result<McpHttpResponse, String>> + Send + 'a>>;
}

pub struct ReqwestMcpTransport {
    client: Client,
}

impl Default for ReqwestMcpTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl ReqwestMcpTransport {
    pub fn new() -> Self {
        ensure_rustls_provider();
        let client = Client::builder()
            .connect_timeout(Duration::from_millis(1200))
            .timeout(Duration::from_millis(2500))
            .build()
            .unwrap_or_else(|_| Client::new());
        Self { client }
    }
}

impl McpHttpTransport for ReqwestMcpTransport {
    fn get_json<'a>(
        &'a self,
        url: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<McpHttpResponse, String>> + Send + 'a>> {
        Box::pin(async move {
            let resp = self
                .client
                .get(url)
                .header(header::ACCEPT, "application/json")
                .send()
                .await
                .map_err(|e| format!("http get error: {e}"))?;
            let status = resp.status().as_u16();
            let content_type = resp
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_ascii_lowercase();
            let body = resp
                .text()
                .await
                .map_err(|e| format!("body read error: {e}"))?;
            Ok(McpHttpResponse {
                status,
                session_id: None,
                content_type,
                body,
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
        Box::pin(async move {
            let mut req = self
                .client
                .post(url)
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::ACCEPT, "application/json, text/event-stream")
                .json(payload);

            if let Some(sid) = session_id {
                req = req.header("Mcp-Session-Id", sid);
            }
            if let Some(tok) = bearer_token {
                req = req.bearer_auth(tok);
            }

            let resp = req.send().await.map_err(|e| format!("http error: {e}"))?;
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
            let body = resp
                .text()
                .await
                .map_err(|e| format!("body read error: {e}"))?;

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
        Box::pin(async move {
            let mut serializer = reqwest::Url::parse("http://localhost").unwrap();
            {
                let mut pairs = serializer.query_pairs_mut();
                for (k, v) in form {
                    pairs.append_pair(k, v);
                }
            }
            let encoded = serializer.query().unwrap_or("").to_string();

            let resp = self
                .client
                .post(url)
                .header(header::ACCEPT, "application/json")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(encoded)
                .send()
                .await
                .map_err(|e| format!("http form post error: {e}"))?;
            let status = resp.status().as_u16();
            let content_type = resp
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_ascii_lowercase();
            let body = resp
                .text()
                .await
                .map_err(|e| format!("body read error: {e}"))?;
            Ok(McpHttpResponse {
                status,
                session_id: None,
                content_type,
                body,
            })
        })
    }
}

static RUSTLS_INIT: Once = Once::new();

#[allow(deprecated)]
fn ensure_rustls_provider() {
    RUSTLS_INIT.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

#[derive(Debug, Clone)]
pub struct DefaultStaple {
    pub sku_key: &'static str,
    pub item_name: &'static str,
    pub brand: &'static str,
    pub category: &'static str,
    pub unit: &'static str,
    pub preferred_qty: i64,
    pub cadence_days: i64,
    pub estimated_unit_price: f64,
}

pub const DEFAULT_HOUSEHOLD_STAPLES: &[DefaultStaple] = &[
    DefaultStaple {
        sku_key: "milk",
        item_name: "Amul Taaza Toned Milk",
        brand: "Amul",
        category: "groceries",
        unit: "1 L",
        preferred_qty: 2,
        cadence_days: 3,
        estimated_unit_price: 56.0,
    },
    DefaultStaple {
        sku_key: "eggs",
        item_name: "Fresho Farm Brown Eggs",
        brand: "Fresho",
        category: "groceries",
        unit: "6 pcs",
        preferred_qty: 1,
        cadence_days: 7,
        estimated_unit_price: 72.0,
    },
    DefaultStaple {
        sku_key: "bread",
        item_name: "Britannia 100% Whole Wheat Bread",
        brand: "Britannia",
        category: "groceries",
        unit: "400 g",
        preferred_qty: 1,
        cadence_days: 5,
        estimated_unit_price: 55.0,
    },
    DefaultStaple {
        sku_key: "curd",
        item_name: "Amul Masti Dahi",
        brand: "Amul",
        category: "groceries",
        unit: "400 g",
        preferred_qty: 1,
        cadence_days: 5,
        estimated_unit_price: 35.0,
    },
    DefaultStaple {
        sku_key: "tomatoes",
        item_name: "Fresh Hybrid Tomatoes",
        brand: "Farm Fresh",
        category: "groceries",
        unit: "1 kg",
        preferred_qty: 1,
        cadence_days: 5,
        estimated_unit_price: 48.0,
    },
    DefaultStaple {
        sku_key: "onions",
        item_name: "Fresh Red Onions",
        brand: "Farm Fresh",
        category: "groceries",
        unit: "1 kg",
        preferred_qty: 1,
        cadence_days: 7,
        estimated_unit_price: 52.0,
    },
    DefaultStaple {
        sku_key: "bananas",
        item_name: "Robusta Bananas",
        brand: "Farm Fresh",
        category: "groceries",
        unit: "1 kg",
        preferred_qty: 1,
        cadence_days: 5,
        estimated_unit_price: 60.0,
    },
    DefaultStaple {
        sku_key: "atta",
        item_name: "Aashirvaad Shudh Chakki Atta",
        brand: "Aashirvaad",
        category: "groceries",
        unit: "5 kg",
        preferred_qty: 1,
        cadence_days: 21,
        estimated_unit_price: 245.0,
    },
];

#[derive(Debug, Clone)]
pub struct ResolvedSku {
    pub zepto_sku_id: Option<String>,
    pub item_name: String,
    pub brand: String,
    pub unit: String,
    pub unit_price: f64,
    pub source: String,
}

#[derive(Debug, Clone)]
struct McpProductCandidate {
    zepto_sku_id: Option<String>,
    variant_id: Option<String>,
    store_id: Option<String>,
    name: String,
    brand: String,
    unit: String,
    price: f64,
}

pub fn local_fallback_for_profile(profile: &SkuCadenceProfile) -> ResolvedSku {
    let staple = DEFAULT_HOUSEHOLD_STAPLES
        .iter()
        .find(|s| s.sku_key.eq_ignore_ascii_case(&profile.sku_key));

    let item_name = if !profile.item_name.trim().is_empty() {
        profile.item_name.clone()
    } else if let Some(s) = staple {
        s.item_name.to_string()
    } else {
        profile.sku_key.clone()
    };

    let brand = if !profile.brand.trim().is_empty() {
        profile.brand.clone()
    } else if let Some(s) = staple {
        s.brand.to_string()
    } else {
        String::new()
    };

    let unit = if !profile.unit.trim().is_empty() {
        profile.unit.clone()
    } else if let Some(s) = staple {
        s.unit.to_string()
    } else {
        "unit".to_string()
    };

    let unit_price = if profile.estimated_unit_price > 0.0 {
        profile.estimated_unit_price
    } else if let Some(s) = staple {
        s.estimated_unit_price
    } else {
        50.0
    };

    ResolvedSku {
        zepto_sku_id: profile.zepto_sku_id.clone(),
        item_name,
        brand,
        unit,
        unit_price,
        source: "local_fallback".to_string(),
    }
}

#[derive(Debug, Clone)]
pub enum ZeptoSyncError {
    Unauthorized {
        available_tools: Vec<String>,
        reason: String,
    },
    Unavailable {
        available_tools: Vec<String>,
        reason: String,
    },
}

#[derive(Debug, Clone)]
pub struct ZeptoCartSyncReport {
    pub available_tools: Vec<String>,
    pub mcp_error: Option<String>,
    pub verified_cart_count: Option<usize>,
    pub verified_cart_subtotal: Option<f64>,
    pub resolved_device_id: Option<String>,
    pub live_zepto_cart: Option<LiveZeptoCart>,
    pub synced_items: Vec<SyncedCartItemDetail>,
    pub failed_items: Vec<FailedCartItemDetail>,
    pub checkout_url: String,
}

#[derive(Debug, Clone)]
pub struct ZeptoCheckoutLinkReport {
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
    pub live_zepto_cart: Option<LiveZeptoCart>,
    pub preview_summary: Option<ZeptoOrderPreview>,
}

#[derive(Debug, Clone)]
pub struct HistoryCartCandidate {
    pub sku_key: String,
    pub zepto_sku_id: Option<String>,
    pub item_name: String,
    pub brand: String,
    pub category: String,
    pub unit: String,
    pub preferred_qty: i64,
    pub unit_price: f64,
    pub cadence_days: i64,
    pub frequency: usize,
    pub source: String,
}

#[derive(Debug, Clone)]
pub struct ZeptoAccountProofReport {
    pub connected: bool,
    pub user_name: Option<String>,
    pub phone: Option<String>,
    pub email: Option<String>,
    pub saved_addresses: Vec<ZeptoSavedAddressSummary>,
    pub recent_orders: Vec<ZeptoPastOrderSummary>,
    pub available_tools: Vec<String>,
    pub mcp_error: Option<String>,
    pub raw_user_details: Option<Value>,
    pub raw_addresses: Option<Value>,
    pub raw_order_history: Option<Value>,
}

#[derive(Debug, Clone)]
pub struct ZeptoOrderStatusReport {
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
    pub raw_payment_status: Option<Value>,
    pub raw_order_detail: Option<Value>,
}

struct AddressBindResult {
    bound_address_id: Option<String>,
    bound_store_id: Option<String>,
    resolved_device_id: Option<String>,
    raw_addresses_json: Option<String>,
}

#[derive(Debug, Clone)]
struct McpSavedAddress {
    address_id: String,
    store_id: Option<String>,
}

#[derive(Debug, Clone)]
struct McpToolSpec {
    name: String,
    properties: serde_json::Map<String, Value>,
    required: Vec<String>,
    raw_schema: Value,
}

impl McpToolSpec {
    fn fallback(name: &str) -> Self {
        Self {
            name: name.to_string(),
            properties: serde_json::Map::new(),
            required: Vec::new(),
            raw_schema: Value::Null,
        }
    }
}

pub struct ZeptoMcpSession<'a> {
    transport: &'a dyn McpHttpTransport,
    mcp_url: String,
    bearer_token: Option<String>,
    session_id: Option<String>,
    available_tools: Vec<String>,
    tools_list_loaded: bool,
    search_tool: Option<McpToolSpec>,
    cart_tool: Option<McpToolSpec>,
    view_cart_tool: Option<McpToolSpec>,
    get_addresses_tool: Option<McpToolSpec>,
    select_address_tool: Option<McpToolSpec>,
    serviceability_tool: Option<McpToolSpec>,
    select_store_tool: Option<McpToolSpec>,
    user_details_tool: Option<McpToolSpec>,
    order_history_tool: Option<McpToolSpec>,
    past_order_items_tool: Option<McpToolSpec>,
    product_details_tool: Option<McpToolSpec>,
    payment_status_tool: Option<McpToolSpec>,
    order_detail_tool: Option<McpToolSpec>,
    payment_methods_tool: Option<McpToolSpec>,
    checkout_tool: Option<McpToolSpec>,
    available: bool,
    unauthorized: bool,
    unavailable_reason: Option<String>,
}

impl<'a> ZeptoMcpSession<'a> {
    /// Connects to `ZEPTO_MCP_URL` (default `https://mcp.zepto.co.in/mcp`) with a tight timeout.
    /// Runs `initialize` + `notifications/initialized` + `tools/list`.
    pub async fn connect(mcp_url: &str, transport: &'a dyn McpHttpTransport) -> Self {
        Self::connect_with_token(mcp_url, transport, None).await
    }

    pub async fn connect_with_token(
        mcp_url: &str,
        transport: &'a dyn McpHttpTransport,
        bearer_token: Option<&str>,
    ) -> Self {
        let trimmed_url = mcp_url.trim();
        let url = if trimmed_url.is_empty() {
            DEFAULT_ZEPTO_MCP_URL.to_string()
        } else {
            trimmed_url.to_string()
        };

        let mut session = Self {
            transport,
            mcp_url: url,
            bearer_token: bearer_token.map(str::to_string),
            session_id: None,
            available_tools: Vec::new(),
            tools_list_loaded: false,
            search_tool: None,
            cart_tool: None,
            view_cart_tool: None,
            get_addresses_tool: None,
            select_address_tool: None,
            serviceability_tool: None,
            select_store_tool: None,
            user_details_tool: None,
            order_history_tool: None,
            past_order_items_tool: None,
            product_details_tool: None,
            payment_status_tool: None,
            order_detail_tool: None,
            payment_methods_tool: None,
            checkout_tool: None,
            available: false,
            unauthorized: false,
            unavailable_reason: None,
        };

        if session.mcp_url.eq_ignore_ascii_case("disabled")
            || session.mcp_url.eq_ignore_ascii_case("offline")
        {
            session.unavailable_reason = Some("Zepto MCP is disabled".to_string());
            return session;
        }

        // 1. MCP initialize
        let init_payload = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": {
                    "name": "finpulse-ai",
                    "version": "0.1.0"
                }
            }
        });

        match session.post_rpc(&init_payload).await {
            Ok((sid, _val)) => {
                if sid.is_some() {
                    session.session_id = sid;
                }
                session.available = true;
            }
            Err((status, err)) => {
                if status == Some(401) {
                    session.unauthorized = true;
                }
                session.unavailable_reason = Some(err.clone());
                tracing::debug!(error = %err, url = %session.mcp_url, "Zepto MCP initialize failed; using local fallback");
                return session;
            }
        }

        // 2. MCP notifications/initialized
        let initialized_notification = json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized",
            "params": {}
        });
        if let Err((status, err)) = session.post_notification(&initialized_notification).await {
            if status == Some(401) {
                session.unauthorized = true;
                session.available = false;
                session.unavailable_reason = Some(err);
                return session;
            }
            tracing::debug!(error = %err, "Zepto MCP notifications/initialized warning");
        }

        // 3. MCP tools/list to inspect exact search and add-to-cart tool schemas
        let list_payload = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/list",
            "params": {}
        });
        match session.post_rpc(&list_payload).await {
            Ok((sid, val)) => {
                if session.session_id.is_none() && sid.is_some() {
                    session.session_id = sid;
                }
                session.available_tools = extract_all_tool_names(&val);
                session.tools_list_loaded = true;
                session.search_tool = extract_search_tool_spec(&val);
                session.cart_tool = extract_cart_tool_spec(&val);
                session.view_cart_tool = extract_view_cart_tool_spec(&val);
                session.get_addresses_tool = extract_get_addresses_tool_spec(&val);
                session.select_address_tool = extract_select_address_tool_spec(&val);
                session.serviceability_tool = extract_serviceability_tool_spec(&val);
                session.select_store_tool = extract_select_store_tool_spec(&val);
                session.user_details_tool = extract_user_details_tool_spec(&val);
                session.order_history_tool = extract_order_history_tool_spec(&val);
                session.past_order_items_tool = extract_past_order_items_tool_spec(&val);
                session.product_details_tool = extract_product_details_tool_spec(&val);
                session.payment_status_tool = extract_payment_status_tool_spec(&val);
                session.order_detail_tool = extract_order_detail_tool_spec(&val);
                session.payment_methods_tool = extract_payment_methods_tool_spec(&val);
                session.checkout_tool = extract_checkout_tool_spec(&val);
            }
            Err((Some(401), err)) => {
                session.unauthorized = true;
                session.available = false;
                session.unavailable_reason = Some(err);
            }
            Err((_status, err)) => {
                session.unavailable_reason = Some(format!("tools/list failed: {err}"));
                tracing::debug!(error = %err, "Zepto MCP tools/list failed; using default tool names");
            }
        }

        session
    }

    pub async fn resolve_sku(&self, profile: &SkuCadenceProfile) -> ResolvedSku {
        if !self.available {
            return local_fallback_for_profile(profile);
        }

        let search_tool = self
            .search_tool
            .clone()
            .unwrap_or_else(|| McpToolSpec::fallback("search_products"));
        let query = build_search_query(&profile.item_name, &profile.brand, &profile.sku_key);
        let args = build_search_args(&search_tool, &query, Some(&profile.sku_key), &profile.brand);

        let call_payload = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": search_tool.name,
                "arguments": args
            }
        });

        match self.post_rpc(&call_payload).await {
            Ok((_sid, val)) => {
                let candidates = extract_products_from_rpc(&val);
                if let Some(mut best) = pick_best_candidate(&candidates, &profile.brand) {
                    if best.price <= 0.0 {
                        if let Some(details_price) = self
                            .fetch_product_details_price(
                                best.zepto_sku_id.as_deref(),
                                best.variant_id.as_deref(),
                                DEFAULT_ZEPTO_DEVICE_ID,
                            )
                            .await
                        {
                            best.price = details_price;
                        }
                    }
                    return ResolvedSku {
                        zepto_sku_id: best.zepto_sku_id.or_else(|| profile.zepto_sku_id.clone()),
                        item_name: if best.name.is_empty() {
                            profile.item_name.clone()
                        } else {
                            best.name
                        },
                        brand: if best.brand.is_empty() {
                            profile.brand.clone()
                        } else {
                            best.brand
                        },
                        unit: if best.unit.is_empty() {
                            profile.unit.clone()
                        } else {
                            best.unit
                        },
                        unit_price: if best.price > 0.0 {
                            best.price
                        } else {
                            local_fallback_for_profile(profile).unit_price
                        },
                        source: "zepto_mcp".to_string(),
                    };
                }
            }
            Err((_status, err)) => {
                tracing::debug!(error = %err, sku = %profile.sku_key, "Zepto MCP lookup failed; falling back locally");
            }
        }

        local_fallback_for_profile(profile)
    }

    async fn fetch_product_details_price(
        &self,
        product_id: Option<&str>,
        variant_id: Option<&str>,
        device_id: &str,
    ) -> Option<f64> {
        let pd_tool = self.product_details_tool.as_ref()?;
        let id_val = variant_id.or(product_id)?;
        let mut map = serde_json::Map::new();
        let has_field =
            |k: &str| pd_tool.properties.contains_key(k) || pd_tool.required.iter().any(|r| r == k);
        let mut inserted = false;
        if let Some(pid) = product_id {
            for pk in ["productId", "product_id", "id"] {
                if has_field(pk) {
                    map.insert(pk.to_string(), schema_typed_id_value(&pd_tool.properties, pk, pid));
                    inserted = true;
                }
            }
        }
        if let Some(vid) = variant_id {
            for vk in ["productVariantId", "product_variant_id", "variantId", "variant_id"] {
                if has_field(vk) {
                    map.insert(vk.to_string(), schema_typed_id_value(&pd_tool.properties, vk, vid));
                    inserted = true;
                }
            }
        }
        if !inserted {
            map.insert("productId".to_string(), json!(id_val));
        }
        let mut args = Value::Object(map);
        attach_device_id_if_accepted(pd_tool, &mut args, device_id);
        let payload = json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": pd_tool.name,
                "arguments": args
            }
        });
        let (_sid, val) = self.post_rpc(&payload).await.ok()?;
        if extract_tool_error(&val).is_some() {
            return None;
        }
        let products = extract_products_from_rpc(&val);
        products.into_iter().find_map(|p| (p.price > 0.0).then_some(p.price))
    }

    /// Searches Zepto `search_products` (and `get_product_details` if needed) for an ad-hoc item,
    /// returning normalized rupee pricing and `zepto_sku_id`.
    pub async fn search_single_item(
        &self,
        item_name: &str,
        brand: &str,
        sku_key: &str,
        saved_device_id: &str,
    ) -> Option<ResolvedSku> {
        self.search_single_item_in_store(item_name, brand, sku_key, None, saved_device_id)
            .await
    }

    pub async fn search_single_item_in_store(
        &self,
        item_name: &str,
        brand: &str,
        sku_key: &str,
        store_id: Option<&str>,
        saved_device_id: &str,
    ) -> Option<ResolvedSku> {
        if !self.available {
            return None;
        }
        let search_tool = self
            .search_tool
            .clone()
            .unwrap_or_else(|| McpToolSpec::fallback("search_products"));
        let query = build_search_query(item_name, brand, sku_key);
        let mut args = build_search_args(&search_tool, &query, store_id, brand);
        let did = if saved_device_id.trim().is_empty() {
            DEFAULT_ZEPTO_DEVICE_ID
        } else {
            saved_device_id.trim()
        };
        attach_device_id_if_accepted(&search_tool, &mut args, did);

        let payload = json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": {
                "name": search_tool.name,
                "arguments": args
            }
        });
        let (_sid, val) = self.post_rpc(&payload).await.ok()?;
        if extract_tool_error(&val).is_some() {
            return None;
        }
        let candidates = extract_products_from_rpc(&val);
        let mut best = pick_best_candidate(&candidates, brand)?;
        if best.price <= 0.0 {
            if let Some(p) = self
                .fetch_product_details_price(
                    best.zepto_sku_id.as_deref(),
                    best.variant_id.as_deref(),
                    did,
                )
                .await
            {
                best.price = p;
            }
        }
        Some(ResolvedSku {
            zepto_sku_id: best.zepto_sku_id.or(best.variant_id),
            item_name: if best.name.is_empty() {
                item_name.to_string()
            } else {
                best.name
            },
            brand: if best.brand.is_empty() {
                brand.to_string()
            } else {
                best.brand
            },
            unit: if best.unit.is_empty() {
                "unit".to_string()
            } else {
                best.unit
            },
            unit_price: best.price,
            source: "zepto_mcp".to_string(),
        })
    }

    /// Best-effort fetch of recent Zepto orders for Money Guidance context.
    pub async fn fetch_recent_orders_list(
        &self,
        saved_device_id: &str,
        limit: usize,
    ) -> Vec<ZeptoPastOrderSummary> {
        if !self.available {
            return Vec::new();
        }
        let Some(ref oh_tool) = self.order_history_tool else {
            return Vec::new();
        };
        let did = if saved_device_id.trim().is_empty() {
            DEFAULT_ZEPTO_DEVICE_ID
        } else {
            saved_device_id.trim()
        };
        let mut oh_args = build_order_history_args(oh_tool, limit);
        attach_device_id_if_accepted(oh_tool, &mut oh_args, did);
        let payload = json!({
            "jsonrpc": "2.0",
            "id": 15,
            "method": "tools/call",
            "params": {
                "name": oh_tool.name,
                "arguments": oh_args
            }
        });
        if let Ok((_sid, val)) = self.post_rpc(&payload).await {
            if extract_tool_error(&val).is_none() {
                let (mut orders, _) = extract_order_history_from_rpc(&val);
                orders.truncate(limit);
                return orders;
            }
        }
        Vec::new()
    }

    /// Pulls recurring restock items from `get_past_order_items` and `list_order_history`
    /// (plus `get_order_detail` if order items aren't inline) after binding the delivery address/store,
    /// and resolves live rupee prices (`÷ 100.0` from paise) via `search_products`.
    pub async fn fetch_history_restock_candidates(
        &self,
        user_city: Option<&str>,
        saved_device_id: &str,
    ) -> Result<Vec<HistoryCartCandidate>, ZeptoSyncError> {
        if self.unauthorized {
            return Err(ZeptoSyncError::Unauthorized {
                available_tools: self.available_tools.clone(),
                reason: self
                    .unavailable_reason
                    .clone()
                    .unwrap_or_else(|| "Zepto MCP returned 401 Unauthorized".to_string()),
            });
        }
        if !self.available {
            return Ok(Vec::new());
        }

        let mut rpc_id = 600usize;

        // Bind saved delivery address/dark store first so get_past_order_items & search_products work
        let (bound_store_id, resolved_device_id) =
            match self.bind_address_and_store(&mut rpc_id, user_city).await {
                Ok(res) => (res.bound_store_id, res.resolved_device_id),
                Err(ZeptoSyncError::Unauthorized {
                    available_tools,
                    reason,
                }) => {
                    return Err(ZeptoSyncError::Unauthorized {
                        available_tools,
                        reason,
                    });
                }
                Err(_) => (None, None),
            };
        let effective_device_id = if !saved_device_id.trim().is_empty() {
            saved_device_id.trim().to_string()
        } else {
            resolved_device_id
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(DEFAULT_ZEPTO_DEVICE_ID)
                .to_string()
        };
        let did = effective_device_id.as_str();

        let mut raw_items: Vec<LiveZeptoCartItem> = Vec::new();

        // 1. Call get_past_order_items if exposed
        if let Some(ref poi_tool) = self.past_order_items_tool {
            let mut poi_args = build_order_history_args(poi_tool, 20);
            attach_device_id_if_accepted(poi_tool, &mut poi_args, did);
            let payload = json!({
                "jsonrpc": "2.0",
                "id": rpc_id,
                "method": "tools/call",
                "params": {
                    "name": poi_tool.name,
                    "arguments": poi_args
                }
            });
            rpc_id += 1;
            match self.post_rpc(&payload).await {
                Ok((_sid, val)) => {
                    if extract_tool_error(&val).is_none() {
                        raw_items.extend(extract_history_items_from_rpc(&val));
                    }
                }
                Err((Some(401), reason)) => {
                    return Err(ZeptoSyncError::Unauthorized {
                        available_tools: self.available_tools.clone(),
                        reason,
                    });
                }
                Err(_) => {}
            }
        }

        // 2. Call list_order_history (limit 10) for inline order items or top 3 order details
        if let Some(ref oh_tool) = self.order_history_tool {
            let mut oh_args = build_order_history_args(oh_tool, 10);
            attach_device_id_if_accepted(oh_tool, &mut oh_args, did);
            let payload = json!({
                "jsonrpc": "2.0",
                "id": rpc_id,
                "method": "tools/call",
                "params": {
                    "name": oh_tool.name,
                    "arguments": oh_args
                }
            });
            rpc_id += 1;
            match self.post_rpc(&payload).await {
                Ok((_sid, oh_val)) => {
                    if extract_tool_error(&oh_val).is_none() {
                        let inline_items = extract_history_items_from_rpc(&oh_val);
                        let inline_found = !inline_items.is_empty();
                        raw_items.extend(inline_items);
                        if !inline_found {
                            if let Some(ref od_tool) = self.order_detail_tool {
                                let (orders, _) = extract_order_history_from_rpc(&oh_val);
                                for ord in orders.into_iter().take(3) {
                                    let od_args =
                                        build_order_lookup_args(od_tool, Some(&ord.order_id), did);
                                    let od_payload = json!({
                                        "jsonrpc": "2.0",
                                        "id": rpc_id,
                                        "method": "tools/call",
                                        "params": {
                                            "name": od_tool.name,
                                            "arguments": od_args
                                        }
                                    });
                                    rpc_id += 1;
                                    if let Ok((_sid, od_val)) = self.post_rpc(&od_payload).await {
                                        if extract_tool_error(&od_val).is_none() {
                                            let detail = extract_order_detail_from_rpc(&od_val);
                                            if !detail.items.is_empty() {
                                                raw_items.extend(detail.items);
                                            } else {
                                                raw_items.extend(extract_history_items_from_rpc(&od_val));
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                Err((Some(401), reason)) => {
                    return Err(ZeptoSyncError::Unauthorized {
                        available_tools: self.available_tools.clone(),
                        reason,
                    });
                }
                Err(_) => {}
            }
        }

        if raw_items.is_empty() {
            return Ok(Vec::new());
        }

        // Aggregate recurring items by normalized SKU key
        let mut agg: HashMap<String, HistoryCartCandidate> = HashMap::new();
        for item in raw_items {
            let clean_name = item.name.trim();
            if clean_name.is_empty() || clean_name == "Zepto Item" {
                continue;
            }
            let key: String = clean_name
                .to_ascii_lowercase()
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                .collect::<String>()
                .split('_')
                .filter(|s| !s.is_empty())
                .collect::<Vec<&str>>()
                .join("_");
            if key.is_empty() {
                continue;
            }
            agg.entry(key.clone())
                .and_modify(|e| {
                    e.frequency += 1;
                    e.preferred_qty = e.preferred_qty.max(item.quantity.max(1));
                    if e.brand.is_empty() && !item.brand.is_empty() {
                        e.brand = item.brand.clone();
                    }
                    if e.unit_price <= 0.0 && item.unit_price > 0.0 {
                        e.unit_price = item.unit_price;
                    }
                })
                .or_insert_with(|| HistoryCartCandidate {
                    sku_key: key,
                    zepto_sku_id: item.zepto_product_id.clone().or(item.zepto_variant_id.clone()),
                    item_name: clean_name.to_string(),
                    brand: item.brand.clone(),
                    category: "groceries".to_string(),
                    unit: if item.unit.is_empty() {
                        "unit".to_string()
                    } else {
                        item.unit.clone()
                    },
                    preferred_qty: item.quantity.max(1),
                    unit_price: item.unit_price,
                    cadence_days: 7,
                    frequency: 1,
                    source: "zepto_history".to_string(),
                });
        }

        let mut list: Vec<HistoryCartCandidate> = agg.into_values().collect();
        list.sort_by(|a, b| {
            b.frequency
                .cmp(&a.frequency)
                .then_with(|| a.item_name.cmp(&b.item_name))
        });
        list.truncate(10);

        // Refresh live prices via search_products
        for cand in &mut list {
            if let Some(resolved) = self
                .search_single_item_in_store(
                    &cand.item_name,
                    &cand.brand,
                    &cand.sku_key,
                    bound_store_id.as_deref(),
                    did,
                )
                .await
            {
                if resolved.zepto_sku_id.is_some() {
                    cand.zepto_sku_id = resolved.zepto_sku_id;
                }
                if !resolved.item_name.is_empty() {
                    cand.item_name = resolved.item_name;
                }
                if !resolved.brand.is_empty() {
                    cand.brand = resolved.brand;
                }
                if !resolved.unit.is_empty() {
                    cand.unit = resolved.unit;
                }
                if resolved.unit_price > 0.0 {
                    cand.unit_price = resolved.unit_price;
                    cand.source = "zepto_mcp".to_string();
                }
            }
        }

        Ok(list)
    }

    pub async fn sync_cart_items(
        &self,
        items: &[SmartCartItem],
        user_city: Option<&str>,
        saved_device_id: &str,
    ) -> Result<ZeptoCartSyncReport, ZeptoSyncError> {
        if self.unauthorized {
            return Err(ZeptoSyncError::Unauthorized {
                available_tools: self.available_tools.clone(),
                reason: self
                    .unavailable_reason
                    .clone()
                    .unwrap_or_else(|| "Zepto MCP returned 401 Unauthorized".to_string()),
            });
        }
        if !self.available {
            return Err(ZeptoSyncError::Unavailable {
                available_tools: self.available_tools.clone(),
                reason: self
                    .unavailable_reason
                    .clone()
                    .unwrap_or_else(|| "Zepto MCP server unreachable".to_string()),
            });
        }

        let search_tool = match self.search_tool.clone() {
            Some(s) => s,
            None if !self.tools_list_loaded => McpToolSpec::fallback("search_products"),
            None => {
                return Err(ZeptoSyncError::Unavailable {
                    available_tools: self.available_tools.clone(),
                    reason: format!(
                        "No search tool found in Zepto MCP tools/list: [{}]",
                        self.available_tools.join(", ")
                    ),
                });
            }
        };

        let cart_tool = match self.cart_tool.clone() {
            Some(c) => c,
            None if !self.tools_list_loaded => McpToolSpec::fallback("update_cart"),
            None => {
                return Err(ZeptoSyncError::Unavailable {
                    available_tools: self.available_tools.clone(),
                    reason: format!(
                        "No cart update tool (update_cart/add_to_cart) found in Zepto MCP tools/list: [{}]",
                        self.available_tools.join(", ")
                    ),
                });
            }
        };

        let mut rpc_id = 100usize;
        let mut resolved_device_id: Option<String> = None;

        // 1a. Pre-resolve deviceId via get_user_details (before address selection so
        // list_saved_addresses + select_saved_address execute right before search_products & update_cart)
        if let Some(ref ud_tool) = self.user_details_tool {
            let ud_payload = json!({
                "jsonrpc": "2.0",
                "id": rpc_id,
                "method": "tools/call",
                "params": {
                    "name": ud_tool.name,
                    "arguments": {}
                }
            });
            rpc_id += 1;
            match self.post_rpc(&ud_payload).await {
                Ok((_sid, ud_val)) => {
                    resolved_device_id = extract_device_id_from_rpc(&ud_val);
                }
                Err((Some(401), reason)) => {
                    return Err(ZeptoSyncError::Unauthorized {
                        available_tools: self.available_tools.clone(),
                        reason,
                    });
                }
                Err((_, err)) => {
                    tracing::debug!(tool = %ud_tool.name, error = %err, "get_user_details failed; continuing");
                }
            }
        }

        // 1b. Call list_saved_addresses + select_saved_address in the same MCP session right before search_products & update_cart
        let addr_res = self.bind_address_and_store(&mut rpc_id, user_city).await?;
        let bound_store_id = addr_res.bound_store_id;
        if resolved_device_id.is_none() {
            resolved_device_id = addr_res.resolved_device_id;
        }

        let trimmed_saved = saved_device_id.trim();
        let effective_device_id = if !trimmed_saved.is_empty() {
            trimmed_saved.to_string()
        } else {
            resolved_device_id
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(DEFAULT_ZEPTO_DEVICE_ID)
                .to_string()
        };

        // 2. Search products + push matched items via update_cart in the same MCP session
        let (synced_items, failed_items, mut mcp_errors, update_cart_attempted) = self
            .push_items_to_zepto_cart(
                &mut rpc_id,
                &search_tool,
                &cart_tool,
                items,
                bound_store_id.as_deref(),
                &effective_device_id,
            )
            .await?;

        // 4. Call view_cart after update_cart to fetch structured Live Zepto Cart JSON (items, prices, fees, grand total)
        let mut verified_cart_count: Option<usize> = None;
        let mut verified_cart_subtotal: Option<f64> = None;
        let mut live_zepto_cart: Option<LiveZeptoCart> = None;
        if update_cart_attempted || !synced_items.is_empty() {
            match self
                .fetch_live_zepto_cart(&mut rpc_id, bound_store_id.as_deref(), &effective_device_id)
                .await?
            {
                Some(Ok((live_cart, vc_device_id))) => {
                    if resolved_device_id.is_none() {
                        resolved_device_id = vc_device_id;
                    }
                    verified_cart_count = Some(live_cart.item_count);
                    verified_cart_subtotal = live_cart.grand_total.or(live_cart.subtotal);
                    live_zepto_cart = Some(live_cart);
                }
                Some(Err(err_msg)) => {
                    if !synced_items.is_empty() {
                        mcp_errors.push(err_msg);
                    }
                }
                None => {}
            }
        }

        let mcp_error = if mcp_errors.is_empty() {
            None
        } else {
            Some(mcp_errors.join(" | "))
        };

        Ok(ZeptoCartSyncReport {
            available_tools: self.available_tools.clone(),
            mcp_error,
            verified_cart_count,
            verified_cart_subtotal,
            resolved_device_id,
            live_zepto_cart,
            synced_items,
            failed_items,
            checkout_url: String::new(),
        })
    }

    /// Within the same MCP session, executes:
    /// `list_saved_addresses` -> `select_saved_address` -> `update_cart` (for active cart items)
    /// -> `view_cart` -> `get_payment_methods` -> `create_online_payment_order`
    /// (passing `userAddressId` when present and `confirmOrder`), without ever placing COD.
    pub async fn create_checkout_link(
        &self,
        items: &[SmartCartItem],
        user_city: Option<&str>,
        saved_device_id: &str,
        confirm_order: bool,
    ) -> Result<ZeptoCheckoutLinkReport, ZeptoSyncError> {
        if self.unauthorized {
            return Err(ZeptoSyncError::Unauthorized {
                available_tools: self.available_tools.clone(),
                reason: self
                    .unavailable_reason
                    .clone()
                    .unwrap_or_else(|| "Zepto MCP returned 401 Unauthorized".to_string()),
            });
        }
        if !self.available {
            return Err(ZeptoSyncError::Unavailable {
                available_tools: self.available_tools.clone(),
                reason: self
                    .unavailable_reason
                    .clone()
                    .unwrap_or_else(|| "Zepto MCP server unreachable".to_string()),
            });
        }

        let mut rpc_id = 300usize;
        let mut mcp_errors: Vec<String> = Vec::new();

        // 1. Bind list_saved_addresses + select_saved_address in the same MCP session
        let addr_res = self.bind_address_and_store(&mut rpc_id, user_city).await?;
        let mut bound_address_id = addr_res
            .bound_address_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let bound_store_id = addr_res.bound_store_id;
        let raw_addresses_json = addr_res.raw_addresses_json;

        let trimmed_saved = saved_device_id.trim();
        let effective_device_id = if !trimmed_saved.is_empty() {
            trimmed_saved.to_string()
        } else {
            addr_res
                .resolved_device_id
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(DEFAULT_ZEPTO_DEVICE_ID)
                .to_string()
        };

        // 2. Push active smart cart items via search_products + update_cart in the same session
        // right after select_saved_address and before create_online_payment_order
        if !items.is_empty() {
            let search_tool = self
                .search_tool
                .clone()
                .unwrap_or_else(|| McpToolSpec::fallback("search_products"));
            let cart_tool = self
                .cart_tool
                .clone()
                .unwrap_or_else(|| McpToolSpec::fallback("update_cart"));
            let (_synced, _failed, cart_errs, _attempted) = self
                .push_items_to_zepto_cart(
                    &mut rpc_id,
                    &search_tool,
                    &cart_tool,
                    items,
                    bound_store_id.as_deref(),
                    &effective_device_id,
                )
                .await?;
            for err in cart_errs {
                tracing::debug!(error = %err, "update_cart during checkout-link reported error; continuing to view_cart/checkout");
            }
        }

        // 3. Inspect live cart via view_cart so we have cartId / grand_total & latest summary
        let mut live_zepto_cart: Option<LiveZeptoCart> = None;
        match self
            .fetch_live_zepto_cart(&mut rpc_id, bound_store_id.as_deref(), &effective_device_id)
            .await?
        {
            Some(Ok((cart, _))) => {
                if bound_address_id.is_none() {
                    bound_address_id = extract_address_id_from_value(&cart.raw)
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty());
                }
                live_zepto_cart = Some(cart);
            }
            Some(Err(err_msg)) => {
                tracing::debug!(error = %err_msg, "view_cart during checkout link generation failed; continuing");
            }
            None => {}
        }

        let cart_id = live_zepto_cart.as_ref().and_then(|c| c.cart_id.as_deref());
        let cart_amount = live_zepto_cart
            .as_ref()
            .and_then(|c| c.grand_total.or(c.subtotal));

        // 4. Call get_payment_methods if exposed in tools/list
        let mut payment_methods: Vec<ZeptoPaymentMethodInfo> = Vec::new();
        if let Some(ref pm_tool) = self.payment_methods_tool {
            let pm_args = build_payment_methods_args(
                pm_tool,
                bound_address_id.as_deref(),
                bound_store_id.as_deref(),
                &effective_device_id,
                cart_id,
                cart_amount,
            );
            let pm_payload = json!({
                "jsonrpc": "2.0",
                "id": rpc_id,
                "method": "tools/call",
                "params": {
                    "name": pm_tool.name,
                    "arguments": pm_args
                }
            });
            rpc_id += 1;

            match self.post_rpc(&pm_payload).await {
                Ok((_sid, pm_val)) => {
                    if let Some(err_msg) = extract_tool_error(&pm_val) {
                        mcp_errors.push(format!("{} error: {err_msg}", pm_tool.name));
                    } else {
                        payment_methods = extract_payment_methods_from_rpc(&pm_val);
                    }
                }
                Err((Some(401), reason)) => {
                    return Err(ZeptoSyncError::Unauthorized {
                        available_tools: self.available_tools.clone(),
                        reason,
                    });
                }
                Err((_, err)) => {
                    mcp_errors.push(format!("{} JSON-RPC error: {err}", pm_tool.name));
                }
            }
        }

        let selected_pm = pick_online_payment_method(&payment_methods);
        let selected_payment_method_label = selected_pm
            .as_ref()
            .map(|p| p.name.clone())
            .or_else(|| Some("ONLINE".to_string()));

        // 5. Call create_online_payment_order (never COD), passing userAddressId (omitted if empty) & confirmOrder
        let mut payment_url: Option<String> = None;
        let mut upi_intent_url: Option<String> = None;
        let mut web_payment_url: Option<String> = None;
        let mut order_id: Option<String> = None;
        let mut preview_summary: Option<ZeptoOrderPreview> = None;

        if let Some(ref checkout_tool) = self.checkout_tool {
            match build_online_payment_order_args(
                checkout_tool,
                bound_address_id.as_deref(),
                bound_store_id.as_deref(),
                &effective_device_id,
                cart_id,
                cart_amount,
                selected_pm.as_ref(),
                confirm_order,
            ) {
                Ok(checkout_args) => {
                    let checkout_payload = json!({
                        "jsonrpc": "2.0",
                        "id": rpc_id,
                        "method": "tools/call",
                        "params": {
                            "name": checkout_tool.name,
                            "arguments": checkout_args
                        }
                    });
                    match self.post_rpc(&checkout_payload).await {
                        Ok((_sid, val)) => {
                            if let Some(err_msg) = extract_tool_error(&val) {
                                let schema_json = format_cart_items_schema_json(checkout_tool);
                                let addr_debug = if err_msg
                                    .to_ascii_lowercase()
                                    .contains("no delivery address set")
                                {
                                    format!(
                                        " | list_saved_addresses raw={}",
                                        raw_addresses_json.as_deref().unwrap_or("null")
                                    )
                                } else {
                                    String::new()
                                };
                                mcp_errors.push(format!(
                                    "{} error: {err_msg} ({schema_json}){addr_debug}",
                                    checkout_tool.name
                                ));
                            } else {
                                let extracted = extract_payment_links_from_rpc(&val);
                                upi_intent_url = extracted.upi_intent_url;
                                web_payment_url = extracted.web_payment_url;
                                payment_url = web_payment_url
                                    .clone()
                                    .or_else(|| upi_intent_url.clone());
                                order_id = extracted.order_id;
                                preview_summary = Some(extract_order_preview_from_rpc(
                                    &val,
                                    live_zepto_cart.as_ref(),
                                    selected_payment_method_label.as_deref(),
                                ));
                                if confirm_order && payment_url.is_none() {
                                    let schema_json = format_cart_items_schema_json(checkout_tool);
                                    let snippet = val
                                        .get("result")
                                        .map(|r| r.to_string())
                                        .unwrap_or_else(|| val.to_string());
                                    mcp_errors.push(format!(
                                        "{} returned no payment URL ({schema_json}) raw={snippet}",
                                        checkout_tool.name
                                    ));
                                }
                            }
                        }
                        Err((Some(401), reason)) => {
                            return Err(ZeptoSyncError::Unauthorized {
                                available_tools: self.available_tools.clone(),
                                reason,
                            });
                        }
                        Err((_, err)) => {
                            let schema_json = format_cart_items_schema_json(checkout_tool);
                            let addr_debug = if err
                                .to_ascii_lowercase()
                                .contains("no delivery address set")
                            {
                                format!(
                                    " | list_saved_addresses raw={}",
                                    raw_addresses_json.as_deref().unwrap_or("null")
                                )
                            } else {
                                String::new()
                            };
                            mcp_errors.push(format!(
                                "{} JSON-RPC error: {err} ({schema_json}){addr_debug}",
                                checkout_tool.name
                            ));
                        }
                    }
                }
                Err(reason) => {
                    let schema_json = format_cart_items_schema_json(checkout_tool);
                    mcp_errors.push(format!("{reason} ({schema_json})"));
                }
            }
        } else {
            mcp_errors.push(format!(
                "No create_online_payment_order tool found in Zepto MCP tools/list: [{}]",
                self.available_tools.join(", ")
            ));
        }

        let mcp_error = if mcp_errors.is_empty() {
            None
        } else {
            Some(mcp_errors.join(" | "))
        };

        Ok(ZeptoCheckoutLinkReport {
            confirm_order,
            payment_url,
            upi_intent_url,
            web_payment_url,
            order_id,
            payment_methods,
            selected_payment_method: selected_payment_method_label,
            bound_address_id,
            bound_store_id,
            available_tools: self.available_tools.clone(),
            mcp_error,
            live_zepto_cart,
            preview_summary,
        })
    }

    async fn push_items_to_zepto_cart(
        &self,
        rpc_id: &mut usize,
        search_tool: &McpToolSpec,
        cart_tool: &McpToolSpec,
        items: &[SmartCartItem],
        bound_store_id: Option<&str>,
        effective_device_id: &str,
    ) -> Result<
        (
            Vec<SyncedCartItemDetail>,
            Vec<FailedCartItemDetail>,
            Vec<String>,
            bool,
        ),
        ZeptoSyncError,
    > {
        let mut synced_items = Vec::new();
        let mut failed_items = Vec::new();
        let mut mcp_errors = Vec::new();
        let mut matched_entries: Vec<(SmartCartItem, McpProductCandidate)> = Vec::new();

        for item in items {
            let query = build_search_query(&item.item_name, &item.brand, &item.sku_key);
            let mut search_args = build_search_args(search_tool, &query, None, &item.brand);
            if let Some(store_id) = bound_store_id {
                attach_store_id_if_accepted(search_tool, &mut search_args, store_id);
            }
            attach_device_id_if_accepted(search_tool, &mut search_args, effective_device_id);
            let search_payload = json!({
                "jsonrpc": "2.0",
                "id": *rpc_id,
                "method": "tools/call",
                "params": {
                    "name": search_tool.name,
                    "arguments": search_args
                }
            });
            *rpc_id += 1;

            match self.post_rpc(&search_payload).await {
                Ok((_sid, val)) => {
                    if let Some(err_msg) = extract_tool_error(&val) {
                        let full = format!("{} error: {err_msg}", search_tool.name);
                        mcp_errors.push(full.clone());
                        failed_items.push(FailedCartItemDetail {
                            item_id: item.id.clone(),
                            item_name: item.item_name.clone(),
                            brand: item.brand.clone(),
                            quantity: item.quantity,
                            reason: full,
                        });
                        continue;
                    }
                    let candidates = extract_products_from_rpc(&val);
                    match pick_best_candidate(&candidates, &item.brand) {
                        Some(best) if best.zepto_sku_id.is_some() || best.variant_id.is_some() => {
                            let dedup_id = best
                                .variant_id
                                .as_deref()
                                .or(best.zepto_sku_id.as_deref())
                                .map(|s| s.trim().to_ascii_lowercase())
                                .filter(|s| !s.is_empty());
                            let dedup_name = best.name.trim().to_ascii_lowercase();
                            if let Some((existing_item, _)) = matched_entries.iter_mut().find(|(_, cand)| {
                                let existing_id = cand
                                    .variant_id
                                    .as_deref()
                                    .or(cand.zepto_sku_id.as_deref())
                                    .map(|s| s.trim().to_ascii_lowercase())
                                    .filter(|s| !s.is_empty());
                                match (&dedup_id, &existing_id) {
                                    (Some(a), Some(b)) if a == b => true,
                                    _ => !dedup_name.is_empty() && cand.name.trim().to_ascii_lowercase() == dedup_name,
                                }
                            }) {
                                existing_item.quantity += item.quantity;
                                existing_item.line_total += item.line_total;
                            } else {
                                matched_entries.push((item.clone(), best));
                            }
                        }
                        _ => {
                            let reason = format!(
                                "No valid product_id returned by '{}' for '{query}'",
                                search_tool.name
                            );
                            mcp_errors.push(reason.clone());
                            failed_items.push(FailedCartItemDetail {
                                item_id: item.id.clone(),
                                item_name: item.item_name.clone(),
                                brand: item.brand.clone(),
                                quantity: item.quantity,
                                reason,
                            });
                        }
                    }
                }
                Err((Some(401), reason)) => {
                    return Err(ZeptoSyncError::Unauthorized {
                        available_tools: self.available_tools.clone(),
                        reason,
                    });
                }
                Err((_status, err)) => {
                    let full = format!("{} JSON-RPC error: {err}", search_tool.name);
                    mcp_errors.push(full.clone());
                    failed_items.push(FailedCartItemDetail {
                        item_id: item.id.clone(),
                        item_name: item.item_name.clone(),
                        brand: item.brand.clone(),
                        quantity: item.quantity,
                        reason: full,
                    });
                }
            }
        }

        let mut update_cart_attempted = false;
        if !matched_entries.is_empty() {
            if let Some((batch_key, batch_schema)) = find_batch_cart_array_key(cart_tool) {
                update_cart_attempted = true;
                let batch_refs: Vec<(&SmartCartItem, McpProductCandidate)> = matched_entries
                    .iter()
                    .map(|(it, cand)| (it, cand.clone()))
                    .collect();
                match build_batch_update_cart_args(
                    cart_tool,
                    batch_key,
                    batch_schema,
                    &batch_refs,
                    bound_store_id,
                    effective_device_id,
                ) {
                    Ok(batch_args) => {
                        let batch_payload = json!({
                            "jsonrpc": "2.0",
                            "id": *rpc_id,
                            "method": "tools/call",
                            "params": {
                                "name": cart_tool.name,
                                "arguments": batch_args
                            }
                        });
                        *rpc_id += 1;

                        match self.post_rpc(&batch_payload).await {
                            Ok((_sid, val)) => {
                                if let Some(err_msg) = extract_tool_error(&val) {
                                    let schema_json = format_cart_items_schema_json(cart_tool);
                                    let full = format!(
                                        "{} error: {err_msg} ({schema_json})",
                                        cart_tool.name
                                    );
                                    mcp_errors.push(full.clone());
                                    for (item, _) in &matched_entries {
                                        failed_items.push(FailedCartItemDetail {
                                            item_id: item.id.clone(),
                                            item_name: item.item_name.clone(),
                                            brand: item.brand.clone(),
                                            quantity: item.quantity,
                                            reason: full.clone(),
                                        });
                                    }
                                } else {
                                    for (item, candidate) in matched_entries {
                                        let primary_id = candidate
                                            .zepto_sku_id
                                            .clone()
                                            .or_else(|| candidate.variant_id.clone())
                                            .unwrap_or_default();
                                        let matched_name = if candidate.name.is_empty() {
                                            item.item_name.clone()
                                        } else {
                                            candidate.name.clone()
                                        };
                                        synced_items.push(SyncedCartItemDetail {
                                            item_id: item.id.clone(),
                                            item_name: item.item_name.clone(),
                                            brand: item.brand.clone(),
                                            quantity: item.quantity,
                                            zepto_product_id: primary_id,
                                            zepto_variant_id: candidate.variant_id,
                                            matched_name,
                                        });
                                    }
                                }
                            }
                            Err((Some(401), reason)) => {
                                return Err(ZeptoSyncError::Unauthorized {
                                    available_tools: self.available_tools.clone(),
                                    reason,
                                });
                            }
                            Err((_status, err)) => {
                                let schema_json = format_cart_items_schema_json(cart_tool);
                                let full = format!(
                                    "{} JSON-RPC error: {err} ({schema_json})",
                                    cart_tool.name
                                );
                                mcp_errors.push(full.clone());
                                for (item, _) in &matched_entries {
                                    failed_items.push(FailedCartItemDetail {
                                        item_id: item.id.clone(),
                                        item_name: item.item_name.clone(),
                                        brand: item.brand.clone(),
                                        quantity: item.quantity,
                                        reason: full.clone(),
                                    });
                                }
                            }
                        }
                    }
                    Err(reason) => {
                        let schema_json = format_cart_items_schema_json(cart_tool);
                        let full = format!("{reason} ({schema_json})");
                        mcp_errors.push(full.clone());
                        for (item, _) in &matched_entries {
                            failed_items.push(FailedCartItemDetail {
                                item_id: item.id.clone(),
                                item_name: item.item_name.clone(),
                                brand: item.brand.clone(),
                                quantity: item.quantity,
                                reason: full.clone(),
                            });
                        }
                    }
                }
            } else {
                for (item, candidate) in matched_entries {
                    update_cart_attempted = true;
                    let add_args = match build_add_to_cart_args(
                        cart_tool,
                        &candidate,
                        item.quantity,
                        bound_store_id,
                        Some(effective_device_id),
                    ) {
                        Ok(args) => args,
                        Err(reason) => {
                            let schema_json = format_cart_items_schema_json(cart_tool);
                            let full = format!("{reason} ({schema_json})");
                            mcp_errors.push(full.clone());
                            failed_items.push(FailedCartItemDetail {
                                item_id: item.id.clone(),
                                item_name: item.item_name.clone(),
                                brand: item.brand.clone(),
                                quantity: item.quantity,
                                reason: full,
                            });
                            continue;
                        }
                    };

                    let add_payload = json!({
                        "jsonrpc": "2.0",
                        "id": *rpc_id,
                        "method": "tools/call",
                        "params": {
                            "name": cart_tool.name,
                            "arguments": add_args
                        }
                    });
                    *rpc_id += 1;

                    match self.post_rpc(&add_payload).await {
                        Ok((_sid, val)) => {
                            if let Some(err_msg) = extract_tool_error(&val) {
                                let schema_json = format_cart_items_schema_json(cart_tool);
                                let full =
                                    format!("{} error: {err_msg} ({schema_json})", cart_tool.name);
                                mcp_errors.push(full.clone());
                                failed_items.push(FailedCartItemDetail {
                                    item_id: item.id.clone(),
                                    item_name: item.item_name.clone(),
                                    brand: item.brand.clone(),
                                    quantity: item.quantity,
                                    reason: full,
                                });
                            } else {
                                let primary_id = candidate
                                    .zepto_sku_id
                                    .clone()
                                    .or_else(|| candidate.variant_id.clone())
                                    .unwrap_or_default();
                                let matched_name = if candidate.name.is_empty() {
                                    item.item_name.clone()
                                } else {
                                    candidate.name.clone()
                                };
                                synced_items.push(SyncedCartItemDetail {
                                    item_id: item.id.clone(),
                                    item_name: item.item_name.clone(),
                                    brand: item.brand.clone(),
                                    quantity: item.quantity,
                                    zepto_product_id: primary_id,
                                    zepto_variant_id: candidate.variant_id,
                                    matched_name,
                                });
                            }
                        }
                        Err((Some(401), reason)) => {
                            return Err(ZeptoSyncError::Unauthorized {
                                available_tools: self.available_tools.clone(),
                                reason,
                            });
                        }
                        Err((_status, err)) => {
                            let schema_json = format_cart_items_schema_json(cart_tool);
                            let full = format!(
                                "{} JSON-RPC error: {err} ({schema_json})",
                                cart_tool.name
                            );
                            mcp_errors.push(full.clone());
                            failed_items.push(FailedCartItemDetail {
                                item_id: item.id.clone(),
                                item_name: item.item_name.clone(),
                                brand: item.brand.clone(),
                                quantity: item.quantity,
                                reason: full,
                            });
                        }
                    }
                }
            }
        }

        Ok((synced_items, failed_items, mcp_errors, update_cart_attempted))
    }

    async fn bind_address_and_store(
        &self,
        rpc_id: &mut usize,
        user_city: Option<&str>,
    ) -> Result<AddressBindResult, ZeptoSyncError> {
        let mut bound_address_id: Option<String> = None;
        let mut bound_store_id: Option<String> = None;
        let mut resolved_device_id: Option<String> = None;
        let mut raw_addresses_json: Option<String> = None;
        let mut store_bound = false;

        if let Some(ref get_addr_tool) = self.get_addresses_tool {
            let get_addr_payload = json!({
                "jsonrpc": "2.0",
                "id": *rpc_id,
                "method": "tools/call",
                "params": {
                    "name": get_addr_tool.name,
                    "arguments": {}
                }
            });
            *rpc_id += 1;

            match self.post_rpc(&get_addr_payload).await {
                Ok((_sid, val)) => {
                    raw_addresses_json = Some(
                        val.get("result")
                            .map(|r| r.to_string())
                            .unwrap_or_else(|| val.to_string()),
                    );
                    if let Some(err_msg) = extract_tool_error(&val) {
                        tracing::debug!(
                            tool = %get_addr_tool.name,
                            error = %err_msg,
                            "Zepto address tool returned error; falling back to serviceability or search"
                        );
                    } else {
                        resolved_device_id = extract_device_id_from_rpc(&val);
                        let addresses = extract_saved_addresses_from_rpc(&val);
                        if let Some(first_addr) = addresses.into_iter().next() {
                            bound_address_id = Some(first_addr.address_id.clone());
                            bound_store_id = first_addr.store_id.clone();
                        } else {
                            bound_address_id = extract_address_id_from_rpc(&val);
                        }
                        if let Some(ref addr_id) = bound_address_id.clone() {
                            if let Some(ref sel_addr_tool) = self.select_address_tool {
                                let sel_args = build_select_address_args(sel_addr_tool, addr_id);
                                let sel_payload = json!({
                                    "jsonrpc": "2.0",
                                    "id": *rpc_id,
                                    "method": "tools/call",
                                    "params": {
                                        "name": sel_addr_tool.name,
                                        "arguments": sel_args
                                    }
                                });
                                *rpc_id += 1;

                                match self.post_rpc(&sel_payload).await {
                                    Ok((_sid, sel_val)) => {
                                        if let Some(err_msg) = extract_tool_error(&sel_val) {
                                            tracing::debug!(
                                                tool = %sel_addr_tool.name,
                                                error = %err_msg,
                                                "Zepto select_saved_address returned error; continuing"
                                            );
                                        } else {
                                            store_bound = true;
                                            if let Some(sel_addr_id) = extract_address_id_from_rpc(&sel_val) {
                                                bound_address_id = Some(sel_addr_id);
                                            }
                                            if bound_store_id.is_none() {
                                                bound_store_id = extract_store_id_from_rpc(&sel_val);
                                            }
                                            if resolved_device_id.is_none() {
                                                resolved_device_id = extract_device_id_from_rpc(&sel_val);
                                            }
                                        }
                                    }
                                    Err((Some(401), reason)) => {
                                        return Err(ZeptoSyncError::Unauthorized {
                                            available_tools: self.available_tools.clone(),
                                            reason,
                                        });
                                    }
                                    Err((_, err)) => {
                                        tracing::debug!(
                                            tool = %sel_addr_tool.name,
                                            error = %err,
                                            "Zepto select_saved_address failed; continuing"
                                        );
                                    }
                                }
                            } else {
                                store_bound = true;
                            }
                        }
                    }
                }
                Err((Some(401), reason)) => {
                    return Err(ZeptoSyncError::Unauthorized {
                        available_tools: self.available_tools.clone(),
                        reason,
                    });
                }
                Err((_, err)) => {
                    tracing::debug!(
                        tool = %get_addr_tool.name,
                        error = %err,
                        "Zepto address tool failed; continuing"
                    );
                }
            }
        }

        if !store_bound {
            if let Some(ref svc_tool) = self.serviceability_tool {
                let svc_args = build_serviceability_args(svc_tool, user_city);
                let svc_payload = json!({
                    "jsonrpc": "2.0",
                    "id": *rpc_id,
                    "method": "tools/call",
                    "params": {
                        "name": svc_tool.name,
                        "arguments": svc_args
                    }
                });
                *rpc_id += 1;

                match self.post_rpc(&svc_payload).await {
                    Ok((_sid, svc_val)) => {
                        if let Some(err_msg) = extract_tool_error(&svc_val) {
                            tracing::debug!(
                                tool = %svc_tool.name,
                                error = %err_msg,
                                "Zepto serviceability tool returned error; continuing"
                            );
                        } else if let Some(store_id) = extract_store_id_from_rpc(&svc_val) {
                            bound_store_id = Some(store_id.clone());
                            if let Some(ref sel_store_tool) = self.select_store_tool {
                                let sel_store_args =
                                    build_select_store_args(sel_store_tool, &store_id);
                                let sel_store_payload = json!({
                                    "jsonrpc": "2.0",
                                    "id": *rpc_id,
                                    "method": "tools/call",
                                    "params": {
                                        "name": sel_store_tool.name,
                                        "arguments": sel_store_args
                                    }
                                });
                                *rpc_id += 1;

                                match self.post_rpc(&sel_store_payload).await {
                                    Ok((_sid, _)) => {}
                                    Err((Some(401), reason)) => {
                                        return Err(ZeptoSyncError::Unauthorized {
                                            available_tools: self.available_tools.clone(),
                                            reason,
                                        });
                                    }
                                    Err((_, err)) => {
                                        tracing::debug!(
                                            tool = %sel_store_tool.name,
                                            error = %err,
                                            "Zepto select_store failed; continuing"
                                        );
                                    }
                                }
                            }
                        }
                    }
                    Err((Some(401), reason)) => {
                        return Err(ZeptoSyncError::Unauthorized {
                            available_tools: self.available_tools.clone(),
                            reason,
                        });
                    }
                    Err((_, err)) => {
                        tracing::debug!(
                            tool = %svc_tool.name,
                            error = %err,
                            "Zepto serviceability tool failed; continuing"
                        );
                    }
                }
            }
        }

        Ok(AddressBindResult {
            bound_address_id,
            bound_store_id,
            resolved_device_id,
            raw_addresses_json,
        })
    }

    async fn fetch_live_zepto_cart(
        &self,
        rpc_id: &mut usize,
        bound_store_id: Option<&str>,
        effective_device_id: &str,
    ) -> Result<Option<Result<(LiveZeptoCart, Option<String>), String>>, ZeptoSyncError> {
        let Some(ref view_cart_tool) = self.view_cart_tool else {
            return Ok(None);
        };
        let mut vc_args = serde_json::Map::new();
        if let Some(store_id) = bound_store_id {
            for sk in ["store_id", "storeId"] {
                if view_cart_tool.properties.contains_key(sk) {
                    vc_args.insert(sk.to_string(), json!(store_id));
                }
            }
        }
        let mut vc_val_args = Value::Object(vc_args);
        if view_cart_tool.properties.contains_key("device_id")
            && !view_cart_tool.properties.contains_key("deviceId")
        {
            vc_val_args
                .as_object_mut()
                .unwrap()
                .insert("device_id".to_string(), json!(effective_device_id));
        } else {
            vc_val_args
                .as_object_mut()
                .unwrap()
                .insert("deviceId".to_string(), json!(effective_device_id));
        }
        let vc_payload = json!({
            "jsonrpc": "2.0",
            "id": *rpc_id,
            "method": "tools/call",
            "params": {
                "name": view_cart_tool.name,
                "arguments": vc_val_args
            }
        });
        *rpc_id += 1;

        match self.post_rpc(&vc_payload).await {
            Ok((_sid, vc_val)) => {
                if let Some(err_msg) = extract_tool_error(&vc_val) {
                    Ok(Some(Err(format!("{} error: {err_msg}", view_cart_tool.name))))
                } else {
                    let vc_did = extract_device_id_from_rpc(&vc_val);
                    let cart = extract_live_zepto_cart_from_rpc(&vc_val);
                    Ok(Some(Ok((cart, vc_did))))
                }
            }
            Err((Some(401), reason)) => Err(ZeptoSyncError::Unauthorized {
                available_tools: self.available_tools.clone(),
                reason,
            }),
            Err((_status, err)) => Ok(Some(Err(format!(
                "{} JSON-RPC error: {err}",
                view_cart_tool.name
            )))),
        }
    }

    /// Calls `get_user_details` and `list_order_history` (limit 3) in the active MCP session
    /// to verify and surface live connected Zepto account details and recent orders.
    pub async fn fetch_account_proof(
        &self,
        saved_device_id: &str,
    ) -> Result<ZeptoAccountProofReport, ZeptoSyncError> {
        if self.unauthorized {
            return Err(ZeptoSyncError::Unauthorized {
                available_tools: self.available_tools.clone(),
                reason: self
                    .unavailable_reason
                    .clone()
                    .unwrap_or_else(|| "Zepto MCP returned 401 Unauthorized".to_string()),
            });
        }
        if !self.available {
            return Err(ZeptoSyncError::Unavailable {
                available_tools: self.available_tools.clone(),
                reason: self
                    .unavailable_reason
                    .clone()
                    .unwrap_or_else(|| "Zepto MCP server unreachable".to_string()),
            });
        }

        let effective_device_id = {
            let trimmed = saved_device_id.trim();
            if trimmed.is_empty() {
                DEFAULT_ZEPTO_DEVICE_ID
            } else {
                trimmed
            }
        };

        let mut rpc_id = 400usize;
        let mut mcp_errors: Vec<String> = Vec::new();
        let mut user_name: Option<String> = None;
        let mut phone: Option<String> = None;
        let mut email: Option<String> = None;
        let mut raw_user_details: Option<Value> = None;
        let mut connected = false;

        if let Some(ref ud_tool) = self.user_details_tool {
            let mut ud_args = json!({});
            attach_device_id_if_accepted(ud_tool, &mut ud_args, effective_device_id);
            let ud_payload = json!({
                "jsonrpc": "2.0",
                "id": rpc_id,
                "method": "tools/call",
                "params": {
                    "name": ud_tool.name,
                    "arguments": ud_args
                }
            });
            rpc_id += 1;

            match self.post_rpc(&ud_payload).await {
                Ok((_sid, ud_val)) => {
                    if let Some(err_msg) = extract_tool_error(&ud_val) {
                        mcp_errors.push(format!("{} error: {err_msg}", ud_tool.name));
                    } else {
                        connected = true;
                        let parsed = extract_user_details_from_rpc(&ud_val);
                        user_name = parsed.user_name;
                        phone = parsed.phone;
                        email = parsed.email;
                        raw_user_details = Some(parsed.raw);
                    }
                }
                Err((Some(401), reason)) => {
                    return Err(ZeptoSyncError::Unauthorized {
                        available_tools: self.available_tools.clone(),
                        reason,
                    });
                }
                Err((_, err)) => {
                    mcp_errors.push(format!("{} JSON-RPC error: {err}", ud_tool.name));
                }
            }
        }

        let mut saved_addresses: Vec<ZeptoSavedAddressSummary> = Vec::new();
        let mut raw_addresses: Option<Value> = None;
        if let Some(ref get_addr_tool) = self.get_addresses_tool {
            let mut addr_args = json!({});
            attach_device_id_if_accepted(get_addr_tool, &mut addr_args, effective_device_id);
            let addr_payload = json!({
                "jsonrpc": "2.0",
                "id": rpc_id,
                "method": "tools/call",
                "params": {
                    "name": get_addr_tool.name,
                    "arguments": addr_args
                }
            });
            rpc_id += 1;

            match self.post_rpc(&addr_payload).await {
                Ok((_sid, addr_val)) => {
                    if let Some(err_msg) = extract_tool_error(&addr_val) {
                        mcp_errors.push(format!("{} error: {err_msg}", get_addr_tool.name));
                    } else {
                        connected = true;
                        let (summaries, raw_addr) =
                            extract_saved_address_summaries_from_rpc(&addr_val);
                        saved_addresses = summaries;
                        raw_addresses = Some(raw_addr);
                    }
                }
                Err((Some(401), reason)) => {
                    return Err(ZeptoSyncError::Unauthorized {
                        available_tools: self.available_tools.clone(),
                        reason,
                    });
                }
                Err((_, err)) => {
                    mcp_errors.push(format!("{} JSON-RPC error: {err}", get_addr_tool.name));
                }
            }
        }

        let mut recent_orders: Vec<ZeptoPastOrderSummary> = Vec::new();
        let mut raw_order_history: Option<Value> = None;
        if let Some(ref oh_tool) = self.order_history_tool {
            let mut oh_args = build_order_history_args(oh_tool, 3);
            attach_device_id_if_accepted(oh_tool, &mut oh_args, effective_device_id);
            let oh_payload = json!({
                "jsonrpc": "2.0",
                "id": rpc_id,
                "method": "tools/call",
                "params": {
                    "name": oh_tool.name,
                    "arguments": oh_args
                }
            });

            match self.post_rpc(&oh_payload).await {
                Ok((_sid, oh_val)) => {
                    if let Some(err_msg) = extract_tool_error(&oh_val) {
                        mcp_errors.push(format!("{} error: {err_msg}", oh_tool.name));
                    } else {
                        connected = true;
                        let (mut orders, raw_hist) = extract_order_history_from_rpc(&oh_val);
                        orders.truncate(3);
                        recent_orders = orders;
                        raw_order_history = Some(raw_hist);
                    }
                }
                Err((Some(401), reason)) => {
                    return Err(ZeptoSyncError::Unauthorized {
                        available_tools: self.available_tools.clone(),
                        reason,
                    });
                }
                Err((_, err)) => {
                    mcp_errors.push(format!("{} JSON-RPC error: {err}", oh_tool.name));
                }
            }
        }

        if user_name.is_some()
            || phone.is_some()
            || !saved_addresses.is_empty()
            || !recent_orders.is_empty()
        {
            connected = true;
        }

        Ok(ZeptoAccountProofReport {
            connected,
            user_name,
            phone,
            email,
            saved_addresses,
            recent_orders,
            available_tools: self.available_tools.clone(),
            mcp_error: (!mcp_errors.is_empty()).then(|| mcp_errors.join(" | ")),
            raw_user_details,
            raw_addresses,
            raw_order_history,
        })
    }

    /// Calls `check_payment_status` and `get_order_detail` (falling back to the latest order
    /// from `list_order_history`) in the active MCP session to return live fulfillment progress.
    pub async fn fetch_order_status(
        &self,
        order_id: Option<&str>,
        saved_device_id: &str,
    ) -> Result<ZeptoOrderStatusReport, ZeptoSyncError> {
        if self.unauthorized {
            return Err(ZeptoSyncError::Unauthorized {
                available_tools: self.available_tools.clone(),
                reason: self
                    .unavailable_reason
                    .clone()
                    .unwrap_or_else(|| "Zepto MCP returned 401 Unauthorized".to_string()),
            });
        }
        if !self.available {
            return Err(ZeptoSyncError::Unavailable {
                available_tools: self.available_tools.clone(),
                reason: self
                    .unavailable_reason
                    .clone()
                    .unwrap_or_else(|| "Zepto MCP server unreachable".to_string()),
            });
        }

        let effective_device_id = {
            let trimmed = saved_device_id.trim();
            if trimmed.is_empty() {
                DEFAULT_ZEPTO_DEVICE_ID
            } else {
                trimmed
            }
        };

        let mut rpc_id = 500usize;
        let mut mcp_errors: Vec<String> = Vec::new();
        let mut resolved_order_id = order_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let mut payment_status: Option<String> = None;
        let mut raw_payment_status: Option<Value> = None;

        if let Some(ref ps_tool) = self.payment_status_tool {
            let ps_args =
                build_order_lookup_args(ps_tool, resolved_order_id.as_deref(), effective_device_id);
            let ps_payload = json!({
                "jsonrpc": "2.0",
                "id": rpc_id,
                "method": "tools/call",
                "params": {
                    "name": ps_tool.name,
                    "arguments": ps_args
                }
            });
            rpc_id += 1;

            match self.post_rpc(&ps_payload).await {
                Ok((_sid, ps_val)) => {
                    if let Some(err_msg) = extract_tool_error(&ps_val) {
                        mcp_errors.push(format!("{} error: {err_msg}", ps_tool.name));
                    } else {
                        let parsed = extract_payment_status_from_rpc(&ps_val);
                        if payment_status.is_none() {
                            payment_status = parsed.payment_status;
                        }
                        if resolved_order_id.is_none() {
                            resolved_order_id = parsed.order_id;
                        }
                        raw_payment_status = Some(parsed.raw);
                    }
                }
                Err((Some(401), reason)) => {
                    return Err(ZeptoSyncError::Unauthorized {
                        available_tools: self.available_tools.clone(),
                        reason,
                    });
                }
                Err((_, err)) => {
                    mcp_errors.push(format!("{} JSON-RPC error: {err}", ps_tool.name));
                }
            }
        }

        let mut latest_history_order: Option<ZeptoPastOrderSummary> = None;
        if resolved_order_id.is_none() {
            if let Some(ref oh_tool) = self.order_history_tool {
                let mut oh_args = build_order_history_args(oh_tool, 1);
                attach_device_id_if_accepted(oh_tool, &mut oh_args, effective_device_id);
                let oh_payload = json!({
                    "jsonrpc": "2.0",
                    "id": rpc_id,
                    "method": "tools/call",
                    "params": {
                        "name": oh_tool.name,
                        "arguments": oh_args
                    }
                });
                rpc_id += 1;

                if let Ok((_sid, oh_val)) = self.post_rpc(&oh_payload).await {
                    if extract_tool_error(&oh_val).is_none() {
                        let (orders, _) = extract_order_history_from_rpc(&oh_val);
                        if let Some(first) = orders.into_iter().next() {
                            resolved_order_id = Some(first.order_id.clone());
                            latest_history_order = Some(first);
                        }
                    }
                }
            }
        }

        let mut order_status: Option<String> = None;
        let mut total_paid: Option<f64> = None;
        let mut eta: Option<String> = None;
        let mut rider_info: Option<String> = None;
        let mut items: Vec<LiveZeptoCartItem> = Vec::new();
        let mut fees: Vec<LiveZeptoCartFee> = Vec::new();
        let mut raw_order_detail: Option<Value> = None;

        if let Some(ref od_tool) = self.order_detail_tool {
            let od_args =
                build_order_lookup_args(od_tool, resolved_order_id.as_deref(), effective_device_id);
            let od_payload = json!({
                "jsonrpc": "2.0",
                "id": rpc_id,
                "method": "tools/call",
                "params": {
                    "name": od_tool.name,
                    "arguments": od_args
                }
            });
            rpc_id += 1;

            match self.post_rpc(&od_payload).await {
                Ok((_sid, od_val)) => {
                    if let Some(err_msg) = extract_tool_error(&od_val) {
                        mcp_errors.push(format!("{} error: {err_msg}", od_tool.name));
                    } else {
                        let parsed = extract_order_detail_from_rpc(&od_val);
                        if resolved_order_id.is_none() {
                            resolved_order_id = parsed.order_id;
                        }
                        order_status = parsed.order_status;
                        if payment_status.is_none() {
                            payment_status = parsed.payment_status;
                        }
                        total_paid = parsed.total_paid;
                        eta = parsed.eta;
                        rider_info = parsed.rider_info;
                        items = parsed.items;
                        fees = parsed.fees;
                        raw_order_detail = Some(parsed.raw);
                    }
                }
                Err((Some(401), reason)) => {
                    return Err(ZeptoSyncError::Unauthorized {
                        available_tools: self.available_tools.clone(),
                        reason,
                    });
                }
                Err((_, err)) => {
                    mcp_errors.push(format!("{} JSON-RPC error: {err}", od_tool.name));
                }
            }
        }

        // Fall back to latest order from list_order_history if order_detail did not yield status or total
        if (order_status.is_none() || total_paid.is_none()) && latest_history_order.is_none() {
            if let Some(ref oh_tool) = self.order_history_tool {
                let mut oh_args = build_order_history_args(oh_tool, 3);
                attach_device_id_if_accepted(oh_tool, &mut oh_args, effective_device_id);
                let oh_payload = json!({
                    "jsonrpc": "2.0",
                    "id": rpc_id,
                    "method": "tools/call",
                    "params": {
                        "name": oh_tool.name,
                        "arguments": oh_args
                    }
                });

                if let Ok((_sid, oh_val)) = self.post_rpc(&oh_payload).await {
                    if extract_tool_error(&oh_val).is_none() {
                        let (orders, _) = extract_order_history_from_rpc(&oh_val);
                        latest_history_order = if let Some(ref target_id) = resolved_order_id {
                            orders
                                .iter()
                                .find(|o| o.order_id == *target_id)
                                .cloned()
                                .or_else(|| orders.into_iter().next())
                        } else {
                            orders.into_iter().next()
                        };
                    }
                }
            }
        }

        if let Some(ref hist) = latest_history_order {
            if resolved_order_id.is_none() {
                resolved_order_id = Some(hist.order_id.clone());
            }
            if order_status.is_none() {
                order_status = hist.status.clone();
            }
            if total_paid.is_none() {
                total_paid = hist.total_amount;
            }
        }

        if total_paid.is_none() && !items.is_empty() {
            let sum_items: f64 = items.iter().map(|i| i.line_total).sum();
            let sum_fees: f64 = fees.iter().map(|f| f.amount).sum();
            let calc = ((sum_items + sum_fees) * 100.0).round() / 100.0;
            if calc > 0.0 {
                total_paid = Some(calc);
            }
        }

        let fulfillment_stage =
            normalize_fulfillment_stage(order_status.as_deref(), payment_status.as_deref());

        Ok(ZeptoOrderStatusReport {
            order_id: resolved_order_id,
            payment_status,
            order_status,
            fulfillment_stage,
            eta,
            rider_info,
            total_paid,
            items,
            fees,
            tracking_url: "https://www.zepto.com/orders".to_string(),
            tracking_note: "Live GPS map tracking is also available inside the Zepto mobile app.".to_string(),
            available_tools: self.available_tools.clone(),
            mcp_error: (!mcp_errors.is_empty()).then(|| mcp_errors.join(" | ")),
            raw_payment_status,
            raw_order_detail,
        })
    }

    async fn post_notification(&self, payload: &Value) -> Result<(), (Option<u16>, String)> {
        let resp = self
            .transport
            .post_json(
                &self.mcp_url,
                self.session_id.as_deref(),
                self.bearer_token.as_deref(),
                payload,
            )
            .await
            .map_err(|e| (None, e))?;

        if !(200..300).contains(&resp.status) {
            return Err((Some(resp.status), format!("unexpected status: {}", resp.status)));
        }
        Ok(())
    }

    async fn post_rpc(&self, payload: &Value) -> Result<(Option<String>, Value), (Option<u16>, String)> {
        let resp = self
            .transport
            .post_json(
                &self.mcp_url,
                self.session_id.as_deref(),
                self.bearer_token.as_deref(),
                payload,
            )
            .await
            .map_err(|e| (None, e))?;

        if !(200..300).contains(&resp.status) {
            let body_snippet = resp.body.trim();
            return Err((
                Some(resp.status),
                if body_snippet.is_empty() {
                    format!("HTTP {}", resp.status)
                } else {
                    format!("HTTP {}: {body_snippet}", resp.status)
                },
            ));
        }

        let parsed = if resp.content_type.contains("text/event-stream") {
            parse_sse_json(&resp.body).map_err(|e| (Some(resp.status), e))?
        } else {
            serde_json::from_str::<Value>(&resp.body)
                .map_err(|e| (Some(resp.status), format!("json parse error: {e} ({})", resp.body.trim())))?
        };

        if let Some(err) = parsed.get("error") {
            return Err((Some(resp.status), err.to_string()));
        }

        Ok((resp.session_id, parsed))
    }
}

pub fn base64url_nopad(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity((input.len() * 4).div_ceil(3));
    let mut i = 0;
    while i < input.len() {
        let b0 = input[i] as u32;
        let b1 = if i + 1 < input.len() { input[i + 1] as u32 } else { 0 };
        let b2 = if i + 2 < input.len() { input[i + 2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;

        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if i + 1 < input.len() {
            out.push(TABLE[((triple >> 6) & 0x3f) as usize] as char);
        }
        if i + 2 < input.len() {
            out.push(TABLE[(triple & 0x3f) as usize] as char);
        }
        i += 3;
    }
    out
}

pub fn generate_pkce_and_state() -> (String, String, String) {
    let mut verifier_bytes = [0u8; 32];
    let mut state_bytes = [0u8; 24];
    rand::thread_rng().fill_bytes(&mut verifier_bytes);
    rand::thread_rng().fill_bytes(&mut state_bytes);

    let code_verifier = base64url_nopad(&verifier_bytes);
    let challenge_digest = Sha256::digest(code_verifier.as_bytes());
    let code_challenge = base64url_nopad(&challenge_digest);
    let state = base64url_nopad(&state_bytes);
    (state, code_verifier, code_challenge)
}

pub fn has_whitelisted_zepto_client_id() -> bool {
    std::env::var("ZEPTO_CLIENT_ID")
        .ok()
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false)
}

#[derive(Debug, Clone)]
pub struct ZeptoOAuthEndpoints {
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub client_id: String,
    pub scope: Option<String>,
    pub client_registered: bool,
    pub registration_error: Option<String>,
}

pub fn build_zepto_item_search_url(item_name: &str, brand: &str) -> String {
    let query_text = [brand.trim(), item_name.trim()]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let clean_query = if query_text.is_empty() {
        "groceries".to_string()
    } else {
        query_text
    };
    let mut url = reqwest::Url::parse("https://www.zeptonow.com/search")
        .unwrap_or_else(|_| reqwest::Url::parse(ZEPTO_DIRECT_URL).unwrap());
    url.query_pairs_mut().append_pair("query", &clean_query);
    url.to_string()
}

pub fn build_zepto_search_handoff_url(_items: &[SmartCartItem]) -> String {
    ZEPTO_DIRECT_URL.to_string()
}

pub fn mcp_origin(mcp_url: &str) -> String {
    let trimmed = mcp_url.trim();
    let effective = if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("disabled")
        || trimmed.eq_ignore_ascii_case("offline")
    {
        DEFAULT_ZEPTO_MCP_URL
    } else {
        trimmed
    };
    if let Ok(parsed) = reqwest::Url::parse(effective) {
        let scheme = parsed.scheme();
        if let Some(host) = parsed.host_str() {
            return match parsed.port() {
                Some(port) => format!("{scheme}://{host}:{port}"),
                None => format!("{scheme}://{host}"),
            };
        }
    }
    "https://mcp.zepto.co.in".to_string()
}

pub async fn discover_zepto_oauth(
    mcp_url: &str,
    redirect_uri: &str,
    transport: &dyn McpHttpTransport,
) -> ZeptoOAuthEndpoints {
    let origin = mcp_origin(mcp_url);
    let mut auth_server = origin.clone();

    let env_auth = std::env::var("ZEPTO_OAUTH_AUTH_URL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let env_token = std::env::var("ZEPTO_OAUTH_TOKEN_URL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let env_client_id = std::env::var("ZEPTO_CLIENT_ID")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let mut authorization_endpoint = env_auth.unwrap_or_else(|| format!("{origin}/authorize"));
    let mut token_endpoint = env_token.unwrap_or_else(|| format!("{origin}/token"));
    let mut registration_endpoint: Option<String> = None;
    let mut scope: Option<String> = None;

    let skip_network = mcp_url.trim().eq_ignore_ascii_case("disabled")
        || mcp_url.trim().eq_ignore_ascii_case("offline");
    let is_real_zepto_host = mcp_url.to_ascii_lowercase().contains("zepto.co.in");

    if env_client_id.is_none() && (skip_network || is_real_zepto_host) {
        return ZeptoOAuthEndpoints {
            authorization_endpoint: String::new(),
            token_endpoint: String::new(),
            client_id: "finpulse-sandbox".to_string(),
            scope: Some("sandbox".to_string()),
            client_registered: false,
            registration_error: Some(
                "ZEPTO_CLIENT_ID is not configured; using local sandbox Zepto session instead of auth.zepto.co.in."
                    .to_string(),
            ),
        };
    }

    if !skip_network {
        // RFC 9728 protected resource metadata
        let pr_url = format!("{origin}/.well-known/oauth-protected-resource");
        if let Ok(resp) = transport.get_json(&pr_url).await {
            if (200..300).contains(&resp.status) {
                if let Ok(v) = serde_json::from_str::<Value>(&resp.body) {
                    if let Some(as_url) = v
                        .get("authorization_servers")
                        .and_then(Value::as_array)
                        .and_then(|arr| arr.first())
                        .and_then(Value::as_str)
                    {
                        auth_server = as_url.trim_end_matches('/').to_string();
                    }
                    if let Some(scopes) = v.get("scopes_supported").and_then(Value::as_array) {
                        let joined: Vec<&str> =
                            scopes.iter().filter_map(Value::as_str).collect();
                        if !joined.is_empty() {
                            scope = Some(joined.join(" "));
                        }
                    }
                }
            }
        }

        // RFC 8414 authorization server metadata
        let as_url = format!("{auth_server}/.well-known/oauth-authorization-server");
        if let Ok(resp) = transport.get_json(&as_url).await {
            if (200..300).contains(&resp.status) {
                if let Ok(v) = serde_json::from_str::<Value>(&resp.body) {
                    if let Some(ep) = v.get("authorization_endpoint").and_then(Value::as_str) {
                        authorization_endpoint = ep.to_string();
                    }
                    if let Some(ep) = v.get("token_endpoint").and_then(Value::as_str) {
                        token_endpoint = ep.to_string();
                    }
                    if let Some(ep) = v.get("registration_endpoint").and_then(Value::as_str) {
                        registration_endpoint = Some(ep.to_string());
                    }
                    if scope.is_none() {
                        if let Some(scopes) = v.get("scopes_supported").and_then(Value::as_array) {
                            let joined: Vec<&str> =
                                scopes.iter().filter_map(Value::as_str).collect();
                            if !joined.is_empty() {
                                scope = Some(joined.join(" "));
                            }
                        }
                    }
                }
            }
        }
    }

    let points_to_zepto_auth = auth_server.to_ascii_lowercase().contains("zepto.co.in")
        || authorization_endpoint.to_ascii_lowercase().contains("zepto.co.in");

    if env_client_id.is_none() && points_to_zepto_auth {
        return ZeptoOAuthEndpoints {
            authorization_endpoint: String::new(),
            token_endpoint: String::new(),
            client_id: "finpulse-sandbox".to_string(),
            scope: Some("sandbox".to_string()),
            client_registered: false,
            registration_error: Some(
                "ZEPTO_CLIENT_ID is not configured; using local sandbox Zepto session instead of auth.zepto.co.in."
                    .to_string(),
            ),
        };
    }

    let mut client_id = env_client_id.unwrap_or_else(|| "finpulse-ai".to_string());
    let mut client_registered = client_id != "finpulse-ai";
    let mut registration_error: Option<String> = None;

    if !client_registered {
        if skip_network {
            registration_error = Some("Zepto MCP is running in offline/disabled mode".to_string());
        } else if let Some(reg_url) = registration_endpoint {
            let reg_payload = json!({
                "client_name": "FinPulse AI",
                "redirect_uris": [redirect_uri],
                "grant_types": ["authorization_code", "refresh_token"],
                "response_types": ["code"],
                "token_endpoint_auth_method": "none"
            });
            match transport.post_json(&reg_url, None, None, &reg_payload).await {
                Ok(reg_resp) if (200..300).contains(&reg_resp.status) => {
                    if let Ok(v) = serde_json::from_str::<Value>(&reg_resp.body) {
                        if let Some(cid) = v.get("client_id").and_then(Value::as_str) {
                            if !cid.trim().is_empty() {
                                client_id = cid.to_string();
                                client_registered = true;
                            }
                        }
                    }
                    if !client_registered {
                        registration_error = Some(
                            "Zepto OAuth dynamic client registration did not return a client_id"
                                .to_string(),
                        );
                    }
                }
                Ok(reg_resp) => {
                    let body_trim = reg_resp.body.trim();
                    let snippet = if body_trim.len() > 180 {
                        format!("{}...", &body_trim[..180])
                    } else {
                        body_trim.to_string()
                    };
                    registration_error = Some(format!(
                        "Zepto OAuth client registration rejected (HTTP {}): {}",
                        reg_resp.status,
                        if snippet.is_empty() { "invalid_client" } else { &snippet }
                    ));
                }
                Err(err) => {
                    registration_error = Some(format!(
                        "Zepto OAuth dynamic client registration failed: {err}"
                    ));
                }
            }
        } else {
            registration_error = Some(
                "Zepto OAuth server does not allow dynamic client registration and no ZEPTO_CLIENT_ID is configured (unwhitelisted client would trigger invalid_client)"
                    .to_string(),
            );
        }
    }

    ZeptoOAuthEndpoints {
        authorization_endpoint,
        token_endpoint,
        client_id,
        scope,
        client_registered,
        registration_error,
    }
}

pub fn build_zepto_authorize_url(
    endpoints: &ZeptoOAuthEndpoints,
    redirect_uri: &str,
    state: &str,
    code_challenge: &str,
) -> String {
    if endpoints.authorization_endpoint.trim().is_empty() {
        return String::new();
    }
    let Ok(mut url) = reqwest::Url::parse(&endpoints.authorization_endpoint) else {
        return String::new();
    };
    {
        let mut qp = url.query_pairs_mut();
        qp.append_pair("response_type", "code")
            .append_pair("client_id", &endpoints.client_id)
            .append_pair("redirect_uri", redirect_uri)
            .append_pair("state", state)
            .append_pair("code_challenge", code_challenge)
            .append_pair("code_challenge_method", "S256");
        if let Some(ref s) = endpoints.scope {
            qp.append_pair("scope", s);
        }
    }
    url.to_string()
}

#[derive(Debug, Clone)]
pub struct OAuthTokenExchangeResult {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub token_type: String,
    pub scope: Option<String>,
    pub expires_in: Option<i64>,
}

pub async fn exchange_zepto_oauth_code(
    token_endpoint: &str,
    client_id: &str,
    code: &str,
    redirect_uri: &str,
    code_verifier: &str,
    transport: &dyn McpHttpTransport,
) -> Result<OAuthTokenExchangeResult, String> {
    let form = [
        ("grant_type", "authorization_code"),
        ("client_id", client_id),
        ("code", code),
        ("redirect_uri", redirect_uri),
        ("code_verifier", code_verifier),
    ];

    let resp = transport.post_form(token_endpoint, &form).await?;
    if !(200..300).contains(&resp.status) {
        return Err(format!(
            "Zepto OAuth token exchange failed ({}): {}",
            resp.status, resp.body
        ));
    }

    let val: Value = serde_json::from_str(&resp.body)
        .map_err(|e| format!("Invalid OAuth token response JSON: {e}"))?;

    let access_token = val
        .get("access_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "OAuth response missing access_token".to_string())?
        .to_string();

    Ok(OAuthTokenExchangeResult {
        access_token,
        refresh_token: val
            .get("refresh_token")
            .and_then(Value::as_str)
            .map(str::to_string),
        token_type: val
            .get("token_type")
            .and_then(Value::as_str)
            .unwrap_or("Bearer")
            .to_string(),
        scope: val.get("scope").and_then(Value::as_str).map(str::to_string),
        expires_in: val.get("expires_in").and_then(Value::as_i64),
    })
}

fn parse_sse_json(raw: &str) -> Result<Value, String> {
    let mut last_json = None;
    for line in raw.lines() {
        let trimmed = line.trim();
        if let Some(data) = trimmed.strip_prefix("data:") {
            let data = data.trim();
            if data == "[DONE]" || data.is_empty() {
                continue;
            }
            if let Ok(v) = serde_json::from_str::<Value>(data) {
                last_json = Some(v);
            }
        }
    }
    last_json.ok_or_else(|| "no JSON data event in SSE stream".to_string())
}

fn parse_tool_spec(tool_val: &Value) -> Option<McpToolSpec> {
    let name = tool_val
        .get("name")
        .and_then(Value::as_str)?
        .trim()
        .to_string();
    if name.is_empty() {
        return None;
    }
    let schema = tool_val.get("inputSchema");
    let properties = schema
        .and_then(|s| s.get("properties"))
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let required = schema
        .and_then(|s| s.get("required"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    Some(McpToolSpec {
        name,
        properties,
        required,
        raw_schema: schema.cloned().unwrap_or(Value::Null),
    })
}

fn extract_all_tool_names(val: &Value) -> Vec<String> {
    val.get("result")
        .and_then(|r| r.get("tools"))
        .and_then(Value::as_array)
        .map(|tools| {
            tools
                .iter()
                .filter_map(|t| t.get("name").and_then(Value::as_str))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn extract_search_tool_spec(val: &Value) -> Option<McpToolSpec> {
    let tools = val.get("result")?.get("tools")?.as_array()?;
    let specs: Vec<McpToolSpec> = tools.iter().filter_map(parse_tool_spec).collect();
    let preferred = [
        "search_products",
        "search",
        "search_items",
        "product_search",
        "find_products",
    ];
    for cand in preferred {
        if let Some(found) = specs.iter().find(|s| s.name.eq_ignore_ascii_case(cand)) {
            return Some(found.clone());
        }
    }
    specs.into_iter().find(|s| {
        let low = s.name.to_ascii_lowercase();
        low.contains("search") || low.contains("product") || low.contains("catalog")
    })
}

fn extract_cart_tool_spec(val: &Value) -> Option<McpToolSpec> {
    let tools = val.get("result")?.get("tools")?.as_array()?;
    let specs: Vec<McpToolSpec> = tools.iter().filter_map(parse_tool_spec).collect();
    let preferred = [
        "update_cart",
        "add_to_cart",
        "add_item_to_cart",
        "add_cart_item",
        "cart_add",
        "add_item",
    ];
    for cand in preferred {
        if let Some(found) = specs.iter().find(|s| s.name.eq_ignore_ascii_case(cand)) {
            return Some(found.clone());
        }
    }
    specs.into_iter().find(|s| {
        let low = s.name.to_ascii_lowercase();
        low.contains("cart") && (low.contains("update") || low.contains("add") || low.contains("item"))
    })
}

fn extract_view_cart_tool_spec(val: &Value) -> Option<McpToolSpec> {
    let tools = val.get("result")?.get("tools")?.as_array()?;
    let specs: Vec<McpToolSpec> = tools.iter().filter_map(parse_tool_spec).collect();
    let preferred = ["view_cart", "get_cart", "fetch_cart"];
    for cand in preferred {
        if let Some(found) = specs.iter().find(|s| s.name.eq_ignore_ascii_case(cand)) {
            return Some(found.clone());
        }
    }
    specs.into_iter().find(|s| {
        let low = s.name.to_ascii_lowercase();
        low.contains("cart") && (low.contains("view") || low.contains("get") || low.contains("fetch"))
    })
}

fn extract_get_addresses_tool_spec(val: &Value) -> Option<McpToolSpec> {
    let tools = val.get("result")?.get("tools")?.as_array()?;
    let specs: Vec<McpToolSpec> = tools.iter().filter_map(parse_tool_spec).collect();
    let preferred = [
        "list_saved_addresses",
        "get_saved_addresses",
        "get_addresses",
        "saved_addresses",
    ];
    for cand in preferred {
        if let Some(found) = specs.iter().find(|s| s.name.eq_ignore_ascii_case(cand)) {
            return Some(found.clone());
        }
    }
    specs.into_iter().find(|s| {
        let low = s.name.to_ascii_lowercase();
        low.contains("address") && (low.contains("list") || low.contains("get") || low.contains("fetch"))
    })
}

fn extract_select_address_tool_spec(val: &Value) -> Option<McpToolSpec> {
    let tools = val.get("result")?.get("tools")?.as_array()?;
    let specs: Vec<McpToolSpec> = tools.iter().filter_map(parse_tool_spec).collect();
    let preferred = [
        "select_saved_address",
        "set_saved_address",
        "select_address",
        "set_address",
    ];
    for cand in preferred {
        if let Some(found) = specs.iter().find(|s| s.name.eq_ignore_ascii_case(cand)) {
            return Some(found.clone());
        }
    }
    specs.into_iter().find(|s| {
        let low = s.name.to_ascii_lowercase();
        low.contains("address") && (low.contains("select") || low.contains("set") || low.contains("choose"))
    })
}

fn extract_serviceability_tool_spec(val: &Value) -> Option<McpToolSpec> {
    let tools = val.get("result")?.get("tools")?.as_array()?;
    let specs: Vec<McpToolSpec> = tools.iter().filter_map(parse_tool_spec).collect();
    let preferred = [
        "get_location_serviceability",
        "check_serviceability",
        "location_serviceability",
    ];
    for cand in preferred {
        if let Some(found) = specs.iter().find(|s| s.name.eq_ignore_ascii_case(cand)) {
            return Some(found.clone());
        }
    }
    specs.into_iter().find(|s| {
        let low = s.name.to_ascii_lowercase();
        low.contains("serviceability")
    })
}

fn extract_select_store_tool_spec(val: &Value) -> Option<McpToolSpec> {
    let tools = val.get("result")?.get("tools")?.as_array()?;
    let specs: Vec<McpToolSpec> = tools.iter().filter_map(parse_tool_spec).collect();
    let preferred = ["select_store", "set_store"];
    for cand in preferred {
        if let Some(found) = specs.iter().find(|s| s.name.eq_ignore_ascii_case(cand)) {
            return Some(found.clone());
        }
    }
    specs.into_iter().find(|s| {
        let low = s.name.to_ascii_lowercase();
        low.contains("store") && (low.contains("select") || low.contains("set"))
    })
}

fn find_tool_spec(
    val: &Value,
    preferred: &[&str],
    predicate: impl Fn(&str) -> bool,
) -> Option<McpToolSpec> {
    let tools = val.get("result")?.get("tools")?.as_array()?;
    let specs: Vec<McpToolSpec> = tools.iter().filter_map(parse_tool_spec).collect();
    for cand in preferred {
        if let Some(found) = specs.iter().find(|s| s.name.eq_ignore_ascii_case(cand)) {
            return Some(found.clone());
        }
    }
    specs.into_iter().find(|s| {
        let low = s.name.to_ascii_lowercase();
        predicate(&low)
    })
}

fn extract_user_details_tool_spec(val: &Value) -> Option<McpToolSpec> {
    find_tool_spec(
        val,
        &[
            "get_user_details",
            "user_details",
            "get_profile",
            "get_user_profile",
            "me",
        ],
        |low| low.contains("user") && (low.contains("detail") || low.contains("profile") || low.contains("get")),
    )
}

fn extract_order_history_tool_spec(val: &Value) -> Option<McpToolSpec> {
    find_tool_spec(
        val,
        &[
            "list_order_history",
            "get_order_history",
            "order_history",
            "list_orders",
            "get_orders",
        ],
        |low| low.contains("order") && (low.contains("history") || low.contains("list")),
    )
}

fn extract_past_order_items_tool_spec(val: &Value) -> Option<McpToolSpec> {
    find_tool_spec(
        val,
        &[
            "get_past_order_items",
            "past_order_items",
            "get_frequent_items",
            "get_previously_bought_items",
        ],
        |low| (low.contains("past") || low.contains("frequent")) && low.contains("item"),
    )
}

fn extract_product_details_tool_spec(val: &Value) -> Option<McpToolSpec> {
    find_tool_spec(
        val,
        &[
            "get_product_details",
            "get_product_detail",
            "product_details",
            "product_detail",
        ],
        |low| low.contains("product") && low.contains("detail"),
    )
}

fn extract_payment_status_tool_spec(val: &Value) -> Option<McpToolSpec> {
    find_tool_spec(
        val,
        &[
            "check_payment_status",
            "get_payment_status",
            "payment_status",
            "verify_payment_status",
        ],
        |low| low.contains("payment") && low.contains("status"),
    )
}

fn extract_order_detail_tool_spec(val: &Value) -> Option<McpToolSpec> {
    find_tool_spec(
        val,
        &[
            "get_order_detail",
            "get_order_details",
            "order_detail",
            "order_details",
            "track_order",
        ],
        |low| low.contains("order") && (low.contains("detail") || low.contains("track")),
    )
}

fn build_order_history_args(spec: &McpToolSpec, limit: usize) -> Value {
    let mut map = serde_json::Map::new();
    for key in ["limit", "pageSize", "page_size", "count", "maxResults"] {
        if spec.properties.contains_key(key) {
            map.insert(key.to_string(), json!(limit));
            return Value::Object(map);
        }
    }
    if spec.properties.is_empty() || spec.properties.contains_key("limit") {
        map.insert("limit".to_string(), json!(limit));
    }
    Value::Object(map)
}

fn build_order_lookup_args(spec: &McpToolSpec, order_id: Option<&str>, device_id: &str) -> Value {
    let mut map = serde_json::Map::new();
    if let Some(oid) = order_id.map(str::trim).filter(|s| !s.is_empty()) {
        let mut matched = false;
        for ok in [
            "orderId",
            "order_id",
            "paymentOrderId",
            "payment_order_id",
            "orderNumber",
            "order_number",
            "id",
        ] {
            if spec.properties.contains_key(ok) || spec.required.iter().any(|r| r == ok) {
                map.insert(ok.to_string(), schema_typed_id_value(&spec.properties, ok, oid));
                matched = true;
            }
        }
        if !matched && !spec.properties.contains_key("order_id") {
            map.insert("orderId".to_string(), json!(oid));
        }
    }
    let mut out = Value::Object(map);
    attach_device_id_if_accepted(spec, &mut out, device_id);
    out
}

fn unwrap_rpc_result_json(val: &Value) -> (Value, Vec<String>) {
    let Some(result) = val.get("result") else {
        return (Value::Null, Vec::new());
    };
    let mut raw_json = result.clone();
    let mut texts = Vec::new();
    if let Some(content) = result.get("content").and_then(Value::as_array) {
        for entry in content {
            if let Some(text) = entry.get("text").and_then(Value::as_str) {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    texts.push(trimmed.to_string());
                    if let Some(inner) = try_parse_embedded_json(trimmed) {
                        raw_json = inner;
                    }
                }
            }
        }
    }
    (raw_json, texts)
}

fn extract_text_kv(texts: &[String], labels: &[&str]) -> Option<String> {
    for block in texts {
        for line in block.lines() {
            let cleaned = line.replace("**", "").trim().to_string();
            let low = cleaned.to_ascii_lowercase();
            for label in labels {
                if let Some(rest) = cleaned.split_once(':') {
                    let key_low = rest.0.trim().trim_start_matches(['-', '*', '•', ' ']).to_ascii_lowercase();
                    if key_low == *label || key_low.contains(label) {
                        let val = rest.1.trim();
                        if !val.is_empty() {
                            return Some(val.to_string());
                        }
                    }
                } else if low.contains(label) {
                    continue;
                }
            }
        }
    }
    None
}

struct ParsedUserDetails {
    user_name: Option<String>,
    phone: Option<String>,
    email: Option<String>,
    raw: Value,
}

fn extract_user_details_from_rpc(val: &Value) -> ParsedUserDetails {
    let (raw, texts) = unwrap_rpc_result_json(val);
    let user_name = extract_preview_string_field(
        &raw,
        &[
            "fullName",
            "full_name",
            "name",
            "userName",
            "user_name",
            "customerName",
            "firstName",
        ],
    )
    .or_else(|| extract_text_kv(&texts, &["name", "full name", "customer"]));

    let phone = extract_preview_string_field(
        &raw,
        &[
            "phoneNumber",
            "phone_number",
            "mobileNumber",
            "mobile_number",
            "phone",
            "mobile",
        ],
    )
    .or_else(|| extract_text_kv(&texts, &["phone", "mobile", "contact"]));

    let email = extract_preview_string_field(&raw, &["email", "emailAddress", "email_address"])
        .or_else(|| extract_text_kv(&texts, &["email"]));

    ParsedUserDetails {
        user_name,
        phone,
        email,
        raw,
    }
}

fn extract_order_amount_rupees(val: &Value) -> Option<f64> {
    let map = val.as_object()?;
    read_normalized_money_field(
        map,
        &[
            "formattedTotal",
            "formattedAmount",
            "displayTotal",
            "totalDisplay",
            "grandTotalInPaise",
            "totalAmountInPaise",
            "payableAmountInPaise",
            "amountInPaise",
            "grandTotal",
            "grand_total",
            "totalAmount",
            "total_amount",
            "payableAmount",
            "payable_amount",
            "billAmount",
            "amount",
            "total",
        ],
    )
}

fn parse_order_history_array(arr: &[Value], out: &mut Vec<ZeptoPastOrderSummary>) {
    for entry in arr {
        let Some(map) = entry.as_object() else {
            continue;
        };
        let order_id = read_id_field(
            map,
            &[
                "orderId",
                "order_id",
                "orderNumber",
                "order_number",
                "code",
                "id",
            ],
        );
        let Some(oid) = order_id else {
            continue;
        };
        let status = map
            .get("status")
            .or_else(|| map.get("orderStatus"))
            .or_else(|| map.get("order_status"))
            .or_else(|| map.get("state"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let ordered_at = map
            .get("orderedAt")
            .or_else(|| map.get("ordered_at"))
            .or_else(|| map.get("createdAt"))
            .or_else(|| map.get("created_at"))
            .or_else(|| map.get("orderDate"))
            .or_else(|| map.get("order_date"))
            .or_else(|| map.get("date"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let total_amount = extract_order_amount_rupees(entry);
        let item_count = extract_cart_count_from_value(entry);
        let summary = map
            .get("summary")
            .or_else(|| map.get("title"))
            .or_else(|| map.get("description"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        out.push(ZeptoPastOrderSummary {
            order_id: oid,
            status,
            ordered_at,
            total_amount,
            item_count,
            summary,
        });
    }
}

fn collect_order_history_from_value(val: &Value, out: &mut Vec<ZeptoPastOrderSummary>) {
    if let Some(arr) = val.as_array() {
        parse_order_history_array(arr, out);
        return;
    }
    if let Some(map) = val.as_object() {
        for key in [
            "orders",
            "orderHistory",
            "order_history",
            "pastOrders",
            "data",
            "items",
            "results",
        ] {
            if let Some(sub) = map.get(key) {
                collect_order_history_from_value(sub, out);
                if !out.is_empty() {
                    return;
                }
            }
        }
    }
}

fn extract_order_history_from_rpc(val: &Value) -> (Vec<ZeptoPastOrderSummary>, Value) {
    let (raw, texts) = unwrap_rpc_result_json(val);
    let mut orders = Vec::new();
    collect_order_history_from_value(&raw, &mut orders);
    if orders.is_empty() {
        for block in &texts {
            for line in block.lines() {
                let cleaned = line.replace("**", "").trim().to_string();
                if let Some(oid) = extract_id_from_plain_text(
                    &cleaned,
                    &["order id", "order_id", "orderid", "order #", "order:"],
                ) {
                    let amt = extract_cart_subtotal_from_text(&cleaned);
                    orders.push(ZeptoPastOrderSummary {
                        order_id: oid,
                        status: None,
                        ordered_at: None,
                        total_amount: amt,
                        item_count: None,
                        summary: Some(cleaned),
                    });
                }
            }
        }
    }
    (orders, raw)
}

struct ParsedPaymentStatus {
    order_id: Option<String>,
    payment_status: Option<String>,
    raw: Value,
}

fn extract_payment_status_from_rpc(val: &Value) -> ParsedPaymentStatus {
    let (raw, texts) = unwrap_rpc_result_json(val);
    let order_id = raw
        .as_object()
        .and_then(|m| read_id_field(m, &["orderId", "order_id", "paymentOrderId", "id"]));
    let payment_status = extract_preview_string_field(
        &raw,
        &[
            "paymentStatus",
            "payment_status",
            "transactionStatus",
            "txnStatus",
            "status",
            "state",
        ],
    )
    .or_else(|| extract_text_kv(&texts, &["payment status", "status", "payment"]));
    ParsedPaymentStatus {
        order_id,
        payment_status,
        raw,
    }
}

struct ParsedOrderDetail {
    order_id: Option<String>,
    order_status: Option<String>,
    payment_status: Option<String>,
    total_paid: Option<f64>,
    eta: Option<String>,
    rider_info: Option<String>,
    items: Vec<LiveZeptoCartItem>,
    fees: Vec<LiveZeptoCartFee>,
    raw: Value,
}

fn normalize_fulfillment_stage(order_status: Option<&str>, payment_status: Option<&str>) -> String {
    let combined = format!(
        "{} {}",
        order_status.unwrap_or(""),
        payment_status.unwrap_or("")
    )
    .to_ascii_lowercase();
    if combined.contains("deliv") || combined.contains("completed") {
        "delivered".to_string()
    } else if combined.contains("out_for_delivery")
        || combined.contains("out for delivery")
        || combined.contains("dispatch")
        || combined.contains("transit")
        || combined.contains("on the way")
        || combined.contains("on_the_way")
        || combined.contains("picked_up")
        || combined.contains("arriving")
    {
        "out_for_delivery".to_string()
    } else if combined.contains("pack")
        || combined.contains("prepar")
        || combined.contains("picking")
        || combined.contains("processing")
        || combined.contains("assign")
    {
        "packing".to_string()
    } else {
        "confirmed".to_string()
    }
}

fn collect_saved_address_summaries(val: &Value, out: &mut Vec<ZeptoSavedAddressSummary>) {
    if let Some(arr) = val.as_array() {
        for item in arr {
            if let Some(map) = item.as_object() {
                let address_id = read_id_field(
                    map,
                    &[
                        "user_address_id",
                        "userAddressId",
                        "address_id",
                        "addressId",
                        "saved_address_id",
                        "savedAddressId",
                        "id",
                    ],
                );
                let label = map
                    .get("label")
                    .or_else(|| map.get("tag"))
                    .or_else(|| map.get("addressType"))
                    .or_else(|| map.get("type"))
                    .or_else(|| map.get("name"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                let direct_addr = map
                    .get("formattedAddress")
                    .or_else(|| map.get("formatted_address"))
                    .or_else(|| map.get("fullAddress"))
                    .or_else(|| map.get("full_address"))
                    .or_else(|| map.get("addressLine"))
                    .or_else(|| map.get("address"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                let formatted_address = direct_addr.unwrap_or_else(|| {
                    let parts: Vec<&str> = [
                        "flatNo",
                        "houseNo",
                        "buildingName",
                        "street",
                        "landmark",
                        "area",
                        "locality",
                        "city",
                        "pincode",
                    ]
                    .iter()
                    .filter_map(|k| map.get(*k).and_then(Value::as_str))
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect();
                    parts.join(", ")
                });
                if !formatted_address.is_empty() || address_id.is_some() {
                    out.push(ZeptoSavedAddressSummary {
                        address_id,
                        label,
                        formatted_address: if formatted_address.is_empty() {
                            "Saved Zepto Address".to_string()
                        } else {
                            formatted_address
                        },
                    });
                }
            }
        }
        if !out.is_empty() {
            return;
        }
    }
    if let Some(map) = val.as_object() {
        for key in [
            "addresses",
            "savedAddresses",
            "saved_addresses",
            "userAddresses",
            "data",
            "items",
        ] {
            if let Some(sub) = map.get(key) {
                collect_saved_address_summaries(sub, out);
                if !out.is_empty() {
                    return;
                }
            }
        }
    }
}

fn extract_saved_address_summaries_from_rpc(val: &Value) -> (Vec<ZeptoSavedAddressSummary>, Value) {
    let (raw, texts) = unwrap_rpc_result_json(val);
    let mut out = Vec::new();
    collect_saved_address_summaries(&raw, &mut out);
    if out.is_empty() {
        for block in &texts {
            for line in block.lines() {
                let cleaned = line.replace("**", "").trim().trim_start_matches(['-', '*', '•', ' ']).trim().to_string();
                if cleaned.is_empty() || cleaned.to_ascii_lowercase().starts_with("saved address") && cleaned.ends_with(':') {
                    continue;
                }
                if cleaned.len() >= 8 {
                    out.push(ZeptoSavedAddressSummary {
                        address_id: None,
                        label: None,
                        formatted_address: cleaned,
                    });
                }
            }
        }
    }
    (out, raw)
}

fn extract_order_detail_from_rpc(val: &Value) -> ParsedOrderDetail {
    let (raw, texts) = unwrap_rpc_result_json(val);
    let order_id = raw.as_object().and_then(|m| {
        read_id_field(
            m,
            &["orderId", "order_id", "orderNumber", "order_number", "id"],
        )
    });
    let order_status = extract_preview_string_field(
        &raw,
        &["orderStatus", "order_status", "deliveryStatus", "status", "state"],
    )
    .or_else(|| extract_text_kv(&texts, &["order status", "delivery status", "status"]));
    let payment_status = extract_preview_string_field(
        &raw,
        &["paymentStatus", "payment_status", "paymentMode", "payment_mode"],
    );
    let eta = extract_preview_string_field(
        &raw,
        &["eta", "deliveryEta", "delivery_eta", "estimatedDelivery", "promisedTime"],
    )
    .or_else(|| extract_text_kv(&texts, &["eta", "estimated", "arriving"]));
    let rider_name = extract_preview_string_field(
        &raw,
        &["riderName", "rider_name", "deliveryPartnerName", "partnerName"],
    )
    .or_else(|| extract_text_kv(&texts, &["rider", "delivery partner"]));
    let rider_phone = extract_preview_string_field(
        &raw,
        &["riderPhone", "rider_phone", "deliveryPartnerPhone", "partnerPhone"],
    );
    let rider_info = match (rider_name, rider_phone) {
        (Some(n), Some(p)) => Some(format!("{n} ({p})")),
        (Some(n), None) => Some(n),
        (None, Some(p)) => Some(p),
        (None, None) => None,
    };

    let items = extract_live_cart_items_from_value(&raw);
    let mut fees = Vec::new();
    collect_live_cart_fees(&raw, &mut fees);
    let total_paid = extract_order_amount_rupees(&raw)
        .or_else(|| extract_cart_grand_total_from_value(&raw))
        .or_else(|| {
            texts
                .iter()
                .find_map(|t| extract_cart_subtotal_from_text(t))
        });

    ParsedOrderDetail {
        order_id,
        order_status,
        payment_status,
        total_paid,
        eta,
        rider_info,
        items,
        fees,
        raw,
    }
}

fn extract_payment_methods_tool_spec(val: &Value) -> Option<McpToolSpec> {
    let tools = val.get("result")?.get("tools")?.as_array()?;
    let specs: Vec<McpToolSpec> = tools.iter().filter_map(parse_tool_spec).collect();
    let preferred = [
        "get_payment_methods",
        "list_payment_methods",
        "payment_methods",
        "fetch_payment_methods",
    ];
    for cand in preferred {
        if let Some(found) = specs.iter().find(|s| s.name.eq_ignore_ascii_case(cand)) {
            return Some(found.clone());
        }
    }
    specs.into_iter().find(|s| {
        let low = s.name.to_ascii_lowercase();
        low.contains("payment") && (low.contains("method") || low.contains("option"))
    })
}

fn extract_checkout_tool_spec(val: &Value) -> Option<McpToolSpec> {
    let tools = val.get("result")?.get("tools")?.as_array()?;
    let specs: Vec<McpToolSpec> = tools.iter().filter_map(parse_tool_spec).collect();
    let preferred = [
        "create_online_payment_order",
        "get_checkout_url",
        "proceed_to_checkout",
        "initiate_checkout",
        "create_checkout",
        "checkout",
        "initiate_payment",
        "get_payment_link",
    ];
    for cand in preferred {
        if let Some(found) = specs.iter().find(|s| s.name.eq_ignore_ascii_case(cand)) {
            return Some(found.clone());
        }
    }
    specs.into_iter().find(|s| {
        let low = s.name.to_ascii_lowercase();
        !low.contains("cod")
            && !low.contains("cash")
            && (low.contains("online_payment")
                || low.contains("checkout")
                || low.contains("payment_link")
                || low.contains("pay_link"))
    })
}

fn build_serviceability_args(spec: &McpToolSpec, user_city: Option<&str>) -> Value {
    let mut map = serde_json::Map::new();
    let city = user_city
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Bengaluru");

    for city_key in ["city", "location", "address", "query", "area"] {
        if spec.properties.contains_key(city_key) {
            map.insert(city_key.to_string(), json!(city));
            break;
        }
    }
    for lat_key in ["lat", "latitude"] {
        if spec.properties.contains_key(lat_key) {
            map.insert(lat_key.to_string(), json!(12.9716));
            break;
        }
    }
    for lng_key in ["lng", "lon", "longitude"] {
        if spec.properties.contains_key(lng_key) {
            map.insert(lng_key.to_string(), json!(77.5946));
            break;
        }
    }
    Value::Object(map)
}

fn build_select_store_args(spec: &McpToolSpec, store_id: &str) -> Value {
    let mut map = serde_json::Map::new();
    let key = ["store_id", "storeId", "id"]
        .iter()
        .find(|k| spec.properties.contains_key(**k))
        .copied()
        .or_else(|| spec.required.first().map(String::as_str))
        .unwrap_or("store_id");
    map.insert(
        key.to_string(),
        schema_typed_id_value(&spec.properties, key, store_id),
    );
    Value::Object(map)
}

fn insert_address_and_device_ids(
    spec: &McpToolSpec,
    map: &mut serde_json::Map<String, Value>,
    bound_address_id: Option<&str>,
    device_id: &str,
) {
    let has_field = |k: &str| spec.properties.contains_key(k) || spec.required.iter().any(|r| r == k);

    if let Some(addr_id) = bound_address_id.map(str::trim).filter(|s| !s.is_empty()) {
        let mut inserted_addr = false;
        for ak in [
            "userAddressId",
            "user_address_id",
            "addressId",
            "address_id",
            "savedAddressId",
            "saved_address_id",
            "deliveryAddressId",
            "delivery_address_id",
            "selectedAddressId",
        ] {
            if has_field(ak) {
                map.insert(
                    ak.to_string(),
                    schema_typed_id_value(&spec.properties, ak, addr_id),
                );
                inserted_addr = true;
            }
        }
        // Catch any other property key mentioning address & id in the live inputSchema
        for prop_key in spec.properties.keys() {
            let low = prop_key.to_ascii_lowercase();
            if low.contains("address") && low.contains("id") && !map.contains_key(prop_key) {
                map.insert(
                    prop_key.clone(),
                    schema_typed_id_value(&spec.properties, prop_key, addr_id),
                );
                inserted_addr = true;
            }
        }
        if !inserted_addr
            && !spec.properties.contains_key("user_address_id")
            && !spec.properties.contains_key("address_id")
        {
            map.insert("userAddressId".to_string(), json!(addr_id));
        }
    }

    if spec.properties.contains_key("device_id") && !spec.properties.contains_key("deviceId") {
        map.insert("device_id".to_string(), json!(device_id));
    } else {
        map.insert("deviceId".to_string(), json!(device_id));
    }
}

fn build_payment_methods_args(
    spec: &McpToolSpec,
    bound_address_id: Option<&str>,
    bound_store_id: Option<&str>,
    device_id: &str,
    cart_id: Option<&str>,
    amount: Option<f64>,
) -> Value {
    let mut map = serde_json::Map::new();
    let has_field = |k: &str| spec.properties.contains_key(k) || spec.required.iter().any(|r| r == k);

    insert_address_and_device_ids(spec, &mut map, bound_address_id, device_id);

    if let Some(store_id) = bound_store_id {
        for sk in ["storeId", "store_id"] {
            if has_field(sk) {
                map.insert(
                    sk.to_string(),
                    schema_typed_id_value(&spec.properties, sk, store_id),
                );
            }
        }
    }
    if let Some(cid) = cart_id {
        for ck in ["cartId", "cart_id"] {
            if has_field(ck) {
                map.insert(ck.to_string(), schema_typed_id_value(&spec.properties, ck, cid));
            }
        }
    }
    if let Some(amt) = amount {
        for ak in ["amountInPaise", "totalAmountInPaise"] {
            if has_field(ak) {
                map.insert(ak.to_string(), json!((amt * 100.0).round() as i64));
            }
        }
        for ak in ["amount", "totalAmount", "payableAmount", "orderAmount"] {
            if has_field(ak) {
                map.insert(ak.to_string(), json!(amt));
            }
        }
    }
    Value::Object(map)
}

fn is_cod_method_str(raw: &str) -> bool {
    let low = raw.trim().to_ascii_lowercase();
    low == "cod"
        || low.contains("cash_on_delivery")
        || low.contains("cash on delivery")
        || low.contains("pay_on_delivery")
        || low.contains("pay on delivery")
        || low == "cash"
}

fn pick_non_cod_enum_value(prop_schema: Option<&Value>, prefer_upi: bool) -> Option<String> {
    let enums = prop_schema?.get("enum")?.as_array()?;
    let candidates: Vec<&str> = enums
        .iter()
        .filter_map(Value::as_str)
        .filter(|s| !is_cod_method_str(s))
        .collect();
    if prefer_upi {
        if let Some(upi) = candidates
            .iter()
            .find(|s| s.to_ascii_lowercase().contains("upi"))
        {
            return Some((*upi).to_string());
        }
    }
    if let Some(online) = candidates
        .iter()
        .find(|s| s.to_ascii_lowercase().contains("online"))
    {
        return Some((*online).to_string());
    }
    candidates.first().map(|s| (*s).to_string())
}

fn build_online_payment_order_args(
    spec: &McpToolSpec,
    bound_address_id: Option<&str>,
    bound_store_id: Option<&str>,
    device_id: &str,
    cart_id: Option<&str>,
    amount: Option<f64>,
    selected_pm: Option<&ZeptoPaymentMethodInfo>,
    confirm_order: bool,
) -> Result<Value, String> {
    let mut map = serde_json::Map::new();
    let has_field = |k: &str| spec.properties.contains_key(k) || spec.required.iter().any(|r| r == k);

    let clean_addr = bound_address_id.map(str::trim).filter(|s| !s.is_empty());
    insert_address_and_device_ids(spec, &mut map, clean_addr, device_id);
    if let Some(addr_id) = clean_addr {
        if !spec.properties.contains_key("user_address_id") && !map.contains_key("userAddressId") {
            map.insert(
                "userAddressId".to_string(),
                schema_typed_id_value(&spec.properties, "userAddressId", addr_id),
            );
        }
    }

    if spec.properties.contains_key("confirm_order") && !spec.properties.contains_key("confirmOrder")
    {
        map.insert("confirm_order".to_string(), json!(confirm_order));
    } else {
        map.insert("confirmOrder".to_string(), json!(confirm_order));
    }

    if let Some(store_id) = bound_store_id {
        for sk in ["storeId", "store_id"] {
            if has_field(sk) {
                map.insert(
                    sk.to_string(),
                    schema_typed_id_value(&spec.properties, sk, store_id),
                );
            }
        }
    }

    if let Some(cid) = cart_id {
        for ck in ["cartId", "cart_id"] {
            if has_field(ck) {
                map.insert(ck.to_string(), schema_typed_id_value(&spec.properties, ck, cid));
            }
        }
    }

    if let Some(amt) = amount {
        for ak in ["amountInPaise", "totalAmountInPaise", "payableAmountInPaise"] {
            if has_field(ak) {
                map.insert(ak.to_string(), json!((amt * 100.0).round() as i64));
            }
        }
        for ak in ["amount", "totalAmount", "payableAmount", "orderAmount"] {
            if has_field(ak) {
                map.insert(ak.to_string(), json!(amt));
            }
        }
    }

    for pm_key in [
        "paymentMethod",
        "payment_method",
        "paymentMethodId",
        "payment_method_id",
        "paymentMode",
        "payment_mode",
        "paymentType",
        "payment_type",
        "mode",
        "method",
    ] {
        if has_field(pm_key) {
            let prop_schema = spec.properties.get(pm_key);
            let value_str = if let Some(enum_val) = pick_non_cod_enum_value(prop_schema, true) {
                enum_val
            } else if let Some(pm) = selected_pm {
                if pm_key.ends_with("Id") || pm_key.ends_with("_id") {
                    pm.id
                        .clone()
                        .or_else(|| pm.payment_type.clone())
                        .unwrap_or_else(|| pm.name.clone())
                } else {
                    pm.payment_type
                        .clone()
                        .or_else(|| pm.id.clone())
                        .unwrap_or_else(|| pm.name.clone())
                }
            } else if pm_key.to_ascii_lowercase().contains("mode") {
                "ONLINE".to_string()
            } else {
                "UPI".to_string()
            };
            map.insert(
                pm_key.to_string(),
                schema_typed_id_value(&spec.properties, pm_key, &value_str),
            );
        }
    }

    let out = Value::Object(map);

    if let Some(out_map) = out.as_object() {
        for req_key in &spec.required {
            let low = req_key.to_ascii_lowercase();
            // Omit userAddressId when empty since select_saved_address binds the active address
            if clean_addr.is_none() && low.contains("address") && low.contains("id") {
                continue;
            }
            if !out_map.contains_key(req_key) {
                return Err(format!(
                    "Zepto tool '{}' requires parameter '{}' which could not be resolved",
                    spec.name, req_key
                ));
            }
        }
    }

    Ok(out)
}

fn parse_money_value(val: &Value) -> Option<f64> {
    if let Some(n) = val.as_f64() {
        return Some(n);
    }
    if let Some(n) = val.as_i64() {
        return Some(n as f64);
    }
    if let Some(s) = val.as_str() {
        let cleaned: String = s
            .chars()
            .filter(|c| c.is_ascii_digit() || *c == '.' || *c == '-')
            .collect();
        if !cleaned.is_empty() {
            if let Ok(parsed) = cleaned.parse::<f64>() {
                return Some(parsed);
            }
        }
    }
    None
}

fn extract_cart_count_from_value(val: &Value) -> Option<usize> {
    if let Some(map) = val.as_object() {
        for key in [
            "total_items",
            "totalItems",
            "item_count",
            "itemCount",
            "cartCount",
            "cart_count",
            "totalQuantity",
            "total_quantity",
            "count",
        ] {
            if let Some(n) = map.get(key).and_then(Value::as_u64) {
                return Some(n as usize);
            }
        }
        for arr_key in ["cartItems", "cart_items", "items", "products"] {
            if let Some(arr) = map.get(arr_key).and_then(Value::as_array) {
                return Some(arr.len());
            }
        }
        for nested_key in ["cart", "data", "summary"] {
            if let Some(sub) = map.get(nested_key) {
                if let Some(cnt) = extract_cart_count_from_value(sub) {
                    return Some(cnt);
                }
            }
        }
    } else if let Some(arr) = val.as_array() {
        return Some(arr.len());
    }
    None
}

fn extract_address_id_from_value(val: &Value) -> Option<String> {
    if let Some(arr) = val.as_array() {
        for elem in arr {
            if let Some(aid) = extract_address_id_from_value(elem) {
                return Some(aid);
            }
        }
    }
    if let Some(map) = val.as_object() {
        if let Some(aid) = read_id_field(
            map,
            &[
                "userAddressId",
                "user_address_id",
                "addressId",
                "address_id",
                "savedAddressId",
                "saved_address_id",
                "deliveryAddressId",
                "delivery_address_id",
                "id",
            ],
        ) {
            return Some(aid);
        }
        for sub in map.values() {
            if sub.is_object() || sub.is_array() {
                if let Some(aid) = extract_address_id_from_value(sub) {
                    return Some(aid);
                }
            }
        }
    }
    None
}

fn extract_address_id_from_rpc(val: &Value) -> Option<String> {
    let result = val.get("result")?;
    if let Some(aid) = extract_address_id_from_value(result) {
        return Some(aid);
    }
    if let Some(content) = result.get("content").and_then(Value::as_array) {
        for entry in content {
            if let Some(text) = entry.get("text").and_then(Value::as_str) {
                if let Some(inner) = try_parse_embedded_json(text) {
                    if let Some(aid) = extract_address_id_from_value(&inner) {
                        return Some(aid);
                    }
                }
                if let Some(plain_aid) = extract_id_from_plain_text(
                    text,
                    &["useraddressid", "user_address_id", "addressid", "address_id", "id"],
                ) {
                    return Some(plain_aid);
                }
            }
        }
    }
    None
}

fn paise_to_rupees(paise: f64) -> f64 {
    (paise / 100.0 * 100.0).round() / 100.0
}

fn normalize_zepto_money_value(key: &str, val: &Value) -> Option<f64> {
    let low_key = key.to_ascii_lowercase();
    let is_explicit_paise = low_key.contains("paise");
    let is_formatted = low_key.contains("formatted") || low_key.contains("display");

    if let Some(n) = val.as_i64().or_else(|| val.as_u64().map(|u| u as i64)) {
        let f = n as f64;
        if is_formatted {
            return Some((f * 100.0).round() / 100.0);
        }
        return Some(paise_to_rupees(f));
    }
    if let Some(f) = val.as_f64() {
        if is_explicit_paise {
            return Some(paise_to_rupees(f));
        }
        return Some((f * 100.0).round() / 100.0);
    }
    if let Some(s) = val.as_str() {
        let trimmed = s.trim();
        let has_rupee_marker = trimmed.contains('.')
            || trimmed.contains('₹')
            || trimmed.to_ascii_lowercase().contains("rs");
        if let Some(parsed) = parse_money_value(val) {
            if is_explicit_paise {
                return Some(paise_to_rupees(parsed));
            }
            if has_rupee_marker || is_formatted {
                return Some((parsed * 100.0).round() / 100.0);
            }
            return Some(paise_to_rupees(parsed));
        }
    }
    None
}

fn read_normalized_money_field(
    map: &serde_json::Map<String, Value>,
    keys: &[&str],
) -> Option<f64> {
    for key in keys {
        if let Some(val) = map.get(*key) {
            if let Some(amt) = normalize_zepto_money_value(key, val) {
                return Some(amt);
            }
        }
    }
    None
}

fn extract_cart_subtotal_from_value(val: &Value) -> Option<f64> {
    if let Some(map) = val.as_object() {
        if let Some(amt) = read_normalized_money_field(
            map,
            &[
                "subtotalInPaise",
                "sub_total_in_paise",
                "itemTotalInPaise",
                "item_total_in_paise",
                "subtotal",
                "sub_total",
                "subTotal",
                "itemTotal",
                "item_total",
            ],
        ) {
            return Some(amt);
        }
        for sub in map.values() {
            if sub.is_object() || sub.is_array() {
                if let Some(amt) = extract_cart_subtotal_from_value(sub) {
                    return Some(amt);
                }
            }
        }
    } else if let Some(arr) = val.as_array() {
        for elem in arr {
            if let Some(amt) = extract_cart_subtotal_from_value(elem) {
                return Some(amt);
            }
        }
    }
    None
}

fn extract_cart_grand_total_from_value(val: &Value) -> Option<f64> {
    if let Some(map) = val.as_object() {
        if let Some(amt) = read_normalized_money_field(
            map,
            &[
                "grandTotalInPaise",
                "grand_total_in_paise",
                "payableAmountInPaise",
                "payable_amount_in_paise",
                "toPayInPaise",
                "billAmountInPaise",
                "totalAmountInPaise",
                "total_amount_in_paise",
                "grandTotal",
                "grand_total",
                "toPay",
                "to_pay",
                "payableAmount",
                "payable_amount",
                "billAmount",
                "bill_amount",
                "finalAmount",
                "final_amount",
                "totalAmount",
                "total_amount",
                "cartTotal",
                "cart_total",
                "totalPrice",
                "total_price",
                "total",
            ],
        ) {
            return Some(amt);
        }
        for sub in map.values() {
            if sub.is_object() || sub.is_array() {
                if let Some(amt) = extract_cart_grand_total_from_value(sub) {
                    return Some(amt);
                }
            }
        }
    } else if let Some(arr) = val.as_array() {
        for elem in arr {
            if let Some(amt) = extract_cart_grand_total_from_value(elem) {
                return Some(amt);
            }
        }
    }
    None
}

fn extract_cart_subtotal_from_text(raw: &str) -> Option<f64> {
    for line in raw.lines() {
        let lower = line.to_ascii_lowercase();
        if lower.contains("subtotal")
            || lower.contains("item total")
            || lower.contains("cart total")
            || lower.contains("grand total")
            || lower.contains("total amount")
            || lower.contains("payable")
        {
            if let Some(idx) = lower
                .find("subtotal")
                .or_else(|| lower.find("total"))
                .or_else(|| lower.find("payable"))
            {
                let rest = &line[idx..];
                let num_chars: String = rest
                    .chars()
                    .skip_while(|c| !c.is_ascii_digit())
                    .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == ',')
                    .filter(|c| *c != ',')
                    .collect();
                if let Ok(parsed) = num_chars.parse::<f64>() {
                    return Some((parsed * 100.0).round() / 100.0);
                }
            }
        }
    }
    None
}

fn extract_cart_id_from_value(val: &Value) -> Option<String> {
    if let Some(map) = val.as_object() {
        if let Some(cid) = read_id_field(map, &["cartId", "cart_id"]) {
            return Some(cid);
        }
        for nested in ["cart", "data"] {
            if let Some(sub) = map.get(nested) {
                if let Some(sub_map) = sub.as_object() {
                    if let Some(cid) = read_id_field(sub_map, &["cartId", "cart_id", "id"]) {
                        return Some(cid);
                    }
                }
            }
        }
    }
    None
}

fn parse_live_cart_item(entry: &Value) -> Option<LiveZeptoCartItem> {
    let obj = entry.as_object()?;
    let prod = parse_product_object(entry);
    let inner_item = obj.get("cartItem").and_then(Value::as_object).unwrap_or(obj);
    let variant_map = obj
        .get("productVariant")
        .or_else(|| obj.get("variant"))
        .and_then(Value::as_object);

    let quantity = inner_item
        .get("quantity")
        .or_else(|| inner_item.get("qty"))
        .or_else(|| inner_item.get("count"))
        .or_else(|| obj.get("quantity"))
        .or_else(|| obj.get("qty"))
        .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
        .unwrap_or(1)
        .max(1);

    let mut unit_price = read_normalized_money_field(
        obj,
        &[
            "discountedSellingPriceInPaise",
            "sellingPriceInPaise",
            "unitPriceInPaise",
            "priceInPaise",
            "discountedSellingPrice",
            "sellingPrice",
            "unitPrice",
            "unit_price",
            "price",
            "mrp",
        ],
    )
    .or_else(|| {
        variant_map.and_then(|vm| {
            read_normalized_money_field(
                vm,
                &["discountedSellingPrice", "sellingPrice", "unitPrice", "price"],
            )
        })
    })
    // prod.price is already normalized by parse_product_object — do NOT divide again
    .or_else(|| prod.as_ref().map(|p| p.price).filter(|p| *p > 0.0))
    .unwrap_or(0.0);

    let explicit_line = read_normalized_money_field(
        obj,
        &[
            "lineTotalInPaise",
            "totalPriceInPaise",
            "itemTotalInPaise",
            "lineTotal",
            "line_total",
            "totalPrice",
            "total_price",
            "itemTotal",
            "item_total",
            "total",
        ],
    );

    let line_total = match explicit_line {
        Some(lt) => lt,
        None => ((unit_price * (quantity as f64)) * 100.0).round() / 100.0,
    };
    if unit_price <= 0.0 && line_total > 0.0 && quantity > 0 {
        unit_price = ((line_total / quantity as f64) * 100.0).round() / 100.0;
    }

    let name = prod
        .as_ref()
        .map(|p| p.name.clone())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            obj.get("name")
                .or_else(|| obj.get("itemName"))
                .or_else(|| obj.get("item_name"))
                .or_else(|| obj.get("title"))
                .and_then(Value::as_str)
                .map(str::trim)
                .map(str::to_string)
        })
        .unwrap_or_default();

    if name.is_empty() && prod.as_ref().and_then(|p| p.zepto_sku_id.as_ref().or(p.variant_id.as_ref())).is_none() {
        return None;
    }

    Some(LiveZeptoCartItem {
        zepto_product_id: prod.as_ref().and_then(|p| p.zepto_sku_id.clone()),
        zepto_variant_id: prod.as_ref().and_then(|p| p.variant_id.clone()),
        name: if name.is_empty() { "Zepto Item".to_string() } else { name },
        brand: prod.as_ref().map(|p| p.brand.clone()).unwrap_or_default(),
        unit: prod.as_ref().map(|p| p.unit.clone()).unwrap_or_default(),
        quantity,
        unit_price,
        line_total,
    })
}

fn extract_live_cart_items_from_value(val: &Value) -> Vec<LiveZeptoCartItem> {
    if let Some(arr) = val.as_array() {
        let items: Vec<LiveZeptoCartItem> = arr.iter().filter_map(parse_live_cart_item).collect();
        if !items.is_empty() {
            return items;
        }
    }
    if let Some(map) = val.as_object() {
        for arr_key in [
            "cartItems",
            "cart_items",
            "items",
            "products",
            "cartProducts",
            "orderItems",
            "order_items",
            "pastOrderItems",
            "past_order_items",
            "pastItems",
            "past_items",
            "frequentItems",
            "frequent_items",
            "lineItems",
            "line_items",
        ] {
            if let Some(arr) = map.get(arr_key).and_then(Value::as_array) {
                let items: Vec<LiveZeptoCartItem> =
                    arr.iter().filter_map(parse_live_cart_item).collect();
                if !items.is_empty() {
                    return items;
                }
            }
        }
        for nested_key in ["cart", "data", "result", "order", "payload"] {
            if let Some(sub) = map.get(nested_key) {
                let nested = extract_live_cart_items_from_value(sub);
                if !nested.is_empty() {
                    return nested;
                }
            }
        }
    }
    Vec::new()
}

fn collect_history_items_from_value(val: &Value, out: &mut Vec<LiveZeptoCartItem>) {
    match val {
        Value::Array(arr) => {
            for elem in arr {
                if let Some(item) = parse_live_cart_item(elem) {
                    if !item.name.is_empty() && item.name != "Zepto Item" {
                        out.push(item);
                    }
                }
                if elem.is_object() || elem.is_array() {
                    collect_history_items_from_value(elem, out);
                }
            }
        }
        Value::Object(map) => {
            for (k, v) in map {
                if k == "schema" || k == "inputSchema" {
                    continue;
                }
                if v.is_array() || v.is_object() {
                    collect_history_items_from_value(v, out);
                }
            }
        }
        _ => {}
    }
}

fn parse_history_items_from_texts(texts: &[String]) -> Vec<LiveZeptoCartItem> {
    let mut out = Vec::new();
    for block in texts {
        for raw_line in block.lines() {
            let trimmed = raw_line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let is_bullet = trimmed.starts_with("- ")
                || trimmed.starts_with("* ")
                || trimmed.starts_with("• ")
                || trimmed
                    .chars()
                    .next()
                    .map(|c| c.is_ascii_digit())
                    .unwrap_or(false);
            if !is_bullet {
                continue;
            }
            let cleaned = trimmed
                .trim_start_matches(|c: char| {
                    c.is_ascii_digit() || matches!(c, '.' | ')' | '-' | '*' | '•' | ' ')
                })
                .replace("**", "");
            let low = cleaned.to_ascii_lowercase();
            if low.starts_with("order ")
                || low.starts_with("total")
                || low.starts_with("status")
                || low.starts_with("date")
                || low.starts_with("delivered")
                || low.starts_with("payment")
                || low.contains("address:")
            {
                continue;
            }

            let mut qty = 1i64;
            if let Some(idx) = low.find("qty") {
                let digits: String = cleaned[idx + 3..]
                    .chars()
                    .skip_while(|c| !c.is_ascii_digit())
                    .take_while(|c| c.is_ascii_digit())
                    .collect();
                if let Ok(q) = digits.parse::<i64>() {
                    if q > 0 && q <= 50 {
                        qty = q;
                    }
                }
            } else if let Some(idx) = low.find(" × ").or_else(|| low.find(" x ")) {
                let digits: String = cleaned[idx + 3..]
                    .chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect();
                if let Ok(q) = digits.parse::<i64>() {
                    if q > 0 && q <= 50 {
                        qty = q;
                    }
                }
            }

            let raw_name = cleaned
                .split(['—', '|', '₹'])
                .next()
                .unwrap_or("")
                .split(" - Qty")
                .next()
                .unwrap_or("")
                .split(" - qty")
                .next()
                .unwrap_or("")
                .trim()
                .trim_end_matches(['-', ':', ',', ' ']);

            if raw_name.len() < 3 || raw_name.chars().all(|c| c.is_ascii_digit()) {
                continue;
            }
            out.push(LiveZeptoCartItem {
                zepto_product_id: None,
                zepto_variant_id: None,
                name: raw_name.to_string(),
                brand: String::new(),
                unit: String::new(),
                quantity: qty,
                unit_price: 0.0,
                line_total: 0.0,
            });
        }
    }
    out
}

fn extract_history_items_from_rpc(val: &Value) -> Vec<LiveZeptoCartItem> {
    let (raw, texts) = unwrap_rpc_result_json(val);
    let mut items = Vec::new();
    collect_history_items_from_value(&raw, &mut items);
    if !items.is_empty() {
        return items;
    }
    let products: Vec<LiveZeptoCartItem> = extract_products_from_rpc(val)
        .into_iter()
        .filter(|p| !p.name.is_empty())
        .map(|p| LiveZeptoCartItem {
            zepto_product_id: p.zepto_sku_id,
            zepto_variant_id: p.variant_id,
            name: p.name,
            brand: p.brand,
            unit: p.unit,
            quantity: 1,
            unit_price: p.price,
            line_total: p.price,
        })
        .collect();
    if !products.is_empty() {
        return products;
    }
    parse_history_items_from_texts(&texts)
}

fn collect_live_cart_fees(val: &Value, out: &mut Vec<LiveZeptoCartFee>) {
    let Some(map) = val.as_object() else {
        return;
    };
    for arr_key in [
        "fees",
        "charges",
        "extraCharges",
        "additionalCharges",
        "billBreakup",
        "bill_details",
        "taxAndCharges",
        "breakup",
    ] {
        if let Some(arr) = map.get(arr_key).and_then(Value::as_array) {
            for entry in arr {
                if let Some(em) = entry.as_object() {
                    let label = em
                        .get("label")
                        .or_else(|| em.get("name"))
                        .or_else(|| em.get("title"))
                        .or_else(|| em.get("description"))
                        .or_else(|| em.get("type"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    let amount = read_normalized_money_field(
                        em,
                        &["amountInPaise", "valueInPaise", "amount", "value", "fee", "price"],
                    );
                    if let (Some(lbl), Some(amt)) = (label, amount) {
                        if amt.abs() > 0.001 && !out.iter().any(|f| f.label.eq_ignore_ascii_case(&lbl)) {
                            out.push(LiveZeptoCartFee {
                                label: lbl,
                                amount: amt,
                            });
                        }
                    }
                }
            }
        }
    }

    let scalar_fees: [(&str, &[&str], &[&str]); 7] = [
        (
            "Delivery Fee",
            &["deliveryFeeInPaise", "delivery_fee_in_paise"],
            &["deliveryFee", "delivery_fee", "deliveryCharge", "delivery_charge"],
        ),
        (
            "Handling Fee",
            &["handlingFeeInPaise", "handling_fee_in_paise"],
            &["handlingFee", "handling_fee", "handlingCharge", "handling_charge"],
        ),
        (
            "Small Cart Fee",
            &["smallCartFeeInPaise", "small_cart_fee_in_paise"],
            &["smallCartFee", "small_cart_fee"],
        ),
        (
            "Platform Fee",
            &["platformFeeInPaise", "platform_fee_in_paise"],
            &["platformFee", "platform_fee"],
        ),
        (
            "Rain / Surge Fee",
            &["surgeFeeInPaise", "rainFeeInPaise"],
            &["surgeFee", "surge_fee", "rainFee", "rain_fee"],
        ),
        (
            "Packaging Fee",
            &["packagingFeeInPaise", "packaging_fee_in_paise"],
            &["packagingFee", "packaging_fee"],
        ),
        (
            "Taxes & GST",
            &["taxInPaise", "gstInPaise"],
            &["gst", "tax", "taxes"],
        ),
    ];

    for (label, paise_keys, rupee_keys) in scalar_fees {
        if out.iter().any(|f| f.label.eq_ignore_ascii_case(label)) {
            continue;
        }
        let mut amt = read_normalized_money_field(map, paise_keys);
        if amt.is_none() {
            amt = read_normalized_money_field(map, rupee_keys);
        }
        if let Some(val_amt) = amt {
            if val_amt.abs() > 0.001 {
                out.push(LiveZeptoCartFee {
                    label: label.to_string(),
                    amount: val_amt,
                });
            }
        }
    }

    for nested_key in ["cart", "data", "billSummary", "billDetails", "priceSummary", "summary"] {
        if let Some(sub) = map.get(nested_key) {
            collect_live_cart_fees(sub, out);
        }
    }
}

fn extract_live_zepto_cart_from_rpc(val: &Value) -> LiveZeptoCart {
    let Some(result) = val.get("result") else {
        return LiveZeptoCart {
            cart_id: None,
            item_count: 0,
            items: Vec::new(),
            subtotal: None,
            fees: Vec::new(),
            total_fees: 0.0,
            grand_total: None,
            raw: Value::Null,
        };
    };

    let mut raw_json = result.clone();
    let mut text_fallback_total: Option<f64> = None;
    if let Some(content) = result.get("content").and_then(Value::as_array) {
        for entry in content {
            if let Some(text) = entry.get("text").and_then(Value::as_str) {
                if let Some(inner) = try_parse_embedded_json(text) {
                    raw_json = inner;
                    break;
                } else if text_fallback_total.is_none() {
                    text_fallback_total = extract_cart_subtotal_from_text(text);
                }
            }
        }
    }

    let mut items = extract_live_cart_items_from_value(&raw_json);
    if items.is_empty() {
        items = extract_products_from_rpc(val)
            .into_iter()
            .map(|p| LiveZeptoCartItem {
                zepto_product_id: p.zepto_sku_id,
                zepto_variant_id: p.variant_id,
                name: if p.name.is_empty() {
                    "Zepto Item".to_string()
                } else {
                    p.name
                },
                brand: p.brand,
                unit: p.unit,
                quantity: 1,
                unit_price: p.price,
                line_total: p.price,
            })
            .collect();
    }

    let mut fees = Vec::new();
    collect_live_cart_fees(&raw_json, &mut fees);
    let total_fees = (fees.iter().map(|f| f.amount).sum::<f64>() * 100.0).round() / 100.0;

    let mut subtotal = extract_cart_subtotal_from_value(&raw_json).or(text_fallback_total);
    if subtotal.is_none() && !items.is_empty() {
        let summed: f64 = items.iter().map(|i| i.line_total).sum();
        if summed > 0.0 {
            subtotal = Some((summed * 100.0).round() / 100.0);
        }
    }

    let grand_total = extract_cart_grand_total_from_value(&raw_json).or_else(|| {
        subtotal.map(|s| ((s + total_fees) * 100.0).round() / 100.0)
    });

    let item_count = extract_cart_count_from_value(&raw_json).unwrap_or(items.len());
    let cart_id = extract_cart_id_from_value(&raw_json);

    LiveZeptoCart {
        cart_id,
        item_count,
        items,
        subtotal,
        fees,
        total_fees,
        grand_total,
        raw: raw_json,
    }
}

fn parse_payment_methods_from_value(val: &Value, out: &mut Vec<ZeptoPaymentMethodInfo>) {
    if let Some(arr) = val.as_array() {
        for elem in arr {
            if let Some(m) = elem.as_object() {
                let name = m
                    .get("name")
                    .or_else(|| m.get("title"))
                    .or_else(|| m.get("label"))
                    .or_else(|| m.get("method"))
                    .or_else(|| m.get("paymentMethod"))
                    .or_else(|| m.get("type"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                if let Some(n) = name {
                    let id = read_id_field(
                        m,
                        &["id", "paymentMethodId", "payment_method_id", "code"],
                    );
                    let payment_type = m
                        .get("type")
                        .or_else(|| m.get("paymentType"))
                        .or_else(|| m.get("payment_type"))
                        .or_else(|| m.get("mode"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    out.push(ZeptoPaymentMethodInfo {
                        id,
                        name: n,
                        payment_type,
                    });
                }
            } else if let Some(s) = elem.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                out.push(ZeptoPaymentMethodInfo {
                    id: Some(s.to_string()),
                    name: s.to_string(),
                    payment_type: Some(s.to_string()),
                });
            }
        }
    } else if let Some(map) = val.as_object() {
        for key in [
            "paymentMethods",
            "payment_methods",
            "methods",
            "options",
            "data",
            "items",
        ] {
            if let Some(sub) = map.get(key) {
                parse_payment_methods_from_value(sub, out);
            }
        }
    }
}

fn extract_payment_methods_from_rpc(val: &Value) -> Vec<ZeptoPaymentMethodInfo> {
    let mut out = Vec::new();
    let Some(result) = val.get("result") else {
        return out;
    };
    parse_payment_methods_from_value(result, &mut out);
    if out.is_empty() {
        if let Some(content) = result.get("content").and_then(Value::as_array) {
            for entry in content {
                if let Some(text) = entry.get("text").and_then(Value::as_str) {
                    if let Some(inner) = try_parse_embedded_json(text) {
                        parse_payment_methods_from_value(&inner, &mut out);
                    }
                }
            }
        }
    }
    out
}

fn pick_online_payment_method(methods: &[ZeptoPaymentMethodInfo]) -> Option<ZeptoPaymentMethodInfo> {
    let online: Vec<&ZeptoPaymentMethodInfo> = methods
        .iter()
        .filter(|m| {
            !is_cod_method_str(&m.name)
                && !m
                    .payment_type
                    .as_deref()
                    .map(is_cod_method_str)
                    .unwrap_or(false)
                && !m.id.as_deref().map(is_cod_method_str).unwrap_or(false)
        })
        .collect();
    if let Some(upi) = online.iter().find(|m| {
        m.name.to_ascii_lowercase().contains("upi")
            || m.payment_type
                .as_deref()
                .map(|t| t.to_ascii_lowercase().contains("upi"))
                .unwrap_or(false)
    }) {
        return Some((*upi).clone());
    }
    online.first().map(|m| (*m).clone())
}

struct ExtractedPaymentLinks {
    upi_intent_url: Option<String>,
    web_payment_url: Option<String>,
    order_id: Option<String>,
}

fn collect_payment_links_from_value(val: &Value, out: &mut ExtractedPaymentLinks) {
    if let Some(arr) = val.as_array() {
        for elem in arr {
            collect_payment_links_from_value(elem, out);
        }
        return;
    }
    let Some(map) = val.as_object() else {
        return;
    };
    if out.order_id.is_none() {
        out.order_id = read_id_field(
            map,
            &["orderId", "order_id", "paymentOrderId", "zeptoOrderId", "id"],
        );
    }
    for key in [
        "checkout_url",
        "checkoutUrl",
        "payment_url",
        "paymentUrl",
        "payment_link",
        "paymentLink",
        "upi_link",
        "upiLink",
        "upi_intent_url",
        "upiIntentUrl",
        "intent_url",
        "intentUrl",
        "deeplink",
        "deepLink",
        "short_url",
        "shortUrl",
        "redirect_url",
        "redirectUrl",
        "url",
    ] {
        if let Some(u) = map.get(key).and_then(Value::as_str).map(str::trim) {
            if u.starts_with("upi://") && out.upi_intent_url.is_none() {
                out.upi_intent_url = Some(u.to_string());
            } else if (u.starts_with("https://") || u.starts_with("http://"))
                && out.web_payment_url.is_none()
            {
                out.web_payment_url = Some(u.to_string());
            }
        }
    }
    for sub in map.values() {
        if sub.is_object() || sub.is_array() {
            collect_payment_links_from_value(sub, out);
        } else if let Some(s) = sub.as_str().map(str::trim) {
            if s.starts_with("upi://") && out.upi_intent_url.is_none() {
                out.upi_intent_url = Some(s.to_string());
            }
        }
    }
}

fn extract_payment_links_from_rpc(val: &Value) -> ExtractedPaymentLinks {
    let mut out = ExtractedPaymentLinks {
        upi_intent_url: None,
        web_payment_url: None,
        order_id: None,
    };
    let Some(result) = val.get("result") else {
        return out;
    };
    collect_payment_links_from_value(result, &mut out);
    if let Some(content) = result.get("content").and_then(Value::as_array) {
        for entry in content {
            if let Some(text) = entry.get("text").and_then(Value::as_str) {
                if let Some(inner) = try_parse_embedded_json(text) {
                    collect_payment_links_from_value(&inner, &mut out);
                } else {
                    for token in text.split_whitespace() {
                        let clean = token.trim_matches(|c: char| {
                            matches!(c, '"' | '\'' | ',' | ')' | '(' | '<' | '>')
                        });
                        if clean.starts_with("upi://") && out.upi_intent_url.is_none() {
                            out.upi_intent_url = Some(clean.to_string());
                        } else if (clean.starts_with("https://") || clean.starts_with("http://"))
                            && out.web_payment_url.is_none()
                        {
                            out.web_payment_url = Some(clean.to_string());
                        }
                    }
                }
            }
        }
    }
    out
}

fn attach_store_id_if_accepted(spec: &McpToolSpec, args: &mut Value, store_id: &str) {
    if let Some(map) = args.as_object_mut() {
        for sk in ["store_id", "storeId"] {
            if spec.properties.contains_key(sk) && !map.contains_key(sk) {
                map.insert(sk.to_string(), json!(store_id));
                break;
            }
        }
    }
}

fn build_select_address_args(spec: &McpToolSpec, address_id: &str) -> Value {
    let mut map = serde_json::Map::new();
    let key = [
        "address_id",
        "addressId",
        "saved_address_id",
        "savedAddressId",
        "id",
    ]
    .iter()
    .find(|k| spec.properties.contains_key(**k))
    .copied()
    .or_else(|| spec.required.first().map(String::as_str))
    .unwrap_or("address_id");
    map.insert(key.to_string(), json!(address_id));
    Value::Object(map)
}

fn extract_discount_from_value(val: &Value) -> Option<f64> {
    if let Some(map) = val.as_object() {
        if let Some(amt) = read_normalized_money_field(
            map,
            &[
                "discountInPaise",
                "discount_in_paise",
                "totalDiscountInPaise",
                "discount",
                "totalDiscount",
                "total_discount",
                "savings",
                "couponDiscount",
            ],
        ) {
            if amt.abs() > 0.001 {
                return Some(amt);
            }
        }
        for sub in map.values() {
            if sub.is_object() || sub.is_array() {
                if let Some(d) = extract_discount_from_value(sub) {
                    return Some(d);
                }
            }
        }
    }
    None
}

fn extract_preview_string_field(val: &Value, keys: &[&str]) -> Option<String> {
    let map = val.as_object()?;
    for k in keys {
        if let Some(s) = map.get(*k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
            return Some(s.to_string());
        }
    }
    for nested in ["order", "preview", "summary", "data", "address", "deliveryAddress"] {
        if let Some(sub) = map.get(nested) {
            if let Some(found) = extract_preview_string_field(sub, keys) {
                return Some(found);
            }
        }
    }
    None
}

fn extract_order_preview_from_rpc(
    val: &Value,
    fallback_cart: Option<&LiveZeptoCart>,
    fallback_method: Option<&str>,
) -> ZeptoOrderPreview {
    let mut raw_json = val.get("result").cloned().unwrap_or(Value::Null);
    let mut text_messages: Vec<String> = Vec::new();
    let mut text_total: Option<f64> = None;

    if let Some(content) = val
        .get("result")
        .and_then(|r| r.get("content"))
        .and_then(Value::as_array)
    {
        for entry in content {
            if let Some(text) = entry.get("text").and_then(Value::as_str) {
                let trimmed = text.trim();
                if let Some(inner) = try_parse_embedded_json(trimmed) {
                    raw_json = inner;
                } else if !trimmed.is_empty() {
                    text_messages.push(trimmed.to_string());
                    if text_total.is_none() {
                        text_total = extract_cart_subtotal_from_text(trimmed);
                    }
                }
            }
        }
    }

    let mut items = extract_live_cart_items_from_value(&raw_json);
    if items.is_empty() {
        if let Some(fc) = fallback_cart {
            items = fc.items.clone();
        }
    }

    let mut fees = Vec::new();
    collect_live_cart_fees(&raw_json, &mut fees);
    if fees.is_empty() {
        if let Some(fc) = fallback_cart {
            fees = fc.fees.clone();
        }
    }
    let total_fees = (fees.iter().map(|f| f.amount).sum::<f64>() * 100.0).round() / 100.0;

    let subtotal = extract_cart_subtotal_from_value(&raw_json)
        .or_else(|| fallback_cart.and_then(|fc| fc.subtotal));
    let discount = extract_discount_from_value(&raw_json);
    let grand_total = extract_cart_grand_total_from_value(&raw_json)
        .or(text_total)
        .or_else(|| fallback_cart.and_then(|fc| fc.grand_total.or(fc.subtotal)));
    let item_count = extract_cart_count_from_value(&raw_json)
        .or_else(|| (!items.is_empty()).then_some(items.len()))
        .or_else(|| fallback_cart.map(|fc| fc.item_count));

    let payment_method = extract_preview_string_field(
        &raw_json,
        &["paymentMethod", "payment_method", "paymentMode", "payment_mode", "mode"],
    )
    .or_else(|| fallback_method.map(str::to_string));

    let delivery_address = extract_preview_string_field(
        &raw_json,
        &[
            "formattedAddress",
            "fullAddress",
            "deliveryAddress",
            "addressLine",
            "address",
        ],
    );

    let message = extract_preview_string_field(
        &raw_json,
        &["message", "statusMessage", "summary", "note", "status"],
    )
    .or_else(|| {
        if text_messages.is_empty() {
            None
        } else {
            Some(text_messages.join(" "))
        }
    });

    ZeptoOrderPreview {
        item_count,
        subtotal,
        total_fees: (total_fees > 0.0).then_some(total_fees),
        discount,
        grand_total,
        payment_method,
        delivery_address,
        message,
        fees,
        items,
        raw: raw_json,
    }
}

fn parse_address_array(arr: &[Value]) -> Vec<McpSavedAddress> {
    arr.iter()
        .filter_map(|item| {
            let map = item.as_object()?;
            let address_id = read_id_field(
                map,
                &[
                    "user_address_id",
                    "userAddressId",
                    "address_id",
                    "addressId",
                    "saved_address_id",
                    "savedAddressId",
                    "id",
                ],
            )?;
            let store_id = read_id_field(map, &["store_id", "storeId"]);
            Some(McpSavedAddress {
                address_id,
                store_id,
            })
        })
        .collect()
}

fn extract_saved_addresses_from_value(val: &Value) -> Vec<McpSavedAddress> {
    if let Some(arr) = val.as_array() {
        let parsed = parse_address_array(arr);
        if !parsed.is_empty() {
            return parsed;
        }
    }
    for key in [
        "addresses",
        "savedAddresses",
        "saved_addresses",
        "userAddresses",
        "user_addresses",
        "addressList",
        "data",
        "items",
    ] {
        if let Some(sub) = val.get(key) {
            if let Some(arr) = sub.as_array() {
                let parsed = parse_address_array(arr);
                if !parsed.is_empty() {
                    return parsed;
                }
            } else if sub.is_object() {
                let nested = extract_saved_addresses_from_value(sub);
                if !nested.is_empty() {
                    return nested;
                }
            }
        }
    }
    if let Some(map) = val.as_object() {
        for sub in map.values() {
            if sub.is_array() || sub.is_object() {
                let nested = extract_saved_addresses_from_value(sub);
                if !nested.is_empty() {
                    return nested;
                }
            }
        }
        let single = parse_address_array(std::slice::from_ref(val));
        if !single.is_empty() {
            return single;
        }
    }
    Vec::new()
}

fn extract_saved_addresses_from_rpc(val: &Value) -> Vec<McpSavedAddress> {
    let Some(result) = val.get("result") else {
        return Vec::new();
    };
    let direct = extract_saved_addresses_from_value(result);
    if !direct.is_empty() {
        return direct;
    }
    if let Some(content) = result.get("content").and_then(Value::as_array) {
        for entry in content {
            if let Some(text) = entry.get("text").and_then(Value::as_str) {
                if let Some(inner) = try_parse_embedded_json(text) {
                    let parsed = extract_saved_addresses_from_value(&inner);
                    if !parsed.is_empty() {
                        return parsed;
                    }
                }
            }
        }
    }
    Vec::new()
}

fn extract_store_id_from_value(val: &Value) -> Option<String> {
    if let Some(arr) = val.as_array() {
        for elem in arr {
            if let Some(sid) = extract_store_id_from_value(elem) {
                return Some(sid);
            }
        }
    }
    if let Some(map) = val.as_object() {
        if let Some(sid) = read_id_field(map, &["store_id", "storeId"]) {
            return Some(sid);
        }
        for key in ["stores", "serviceable_stores", "serviceableStores", "data", "store"] {
            if let Some(sub) = map.get(key) {
                if let Some(sid) = extract_store_id_from_value(sub) {
                    return Some(sid);
                }
                if let Some(sub_map) = sub.as_object() {
                    if let Some(sid) = read_id_field(sub_map, &["store_id", "storeId", "id"]) {
                        return Some(sid);
                    }
                } else if let Some(first_map) = sub
                    .as_array()
                    .and_then(|a| a.first())
                    .and_then(Value::as_object)
                {
                    if let Some(sid) = read_id_field(first_map, &["store_id", "storeId", "id"]) {
                        return Some(sid);
                    }
                }
            }
        }
    }
    None
}

fn extract_store_id_from_rpc(val: &Value) -> Option<String> {
    let result = val.get("result")?;
    if let Some(sid) = extract_store_id_from_value(result) {
        return Some(sid);
    }
    if let Some(content) = result.get("content").and_then(Value::as_array) {
        for entry in content {
            if let Some(text) = entry.get("text").and_then(Value::as_str) {
                if let Some(inner) = try_parse_embedded_json(text) {
                    if let Some(sid) = extract_store_id_from_value(&inner) {
                        return Some(sid);
                    }
                }
            }
        }
    }
    None
}

fn extract_device_id_from_value(val: &Value) -> Option<String> {
    if let Some(arr) = val.as_array() {
        for elem in arr {
            if let Some(did) = extract_device_id_from_value(elem) {
                return Some(did);
            }
        }
    }
    if let Some(map) = val.as_object() {
        if let Some(did) = read_id_field(
            map,
            &["deviceId", "device_id", "zepto_device_id", "zeptoDeviceId"],
        ) {
            return Some(did);
        }
        for sub in map.values() {
            if let Some(did) = extract_device_id_from_value(sub) {
                return Some(did);
            }
        }
    }
    None
}

fn extract_device_id_from_rpc(val: &Value) -> Option<String> {
    let result = val.get("result")?;
    if let Some(did) = extract_device_id_from_value(result) {
        return Some(did);
    }
    if let Some(content) = result.get("content").and_then(Value::as_array) {
        for entry in content {
            if let Some(text) = entry.get("text").and_then(Value::as_str) {
                if let Some(inner) = try_parse_embedded_json(text) {
                    if let Some(did) = extract_device_id_from_value(&inner) {
                        return Some(did);
                    }
                }
            }
        }
    }
    None
}

fn attach_device_id_if_accepted(spec: &McpToolSpec, args: &mut Value, device_id: &str) {
    let Some(map) = args.as_object_mut() else {
        return;
    };
    for dk in ["deviceId", "device_id"] {
        let accepts = spec.properties.contains_key(dk) || spec.required.iter().any(|r| r == dk);
        if accepts && !map.contains_key(dk) {
            map.insert(dk.to_string(), json!(device_id));
        }
    }
}

fn format_cart_items_schema_json(spec: &McpToolSpec) -> String {
    if let Some(cart_items_schema) = spec.properties.get("cartItems") {
        let raw = serde_json::to_string(cart_items_schema).unwrap_or_else(|_| "null".to_string());
        format!("cartItems inputSchema={raw}")
    } else if !spec.raw_schema.is_null() {
        let raw = serde_json::to_string(&spec.raw_schema).unwrap_or_else(|_| "null".to_string());
        format!("{} inputSchema={raw}", spec.name)
    } else {
        let mut prop_keys: Vec<&str> = spec.properties.keys().map(String::as_str).collect();
        prop_keys.sort_unstable();
        format!(
            "properties=[{}], required=[{}]",
            prop_keys.join(", "),
            spec.required.join(", ")
        )
    }
}

fn find_batch_cart_array_key(spec: &McpToolSpec) -> Option<(&'static str, &Value)> {
    for key in ["cartItems", "cart_items", "items"] {
        if let Some(schema) = spec.properties.get(key) {
            let is_array = schema
                .get("type")
                .and_then(Value::as_str)
                .map(|t| t.eq_ignore_ascii_case("array"))
                .unwrap_or(false)
                || schema.get("items").is_some();
            if is_array {
                return Some((key, schema));
            }
        }
    }
    None
}

fn build_batch_update_cart_args(
    spec: &McpToolSpec,
    batch_key: &str,
    batch_schema: &Value,
    matched: &[(&SmartCartItem, McpProductCandidate)],
    bound_store_id: Option<&str>,
    device_id: &str,
) -> Result<Value, String> {
    let items_node = batch_schema.get("items").unwrap_or(&Value::Null);
    let elem_props = items_node
        .get("properties")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let elem_req: Vec<String> = items_node
        .get("required")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let elem_spec = McpToolSpec {
        name: format!("{}[].{batch_key}", spec.name),
        properties: elem_props,
        required: elem_req,
        raw_schema: items_node.clone(),
    };

    let mut cart_entries = Vec::with_capacity(matched.len());
    for (item, candidate) in matched {
        let entry = build_add_to_cart_args(
            &elem_spec,
            candidate,
            item.quantity,
            bound_store_id,
            None,
        )?;
        cart_entries.push(entry);
    }

    let mut map = serde_json::Map::new();
    map.insert(batch_key.to_string(), Value::Array(cart_entries));

    if spec.properties.contains_key("replace_cart")
        || spec.required.iter().any(|r| r == "replace_cart")
    {
        map.insert("replace_cart".to_string(), json!(true));
    }
    if spec.properties.contains_key("replaceCart")
        || spec.required.iter().any(|r| r == "replaceCart")
        || batch_key == "cartItems"
    {
        map.insert("replaceCart".to_string(), json!(true));
    }

    if let Some(store_id) = bound_store_id {
        for sk in ["store_id", "storeId"] {
            if spec.properties.contains_key(sk) {
                map.insert(
                    sk.to_string(),
                    schema_typed_id_value(&spec.properties, sk, store_id),
                );
            }
        }
    }

    let mut out = Value::Object(map);
    if spec.properties.contains_key("device_id") && !spec.properties.contains_key("deviceId") {
        if let Some(out_map) = out.as_object_mut() {
            out_map.insert("device_id".to_string(), json!(device_id));
        }
    } else if let Some(out_map) = out.as_object_mut() {
        out_map.insert("deviceId".to_string(), json!(device_id));
    }

    if let Some(out_map) = out.as_object() {
        for req_key in &spec.required {
            if !out_map.contains_key(req_key) {
                return Err(format!(
                    "Zepto tool '{}' requires parameter '{}' which could not be resolved",
                    spec.name, req_key
                ));
            }
        }
    }

    Ok(out)
}

// (checkout links extracted via extract_payment_links_from_rpc)

fn build_search_query(item_name: &str, brand: &str, sku_key: &str) -> String {
    let name_t = item_name.trim();
    let brand_t = brand.trim();
    if !name_t.is_empty() && !brand_t.is_empty() {
        if name_t
            .to_ascii_lowercase()
            .contains(&brand_t.to_ascii_lowercase())
        {
            name_t.to_string()
        } else {
            format!("{name_t} {brand_t}")
        }
    } else if !name_t.is_empty() {
        name_t.to_string()
    } else if !brand_t.is_empty() {
        brand_t.to_string()
    } else {
        sku_key.to_string()
    }
}

fn build_search_args(
    spec: &McpToolSpec,
    query: &str,
    sku_key: Option<&str>,
    brand: &str,
) -> Value {
    let mut map = serde_json::Map::new();
    if spec.properties.is_empty() {
        map.insert("query".to_string(), json!(query));
        if let Some(sk) = sku_key {
            map.insert("sku_key".to_string(), json!(sk));
        }
        if !brand.trim().is_empty() {
            map.insert("brand".to_string(), json!(brand.trim()));
        }
        map.insert("limit".to_string(), json!(5));
        return Value::Object(map);
    }

    let query_key = [
        "query",
        "q",
        "search_term",
        "searchTerm",
        "search_query",
        "searchQuery",
        "keyword",
        "keywords",
        "term",
        "text",
        "name",
    ]
    .iter()
    .find(|k| spec.properties.contains_key(**k))
    .copied()
    .or_else(|| spec.required.first().map(String::as_str))
    .unwrap_or("query");
    map.insert(query_key.to_string(), json!(query));

    for lim_key in ["limit", "page_size", "pageSize", "count", "top_k"] {
        if spec.properties.contains_key(lim_key) {
            map.insert(lim_key.to_string(), json!(5));
            break;
        }
    }
    if let Some(sk) = sku_key {
        if spec.properties.contains_key("sku_key") {
            map.insert("sku_key".to_string(), json!(sk));
        }
    }
    if !brand.trim().is_empty() && spec.properties.contains_key("brand") {
        map.insert("brand".to_string(), json!(brand.trim()));
    }
    Value::Object(map)
}

fn schema_typed_id_value(
    properties: &serde_json::Map<String, Value>,
    key: &str,
    id_str: &str,
) -> Value {
    let is_int = properties
        .get(key)
        .and_then(|s| s.get("type"))
        .and_then(Value::as_str)
        .map(|t| t.eq_ignore_ascii_case("integer") || t.eq_ignore_ascii_case("number"))
        .unwrap_or(false);
    if is_int {
        if let Ok(n) = id_str.parse::<i64>() {
            return json!(n);
        }
    }
    json!(id_str)
}

fn build_add_to_cart_args(
    spec: &McpToolSpec,
    product: &McpProductCandidate,
    quantity: i64,
    bound_store_id: Option<&str>,
    device_id: Option<&str>,
) -> Result<Value, String> {
    let primary_id = product
        .zepto_sku_id
        .as_deref()
        .or(product.variant_id.as_deref())
        .ok_or_else(|| "Matched Zepto product had no product_id or variant_id".to_string())?;

    let mut map = serde_json::Map::new();
    if spec.properties.is_empty() && spec.required.is_empty() {
        if let Some(ref vid) = product.variant_id {
            map.insert("productVariantId".to_string(), json!(vid));
        }
        if let Some(ref pid) = product.zepto_sku_id {
            map.insert("productId".to_string(), json!(pid));
        } else if !map.contains_key("productVariantId") {
            map.insert("product_id".to_string(), json!(primary_id));
        }
        map.insert("quantity".to_string(), json!(quantity));
        let mut out = Value::Object(map);
        if let Some(did) = device_id {
            attach_device_id_if_accepted(spec, &mut out, did);
        }
        return Ok(out);
    }

    // Handle single-item invocation against an array-based schema if called directly
    if let Some((batch_key, items_schema)) = find_batch_cart_array_key(spec) {
        if ![
            "product_id",
            "productId",
            "variant_id",
            "variantId",
            "product_variant_id",
            "productVariantId",
            "store_product_id",
            "storeProductId",
            "sku_id",
            "id",
        ]
        .iter()
        .any(|k| spec.properties.contains_key(*k))
        {
            let elem_props = items_schema
                .get("items")
                .and_then(|it| it.get("properties"))
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let elem_req: Vec<String> = items_schema
                .get("items")
                .and_then(|it| it.get("required"))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let elem_spec = McpToolSpec {
                name: format!("{}[].{batch_key}", spec.name),
                properties: elem_props,
                required: elem_req,
                raw_schema: items_schema.get("items").cloned().unwrap_or(Value::Null),
            };
            let item_obj =
                build_add_to_cart_args(&elem_spec, product, quantity, bound_store_id, device_id)?;
            map.insert(batch_key.to_string(), Value::Array(vec![item_obj]));
            if let Some(store_id) = product.store_id.as_deref().or(bound_store_id) {
                for sk in ["store_id", "storeId"] {
                    if spec.properties.contains_key(sk) {
                        map.insert(sk.to_string(), json!(store_id));
                    }
                }
            }
            if spec.properties.contains_key("replaceCart")
                || spec.required.iter().any(|r| r == "replaceCart")
            {
                map.insert("replaceCart".to_string(), json!(false));
            }
            let mut out = Value::Object(map);
            if let Some(did) = device_id {
                attach_device_id_if_accepted(spec, &mut out, did);
            }
            return Ok(out);
        }
    }

    let has_field = |k: &str| spec.properties.contains_key(k) || spec.required.iter().any(|r| r == k);

    // Populate product ID field matching schema
    if let Some(prod_key) = [
        "productId",
        "product_id",
        "skuId",
        "sku_id",
        "itemId",
        "item_id",
        "id",
    ]
    .iter()
    .find(|k| has_field(k))
    {
        map.insert(
            (*prod_key).to_string(),
            schema_typed_id_value(&spec.properties, prod_key, primary_id),
        );
    }

    // Populate variant/pack ID field if present in schema or required list
    for var_key in [
        "productVariantId",
        "product_variant_id",
        "variantId",
        "variant_id",
        "packId",
        "pack_id",
        "storeProductId",
        "store_product_id",
    ] {
        if has_field(var_key) && !map.contains_key(var_key) {
            let val = product.variant_id.as_deref().unwrap_or(primary_id);
            map.insert(
                var_key.to_string(),
                schema_typed_id_value(&spec.properties, var_key, val),
            );
        }
    }

    // Populate quantity field matching schema
    let qty_key = ["quantity", "qty", "count", "units"]
        .iter()
        .find(|k| has_field(k))
        .copied()
        .unwrap_or("quantity");
    map.insert(qty_key.to_string(), json!(quantity));

    if let Some(store_id) = product.store_id.as_deref().or(bound_store_id) {
        for sk in ["store_id", "storeId"] {
            if spec.properties.contains_key(sk) {
                map.insert(
                    sk.to_string(),
                    schema_typed_id_value(&spec.properties, sk, store_id),
                );
            }
        }
    }
    for action_key in ["action", "operation"] {
        if spec.properties.contains_key(action_key) {
            map.insert(action_key.to_string(), json!("add"));
        }
    }

    let mut out = Value::Object(map);
    if let Some(did) = device_id {
        attach_device_id_if_accepted(spec, &mut out, did);
    }

    if let Some(out_map) = out.as_object() {
        for req_key in &spec.required {
            if !out_map.contains_key(req_key) {
                return Err(format!(
                    "Zepto tool '{}' requires parameter '{}' which could not be resolved",
                    spec.name, req_key
                ));
            }
        }
    }

    Ok(out)
}

fn extract_tool_error(val: &Value) -> Option<String> {
    if let Some(err) = val.get("error") {
        return Some(err.to_string());
    }
    let result = val.get("result")?;
    if result.get("isError").and_then(Value::as_bool) == Some(true) {
        if let Some(content) = result.get("content").and_then(Value::as_array) {
            let texts: Vec<&str> = content
                .iter()
                .filter_map(|c| c.get("text").and_then(Value::as_str))
                .collect();
            if !texts.is_empty() {
                return Some(texts.join(" "));
            }
        }
        return Some(result.to_string());
    }
    if let Some(content) = result.get("content").and_then(Value::as_array) {
        for entry in content {
            if let Some(text) = entry.get("text").and_then(Value::as_str) {
                if let Ok(inner) = serde_json::from_str::<Value>(text) {
                    if inner.get("success").and_then(Value::as_bool) == Some(false) {
                        let msg = inner
                            .get("error")
                            .or_else(|| inner.get("message"))
                            .and_then(Value::as_str)
                            .unwrap_or(text);
                        return Some(msg.to_string());
                    }
                    if let Some(err) = inner.get("error") {
                        if !err.is_null() && err.as_str().map(|s| !s.trim().is_empty()).unwrap_or(true) {
                            return Some(err.to_string());
                        }
                    }
                }
            }
        }
    }
    None
}

fn extract_products_from_value(val: &Value) -> Vec<McpProductCandidate> {
    if let Some(arr) = val.as_array() {
        let parsed = parse_product_array(arr);
        if !parsed.is_empty() {
            return parsed;
        }
        for elem in arr {
            let nested = extract_products_from_value(elem);
            if !nested.is_empty() {
                return nested;
            }
        }
    }
    if let Some(map) = val.as_object() {
        for key in [
            "products",
            "items",
            "results",
            "searchResults",
            "storeProducts",
            "hits",
            "catalog",
            "data",
        ] {
            if let Some(sub) = map.get(key) {
                let nested = extract_products_from_value(sub);
                if !nested.is_empty() {
                    return nested;
                }
            }
        }
        if let Some(one) = parse_product_object(val) {
            return vec![one];
        }
        for (_k, v) in map {
            if v.is_array() || v.is_object() {
                let nested = extract_products_from_value(v);
                if !nested.is_empty() {
                    return nested;
                }
            }
        }
    }
    Vec::new()
}

fn try_parse_embedded_json(raw: &str) -> Option<Value> {
    let trimmed = raw.trim();
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        return Some(v);
    }
    if let Some(start) = trimmed.find('{') {
        if let Some(end) = trimmed.rfind('}') {
            if end > start {
                if let Ok(v) = serde_json::from_str::<Value>(&trimmed[start..=end]) {
                    return Some(v);
                }
            }
        }
    }
    if let Some(start) = trimmed.find('[') {
        if let Some(end) = trimmed.rfind(']') {
            if end > start {
                if let Ok(v) = serde_json::from_str::<Value>(&trimmed[start..=end]) {
                    return Some(v);
                }
            }
        }
    }
    None
}

fn extract_id_from_plain_text(text: &str, labels: &[&str]) -> Option<String> {
    for line in text.lines() {
        let lower = line.to_ascii_lowercase();
        for label in labels {
            if let Some(idx) = lower.find(label) {
                let rest = line[idx + label.len()..].trim_start();
                let rest = rest.trim_start_matches([':', '=', ' ', '"', '\'']);
                let token: String = rest
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                    .collect();
                if !token.is_empty() {
                    return Some(token);
                }
            }
        }
    }
    None
}

fn extract_products_from_rpc(val: &Value) -> Vec<McpProductCandidate> {
    let Some(result) = val.get("result") else {
        return Vec::new();
    };

    let direct = extract_products_from_value(result);
    if !direct.is_empty() {
        return direct;
    }

    if let Some(content) = result.get("content").and_then(Value::as_array) {
        for entry in content {
            if let Some(text) = entry.get("text").and_then(Value::as_str) {
                if let Some(inner) = try_parse_embedded_json(text) {
                    let parsed = extract_products_from_value(&inner);
                    if !parsed.is_empty() {
                        return parsed;
                    }
                }
                let pid = extract_id_from_plain_text(
                    text,
                    &["product_id", "productid", "store_product_id", "sku_id", "id"],
                );
                let vid = extract_id_from_plain_text(
                    text,
                    &["variant_id", "variantid", "product_variant_id", "pack_id"],
                );
                if pid.is_some() || vid.is_some() {
                    return vec![McpProductCandidate {
                        zepto_sku_id: pid,
                        variant_id: vid,
                        store_id: None,
                        name: String::new(),
                        brand: String::new(),
                        unit: String::new(),
                        price: 0.0,
                    }];
                }
            }
        }
    }

    Vec::new()
}

fn parse_product_array(arr: &[Value]) -> Vec<McpProductCandidate> {
    arr.iter().filter_map(parse_product_object).collect()
}

fn read_id_field(map: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(v) = map.get(*key) {
            if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                return Some(s.to_string());
            }
            if let Some(n) = v.as_i64() {
                return Some(n.to_string());
            }
        }
    }
    None
}

fn parse_product_object(obj: &Value) -> Option<McpProductCandidate> {
    let root_map = obj.as_object()?;
    let prod_map = root_map
        .get("product")
        .or_else(|| root_map.get("productResponse").and_then(|pr| pr.get("product")))
        .and_then(Value::as_object)
        .unwrap_or(root_map);

    let variant_map = root_map
        .get("productVariant")
        .or_else(|| root_map.get("selectedVariant"))
        .or_else(|| root_map.get("defaultVariant"))
        .or_else(|| {
            root_map
                .get("productResponse")
                .and_then(|pr| pr.get("productVariant"))
        })
        .or_else(|| {
            root_map
                .get("variants")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
        })
        .and_then(Value::as_object);

    let name = prod_map
        .get("name")
        .or_else(|| prod_map.get("item_name"))
        .or_else(|| prod_map.get("title"))
        .or_else(|| root_map.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();

    let price = read_normalized_money_field(
        root_map,
        &[
            "discountedSellingPriceInPaise",
            "sellingPriceInPaise",
            "priceInPaise",
            "unitPriceInPaise",
            "discountedSellingPrice",
            "sellingPrice",
            "price",
            "unit_price",
            "unitPrice",
            "mrp",
        ],
    )
    .or_else(|| {
        read_normalized_money_field(
            prod_map,
            &["discountedSellingPrice", "sellingPrice", "price", "mrp"],
        )
    })
    .or_else(|| {
        variant_map.and_then(|v| {
            read_normalized_money_field(
                v,
                &[
                    "discountedSellingPriceInPaise",
                    "sellingPriceInPaise",
                    "discountedSellingPrice",
                    "sellingPrice",
                    "price",
                    "mrp",
                ],
            )
        })
    })
    .unwrap_or(0.0);

    let zepto_sku_id = read_id_field(
        root_map,
        &["product_id", "productId", "sku_id", "skuId", "zepto_sku_id", "id"],
    )
    .or_else(|| read_id_field(prod_map, &["product_id", "productId", "id"]));

    let variant_id = read_id_field(
        root_map,
        &[
            "product_variant_id",
            "productVariantId",
            "variant_id",
            "variantId",
            "pack_id",
            "packId",
            "store_product_id",
            "storeProductId",
        ],
    )
    .or_else(|| {
        variant_map.and_then(|vm| {
            read_id_field(
                vm,
                &[
                    "productVariantId",
                    "product_variant_id",
                    "variant_id",
                    "variantId",
                    "id",
                ],
            )
        })
    });

    let store_id = read_id_field(root_map, &["store_id", "storeId"]);

    if name.is_empty() && price <= 0.0 && zepto_sku_id.is_none() && variant_id.is_none() {
        return None;
    }

    let brand = prod_map
        .get("brand")
        .or_else(|| root_map.get("brand"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let unit = variant_map
        .and_then(|v| v.get("formattedPacksize").or_else(|| v.get("packsize")).or_else(|| v.get("unit")))
        .or_else(|| root_map.get("unit"))
        .or_else(|| root_map.get("pack_size"))
        .or_else(|| root_map.get("weight"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();

    Some(McpProductCandidate {
        zepto_sku_id,
        variant_id,
        store_id,
        name,
        brand,
        unit,
        price,
    })
}

fn pick_best_candidate(
    candidates: &[McpProductCandidate],
    preferred_brand: &str,
) -> Option<McpProductCandidate> {
    if candidates.is_empty() {
        return None;
    }
    let brand_norm = preferred_brand.trim().to_ascii_lowercase();
    if !brand_norm.is_empty() {
        if let Some(matched) = candidates.iter().find(|c| {
            c.brand.to_ascii_lowercase().contains(&brand_norm)
                || c.name.to_ascii_lowercase().contains(&brand_norm)
        }) {
            return Some(matched.clone());
        }
    }
    Some(candidates[0].clone())
}
