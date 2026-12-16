const SAMPLE_BANK_CSV = [
  "Date,Narration,Ref No,Debit,Credit",
  '01/12/2026,UPI/DR/9001/ZEPTO/HDFC/zepto@ybl/Groceries,UTR1001,"₹1,250.00",',
  '01/12/2026,UPI/DR/9001/ZEPTO/HDFC/zepto@ybl/Groceries,UTR1001,"₹1,250.00",',
  "02/12/2026,UPI/DR/9002/SWIGGY/ICICI/swiggy@icici/Dinner,UTR1002,420.00,",
  "03/12/2026,SALARY CREDIT,SAL001,,95000.00",
  "04/12/2026,BESCOM ELECTRICITY BILL,BILL99,1800.00,",
  "05/12/2026,APOLLO PHARMACY,MED55,350.00,"
].join("\n");

function loadLoggedOrderIds() {
  try {
    const raw = localStorage.getItem("finpulse_logged_zepto_orders");
    const parsed = raw ? JSON.parse(raw) : [];
    return new Set(Array.isArray(parsed) ? parsed : []);
  } catch {
    return new Set();
  }
}

function saveLoggedOrderId(orderId) {
  if (!orderId) return;
  state.loggedZeptoOrderIds.add(orderId);
  try {
    localStorage.setItem(
      "finpulse_logged_zepto_orders",
      JSON.stringify(Array.from(state.loggedZeptoOrderIds))
    );
  } catch {
    // Ignore storage quota errors
  }
}

const state = {
  user: null,
  profile: null,
  budget: null,
  overview: null,
  recurringBills: null,
  auditTrail: null,
  expenses: null,
  smartCart: null,
  guidance: null,
  zeptoAccountProof: null,
  lastZeptoOrderId: null,
  zeptoOrderPollTimer: null,
  zeptoOrderPollInFlight: false,
  loggedZeptoOrderIds: loadLoggedOrderIds(),
  guidanceGeneratedAt: null,
  expandedExpenseDates: new Set(),
  chatHistory: []
};

function fmtInr(num) {
  const n = Number(num || 0);
  return `₹${n.toLocaleString("en-IN", { minimumFractionDigits: 2, maximumFractionDigits: 2 })}`;
}

function escapeHtml(str) {
  return String(str ?? "")
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;")
    .replaceAll("'", "&#39;");
}

function stripUuidClutter(raw) {
  return String(raw ?? "")
    .replace(/\(\s*[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\s*\)/gi, "")
    .replace(/\[\s*[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\s*\]/gi, "")
    .replace(/\b[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\b/gi, "")
    .replace(/Saved Address\s*\(\s*\)/gi, "")
    .replace(/\(\s*\)/g, "")
    .replace(/\s{2,}/g, " ")
    .replace(/,\s*,+/g, ",")
    .trim();
}

function clearAllToasts() {
  document.querySelectorAll("#toast-container .toast").forEach((el) => el.remove());
}

function showToast(msg, isError = false) {
  const container = document.getElementById("toast-container");
  clearAllToasts();
  const el = document.createElement("div");
  el.className = `toast${isError ? " error" : ""}`;
  el.textContent = stripUuidClutter(msg);
  container.appendChild(el);
  setTimeout(() => el.remove(), 3600);
}

function clearErrorToasts() {
  document.querySelectorAll("#toast-container .toast.error").forEach((el) => el.remove());
}

function getApiBaseUrl() {
  return String(window.API_BASE_URL || "").trim().replace(/\/+$/, "");
}

function buildApiUrl(path) {
  if (/^https?:\/\//i.test(path)) {
    return path;
  }
  const base = getApiBaseUrl();
  const normPath = path.startsWith("/") ? path : `/${path}`;
  return `${base}${normPath}`;
}

function getStoredSessionToken() {
  try {
    return localStorage.getItem("finpulse_session_token") || "";
  } catch {
    return "";
  }
}

function setStoredSessionToken(token) {
  try {
    if (token) {
      localStorage.setItem("finpulse_session_token", token);
    } else {
      localStorage.removeItem("finpulse_session_token");
    }
  } catch {
    // Ignore storage quota errors
  }
}

async function api(path, options = {}) {
  const token = getStoredSessionToken();
  const headers = { ...(options.headers || {}) };
  if (token && !headers.Authorization && !headers.authorization) {
    headers.Authorization = `Bearer ${token}`;
  }
  const res = await fetch(buildApiUrl(path), {
    credentials: "include",
    ...options,
    headers
  });

  if (res.status === 204) {
    return null;
  }

  const text = await res.text();
  let data = null;
  if (text) {
    try {
      data = JSON.parse(text);
    } catch {
      data = { raw: text };
    }
  }

  if (!res.ok) {
    if (res.status === 401 && path === "/api/auth/me") {
      setStoredSessionToken(null);
    }
    const err = new Error(data?.error || `Request failed (${res.status})`);
    err.status = res.status;
    err.data = data;
    throw err;
  }
  return data;
}

function switchAuthTab(tab) {
  const isLogin = tab === "login";
  document.getElementById("tab-login-btn").classList.toggle("active", isLogin);
  document.getElementById("tab-signup-btn").classList.toggle("active", !isLogin);
  document.getElementById("login-form").classList.toggle("hidden", !isLogin);
  document.getElementById("signup-form").classList.toggle("hidden", isLogin);
}

function switchPanel(panelName) {
  document.querySelectorAll(".nav-btn").forEach((btn) => {
    btn.classList.toggle("active", btn.dataset.panel === panelName);
  });
  document.querySelectorAll(".panel").forEach((panel) => {
    panel.classList.toggle("hidden", panel.id !== `panel-${panelName}`);
  });
}

function showAuthView() {
  document.getElementById("auth-view").classList.remove("hidden");
  document.getElementById("app-view").classList.add("hidden");
}

function showAppView() {
  document.getElementById("auth-view").classList.add("hidden");
  document.getElementById("app-view").classList.remove("hidden");
}

async function bootstrapSession() {
  try {
    const me = await api("/api/auth/me");
    state.user = me;
    showAppView();
    await refreshAllData();
  } catch {
    state.user = null;
    showAuthView();
  }
}

async function refreshAllData() {
  await Promise.all([
    loadProfile(),
    loadBudget(),
    loadExpenses(),
    loadSmartCart(),
    loadOverview(),
    loadRecurringBills(),
    loadAuditTrail(),
    loadGuidanceSummary(),
    loadZeptoAccountProof({ interactive: false })
  ]);
  renderBudgetPanel();
  renderKpis();
}

function stopZeptoOrderPolling() {
  if (state.zeptoOrderPollTimer) {
    clearInterval(state.zeptoOrderPollTimer);
    state.zeptoOrderPollTimer = null;
  }
}

function startZeptoOrderPolling(orderId = null) {
  stopZeptoOrderPolling();
  const targetId = orderId || state.lastZeptoOrderId || null;
  state.zeptoOrderPollTimer = setInterval(() => {
    refreshZeptoOrderStatus(targetId, { silent: true, startPolling: false });
  }, 15000);
}

async function maybeLogDeliveredZeptoExpense(statusRes) {
  const orderId = statusRes.order_id || state.lastZeptoOrderId;
  const totalPaid = Number(statusRes.total_paid ?? 0);
  if (!orderId || !Number.isFinite(totalPaid) || totalPaid <= 0) {
    return false;
  }
  if (state.loggedZeptoOrderIds.has(orderId)) {
    return false;
  }
  const existing = (state.expenses?.expenses || []).some(
    (ex) =>
      String(ex.merchant || "").toLowerCase() === "zepto" &&
      String(ex.description || "").includes(orderId)
  );
  if (existing) {
    saveLoggedOrderId(orderId);
    return false;
  }
  try {
    await api("/api/expenses", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        merchant: "Zepto",
        amount: totalPaid,
        category: "groceries",
        description: `Zepto delivered order #${orderId}`
      })
    });
    saveLoggedOrderId(orderId);
    await Promise.all([loadExpenses(), loadGuidanceSummary()]);
    renderKpis();
    showToast(`Order #${orderId} delivered · Logged ${fmtInr(totalPaid)} to monthly expenses`);
    return true;
  } catch (err) {
    showToast(`Delivered order #${orderId}, expense log note: ${err.message}`, true);
    return false;
  }
}

function renderZeptoAccountProofCard(res) {
  const badgeEl = document.getElementById("zepto-account-badge");
  const bodyEl = document.getElementById("zepto-account-proof-body");
  const signInBtn = document.getElementById("zepto-signin-btn");
  if (!badgeEl || !bodyEl) return;

  if (!res.connected) {
    badgeEl.className = "badge badge-neutral";
    badgeEl.textContent = "Zepto MCP Unavailable";
    if (signInBtn) {
      signInBtn.disabled = false;
      signInBtn.textContent = "Connect Zepto";
      signInBtn.className = "btn btn-secondary btn-sm";
    }
    bodyEl.innerHTML = `<p class="muted">${escapeHtml(res.mcp_error || "Could not verify Zepto account right now.")}</p>`;
    return;
  }

  const city = (res.city && String(res.city).trim()) || "Bengaluru";
  const identityParts = [res.user_name, res.phone, res.email]
    .filter((s) => typeof s === "string" && s.trim().length > 0)
    .map((s) => s.trim());
  const identityLabel = res.sandbox_mode
    ? `Connected to Zepto (${city})`
    : (identityParts.length > 0
      ? `Connected Zepto Account: ${identityParts.join(" · ")}`
      : `Connected to Zepto (${city})`);

  badgeEl.className = "badge badge-success";
  badgeEl.textContent = identityLabel;
  if (signInBtn) {
    signInBtn.textContent = `Connected to Zepto (${city})`;
    signInBtn.className = "btn btn-ghost btn-sm";
  }

  const addresses = Array.isArray(res.saved_addresses) ? res.saved_addresses : [];
  const addressesHtml = addresses.length > 0
    ? `
      <div style="margin-bottom:10px;">
        <div class="muted" style="font-size:0.8rem;margin-bottom:6px;font-weight:600;">Delivery Location &amp; Addresses</div>
        <div class="zepto-addresses-strip">
          ${addresses.map((a) => `
            <div class="zepto-address-chip">
              ${a.label ? `<strong>${escapeHtml(a.label)}:</strong> ` : ""}
              <span>${escapeHtml(stripUuidClutter(cleanPreviewLine(a.formatted_address)))}</span>
            </div>
          `).join("")}
        </div>
      </div>
    `
    : "";

  const orders = Array.isArray(res.recent_orders) ? res.recent_orders.slice(0, 3) : [];
  const ordersHtml = orders.length === 0
    ? `
      <div class="row-gap">
        <span class="badge badge-success">${res.sandbox_mode ? "Sandbox Session Ready" : "Verified · Ready for first order"}</span>
        <span class="muted">No past Zepto orders yet. Click Sync to Zepto &amp; Pay to record your cart.</span>
      </div>
    `
    : `
      <div class="zepto-proof-grid">
        ${orders.map((o) => `
          <div class="zepto-past-order-card">
            <div class="row-between">
              <strong>Order #${escapeHtml(o.order_id)}</strong>
              ${o.total_amount != null ? `<strong>${fmtInr(o.total_amount)}</strong>` : ""}
            </div>
            <div class="muted">
              ${escapeHtml([o.ordered_at, o.status].filter(Boolean).join(" · ") || "Zepto Order")}
            </div>
            ${o.summary ? `<div class="muted">${escapeHtml(o.summary)}</div>` : ""}
          </div>
        `).join("")}
      </div>
    `;

  bodyEl.innerHTML = `
    ${addressesHtml}
    ${ordersHtml}
    <div class="row-gap" style="margin-top:10px;">
      <a class="btn btn-ghost btn-sm" href="https://www.zeptonow.com" target="_blank" rel="noopener">Open Zepto (zeptonow.com) ↗</a>
    </div>
  `;
}

function openExternalZeptoUrl(url) {
  const trimmed = String(url || "").trim();
  if (!trimmed || trimmed === "#" || !/^https?:\/\//i.test(trimmed)) {
    return;
  }
  const parsedOrigin = (() => {
    try {
      return new URL(trimmed).origin;
    } catch {
      return "";
    }
  })();
  if (!parsedOrigin || parsedOrigin === window.location.origin) {
    return;
  }
  window.open(trimmed, "_blank", "noopener");
}

async function signInToZepto(e) {
  if (e && typeof e.preventDefault === "function") {
    e.preventDefault();
  }
  clearAllToasts();
  const wasConnected = Boolean(state.zeptoAccountProof?.connected);
  const btn = document.getElementById("zepto-signin-btn");
  if (btn) btn.disabled = true;
  try {
    const res = await api("/api/zepto/connect", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({})
    });
    state.zeptoAccountProof = res;
    document.getElementById("zepto-auth-prompt")?.classList.add("hidden");
    renderZeptoAccountProofCard(res);
    const city = (res.city && String(res.city).trim()) || "Bengaluru";
    showToast(`Connected to Zepto (${city})`);
    if (!wasConnected) {
      openExternalZeptoUrl("https://www.zeptonow.com");
    }
    await loadAuditTrail();
  } catch (err) {
    showToast(err.message, true);
  } finally {
    if (btn) btn.disabled = false;
  }
}

async function loadZeptoAccountProof({ interactive = false } = {}) {
  const badgeEl = document.getElementById("zepto-account-badge");
  const bodyEl = document.getElementById("zepto-account-proof-body");
  const signInBtn = document.getElementById("zepto-signin-btn");
  if (!badgeEl || !bodyEl) return;

  try {
    const res = await api("/api/smart-cart/zepto-account-proof");
    state.zeptoAccountProof = res;
    renderZeptoAccountProofCard(res);

    const orders = Array.isArray(res.recent_orders) ? res.recent_orders.slice(0, 3) : [];
    const activeOrder = orders.find((o) => {
      const st = String(o.status || "").toLowerCase();
      return st && !st.includes("deliv") && !st.includes("cancel") && !st.includes("fail") && !st.includes("refund") && !st.includes("sync");
    });
    if (activeOrder && !state.zeptoOrderPollTimer && !res.sandbox_mode) {
      state.lastZeptoOrderId = activeOrder.order_id;
      refreshZeptoOrderStatus(activeOrder.order_id, { silent: true, startPolling: true });
    }

    if (interactive) {
      const city = (res.city && String(res.city).trim()) || "Bengaluru";
      showToast(res.sandbox_mode ? `Connected to Zepto (${city})` : "Zepto account, saved addresses & order history verified");
    }
  } catch (err) {
    if (err.status === 401 && err.data?.auth_required) {
      if (signInBtn) {
        signInBtn.disabled = false;
        signInBtn.textContent = "Connect Zepto";
        signInBtn.className = "btn btn-secondary btn-sm";
      }
      badgeEl.className = "badge badge-neutral";
      badgeEl.textContent = "Zepto Login Needed";
      bodyEl.innerHTML = `
        <div class="row-between" style="gap:10px;flex-wrap:wrap;">
          <p class="muted" style="margin:0;">Click <strong>Log in to Zepto</strong> to connect a local sandbox session (${escapeHtml(state.profile?.city || "Bengaluru")}) in-place, or open Zepto directly.</p>
          <div class="row-gap">
            <a id="zepto-login-link" href="javascript:void(0)" class="btn btn-secondary btn-sm zepto-inline-signin-btn">Log in to Zepto</a>
            <a class="btn btn-ghost btn-sm" href="https://www.zeptonow.com" target="_blank" rel="noopener">Open Zepto ↗</a>
          </div>
        </div>
      `;
      const inlineLoginEl = bodyEl.querySelector("#zepto-login-link");
      if (inlineLoginEl) {
        inlineLoginEl.onclick = signInToZepto;
      }
      if (interactive) {
        await signInToZepto();
      }
      return;
    }
    badgeEl.className = "badge badge-neutral";
    badgeEl.textContent = "Zepto Check Pending";
    bodyEl.innerHTML = `<p class="muted">${escapeHtml(err.message)}</p>`;
    if (interactive) {
      showToast(err.message, true);
    }
  }
}

async function refreshZeptoOrderStatus(orderId = null, { silent = false, startPolling = false } = {}) {
  const trackerEl = document.getElementById("zepto-order-tracker-body");
  if (!trackerEl || state.zeptoOrderPollInFlight) return;

  const targetOrderId = orderId || state.lastZeptoOrderId || "";
  const query = targetOrderId ? `?order_id=${encodeURIComponent(targetOrderId)}` : "";

  state.zeptoOrderPollInFlight = true;
  try {
    const res = await api(`/api/smart-cart/zepto-order-status${query}`);
    clearErrorToasts();

    if (res.order_id) {
      state.lastZeptoOrderId = res.order_id;
    }

    const stages = [
      { key: "confirmed", label: "1. Confirmed" },
      { key: "packing", label: "2. Packing" },
      { key: "out_for_delivery", label: "3. Out for Delivery" },
      { key: "delivered", label: "4. Delivered" }
    ];
    const activeIdx = Math.max(0, stages.findIndex((s) => s.key === res.fulfillment_stage));

    const stepperHtml = `
      <div class="tracker-stepper">
        ${stages.map((st, idx) => {
          const cls = idx < activeIdx
            ? "tracker-step done"
            : (idx === activeIdx ? "tracker-step current" : "tracker-step");
          return `<div class="${cls}">${escapeHtml(st.label)}</div>`;
        }).join("")}
      </div>
    `;

    const items = Array.isArray(res.items) ? res.items : [];
    const fees = Array.isArray(res.fees) ? res.fees : [];
    const metaParts = [];
    if (res.order_id) metaParts.push(`Order ID: ${escapeHtml(res.order_id)}`);
    if (res.payment_status) metaParts.push(`Payment: ${escapeHtml(res.payment_status)}`);
    if (res.eta) metaParts.push(`ETA: ${escapeHtml(res.eta)}`);
    if (res.rider_info) metaParts.push(`Rider: ${escapeHtml(res.rider_info)}`);
    if (res.total_paid != null) metaParts.push(`Total Paid: ${fmtInr(res.total_paid)}`);

    const itemsHtml = items.length > 0
      ? `
        <div class="receipt-rows">
          ${items.map((it) => `
            <div class="receipt-row">
              <span>${escapeHtml(it.name)} × ${it.quantity}</span>
              <span>${fmtInr(it.line_total)}</span>
            </div>
          `).join("")}
          ${fees.map((f) => `
            <div class="receipt-row muted">
              <span>${escapeHtml(f.label)}</span>
              <span>${fmtInr(f.amount)}</span>
            </div>
          `).join("")}
        </div>
      `
      : "";

    const isDelivered = res.fulfillment_stage === "delivered";
    if (isDelivered) {
      stopZeptoOrderPolling();
      await maybeLogDeliveredZeptoExpense(res);
    } else if (startPolling && !state.zeptoOrderPollTimer) {
      startZeptoOrderPolling(res.order_id || targetOrderId);
    }

    const pollStatusBadge = isDelivered
      ? `<span class="badge badge-success">Delivered · Expense Logged</span>`
      : (state.zeptoOrderPollTimer
        ? `<span class="badge badge-neutral">Auto-updating every 15s</span>`
        : "");

    const trackingHref = res.tracking_url || "https://www.zepto.com/orders";
    const errHtml = res.mcp_error
      ? `<div class="muted">${escapeHtml(res.mcp_error)}</div>`
      : "";

    trackerEl.innerHTML = `
      <div class="zepto-tracker-box">
        <div class="row-between">
          <div class="row-gap">
            <strong>Live Zepto Order Status &amp; Receipt</strong>
            ${pollStatusBadge}
          </div>
          <button id="tracker-recheck-btn" type="button" class="btn btn-ghost btn-sm">Refresh</button>
        </div>
        ${stepperHtml}
        <div style="font-size:0.87rem;font-weight:600;">${metaParts.join(" · ") || "Status retrieved from Zepto MCP."}</div>
        ${itemsHtml}
        <div class="muted" style="font-size:0.83rem;">
          <a href="${escapeHtml(trackingHref)}" target="_blank" rel="noopener">Track Orders on Zepto (${escapeHtml(trackingHref)})</a>
          · ${escapeHtml(res.tracking_note || "Live GPS map tracking is also available inside the Zepto mobile app.")}
        </div>
        ${errHtml}
      </div>
    `;
    trackerEl.classList.remove("hidden");
    const recheckBtn = document.getElementById("tracker-recheck-btn");
    if (recheckBtn) {
      recheckBtn.addEventListener("click", () => refreshZeptoOrderStatus(res.order_id || targetOrderId, { silent: false, startPolling: !isDelivered }));
    }
    if (!silent) {
      showToast("Live Zepto order status & receipt refreshed");
    }
  } catch (err) {
    if (err.status === 401 && err.data?.auth_required) {
      stopZeptoOrderPolling();
      if (!silent) {
        showToast("Click Connect Zepto to view live order status", true);
      }
    } else if (!silent) {
      showToast(err.message, true);
    }
  } finally {
    state.zeptoOrderPollInFlight = false;
  }
}

function renderProfile() {
  if (!state.profile) return;
  document.getElementById("header-user-name").textContent = state.profile.name || state.profile.email;
  const cityEl = document.getElementById("header-user-city");
  cityEl.textContent = state.profile.city || "";
  cityEl.classList.toggle("hidden", !state.profile.city);

  document.getElementById("prof-name").value = state.profile.name || "";
  document.getElementById("prof-city").value = state.profile.city || "";
  document.getElementById("prof-email").value = state.profile.email || "";
  document.getElementById("prof-income").value =
    state.profile.monthly_income > 0 ? state.profile.monthly_income : 90000;
  document.getElementById("prof-cap").value =
    state.profile.weekly_grocery_cap > 0 ? state.profile.weekly_grocery_cap : 3000;
  document.getElementById("prof-zepto-device-id").value =
    state.profile.zepto_device_id || "5316414682344553";
}

async function loadProfile() {
  state.profile = await api("/api/profile");
  renderProfile();
}

async function loadBudget() {
  state.budget = await api("/api/budget");
  renderBudgetPanel();
}

function formatCategoryLabel(raw) {
  const key = String(raw || "").trim().toLowerCase();
  const labels = {
    groceries: "Groceries",
    dining: "Food & Dining",
    transport: "Transport",
    utilities: "Bills",
    bills: "Bills",
    transfers: "Transfers",
    health: "Health",
    shopping: "Shopping",
    entertainment: "Entertainment",
    other: "Other"
  };
  return labels[key] || raw || "Other";
}

async function loadExpenses() {
  const cat = document.getElementById("filter-category")?.value || "";
  const month = document.getElementById("filter-month")?.value || "";
  const search = document.getElementById("filter-search")?.value?.trim() || "";
  const params = new URLSearchParams();
  if (cat) params.set("category", cat);
  if (month) params.set("month", month);
  if (search) params.set("search", search);
  const qs = params.toString();
  state.expenses = await api(`/api/expenses${qs ? `?${qs}` : ""}`);
  renderExpensesTable();
}

async function loadSmartCart() {
  const includeRemoved = document.getElementById("cart-show-removed").checked;
  try {
    state.smartCart = await api(`/api/smart-cart?include_removed=${includeRemoved}`);
  } catch (err) {
    if (err.status === 404) {
      state.smartCart = null;
    } else {
      throw err;
    }
  }
  renderSmartCart();
}

async function loadOverview() {
  state.overview = await api("/api/overview");
  renderOverviewDashboard();
}

async function loadRecurringBills() {
  state.recurringBills = await api("/api/recurring-bills");
  renderRecurringBills();
}

function renderRecurringBills() {
  const data = state.recurringBills;
  const totalEl = document.getElementById("overview-recurring-total");
  const listEl = document.getElementById("overview-recurring-list");
  if (!totalEl || !listEl) return;

  if (!data || !Array.isArray(data.bills) || data.bills.length === 0) {
    totalEl.className = "badge badge-neutral";
    totalEl.textContent = "₹0.00 / mo";
    listEl.innerHTML = `<p class="muted">No recurring monthly bills or subscriptions detected yet. Import 2+ months of statements to detect commitments automatically.</p>`;
    return;
  }

  totalEl.className = "badge badge-success";
  totalEl.textContent = `${fmtInr(data.total_monthly_commitments)} / mo · ${data.bill_count} bill${data.bill_count === 1 ? "" : "s"}`;
  listEl.innerHTML = data.bills
    .map((b) => {
      const nextDate = (b.next_expected_at || "").slice(0, 10);
      return `
        <div class="mini-row">
          <div class="row-between">
            <strong>${escapeHtml(b.merchant)}</strong>
            <strong>${fmtInr(b.monthly_commitment)}/mo</strong>
          </div>
          <div class="row-between" style="margin-top:4px;">
            <span class="badge badge-neutral">${escapeHtml(formatCategoryLabel(b.category))}</span>
            <span class="badge ${b.confidence === "high" ? "badge-success" : "badge-neutral"}">${escapeHtml(b.confidence)}</span>
          </div>
          <div class="muted" style="font-size:0.78rem;margin-top:6px;">
            ${b.occurrences} charge${b.occurrences === 1 ? "" : "s"} · Every ~${b.cadence_days}d · Next ~${escapeHtml(nextDate)}
          </div>
        </div>
      `;
    })
    .join("");
}

function formatAuditActionBadge(action) {
  const map = {
    csv_upload: { label: "CSV Upload", cls: "badge-neutral" },
    transaction_categorization: { label: "Categorization", cls: "badge-neutral" },
    budget_check: { label: "Budget Check", cls: "badge-success" },
    zepto_cart_sync: { label: "Zepto Cart Sync", cls: "badge-success" },
    zepto_connect: { label: "Zepto Connect", cls: "badge-success" }
  };
  const hit = map[action] || { label: String(action || "Event"), cls: "badge-neutral" };
  return `<span class="badge ${hit.cls}">${escapeHtml(hit.label)}</span>`;
}

function renderAuditTrail() {
  const tbody = document.getElementById("audit-trail-tbody");
  const badge = document.getElementById("audit-trail-count-badge");
  if (!tbody) return;

  const logs = Array.isArray(state.auditTrail?.logs) ? state.auditTrail.logs : [];
  if (badge) {
    badge.textContent = `${logs.length} event${logs.length === 1 ? "" : "s"}`;
  }
  if (logs.length === 0) {
    tbody.innerHTML = `<tr><td colspan="4" class="muted">No audit events recorded yet. Upload a CSV, check your budget, or sync Zepto to trace live events.</td></tr>`;
    return;
  }

  tbody.innerHTML = logs
    .map((entry) => {
      const ts = entry.created_at ? new Date(entry.created_at).toLocaleString() : "—";
      const badgeHtml = formatAuditActionBadge(entry.action);
      return `
        <tr>
          <td style="white-space:nowrap;">${escapeHtml(ts)}</td>
          <td style="white-space:nowrap;">${badgeHtml}</td>
          <td style="white-space:nowrap;"><code>${escapeHtml(entry.trace_id)}</code></td>
          <td>${escapeHtml(entry.details)}</td>
        </tr>
      `;
    })
    .join("");
}

async function loadAuditTrail({ interactive = false } = {}) {
  try {
    state.auditTrail = await api("/api/audit-trail?limit=50");
    renderAuditTrail();
    if (interactive) {
      showToast(`Loaded ${state.auditTrail?.count ?? 0} audit log event(s)`);
    }
  } catch (err) {
    if (interactive) {
      showToast(err.message, true);
    }
  }
}

async function loadGuidanceSummary() {
  state.guidance = await api("/api/money-guidance");
  renderGuidanceSummary();
}

function renderOverviewDashboard() {
  const ov = state.overview;
  if (!ov) return;

  const safeVal = Number(ov.safe_to_spend_today || 0);
  const safeEl = document.getElementById("overview-safe-today");
  const safeBadge = document.getElementById("overview-safe-badge");
  const safeBanner = document.getElementById("overview-safe-banner");
  const safeBreak = document.getElementById("overview-safe-breakdown");

  if (safeEl) {
    safeEl.textContent = `${fmtInr(safeVal)} / day`;
  }
  if (safeBadge && safeBanner) {
    if (safeVal <= 0) {
      safeBadge.className = "badge badge-warn";
      safeBadge.textContent = "Over Pace";
      safeBanner.style.background = "var(--warn-bg)";
      safeBanner.style.color = "var(--warn-text)";
    } else if (safeVal < 500) {
      safeBadge.className = "badge badge-warn";
      safeBadge.textContent = "Tight";
      safeBanner.style.background = "var(--warn-bg)";
      safeBanner.style.color = "var(--warn-text)";
    } else {
      safeBadge.className = "badge badge-success";
      safeBadge.textContent = "On Track";
      safeBanner.style.background = "";
      safeBanner.style.color = "";
    }
  }
  if (safeBreak) {
    safeBreak.innerHTML = `
      <div class="meta-pill"><span>Income:</span> <strong>${fmtInr(ov.monthly_income)}</strong></div>
      <div class="meta-pill"><span>Fixed Bills:</span> <strong>${fmtInr(ov.fixed_bills)}</strong></div>
      <div class="meta-pill"><span>Savings Target:</span> <strong>${fmtInr(ov.savings_target)}</strong></div>
      <div class="meta-pill"><span>MTD Spend:</span> <strong>${fmtInr(ov.month_to_date_spend)}</strong></div>
      <div class="meta-pill"><span>Days Left:</span> <strong>${ov.remaining_days_in_month}</strong></div>
    `;
  }

  const incLabel = document.getElementById("overview-income-label");
  const incBar = document.getElementById("overview-income-bar");
  const incSub = document.getElementById("overview-income-sub");
  const incPct = Number(ov.income_spend_pct || 0);
  if (incLabel) incLabel.textContent = `${fmtInr(ov.month_to_date_spend)} / ${fmtInr(ov.monthly_income)}`;
  if (incBar) {
    incBar.style.width = `${Math.min(100, Math.max(0, incPct)).toFixed(1)}%`;
    incBar.className = `progress-fill ${incPct > 100 ? "over" : ""}`;
  }
  if (incSub) {
    incSub.textContent = `${incPct.toFixed(1)}% of monthly income used · Remaining ${fmtInr(ov.remaining_monthly_income)}`;
  }

  const grocLabel = document.getElementById("overview-grocery-label");
  const grocBar = document.getElementById("overview-grocery-bar");
  const grocSub = document.getElementById("overview-grocery-sub");
  const grocPct = Number(ov.weekly_grocery_pct || 0);
  if (grocLabel) grocLabel.textContent = `${fmtInr(ov.weekly_grocery_total)} / ${fmtInr(ov.weekly_grocery_cap)}`;
  if (grocBar) {
    grocBar.style.width = `${Math.min(100, Math.max(0, grocPct)).toFixed(1)}%`;
    grocBar.className = `progress-fill ${grocPct > 100 ? "over" : ""}`;
  }
  if (grocSub) {
    const draftTxt = ov.active_cart_status === "draft" && ov.active_cart_subtotal > 0
      ? ` + Draft ${fmtInr(ov.active_cart_subtotal)}`
      : "";
    grocSub.textContent = `Zepto: ${fmtInr(ov.weekly_zepto_grocery_spend)}${draftTxt} · CSV/Other: ${fmtInr(ov.weekly_csv_grocery_spend)} (${grocPct.toFixed(1)}% of cap)`;
  }

  const bars = document.getElementById("overview-budget-bars");
  const cats = Array.isArray(ov.top_categories) ? ov.top_categories : [];
  if (bars) {
    if (cats.length === 0) {
      bars.innerHTML = `<p class="muted">No spending or category allocations yet. Import a CSV or add expenses.</p>`;
    } else {
      const maxCatSpend = Math.max(1, ...cats.map((c) => Number(c.spent_this_month || 0)));
      const totalSpend = Math.max(1, Number(ov.month_to_date_spend || 0));
      bars.innerHTML = `
        <div class="muted" style="font-size:0.82rem;font-weight:700;margin-top:4px;">Top Spending Categories</div>
        ${cats.map((c) => {
          const spent = Number(c.spent_this_month || 0);
          const limit = c.monthly_limit != null && Number(c.monthly_limit) > 0 ? Number(c.monthly_limit) : null;
          const pct = limit ? Math.min(100, (spent / limit) * 100) : Math.min(100, (spent / maxCatSpend) * 100);
          const over = limit ? spent > limit : false;
          const rightText = limit
            ? `${fmtInr(spent)} / ${fmtInr(limit)}`
            : `${fmtInr(spent)} (${((spent / totalSpend) * 100).toFixed(0)}%)`;
          return `
            <div class="budget-bar-item">
              <div class="budget-bar-top">
                <span>${escapeHtml(formatCategoryLabel(c.category))}</span>
                <span>${rightText}</span>
              </div>
              <div class="progress-track">
                <div class="progress-fill ${over ? "over" : ""}" style="width: ${pct.toFixed(1)}%"></div>
              </div>
            </div>
          `;
        }).join("")}
      `;
    }
  }
  renderOverviewCharts();
}

function renderOverviewCharts() {
  const donutWrap = document.getElementById("overview-donut-chart");
  const donutBadge = document.getElementById("overview-donut-badge");
  const sparkWrap = document.getElementById("overview-sparkline-chart");
  const sparkBadge = document.getElementById("overview-spark-badge");

  if (donutWrap) {
    const rawCats = (state.overview?.top_categories || []).filter((c) => Number(c.spent_this_month || 0) > 0);
    const total = rawCats.reduce((sum, c) => sum + Number(c.spent_this_month || 0), 0);
    if (donutBadge) {
      donutBadge.textContent = `${rawCats.length} Categor${rawCats.length === 1 ? "y" : "ies"}`;
    }
    const palette = ["#059669", "#0F172A", "#2563EB", "#D97706", "#7C3AED", "#64748B"];
    const r = 64;
    const circ = 2 * Math.PI * r;

    if (total <= 0 || rawCats.length === 0) {
      donutWrap.innerHTML = `
        <div class="donut-svg-box">
          <svg viewBox="0 0 180 180" width="168" height="168" aria-label="Category spend donut">
            <circle cx="90" cy="90" r="${r}" fill="none" stroke="#E2E8F0" stroke-width="18"></circle>
          </svg>
          <div class="donut-center">
            <span class="donut-center-label">MTD Spend</span>
            <span class="donut-center-value">₹0</span>
          </div>
        </div>
        <div class="chart-legend"><p class="muted">Import a CSV or log expenses to visualize category breakdown.</p></div>
      `;
    } else {
      let offset = 0;
      const segments = rawCats.map((c, idx) => {
        const val = Number(c.spent_this_month || 0);
        const fraction = val / total;
        const len = fraction * circ;
        const dash = `${len.toFixed(2)} ${(circ - len).toFixed(2)}`;
        const segHtml = `<circle cx="90" cy="90" r="${r}" fill="none" stroke="${palette[idx % palette.length]}" stroke-width="18" stroke-dasharray="${dash}" stroke-dashoffset="${(-offset).toFixed(2)}" transform="rotate(-90 90 90)"><title>${escapeHtml(formatCategoryLabel(c.category))}: ${fmtInr(val)}</title></circle>`;
        offset += len;
        return { segHtml, c, val, share: fraction * 100, color: palette[idx % palette.length] };
      });

      donutWrap.innerHTML = `
        <div class="donut-svg-box">
          <svg viewBox="0 0 180 180" width="168" height="168" aria-label="Category spend donut">
            <circle cx="90" cy="90" r="${r}" fill="none" stroke="#F1F5F9" stroke-width="18"></circle>
            ${segments.map((s) => s.segHtml).join("")}
          </svg>
          <div class="donut-center">
            <span class="donut-center-label">MTD Spend</span>
            <span class="donut-center-value">${fmtInr(total)}</span>
          </div>
        </div>
        <div class="chart-legend">
          ${segments.map((s) => `
            <div class="chart-legend-row">
              <span class="chart-legend-left">
                <span class="legend-dot" style="background:${s.color};"></span>
                <span>${escapeHtml(formatCategoryLabel(s.c.category))}</span>
              </span>
              <span class="chart-legend-val"><strong>${fmtInr(s.val)}</strong> <span class="muted">(${s.share.toFixed(0)}%)</span></span>
            </div>
          `).join("")}
        </div>
      `;
    }
  }

  if (sparkWrap) {
    const allTx = (state.expenses?.expenses || []).filter((tx) => !tx.excluded_from_spend);
    const days = [];
    const today = new Date();
    for (let i = 6; i >= 0; i--) {
      const d = new Date(today);
      d.setDate(today.getDate() - i);
      const iso = `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
      const shortDay = d.toLocaleDateString([], { weekday: "short" });
      days.push({ iso, label: shortDay, total: 0 });
    }
    const dayMap = new Map(days.map((d) => [d.iso, d]));
    allTx.forEach((tx) => {
      const key = (tx.occurred_at || "").slice(0, 10);
      const bucket = dayMap.get(key);
      if (bucket) {
        bucket.total += Number(tx.amount || 0);
      }
    });

    const total7d = days.reduce((sum, d) => sum + d.total, 0);
    const safeDaily = Number(state.overview?.safe_to_spend_today || 0);
    const maxVal = Math.max(100, safeDaily > 0 ? safeDaily : 0, ...days.map((d) => d.total));
    if (sparkBadge) {
      sparkBadge.textContent = `7d Total ${fmtInr(total7d)}`;
    }

    const w = 420;
    const h = 152;
    const padX = 24;
    const topY = 16;
    const baseY = 122;
    const plotH = baseY - topY;
    const step = (w - padX * 2) / days.length;
    const barW = 24;

    const points = days.map((d, idx) => {
      const cx = padX + step * idx + step / 2;
      const barH = d.total > 0 ? Math.max(4, (d.total / maxVal) * plotH) : 2;
      const y = baseY - barH;
      const overSafe = safeDaily > 0 && d.total > safeDaily;
      return { cx, y, barH, overSafe, d };
    });

    const safeLineHtml = safeDaily > 0
      ? (() => {
          const sy = baseY - Math.min(plotH, (safeDaily / maxVal) * plotH);
          return `<line x1="${padX}" y1="${sy.toFixed(1)}" x2="${w - padX}" y2="${sy.toFixed(1)}" stroke="#059669" stroke-width="1.25" stroke-dasharray="4 4" opacity="0.75"></line>`;
        })()
      : "";

    const polylinePts = points.map((p) => `${p.cx.toFixed(1)},${p.y.toFixed(1)}`).join(" ");
    const peak = Math.max(...days.map((d) => d.total));
    const avg7d = total7d / 7;

    sparkWrap.innerHTML = `
      <svg class="spark-svg" viewBox="0 0 ${w} ${h}" role="img" aria-label="7-day spend pace chart">
        <line x1="${padX}" y1="${topY}" x2="${w - padX}" y2="${topY}" stroke="#F1F5F9" stroke-width="1"></line>
        <line x1="${padX}" y1="${(topY + plotH / 2).toFixed(1)}" x2="${w - padX}" y2="${(topY + plotH / 2).toFixed(1)}" stroke="#F1F5F9" stroke-width="1"></line>
        <line x1="${padX}" y1="${baseY}" x2="${w - padX}" y2="${baseY}" stroke="#E2E8F0" stroke-width="1"></line>
        ${safeLineHtml}
        ${points.map((p) => `
          <rect x="${(p.cx - barW / 2).toFixed(1)}" y="${p.y.toFixed(1)}" width="${barW}" height="${p.barH.toFixed(1)}" rx="5" fill="${p.d.total === 0 ? "#E2E8F0" : (p.overSafe ? "#F59E0B" : "#10B981")}" opacity="0.88">
            <title>${escapeHtml(p.d.iso)}: ${fmtInr(p.d.total)}</title>
          </rect>
        `).join("")}
        <polyline fill="none" stroke="#0F172A" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" points="${polylinePts}"></polyline>
        ${points.map((p) => `
          <circle cx="${p.cx.toFixed(1)}" cy="${p.y.toFixed(1)}" r="3.2" fill="#FFFFFF" stroke="#0F172A" stroke-width="1.8"></circle>
          <text x="${p.cx.toFixed(1)}" y="${h - 8}" text-anchor="middle" font-size="11" fill="#64748B" font-family="Inter, sans-serif">${escapeHtml(p.d.label)}</text>
        `).join("")}
      </svg>
      <div class="row-between muted" style="font-size:0.8rem;">
        <span>7d Avg: <strong style="color:var(--text);">${fmtInr(avg7d)}/day</strong></span>
        <span>Peak Day: <strong style="color:var(--text);">${fmtInr(peak)}</strong>${safeDaily > 0 ? ` · Safe Limit: <strong style="color:var(--accent);">${fmtInr(safeDaily)}</strong>` : ""}</span>
      </div>
    `;
  }
}

function renderKpis() {
  const ov = state.overview;
  const snap = state.guidance?.snapshot;
  const income = ov?.monthly_income ?? snap?.monthly_income ?? state.profile?.monthly_income ?? 90000;
  const spentMonth = ov?.month_to_date_spend ?? snap?.spent_this_month ?? 0;
  const remaining = ov?.remaining_monthly_income ?? snap?.remaining_monthly_income ?? (income - spentMonth);
  const weeklyCap = ov?.weekly_grocery_cap ?? snap?.weekly_grocery_cap ?? state.profile?.weekly_grocery_cap ?? 3000;
  const weekSpend = ov?.weekly_grocery_total ?? snap?.spent_this_week_groceries ?? 0;

  document.getElementById("kpi-income").textContent = fmtInr(income);
  document.getElementById("kpi-month-spend").textContent = fmtInr(spentMonth);
  document.getElementById("kpi-remaining").textContent = `Remaining: ${fmtInr(remaining)}`;
  document.getElementById("kpi-weekly-cap").textContent = fmtInr(weeklyCap);
  document.getElementById("kpi-week-spend").textContent = `Combined this week: ${fmtInr(weekSpend)}`;

  const incBadge = document.getElementById("kpi-income-badge");
  const monthBadge = document.getElementById("kpi-month-badge");
  const weeklyBadge = document.getElementById("kpi-weekly-badge");
  const cartBadge = document.getElementById("kpi-cart-badge");

  if (incBadge) {
    incBadge.textContent = ov ? `${ov.remaining_days_in_month}d left` : "Baseline";
  }
  if (monthBadge) {
    const mPct = income > 0 ? (spentMonth / income) * 100 : 0;
    monthBadge.textContent = `${mPct.toFixed(0)}% used`;
    monthBadge.className = `badge ${mPct > 90 ? "badge-warn" : (mPct > 0 ? "badge-success" : "badge-neutral")}`;
  }
  if (weeklyBadge) {
    const wPct = weeklyCap > 0 ? (weekSpend / weeklyCap) * 100 : 0;
    weeklyBadge.textContent = wPct > 100 ? `${wPct.toFixed(0)}% Over` : `${wPct.toFixed(0)}% cap`;
    weeklyBadge.className = `badge ${wPct > 100 ? "badge-warn" : (wPct > 0 ? "badge-success" : "badge-neutral")}`;
  }

  if (state.smartCart) {
    const activeCount = state.smartCart.items.filter((i) => !i.is_removed).length;
    const statusLabel = state.smartCart.status === "synced_via_mcp"
      ? "Synced via MCP"
      : (state.smartCart.status === "synced"
        ? "Ready for MCP / Zepto Sync"
        : (state.smartCart.status === "approved" ? "Approved" : state.smartCart.status.toUpperCase()));
    document.getElementById("kpi-cart-total").textContent = fmtInr(state.smartCart.subtotal);
    document.getElementById("kpi-cart-status").textContent =
      `${statusLabel} · ${activeCount} items`;
    if (cartBadge) {
      cartBadge.textContent = `${statusLabel} · ${activeCount}`;
      cartBadge.className = `badge ${(state.smartCart.status === "approved" || state.smartCart.status === "synced" || state.smartCart.status === "synced_via_mcp") ? "badge-success" : "badge-neutral"}`;
    }
  } else {
    document.getElementById("kpi-cart-total").textContent = fmtInr(0);
    document.getElementById("kpi-cart-status").textContent = "No active draft";
    if (cartBadge) {
      cartBadge.textContent = "Empty";
      cartBadge.className = "badge badge-neutral";
    }
  }
}

function renderBudgetPanel() {
  const allocs = state.budget?.allocations || [];
  if (!state.overview) {
    const bars = document.getElementById("overview-budget-bars");
    if (bars && allocs.length === 0) {
      bars.innerHTML = `<p class="muted">No category allocations set yet. Configure them in Profile &amp; Budget.</p>`;
    }
  }

  const fbInput = document.getElementById("prof-fixed-bills");
  const sgInput = document.getElementById("prof-savings-goal");
  const fixedBillsRow = allocs.find((a) => a.category === "fixed_bills");
  const savingsRow = allocs.find((a) => a.category === "savings_target" || a.category === "savings");
  if (fbInput) {
    const fallbackBills = allocs
      .filter((a) => ["utilities", "bills", "rent", "emi", "insurance"].includes(a.category))
      .reduce((sum, a) => sum + Number(a.monthly_limit || 0), 0);
    fbInput.value = fixedBillsRow ? fixedBillsRow.monthly_limit : (state.overview?.fixed_bills ?? fallbackBills);
  }
  if (sgInput) {
    const incomeVal = Number(document.getElementById("prof-income")?.value || state.profile?.monthly_income || 90000);
    sgInput.value = savingsRow ? savingsRow.monthly_limit : (state.overview?.savings_target ?? Math.round(incomeVal * 0.2));
  }

  const editableAllocs = allocs.filter(
    (a) => a.category !== "fixed_bills" && a.category !== "savings_target"
  );
  const rowsWrap = document.getElementById("budget-alloc-rows");
  const weeklyCapDefault = state.profile?.weekly_grocery_cap > 0 ? state.profile.weekly_grocery_cap : 3000;
  const seedRows = editableAllocs.length > 0
    ? editableAllocs
    : [
        { category: "groceries", monthly_limit: 12000, weekly_limit: weeklyCapDefault },
        { category: "dining", monthly_limit: 4000, weekly_limit: null }
      ];
  rowsWrap.innerHTML = "";
  seedRows.forEach((r) => appendAllocRow(r.category, r.monthly_limit, r.weekly_limit));
}

function appendAllocRow(category = "", monthly = 0, weekly = null) {
  const rowsWrap = document.getElementById("budget-alloc-rows");
  const row = document.createElement("div");
  row.className = "alloc-row";
  row.innerHTML = `
    <input class="alloc-cat" type="text" placeholder="category" value="${escapeHtml(category)}" required />
    <input class="alloc-monthly" type="number" min="0" step="100" placeholder="Monthly ₹" value="${Number(monthly || 0)}" required />
    <input class="alloc-weekly" type="number" min="0" step="50" placeholder="Weekly ₹ (opt)" value="${weekly ?? ""}" />
    <button class="btn btn-danger-ghost btn-sm remove-alloc-btn" type="button">×</button>
  `;
  row.querySelector(".remove-alloc-btn").addEventListener("click", () => row.remove());
  rowsWrap.appendChild(row);
}

function renderExpensesTable() {
  const tbody = document.getElementById("expenses-tbody");
  const summary = document.getElementById("expenses-summary-line");
  const list = state.expenses?.expenses || [];
  summary.textContent = `${state.expenses?.count || 0} transaction(s) · Total ${fmtInr(state.expenses?.total_amount || 0)}`;

  if (list.length === 0) {
    tbody.innerHTML = `<tr><td colspan="6" class="muted">No expenses found. Import a CSV or add an expense above.</td></tr>`;
    renderOverviewCharts();
    return;
  }

  const groupsMap = new Map();
  list.forEach((tx) => {
    const dateStr = (tx.occurred_at || "").slice(0, 10) || "Unknown Date";
    if (!groupsMap.has(dateStr)) {
      groupsMap.set(dateStr, { date: dateStr, items: [], total: 0 });
    }
    const g = groupsMap.get(dateStr);
    g.items.push(tx);
    if (!tx.excluded_from_spend) {
      g.total += Number(tx.amount || 0);
    }
  });

  const rowsHtml = [];
  groupsMap.forEach((group) => {
    const isOpen = state.expandedExpenseDates.has(group.date);
    const txCount = group.items.length;
    rowsHtml.push(`
      <tr class="expense-date-group-row" data-date="${escapeHtml(group.date)}">
        <td colspan="4">
          <button class="expense-toggle-btn" type="button" aria-expanded="${isOpen ? "true" : "false"}" aria-label="Toggle ${escapeHtml(group.date)}">${isOpen ? "▾" : "▸"}</button>
          <strong>${escapeHtml(group.date)}</strong>
          <span class="badge badge-neutral" style="margin-left:8px;">${txCount} transaction${txCount === 1 ? "" : "s"}</span>
        </td>
        <td class="num"><strong>${fmtInr(group.total)}</strong></td>
        <td class="num"><span class="muted group-state-label" style="font-size:0.78rem;">${isOpen ? "Hide" : "Show"}</span></td>
      </tr>
    `);

    group.items.forEach((tx) => {
      const isP2pOrTransfer = tx.category === "transfers" || /\bp2p\b/i.test(tx.description || "") || Boolean(tx.excluded_from_spend);
      const isExcluded = Boolean(tx.excluded_from_spend);
      rowsHtml.push(`
        <tr class="expense-detail-row${isOpen ? "" : " hidden"}${isExcluded ? " excluded-row" : ""}" data-group-date="${escapeHtml(group.date)}">
          <td>${escapeHtml(group.date)}</td>
          <td>
            <strong>${escapeHtml(tx.merchant)}</strong>
            ${isExcluded ? `<span class="badge badge-warn" style="margin-left:6px;">Excluded</span>` : ""}
            ${tx.description ? `<div class="muted">${escapeHtml(tx.description)}</div>` : ""}
          </td>
          <td><span class="badge badge-neutral">${escapeHtml(formatCategoryLabel(tx.category))}</span></td>
          <td><span class="muted">${escapeHtml(tx.source)}</span></td>
          <td class="num">${fmtInr(tx.amount)}</td>
          <td class="num">
            <div class="row-gap" style="justify-content:flex-end;">
              ${isP2pOrTransfer ? `
                <button class="btn btn-ghost btn-sm toggle-exclude-btn" data-id="${escapeHtml(tx.id)}" data-excluded="${isExcluded ? "1" : "0"}" type="button">
                  ${isExcluded ? "Include in Spend" : "Exclude from Spend"}
                </button>
              ` : ""}
              <button class="btn btn-danger-ghost btn-sm delete-exp-btn" data-id="${escapeHtml(tx.id)}" type="button">Delete</button>
            </div>
          </td>
        </tr>
      `);
    });
  });

  tbody.innerHTML = rowsHtml.join("");

  tbody.querySelectorAll(".expense-date-group-row").forEach((groupRow) => {
    groupRow.addEventListener("click", () => {
      const dateKey = groupRow.dataset.date;
      const nowOpen = !state.expandedExpenseDates.has(dateKey);
      if (nowOpen) {
        state.expandedExpenseDates.add(dateKey);
      } else {
        state.expandedExpenseDates.delete(dateKey);
      }
      const toggleBtn = groupRow.querySelector(".expense-toggle-btn");
      const labelEl = groupRow.querySelector(".group-state-label");
      if (toggleBtn) {
        toggleBtn.textContent = nowOpen ? "▾" : "▸";
        toggleBtn.setAttribute("aria-expanded", nowOpen ? "true" : "false");
      }
      if (labelEl) {
        labelEl.textContent = nowOpen ? "Hide" : "Show";
      }
      tbody.querySelectorAll(`.expense-detail-row[data-group-date="${CSS.escape(dateKey)}"]`).forEach((detailRow) => {
        detailRow.classList.toggle("hidden", !nowOpen);
      });
    });
  });

  tbody.querySelectorAll(".toggle-exclude-btn").forEach((btn) => {
    btn.addEventListener("click", async (e) => {
      e.stopPropagation();
      const nextExcluded = btn.dataset.excluded !== "1";
      try {
        await api(`/api/expenses/${encodeURIComponent(btn.dataset.id)}`, {
          method: "PATCH",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ excluded_from_spend: nextExcluded })
        });
        showToast(nextExcluded ? "Excluded P2P transfer from spend totals" : "Included transaction in spend totals");
        await refreshAllData();
      } catch (err) {
        showToast(err.message, true);
      }
    });
  });

  tbody.querySelectorAll(".delete-exp-btn").forEach((btn) => {
    btn.addEventListener("click", async (e) => {
      e.stopPropagation();
      try {
        await api(`/api/expenses/${encodeURIComponent(btn.dataset.id)}`, { method: "DELETE" });
        showToast("Expense deleted");
        await refreshAllData();
      } catch (err) {
        showToast(err.message, true);
      }
    });
  });
  renderOverviewCharts();
}

function renderSmartCart() {
  const cart = state.smartCart;
  const banner = document.getElementById("cart-budget-banner");
  const listEl = document.getElementById("cart-items-list");
  const profilesEl = document.getElementById("cadence-profiles-list");
  const logsEl = document.getElementById("cart-mod-logs-list");
  const approveBtn = document.getElementById("cart-approve-btn");
  const syncZeptoBtn = document.getElementById("cart-sync-zepto-btn");

  if (!cart) {
    document.getElementById("cart-status-pill").textContent = "none";
    document.getElementById("cart-source-pill").textContent = "—";
    document.getElementById("cart-subtotal-pill").textContent = fmtInr(0);
    document.getElementById("cart-projected-pill").textContent = fmtInr(0);
    banner.classList.add("hidden");
    approveBtn.disabled = true;
    syncZeptoBtn.disabled = true;
    listEl.innerHTML = `<p class="muted">No smart cart yet. Click <strong>Auto-Build Draft Cart</strong> or use <strong>+ Add Item</strong> above.</p>`;
    profilesEl.innerHTML = `<p class="muted">Cadence profiles will appear after auto-build.</p>`;
    logsEl.innerHTML = `<p class="muted">No cart modifications yet.</p>`;
    return;
  }

  const statusLabel = cart.status === "synced_via_mcp"
    ? "Synced via MCP"
    : (cart.status === "synced"
      ? "Ready for MCP / Zepto Sync"
      : (cart.status === "approved" ? "Approved" : (cart.status === "draft" ? "Draft" : cart.status)));
  document.getElementById("cart-status-pill").textContent = statusLabel;
  document.getElementById("cart-source-pill").textContent = cart.catalog_source || cart.source;
  document.getElementById("cart-subtotal-pill").textContent = fmtInr(cart.subtotal);
  document.getElementById("cart-projected-pill").textContent =
    `${fmtInr(cart.projected_week_spend)} / ${fmtInr(cart.weekly_grocery_cap)}`;
  const activeCount = cart.items.filter((i) => !i.is_removed).length;
  const isActiveState =
    cart.status === "draft" ||
    cart.status === "approved" ||
    cart.status === "synced" ||
    cart.status === "synced_via_mcp";
  approveBtn.disabled = !(isActiveState && activeCount > 0);
  syncZeptoBtn.disabled = !(isActiveState && activeCount > 0);

  if (cart.budget_warning && cart.warning_message) {
    banner.textContent = cart.warning_message;
    banner.classList.remove("hidden");
  } else {
    banner.classList.add("hidden");
  }

  if (cart.items.length === 0) {
    listEl.innerHTML = `<p class="muted">This cart has 0 active items. Click Auto-Build Draft Cart to rebuild.</p>`;
  } else {
    const isEditable =
      cart.status === "draft" ||
      cart.status === "approved" ||
      cart.status === "synced" ||
      cart.status === "synced_via_mcp";
    listEl.innerHTML = cart.items
      .map((item) => `
        <div class="cart-item-card ${item.is_removed ? "removed" : ""}">
          <div>
            <div class="cart-item-title">${escapeHtml(item.item_name)}</div>
            <div class="cart-item-sub">
              Brand: <strong>${escapeHtml(item.brand || "Generic")}</strong> · ${escapeHtml(item.unit)} · ${fmtInr(item.unit_price)}/unit · ${escapeHtml(item.reason)}
            </div>
            ${isEditable && !item.is_removed ? `
              <div class="swap-row">
                <input class="swap-brand-input" data-id="${escapeHtml(item.id)}" type="text" placeholder="Swap brand" value="${escapeHtml(item.brand)}" />
                <input class="swap-price-input" data-id="${escapeHtml(item.id)}" type="number" min="0" step="0.5" placeholder="Unit ₹" value="${item.unit_price}" />
                <button class="btn btn-ghost btn-sm swap-save-btn" data-id="${escapeHtml(item.id)}" type="button">Swap Brand</button>
              </div>
            ` : ""}
          </div>
          <div>
            ${isEditable && !item.is_removed ? `
              <div class="qty-control">
                <button class="qty-dec-btn" data-id="${escapeHtml(item.id)}" data-qty="${item.quantity}" type="button">−</button>
                <span>${item.quantity}</span>
                <button class="qty-inc-btn" data-id="${escapeHtml(item.id)}" data-qty="${item.quantity}" type="button">+</button>
              </div>
            ` : `<span>Qty ${item.quantity}</span>`}
          </div>
          <div class="row-gap">
            <strong>${fmtInr(item.line_total)}</strong>
            ${isEditable ? (item.is_removed
              ? `<button class="btn btn-ghost btn-sm restore-item-btn" data-id="${escapeHtml(item.id)}" type="button">Restore</button>`
              : `<button class="btn btn-danger-ghost btn-sm remove-item-btn" data-id="${escapeHtml(item.id)}" type="button">Remove</button>`
            ) : ""}
          </div>
        </div>
      `)
      .join("");

    listEl.querySelectorAll(".qty-dec-btn").forEach((btn) => {
      btn.addEventListener("click", () => {
        const nextQty = Number(btn.dataset.qty) - 1;
        if (nextQty <= 0) {
          deleteCartItem(btn.dataset.id);
        } else {
          patchCartItem(btn.dataset.id, { quantity: nextQty });
        }
      });
    });
    listEl.querySelectorAll(".qty-inc-btn").forEach((btn) => {
      btn.addEventListener("click", () => {
        patchCartItem(btn.dataset.id, { quantity: Number(btn.dataset.qty) + 1 });
      });
    });
    listEl.querySelectorAll(".remove-item-btn").forEach((btn) => {
      btn.addEventListener("click", () => deleteCartItem(btn.dataset.id));
    });
    listEl.querySelectorAll(".restore-item-btn").forEach((btn) => {
      btn.addEventListener("click", () => patchCartItem(btn.dataset.id, { remove: false }));
    });
    listEl.querySelectorAll(".swap-save-btn").forEach((btn) => {
      btn.addEventListener("click", () => {
        const id = btn.dataset.id;
        const brandInput = listEl.querySelector(`.swap-brand-input[data-id="${CSS.escape(id)}"]`);
        const priceInput = listEl.querySelector(`.swap-price-input[data-id="${CSS.escape(id)}"]`);
        patchCartItem(id, {
          brand: brandInput.value.trim(),
          unit_price: Number(priceInput.value)
        });
      });
    });
  }

  const profiles = cart.cadence_profiles || [];
  profilesEl.innerHTML = profiles.length === 0
    ? `<p class="muted">No cadence profiles yet.</p>`
    : profiles
        .map((p) => `
          <div class="mini-row cadence-card" data-cadence-id="${escapeHtml(p.id)}">
            <div class="row-between">
              <div>
                <strong>${escapeHtml(p.item_name)}</strong>
                <span class="muted" style="margin-left:6px;">Confidence ${(p.confidence * 100).toFixed(0)}%</span>
              </div>
              <span class="badge ${p.active ? "badge-success" : "badge-neutral"}">${p.active ? "Active" : "Paused"}</span>
            </div>
            <div class="swap-row" style="align-items:center;">
              <div class="qty-control">
                <button class="cad-qty-dec" data-id="${escapeHtml(p.id)}" data-qty="${p.preferred_qty}" type="button">−</button>
                <span>${p.preferred_qty}</span>
                <button class="cad-qty-inc" data-id="${escapeHtml(p.id)}" data-qty="${p.preferred_qty}" type="button">+</button>
              </div>
              <input class="cad-brand-input" data-id="${escapeHtml(p.id)}" type="text" placeholder="Brand" value="${escapeHtml(p.brand || "")}" />
              <input class="cad-days-input" data-id="${escapeHtml(p.id)}" type="number" min="1" max="365" step="1" title="Cadence days" value="${p.cadence_days}" style="width:76px;min-width:76px;" />
              <span class="muted">days</span>
              <button class="btn btn-ghost btn-sm cad-save-btn" data-id="${escapeHtml(p.id)}" type="button">Save</button>
              <button class="btn btn-ghost btn-sm cad-toggle-btn" data-id="${escapeHtml(p.id)}" data-active="${p.active ? "1" : "0"}" type="button">${p.active ? "Pause" : "Activate"}</button>
              <button class="btn btn-danger-ghost btn-sm cad-remove-btn" data-id="${escapeHtml(p.id)}" type="button">Remove</button>
            </div>
          </div>
        `)
        .join("");

  profilesEl.querySelectorAll(".cad-qty-dec").forEach((btn) => {
    btn.addEventListener("click", () => {
      const nextQty = Number(btn.dataset.qty) - 1;
      if (nextQty <= 0) {
        patchCadenceProfile(btn.dataset.id, { active: false });
      } else {
        patchCadenceProfile(btn.dataset.id, { preferred_qty: nextQty });
      }
    });
  });
  profilesEl.querySelectorAll(".cad-qty-inc").forEach((btn) => {
    btn.addEventListener("click", () => {
      patchCadenceProfile(btn.dataset.id, { preferred_qty: Number(btn.dataset.qty) + 1 });
    });
  });
  profilesEl.querySelectorAll(".cad-save-btn").forEach((btn) => {
    btn.addEventListener("click", () => {
      const id = btn.dataset.id;
      const brandInput = profilesEl.querySelector(`.cad-brand-input[data-id="${CSS.escape(id)}"]`);
      const daysInput = profilesEl.querySelector(`.cad-days-input[data-id="${CSS.escape(id)}"]`);
      patchCadenceProfile(id, {
        brand: brandInput ? brandInput.value.trim() : undefined,
        cadence_days: daysInput ? Number(daysInput.value || 7) : undefined
      });
    });
  });
  profilesEl.querySelectorAll(".cad-toggle-btn").forEach((btn) => {
    btn.addEventListener("click", () => {
      const currentlyActive = btn.dataset.active === "1";
      patchCadenceProfile(btn.dataset.id, { active: !currentlyActive });
    });
  });
  profilesEl.querySelectorAll(".cad-remove-btn").forEach((btn) => {
    btn.addEventListener("click", () => deleteCadenceProfile(btn.dataset.id));
  });

  const logs = cart.recent_modifications || [];
  logsEl.innerHTML = logs.length === 0
    ? `<p class="muted">No modifications recorded for this cart.</p>`
    : logs
        .map((m) => `
          <div class="mini-row">
            <strong>${escapeHtml(m.action.toUpperCase())}</strong>
            <div class="muted">
              ${m.old_brand || m.new_brand ? `${escapeHtml(m.old_brand || "—")} → ${escapeHtml(m.new_brand || "—")} ` : ""}
              ${m.old_qty != null || m.new_qty != null ? `Qty ${m.old_qty ?? "—"} → ${m.new_qty ?? "—"} ` : ""}
              ${m.old_unit_price != null && m.new_unit_price != null ? `(${fmtInr(m.old_unit_price)} → ${fmtInr(m.new_unit_price)})` : ""}
            </div>
          </div>
        `)
        .join("");
}

async function patchCartItem(itemId, body) {
  try {
    const res = await api(`/api/smart-cart/items/${encodeURIComponent(itemId)}`, {
      method: "PATCH",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body)
    });
    state.smartCart = res.cart;
    renderSmartCart();
    await Promise.all([loadOverview(), loadGuidanceSummary(), loadAuditTrail()]);
    renderKpis();
    showToast("Cart updated and synced");
  } catch (err) {
    showToast(err.message, true);
  }
}

async function deleteCartItem(itemId) {
  try {
    const res = await api(`/api/smart-cart/items/${encodeURIComponent(itemId)}`, {
      method: "DELETE"
    });
    state.smartCart = res.cart;
    renderSmartCart();
    await Promise.all([loadOverview(), loadGuidanceSummary(), loadAuditTrail()]);
    renderKpis();
    showToast("Item removed from cart and synced");
  } catch (err) {
    showToast(err.message, true);
  }
}

async function patchCadenceProfile(profileId, body) {
  try {
    const res = await api(`/api/smart-cart/cadences/${encodeURIComponent(profileId)}`, {
      method: "PATCH",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body)
    });
    if (res.cart) {
      state.smartCart = res.cart;
      renderSmartCart();
    } else {
      await loadSmartCart();
    }
    await Promise.all([loadOverview(), loadGuidanceSummary()]);
    renderKpis();
    showToast(`Updated ${res.profile.item_name} cadence & cart`);
  } catch (err) {
    showToast(err.message, true);
  }
}

async function deleteCadenceProfile(profileId) {
  try {
    const res = await api(`/api/smart-cart/cadences/${encodeURIComponent(profileId)}`, {
      method: "DELETE"
    });
    if (res.cart) {
      state.smartCart = res.cart;
      renderSmartCart();
    } else {
      await loadSmartCart();
    }
    await Promise.all([loadOverview(), loadGuidanceSummary()]);
    renderKpis();
    showToast("SKU cadence removed & draft cart updated");
  } catch (err) {
    showToast(err.message, true);
  }
}

function renderWhatIfSimulator() {
  const zeptoSlider = document.getElementById("sim-zepto-cap-slider");
  const diningSlider = document.getElementById("sim-dining-cut-slider");
  const zeptoValEl = document.getElementById("sim-zepto-cap-val");
  const diningValEl = document.getElementById("sim-dining-cut-val");
  const monthlyOut = document.getElementById("sim-monthly-out");
  const sixMOut = document.getElementById("sim-6m-out");
  const oneYOut = document.getElementById("sim-1y-out");
  const baseNote = document.getElementById("sim-baseline-note");
  if (!zeptoSlider || !diningSlider || !monthlyOut || !sixMOut || !oneYOut) return;

  const capDelta = Number(zeptoSlider.value || 0);
  const cutPct = Number(diningSlider.value || 0);
  const baseCap = state.overview?.weekly_grocery_cap ?? state.guidance?.snapshot?.weekly_grocery_cap ?? 3000;
  const targetWeeklyCap = Math.max(0, baseCap + capDelta);

  if (zeptoValEl) {
    const sign = capDelta >= 0 ? "+" : "-";
    zeptoValEl.textContent = `${sign}${fmtInr(Math.abs(capDelta))} / wk → ${fmtInr(targetWeeklyCap)}`;
  }
  if (diningValEl) {
    diningValEl.textContent = `${cutPct}%`;
  }

  const cats = state.guidance?.snapshot?.categories || state.overview?.top_categories || [];
  const discretionaryActual = cats
    .filter((c) => ["dining", "shopping", "entertainment"].includes(c.category))
    .reduce((sum, c) => sum + Number(c.spent_this_month || 0), 0);
  const discretionaryBase = discretionaryActual > 0 ? discretionaryActual : 6000;

  if (baseNote) {
    baseNote.textContent = discretionaryActual > 0
      ? `Based on ${fmtInr(discretionaryActual)} discretionary spend + ${fmtInr(baseCap)}/wk cap`
      : `Using ₹6,000 discretionary baseline + ${fmtInr(baseCap)}/wk cap`;
  }

  const monthlyGroceryImpact = (-capDelta) * 4.33;
  const monthlyDiscretionarySavings = discretionaryBase * (cutPct / 100);
  const monthlyTotal = monthlyGroceryImpact + monthlyDiscretionarySavings;
  const sixMonths = monthlyTotal * 6;
  const oneYear = monthlyTotal * 12;

  monthlyOut.textContent = fmtInr(monthlyTotal);
  sixMOut.textContent = fmtInr(sixMonths);
  oneYOut.textContent = fmtInr(oneYear);
}

function renderGuidanceSummary() {
  const g = state.guidance;
  if (!g) return;

  const badgeText = g.source === "ollama" && g.model ? `Ollama (${g.model})` : "Rule Engine";
  const badgeClass = g.source === "ollama" ? "badge badge-success" : "badge badge-neutral";

  const headerAiBadge = document.getElementById("header-ai-badge");
  if (headerAiBadge) {
    headerAiBadge.textContent = g.source === "ollama" && g.model ? `Ollama: ${g.model}` : "Rule Engine";
    headerAiBadge.className = badgeClass;
  }

  document.getElementById("overview-guidance-headline").textContent = g.headline;
  const ovBadge = document.getElementById("overview-guidance-badge");
  ovBadge.textContent = badgeText;
  ovBadge.className = badgeClass;

  document.getElementById("guidance-headline").textContent = g.headline;
  const gBadge = document.getElementById("guidance-source-badge");
  gBadge.textContent = badgeText;
  gBadge.className = badgeClass;

  const snap = g.snapshot || {};
  const incomePill = document.getElementById("guidance-income-pill");
  const spentPill = document.getElementById("guidance-spent-pill");
  const capPill = document.getElementById("guidance-cap-pill");
  const zeptoPill = document.getElementById("guidance-zepto-pill");
  if (incomePill) incomePill.textContent = fmtInr(snap.monthly_income ?? 90000);
  if (spentPill) spentPill.textContent = fmtInr(snap.spent_this_month ?? 0);
  if (capPill) capPill.textContent = fmtInr(snap.weekly_grocery_cap ?? 3000);
  if (zeptoPill) {
    const orderCount = Array.isArray(snap.zepto_past_orders) ? snap.zepto_past_orders.length : 0;
    zeptoPill.textContent = `${orderCount} order${orderCount === 1 ? "" : "s"}`;
  }

  const insightsEl = document.getElementById("guidance-insight-cards");
  if (insightsEl) {
    const cards = Array.isArray(g.insight_cards) ? g.insight_cards : [];
    insightsEl.innerHTML = cards
      .map((c) => {
        const cls = c.status === "warning" ? "warning" : (c.status === "positive" ? "positive" : "");
        const pillCls = c.status === "warning" ? "badge-warn" : (c.status === "positive" ? "badge-success" : "badge-neutral");
        const pillTxt = c.status === "warning" ? "Alert" : (c.status === "positive" ? "Healthy" : "Tracked");
        return `
          <div class="insight-card ${cls}">
            <div class="row-between">
              <strong style="font-size:0.86rem;">${escapeHtml(c.title)}</strong>
              <span class="badge ${pillCls}">${pillTxt}</span>
            </div>
            <div class="insight-card-metric">${escapeHtml(c.metric)}</div>
            <div class="muted" style="font-size:0.8rem;">${escapeHtml(c.summary)}</div>
          </div>
        `;
      })
      .join("");
  }

  const reportEl = document.getElementById("guidance-report-panel");
  if (reportEl) {
    const tsEl = document.getElementById("guidance-report-timestamp");
    const engineBadge = document.getElementById("guidance-report-engine-badge");
    const repHeadline = document.getElementById("guidance-report-headline");
    const repBody = document.getElementById("guidance-report-body");
    const ts = state.guidanceGeneratedAt instanceof Date ? state.guidanceGeneratedAt : new Date();
    if (tsEl) {
      tsEl.textContent = `Updated ${ts.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit" })}`;
    }
    if (engineBadge) {
      engineBadge.textContent = g.source === "ollama" && g.model ? `Ollama (${g.model})` : "Rule Engine";
      engineBadge.className = g.source === "ollama" ? "badge badge-success" : "badge badge-neutral";
    }
    if (repHeadline) {
      repHeadline.textContent = g.headline || "Personalized Financial Guidance Plan";
    }
    if (repBody) {
      const planLines = Array.isArray(g.suggestions) && g.suggestions.length > 0
        ? g.suggestions.map((s, idx) =>
            `<div style="margin-top:6px;"><strong>${idx + 1}. ${escapeHtml(s.title)}</strong> <span class="badge badge-success">+${fmtInr(s.estimated_monthly_savings)}/mo</span><div class="muted">${escapeHtml(s.action)}</div></div>`
          ).join("")
        : "";
      repBody.innerHTML = `
        <div>${escapeHtml(g.answer || "")}</div>
        ${planLines ? `<div style="margin-top:10px;padding-top:8px;border-top:1px solid var(--border);">${planLines}</div>` : ""}
      `;
    }
    reportEl.classList.remove("hidden");
  }

  document.querySelector("#guidance-total-savings strong").textContent =
    `${fmtInr(g.total_potential_monthly_savings)} / mo`;

  const renderSuggestionsHtml = (items) => {
    if (!items || items.length === 0) {
      return `<p class="muted">Import transactions or build a Zepto cart to unlock tailored savings.</p>`;
    }
    return items
      .map((s) => `
        <div class="suggestion-card">
          <div class="suggestion-top">
            <div>
              <strong>${escapeHtml(s.title)}</strong>
              ${s.category ? `<span class="badge badge-neutral" style="margin-left:6px;">${escapeHtml(s.category)}</span>` : ""}
            </div>
            <span class="badge badge-success">+${fmtInr(s.estimated_monthly_savings)}/mo</span>
          </div>
          <div class="muted">${escapeHtml(s.action)}</div>
        </div>
      `)
      .join("");
  };

  document.getElementById("overview-suggestions").innerHTML = renderSuggestionsHtml(g.suggestions.slice(0, 3));
  document.getElementById("guidance-suggestions-list").innerHTML = renderSuggestionsHtml(g.suggestions);
  renderWhatIfSimulator();

  if (state.chatHistory.length === 0) {
    appendChatBubble("assistant", g.answer, badgeText);
  }
}

function appendChatBubble(role, text, meta = "") {
  state.chatHistory.push({ role, text, meta });
  const wrap = document.getElementById("chat-messages");
  const div = document.createElement("div");
  div.className = `chat-bubble ${role}`;
  div.innerHTML = `${meta ? `<div class="chat-meta">${escapeHtml(meta)}</div>` : ""}${escapeHtml(text)}`;
  wrap.appendChild(div);
  wrap.scrollTop = wrap.scrollHeight;
}

async function handleCsvImport(csvText) {
  const res = await api("/api/expenses/import-csv", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ csv: csvText, currency: "INR" })
  });
  const notice = document.getElementById("csv-import-result");
  notice.textContent = `Imported ${res.imported_count} expense(s), skipped ${res.duplicate_count} duplicate(s) and ${res.skipped_count} non-debit row(s).`;
  notice.classList.remove("hidden");
  await refreshAllData();
  showToast(`Imported ${res.imported_count} expenses`);
}

async function handleAutoBuildCart() {
  clearAllToasts();
  const confirmBanner = document.getElementById("cart-confirm-banner");
  if (confirmBanner) {
    confirmBanner.classList.add("hidden");
  }
  try {
    state.smartCart = await api("/api/smart-cart/auto-build", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({})
    });
    renderSmartCart();
    await Promise.all([loadOverview(), loadGuidanceSummary(), loadAuditTrail()]);
    renderKpis();
    const src = state.smartCart?.catalog_source || state.smartCart?.source || "local_fallback";
    showToast(`Zepto smart cart auto-built (${src})`);
  } catch (err) {
    showToast(err.message, true);
  }
}

async function askGuidance(question) {
  const q = question.trim();
  if (!q) return;
  clearAllToasts();
  appendChatBubble("user", q);
  try {
    const res = await api("/api/money-guidance/chat", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ question: q })
    });
    state.guidance = res;
    renderGuidanceSummary();
    const meta = res.source === "ollama" && res.model ? `Ollama (${res.model})` : "Rule Fallback";
    appendChatBubble("assistant", res.answer, meta);
  } catch (err) {
    showToast(err.message, true);
  }
}

function deduplicateLiveCartItems(rawItems) {
  const merged = [];
  rawItems.forEach((raw) => {
    const cleanName = stripUuidClutter(cleanPreviewLine(raw.name || "Zepto Item")) || "Zepto Item";
    const key =
      (raw.zepto_variant_id && String(raw.zepto_variant_id).trim().toLowerCase()) ||
      (raw.zepto_product_id && String(raw.zepto_product_id).trim().toLowerCase()) ||
      cleanName.toLowerCase();
    const qty = Number(raw.quantity || 1);
    const unitPrice = Number(raw.unit_price || 0);
    const lineTotal = Number(raw.line_total ?? qty * unitPrice);

    const existing = merged.find((m) => m._dedupKey === key);
    if (existing) {
      existing.quantity += qty;
      existing.line_total += lineTotal;
    } else {
      merged.push({
        ...raw,
        _dedupKey: key,
        name: cleanName,
        brand: stripUuidClutter(raw.brand || ""),
        unit: stripUuidClutter(raw.unit || ""),
        quantity: qty,
        unit_price: unitPrice,
        line_total: lineTotal
      });
    }
  });
  return merged;
}

function renderLiveZeptoCart(liveCart) {
  const card = document.getElementById("live-zepto-cart-card");
  const summaryEl = document.getElementById("live-zepto-cart-summary");
  const itemsEl = document.getElementById("live-zepto-cart-items");
  const totalsEl = document.getElementById("live-zepto-cart-totals");
  if (!card || !summaryEl || !itemsEl || !totalsEl) return;

  if (!liveCart) {
    card.classList.add("hidden");
    return;
  }

  const items = deduplicateLiveCartItems(Array.isArray(liveCart.items) ? liveCart.items : []);
  const count = items.length > 0 ? items.reduce((acc, it) => acc + it.quantity, 0) : (liveCart.item_count ?? 0);
  const computedSub = items.reduce((acc, it) => acc + Number(it.line_total || 0), 0);
  const grandTotal = liveCart.grand_total ?? liveCart.subtotal ?? (items.length > 0 ? computedSub : null);
  summaryEl.textContent = grandTotal != null
    ? `${items.length} SKU${items.length === 1 ? "" : "s"} (${count} qty) · Grand Total ${fmtInr(grandTotal)}`
    : `${items.length} SKU${items.length === 1 ? "" : "s"}`;

  if (items.length === 0) {
    itemsEl.innerHTML = `<p class="muted">Zepto view_cart returned 0 line items.</p>`;
  } else {
    itemsEl.innerHTML = `
      <table class="data-table">
        <thead>
          <tr>
            <th>Item Name</th>
            <th class="num">Qty</th>
            <th class="num">Unit Price</th>
            <th class="num">Line Total</th>
          </tr>
        </thead>
        <tbody>
          ${items.map((it) => `
            <tr>
              <td>
                <strong>${escapeHtml(it.name)}</strong>
                ${it.brand || it.unit ? `<div class="muted">${escapeHtml([it.brand, it.unit].filter(Boolean).join(" · "))}</div>` : ""}
              </td>
              <td class="num">× ${it.quantity}</td>
              <td class="num">${fmtInr(it.unit_price)}</td>
              <td class="num"><strong>${fmtInr(it.line_total)}</strong></td>
            </tr>
          `).join("")}
        </tbody>
        ${grandTotal != null ? `
          <tfoot>
            <tr>
              <td colspan="3" style="padding-top:10px;border-top:2px solid var(--border);font-weight:700;">Grand Total</td>
              <td class="num" style="padding-top:10px;border-top:2px solid var(--border);font-weight:700;font-size:1rem;">${fmtInr(grandTotal)}</td>
            </tr>
          </tfoot>
        ` : ""}
      </table>
    `;
  }

  const fees = Array.isArray(liveCart.fees) ? liveCart.fees : [];
  const rowsHtml = [];
  if (liveCart.subtotal != null && fees.length > 0) {
    rowsHtml.push(`<div class="row-between muted"><span>Items Subtotal</span><span>${fmtInr(liveCart.subtotal)}</span></div>`);
  }
  fees.forEach((f) => {
    rowsHtml.push(`<div class="row-between muted"><span>${escapeHtml(stripUuidClutter(f.label))}</span><span>${fmtInr(f.amount)}</span></div>`);
  });
  totalsEl.innerHTML = rowsHtml.join("");
  card.classList.remove("hidden");
}

function handleZeptoUnauthorized(err, promptEl, reasonEl, linkEl, resultEl) {
  reasonEl.textContent = `${err.data?.error || "Connect Zepto to continue"}. `;
  promptEl.classList.remove("hidden");
  resultEl.className = "notice";
  resultEl.textContent = "Connecting local sandbox Zepto session...";
  resultEl.classList.remove("hidden");
  signInToZepto();
}

function buildClientZeptoSearchUrl() {
  return "https://www.zeptonow.com";
}

async function syncToZeptoAndPay({ allowFallback = false } = {}) {
  clearAllToasts();
  const promptEl = document.getElementById("zepto-auth-prompt");
  const reasonEl = document.getElementById("zepto-auth-reason");
  const linkEl = document.getElementById("zepto-auth-link");
  const resultEl = document.getElementById("zepto-sync-result");

  try {
    const res = await api("/api/smart-cart/sync-to-zepto", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ allow_fallback: Boolean(allowFallback) })
    });
    promptEl.classList.add("hidden");

    const syncedItems = res.synced_items || [];
    const failedItems = res.failed_items || [];

    const fallbackLiveCart = res.live_zepto_cart || (syncedItems.length > 0 ? {
      item_count: syncedItems.reduce((sum, s) => sum + Number(s.quantity || 1), 0),
      subtotal: res.cart?.subtotal,
      grand_total: res.verified_cart_subtotal ?? res.cart?.subtotal,
      fees: [],
      items: syncedItems.map((s) => {
        const localMatch = (res.cart?.items || []).find((ci) => ci.id === s.item_id);
        const unitPrice = Number(localMatch?.unit_price || 0);
        const qty = Number(s.quantity || 1);
        return {
          zepto_product_id: s.zepto_product_id,
          zepto_variant_id: s.zepto_variant_id,
          name: stripUuidClutter(s.matched_name || s.item_name),
          brand: s.brand || localMatch?.brand || "",
          unit: localMatch?.unit || "",
          quantity: qty,
          unit_price: unitPrice,
          line_total: unitPrice * qty
        };
      })
    } : null);

    if (fallbackLiveCart) {
      renderLiveZeptoCart(fallbackLiveCart);
    }

    if (!res.synced || failedItems.length > 0) {
      state.smartCart = res.cart;
      renderSmartCart();
      const failureLines = failedItems
        .map((f) => `${escapeHtml(stripUuidClutter(f.item_name))} × ${f.quantity}: ${escapeHtml(stripUuidClutter(f.reason))}`)
        .join("<br>");
      const cleanMcpError = res.mcp_error ? stripUuidClutter(res.mcp_error) : "";
      resultEl.className = "alert-banner";
      resultEl.innerHTML = `
        <div><strong>Zepto sync incomplete (${syncedItems.length} synced, ${failedItems.length} failed)</strong></div>
        ${cleanMcpError ? `<div style="margin-top:4px;font-weight:500;">${escapeHtml(cleanMcpError)}</div>` : ""}
        ${failureLines ? `<div style="margin-top:6px;">${failureLines}</div>` : ""}
      `;
      resultEl.classList.remove("hidden");
      showToast(`Zepto sync failed for ${failedItems.length} item(s)`, true);
      return;
    }

    state.smartCart = res.cart;
    if (res.checkout_url) {
      state.lastZeptoHandoffUrl = res.checkout_url;
    }
    const itemCount = fallbackLiveCart?.items ? deduplicateLiveCartItems(fallbackLiveCart.items).length : syncedItems.length;
    const grandTotal = res.verified_cart_subtotal ?? fallbackLiveCart?.grand_total ?? fallbackLiveCart?.subtotal ?? res.cart?.subtotal;
    const totalPart = grandTotal != null ? ` · Grand Total: ${fmtInr(grandTotal)}` : "";

    if (res.sync_mode === "demo_fallback") {
      const capStatus = res.cart?.budget_warning
        ? `<span style="color:#b45309;font-weight:600;">${escapeHtml(res.cart.warning_message || "Weekly grocery cap exceeded")}</span>`
        : `<span style="color:#047857;font-weight:600;">Validated within weekly grocery cap (${fmtInr(res.cart?.projected_week_spend)} / ${fmtInr(res.cart?.weekly_grocery_cap)})</span>`;
      const handoffLinks = Array.isArray(res.handoff_links) ? res.handoff_links : [];
      const itemLinksHtml = handoffLinks.length > 0
        ? `<div class="row-gap" style="margin-top:8px;flex-wrap:wrap;">${handoffLinks.map((hl) =>
            `<a class="btn btn-ghost btn-sm" href="${escapeHtml(hl.search_url)}" target="_blank" rel="noopener">Search ${escapeHtml(hl.item_name)} (×${hl.quantity}) ↗</a>`
          ).join("")}</div>`
        : "";
      const primaryUrl = res.checkout_url || "https://www.zeptonow.com";

      resultEl.className = "notice";
      resultEl.innerHTML = `
        <div class="row-between" style="gap:10px;flex-wrap:wrap;">
          <div>
            <strong>Ready for MCP / Zepto Sync · Synced to Zepto (${itemCount} item${itemCount === 1 ? "" : "s"}${totalPart})</strong>
            <div style="margin-top:4px;">${capStatus}</div>
            ${res.fallback_reason ? `<div class="muted" style="margin-top:3px;font-size:0.82rem;">${escapeHtml(stripUuidClutter(res.fallback_reason))}</div>` : ""}
          </div>
          <a class="btn btn-primary btn-sm" href="${escapeHtml(primaryUrl)}" target="_blank" rel="noopener">Open Zepto (zeptonow.com) ↗</a>
        </div>
        ${itemLinksHtml}
      `;
      resultEl.classList.remove("hidden");
      showToast(`Ready for MCP / Zepto Sync (${itemCount} item${itemCount === 1 ? "" : "s"}${totalPart})`);
      await refreshAllData();
      if (fallbackLiveCart) {
        renderLiveZeptoCart(fallbackLiveCart);
      }
      return;
    }

    resultEl.className = "notice";
    resultEl.textContent = `Synced ${itemCount} item${itemCount === 1 ? "" : "s"} to Zepto${totalPart}`;
    resultEl.classList.remove("hidden");
    showToast(`Synced ${itemCount} item${itemCount === 1 ? "" : "s"} to Zepto${totalPart}`);
    await refreshAllData();
    if (fallbackLiveCart) {
      renderLiveZeptoCart(fallbackLiveCart);
    }
  } catch (err) {
    if (err.status === 401 && err.data?.auth_required) {
      if (!allowFallback && err.data?.oauth_ready === false) {
        return await syncToZeptoAndPay({ allowFallback: true });
      }
      if (err.data?.auth_url) {
        handleZeptoUnauthorized(err, promptEl, reasonEl, linkEl, resultEl);
        return;
      }
    }
    resultEl.className = "alert-banner";
    resultEl.textContent = stripUuidClutter(err.message);
    resultEl.classList.remove("hidden");
    showToast(err.message, true);
  }
}

function cleanPreviewLine(raw) {
  return String(raw ?? "")
    .replaceAll("**", "")
    .replaceAll("__", "")
    .replace(/^[•\-*\u2022]\s*/, "")
    .replace(/\s+/g, " ")
    .trim();
}

function parseRupeeTextAmount(raw) {
  const s = cleanPreviewLine(raw);
  if (!s) return null;
  if (/^free$/i.test(s)) return 0;
  const isNegative = s.startsWith("-") || /^-\s*₹/.test(s) || /^-\s*Rs/i.test(s);
  const match = s.match(/([0-9][0-9,]*(?:\.[0-9]+)?)/);
  if (!match) return null;
  const num = Number(match[1].replaceAll(",", ""));
  if (!Number.isFinite(num)) return null;
  return isNegative ? -num : num;
}

function parseZeptoPreviewText(res) {
  const preview = res.preview_summary || {};
  const cart = res.live_zepto_cart || {};
  const textSources = [];
  if (typeof preview.message === "string" && preview.message.trim()) {
    textSources.push(preview.message);
  }
  if (typeof preview.raw === "string" && preview.raw.trim() && preview.raw !== preview.message) {
    textSources.push(preview.raw);
  }
  const combinedText = textSources.join("\n");

  let address = preview.delivery_address ? stripUuidClutter(cleanPreviewLine(preview.delivery_address)) : "";
  const billRows = [];
  const textItems = [];
  const offers = [];
  let amountToPay = null;
  let section = "";

  const isInstructionLine = (low) =>
    low.includes("to place this order") ||
    low.includes("please ask the user") ||
    low.includes("ask the user") ||
    low.includes("confirmorder") ||
    low.includes("confirm_order") ||
    low.includes("call create_online_payment_order") ||
    low.includes("would you like me to");

  const upsertBillRow = (label, amount, kind = "normal") => {
    const cleanLabel = cleanPreviewLine(label).replace(/:$/, "");
    if (!cleanLabel) return;
    const idx = billRows.findIndex((r) => r.label.toLowerCase() === cleanLabel.toLowerCase());
    const row = { label: cleanLabel, amount, kind };
    if (idx >= 0) {
      billRows[idx] = row;
    } else {
      billRows.push(row);
    }
  };

  combinedText.split(/\r?\n/).forEach((rawLine) => {
    const stripped = rawLine.replaceAll("**", "").trim();
    if (!stripped) return;
    const low = stripped.toLowerCase();
    if (isInstructionLine(low)) return;

    if (/^(?:delivery\s*address|deliver\s*to)\s*:?$/i.test(stripped)) {
      section = "address";
      return;
    }
    if (/^(?:available\s+(?:upi\/cashback\s+|payment\s+)?offers|offers)\s*:?$/i.test(stripped.replace(/:$/, ""))) {
      section = "offers";
      return;
    }
    if (/^(?:bill\s*(?:summary|details|breakdown)|order\s*summary|price\s*summary)\s*:?$/i.test(stripped)) {
      section = "bill";
      return;
    }
    if (/^(?:items?|cart\s*items?)\s*:?$/i.test(stripped)) {
      section = "items";
      return;
    }

    const kvMatch = stripped.match(/^[•\-*\u2022]?\s*([^:]{2,48}):\s*(.+)$/);
    if (kvMatch) {
      const key = cleanPreviewLine(kvMatch[1]);
      const val = cleanPreviewLine(kvMatch[2]);
      const keyLow = key.toLowerCase();

      if (keyLow.includes("delivery address") || keyLow === "address" || keyLow === "deliver to") {
        section = "address";
        const cleanedAddr = stripUuidClutter(val);
        if (cleanedAddr) address = cleanedAddr;
        return;
      }
      if (keyLow.includes("available") && keyLow.includes("offer")) {
        section = "offers";
        if (val && !/^none$/i.test(val)) {
          offers.push(cleanPreviewLine(val));
        }
        return;
      }

      const parsedAmt = parseRupeeTextAmount(val);
      if (parsedAmt != null && (
        keyLow.includes("amount to pay") ||
        keyLow === "to pay" ||
        keyLow.includes("payable") ||
        keyLow.includes("grand total") ||
        keyLow.includes("order total")
      )) {
        amountToPay = Math.abs(parsedAmt);
        upsertBillRow("Amount To Pay", Math.abs(parsedAmt), "total");
        return;
      }

      if (parsedAmt != null && (
        keyLow.includes("item total") ||
        keyLow.includes("subtotal") ||
        keyLow.includes("discount") ||
        keyLow.includes("fee") ||
        keyLow.includes("charge") ||
        keyLow.includes("gst") ||
        keyLow.includes("tax") ||
        keyLow.includes("saving")
      )) {
        const isSavings = keyLow.includes("discount") || keyLow.includes("saving");
        const displayLabel = keyLow.includes("item total")
          ? "Item Total"
          : keyLow.includes("item discount")
          ? "Item Discount"
          : keyLow.includes("delivery")
          ? "Delivery Fee"
          : keyLow.includes("packaging")
          ? "Packaging Fee"
          : keyLow.includes("handling")
          ? "Handling Fee"
          : keyLow.includes("total saving")
          ? "Total Savings"
          : key;
        upsertBillRow(displayLabel, parsedAmt, isSavings ? "savings" : "normal");
        return;
      }

      if (section === "offers") {
        offers.push(cleanPreviewLine(`${key}: ${val}`));
        return;
      }
    }

    if (section === "offers" || /^[•\-*\u20220-9.]+\s+.*(?:cashback|upi|rupay|cred|bhim|paytm|gpay|phonepe|discount|off|bank|wallet)/i.test(stripped)) {
      const cleanedOffer = cleanPreviewLine(stripped).replace(/^\d+[.)]\s*/, "");
      if (cleanedOffer && !isInstructionLine(cleanedOffer.toLowerCase())) {
        offers.push(cleanedOffer);
      }
      return;
    }

    if (section === "address" && !address) {
      const cleanedAddr = stripUuidClutter(cleanPreviewLine(stripped));
      if (cleanedAddr) address = cleanedAddr;
      return;
    }

    if (section === "items") {
      const cleanedItem = cleanPreviewLine(stripped);
      if (cleanedItem) textItems.push(cleanedItem);
    }
  });

  // Fallback bill rows from structured preview_summary / live_zepto_cart if not already parsed from text
  const hasLabel = (needle) => billRows.some((r) => r.label.toLowerCase().includes(needle));
  const fallbackSubtotal = preview.subtotal ?? cart.subtotal;
  if (!hasLabel("item total") && !hasLabel("subtotal") && fallbackSubtotal != null) {
    billRows.unshift({ label: "Item Total", amount: Number(fallbackSubtotal), kind: "normal" });
  }
  if (!hasLabel("discount") && preview.discount != null && preview.discount > 0) {
    upsertBillRow("Item Discount", -Math.abs(Number(preview.discount)), "savings");
  }
  const structuredFees = Array.isArray(preview.fees) && preview.fees.length > 0
    ? preview.fees
    : (Array.isArray(cart.fees) ? cart.fees : []);
  structuredFees.forEach((f) => {
    if (!hasLabel(f.label.toLowerCase())) {
      upsertBillRow(f.label, Number(f.amount), "normal");
    }
  });

  // Ensure Amount To Pay is resolved accurately in exact rupees
  if (amountToPay == null) {
    const rawFallback = preview.grand_total ?? cart.grand_total ?? fallbackSubtotal;
    if (rawFallback != null) {
      amountToPay = Number(rawFallback);
    }
  }
  if (amountToPay != null && !hasLabel("amount to pay")) {
    upsertBillRow("Amount To Pay", amountToPay, "total");
  } else if (amountToPay != null) {
    // Move Amount To Pay to the bottom of billRows
    const idx = billRows.findIndex((r) => r.kind === "total");
    if (idx >= 0) {
      const [totRow] = billRows.splice(idx, 1);
      billRows.push(totRow);
    }
  }

  const structuredItems = Array.isArray(preview.items) && preview.items.length > 0
    ? preview.items
    : (Array.isArray(cart.items) ? cart.items : []);

  return {
    address: address || "Saved Zepto Address",
    amountToPay,
    billRows,
    structuredItems,
    textItems,
    offers
  };
}

async function generateZeptoCheckoutLink(confirmOrder = false) {
  clearAllToasts();
  const promptEl = document.getElementById("zepto-auth-prompt");
  const reasonEl = document.getElementById("zepto-auth-reason");
  const linkEl = document.getElementById("zepto-auth-link");
  const resultEl = document.getElementById("zepto-sync-result");

  try {
    const res = await api("/api/smart-cart/zepto-checkout-link", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ confirm_order: Boolean(confirmOrder) })
    });
    promptEl.classList.add("hidden");

    if (res.live_zepto_cart) {
      renderLiveZeptoCart(res.live_zepto_cart);
    }

    const hasLink = Boolean(res.payment_url || res.upi_intent_url || res.web_payment_url);

    if (res.sync_mode === "demo_fallback" && hasLink) {
      clearErrorToasts();
      const handoffUrl = res.web_payment_url || res.payment_url || "https://www.zeptonow.com";
      resultEl.className = "notice";
      resultEl.innerHTML = `
        <div class="row-between" style="gap:10px;flex-wrap:wrap;">
          <div>
            <strong>Synced to Zepto — Ready to Open</strong>
            ${res.mcp_error ? `<div class="muted" style="margin-top:3px;font-size:0.82rem;">${escapeHtml(stripUuidClutter(res.mcp_error))}</div>` : ""}
          </div>
          <a class="btn btn-primary btn-sm" href="${escapeHtml(handoffUrl)}" target="_blank" rel="noopener">Open Zepto (zeptonow.com) ↗</a>
        </div>
      `;
      resultEl.classList.remove("hidden");
      showToast("Opening Zepto (https://www.zeptonow.com)...");
      openExternalZeptoUrl(handoffUrl);
      return;
    }

    // Real error when MCP returned an error or confirm_order=true failed to produce a link
    if ((res.mcp_error && !hasLink) || (res.confirm_order && !hasLink)) {
      const toolsText = Array.isArray(res.available_tools) && res.available_tools.length > 0
        ? `Zepto tools/list: [${res.available_tools.map(escapeHtml).join(", ")}]`
        : "Zepto tools/list: []";
      const rawDetail = res.mcp_error || JSON.stringify(res);
      resultEl.className = "alert-banner";
      resultEl.innerHTML = `
        <div><strong>Zepto payment link response:</strong></div>
        <div style="margin-top:4px;font-weight:500;">${toolsText}</div>
        <div style="margin-top:6px;">${escapeHtml(rawDetail)}</div>
      `;
      resultEl.classList.remove("hidden");
      showToast(rawDetail, true);
      return;
    }

    const parsedPreview = parseZeptoPreviewText(res);

    // Safe preview mode (confirm_order=false) returned preview breakdown without a payment URL yet
    if (!hasLink) {
      clearErrorToasts();
      const preview = res.preview_summary || {};
      const methodLabel = cleanPreviewLine(preview.payment_method || res.selected_payment_method || "ONLINE");
      const grandPillHtml = parsedPreview.amountToPay != null
        ? `<span class="receipt-grand-pill">Amount To Pay: ${fmtInr(parsedPreview.amountToPay)}</span>`
        : "";

      const itemsMiniHtml = parsedPreview.textItems.length > 0
        ? `<div class="receipt-items-mini">${parsedPreview.textItems.map((it) => `<div>• ${escapeHtml(stripUuidClutter(it))}</div>`).join("")}</div>`
        : (parsedPreview.structuredItems.length > 0
          ? `<div class="receipt-items-mini">${deduplicateLiveCartItems(parsedPreview.structuredItems).map((it) =>
              `<div class="row-between"><span>${escapeHtml(it.name)} × ${it.quantity}</span><span>${fmtInr(it.line_total)}</span></div>`
            ).join("")}</div>`
          : "");

      const billRowsHtml = parsedPreview.billRows.map((row) => {
        const amtText = row.amount < 0
          ? `-${fmtInr(Math.abs(row.amount))}`
          : (row.label.toLowerCase().includes("saving") && row.amount > 0
            ? `${fmtInr(row.amount)}`
            : fmtInr(row.amount));
        const rowClass = row.kind === "total"
          ? "receipt-row total"
          : (row.kind === "savings" ? "receipt-row savings" : "receipt-row");
        return `<div class="${rowClass}"><span>${escapeHtml(row.label)}</span><span>${amtText}</span></div>`;
      }).join("");

      const offersCount = parsedPreview.offers.length;
      const offersHtml = offersCount > 0
        ? `
          <details class="zepto-offers-details">
            <summary>View ${offersCount} available UPI/Cashback offer${offersCount === 1 ? "" : "s"}</summary>
            <ul class="zepto-offers-list">
              ${parsedPreview.offers.map((o) => `<li>${escapeHtml(o)}</li>`).join("")}
            </ul>
          </details>
        `
        : "";

      resultEl.className = "alert-banner";
      resultEl.innerHTML = `
        <div class="zepto-preview-receipt">
          <div class="receipt-header">
            <span>Zepto Order Preview · ${escapeHtml(methodLabel)}</span>
            ${grandPillHtml}
          </div>
          <div class="receipt-address">
            <strong>Delivery Address:</strong> ${escapeHtml(parsedPreview.address)}
          </div>
          <div class="receipt-section">
            ${itemsMiniHtml}
            <div class="receipt-rows">
              ${billRowsHtml || `<div class="receipt-row"><span>Order Preview</span><span>Ready</span></div>`}
            </div>
          </div>
          <div class="receipt-actions">
            <button id="zepto-confirm-pay-btn" type="button" class="btn btn-primary">Confirm &amp; Generate Payment Link</button>
          </div>
          ${offersHtml}
        </div>
      `;
      resultEl.classList.remove("hidden");
      document
        .getElementById("zepto-confirm-pay-btn")
        .addEventListener("click", () => generateZeptoCheckoutLink(true));
      showToast("Order preview ready. Review and confirm to generate payment link.");
      return;
    }

    // Success: payment link generated!
    clearErrorToasts();
    if (res.order_id) {
      state.lastZeptoOrderId = res.order_id;
    }
    const linksHtml = [];
    if (res.web_payment_url) {
      linksHtml.push(`<a href="${escapeHtml(res.web_payment_url)}" target="_blank" rel="noopener">Open Web Payment (${escapeHtml(res.web_payment_url)})</a>`);
    }
    if (res.upi_intent_url) {
      linksHtml.push(`<a href="${escapeHtml(res.upi_intent_url)}" target="_blank" rel="noopener">Open UPI App (${escapeHtml(res.upi_intent_url)})</a>`);
    }
    if (linksHtml.length === 0 && res.payment_url) {
      linksHtml.push(`<a href="${escapeHtml(res.payment_url)}" target="_blank" rel="noopener">Complete Manual Payment (${escapeHtml(res.payment_url)})</a>`);
    }

    const methodNote = res.selected_payment_method
      ? ` via ${escapeHtml(cleanPreviewLine(res.selected_payment_method))}`
      : "";
    const orderNote = res.order_id ? ` · Order ID: ${escapeHtml(res.order_id)}` : "";
    const grandTotal = parsedPreview.amountToPay ?? res.preview_summary?.grand_total ?? res.live_zepto_cart?.grand_total;
    const totalNote = grandTotal != null ? ` · Total: ${fmtInr(grandTotal)}` : "";
    const warnNote = res.mcp_error
      ? `<div class="muted" style="margin-top:4px;">Note: ${escapeHtml(res.mcp_error)}</div>`
      : "";

    resultEl.className = "notice";
    resultEl.innerHTML = `
      <div><strong>Manual payment link ready${methodNote}${orderNote}${totalNote}:</strong> ${linksHtml.join(" · ")}</div>
      <div class="row-gap" style="margin-top:8px;">
        <button id="refresh-zepto-order-status-btn" type="button" class="btn btn-secondary btn-sm">Refresh Live Order Status &amp; Receipt</button>
        <a href="https://www.zepto.com/orders" target="_blank" rel="noopener">View Orders on Zepto</a>
        <span class="muted">Live GPS map tracking is also available inside the Zepto mobile app.</span>
      </div>
      ${warnNote}
    `;
    resultEl.classList.remove("hidden");
    const statusBtn = document.getElementById("refresh-zepto-order-status-btn");
    if (statusBtn) {
      statusBtn.addEventListener("click", () => refreshZeptoOrderStatus(res.order_id || state.lastZeptoOrderId, { silent: false, startPolling: true }));
    }
    refreshZeptoOrderStatus(res.order_id || state.lastZeptoOrderId, { silent: true, startPolling: true });

    const openTarget = res.web_payment_url || res.payment_url || res.upi_intent_url;
    if (openTarget) {
      showToast("Opening manual Zepto payment link...");
      openExternalZeptoUrl(openTarget);
    }
  } catch (err) {
    if (err.status === 401 && err.data?.auth_required) {
      if (err.data?.oauth_ready === false) {
        const handoffUrl = state.lastZeptoHandoffUrl || "https://www.zeptonow.com";
        resultEl.className = "notice";
        resultEl.innerHTML = `
          <div class="row-between" style="gap:10px;flex-wrap:wrap;">
            <strong>Open Zepto directly</strong>
            <a class="btn btn-primary btn-sm" href="${escapeHtml(handoffUrl)}" target="_blank" rel="noopener">Open Zepto (zeptonow.com) ↗</a>
          </div>
        `;
        resultEl.classList.remove("hidden");
        openExternalZeptoUrl(handoffUrl);
        return;
      }
      if (err.data?.auth_url) {
        handleZeptoUnauthorized(err, promptEl, reasonEl, linkEl, resultEl);
        return;
      }
    }
    resultEl.className = "alert-banner";
    resultEl.textContent = err.message;
    resultEl.classList.remove("hidden");
    showToast(err.message, true);
  }
}

function wireEvents() {
  document.querySelectorAll("[data-auth-tab]").forEach((btn) => {
    btn.addEventListener("click", () => switchAuthTab(btn.dataset.authTab));
  });

  document.querySelectorAll(".nav-btn").forEach((btn) => {
    btn.addEventListener("click", () => switchPanel(btn.dataset.panel));
  });

  document.querySelectorAll("[data-jump-panel]").forEach((btn) => {
    btn.addEventListener("click", () => switchPanel(btn.dataset.jumpPanel));
  });

  document.getElementById("login-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    try {
      const auth = await api("/api/auth/login", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          email: document.getElementById("login-email").value,
          password: document.getElementById("login-password").value
        })
      });
      if (auth?.session_token) {
        setStoredSessionToken(auth.session_token);
      }
      state.chatHistory = [];
      document.getElementById("chat-messages").innerHTML = "";
      await bootstrapSession();
      showToast("Welcome back!");
    } catch (err) {
      showToast(err.message, true);
    }
  });

  document.getElementById("signup-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    try {
      const auth = await api("/api/auth/register", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          name: document.getElementById("signup-name").value,
          city: document.getElementById("signup-city").value,
          email: document.getElementById("signup-email").value,
          password: document.getElementById("signup-password").value,
          monthly_income: Number(document.getElementById("signup-income").value || 0),
          weekly_grocery_cap: Number(document.getElementById("signup-cap").value || 0)
        })
      });
      if (auth?.session_token) {
        setStoredSessionToken(auth.session_token);
      }
      state.chatHistory = [];
      document.getElementById("chat-messages").innerHTML = "";
      await bootstrapSession();
      showToast("Account created!");
    } catch (err) {
      showToast(err.message, true);
    }
  });

  document.getElementById("logout-btn").addEventListener("click", async () => {
    stopZeptoOrderPolling();
    try {
      await api("/api/auth/logout", { method: "POST" });
    } catch {
      // Clear client session even if network fails
    }
    setStoredSessionToken(null);
    state.user = null;
    state.guidanceGeneratedAt = null;
    state.expandedExpenseDates.clear();
    state.chatHistory = [];
    document.getElementById("chat-messages").innerHTML = "";
    showAuthView();
    showToast("Logged out");
  });

  const sampleCsvHandler = async () => {
    try {
      document.getElementById("csv-textarea").value = SAMPLE_BANK_CSV;
      await handleCsvImport(SAMPLE_BANK_CSV);
    } catch (err) {
      showToast(err.message, true);
    }
  };
  document.getElementById("one-click-csv-btn").addEventListener("click", sampleCsvHandler);
  document.getElementById("quick-sample-csv-btn").addEventListener("click", async () => {
    await sampleCsvHandler();
    switchPanel("expenses");
  });

  document.getElementById("import-pasted-csv-btn").addEventListener("click", async () => {
    const csvText = document.getElementById("csv-textarea").value;
    try {
      await handleCsvImport(csvText);
    } catch (err) {
      showToast(err.message, true);
    }
  });

  document.getElementById("csv-file-input").addEventListener("change", async (e) => {
    const file = e.target.files?.[0];
    if (!file) return;
    const text = await file.text();
    document.getElementById("csv-textarea").value = text;
    try {
      await handleCsvImport(text);
    } catch (err) {
      showToast(err.message, true);
    }
  });

  document.getElementById("manual-expense-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    try {
      await api("/api/expenses", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          merchant: document.getElementById("exp-merchant").value,
          amount: Number(document.getElementById("exp-amount").value),
          category: document.getElementById("exp-category").value || null,
          occurred_at: document.getElementById("exp-date").value || null,
          description: document.getElementById("exp-desc").value || null
        })
      });
      e.target.reset();
      await refreshAllData();
      showToast("Expense logged");
    } catch (err) {
      showToast(err.message, true);
    }
  });

  let searchTimer = null;
  document.getElementById("filter-search")?.addEventListener("input", () => {
    clearTimeout(searchTimer);
    searchTimer = setTimeout(loadExpenses, 220);
  });
  document.getElementById("filter-month")?.addEventListener("change", loadExpenses);
  document.getElementById("filter-category").addEventListener("change", loadExpenses);
  document.getElementById("clear-expense-filters-btn")?.addEventListener("click", () => {
    const searchEl = document.getElementById("filter-search");
    const monthEl = document.getElementById("filter-month");
    const catEl = document.getElementById("filter-category");
    if (searchEl) searchEl.value = "";
    if (monthEl) monthEl.value = "";
    if (catEl) catEl.value = "";
    loadExpenses();
  });
  document.getElementById("clean-dup-expenses-btn")?.addEventListener("click", async () => {
    clearAllToasts();
    try {
      const res = await api("/api/expenses/clean-duplicates", { method: "POST" });
      await refreshAllData();
      showToast(`Cleaned ${res.deleted_count} duplicate/test row${res.deleted_count === 1 ? "" : "s"}`);
    } catch (err) {
      showToast(err.message, true);
    }
  });
  document.getElementById("export-filtered-csv-btn")?.addEventListener("click", () => {
    const rows = state.expenses?.expenses || [];
    if (rows.length === 0) {
      showToast("No filtered transactions to export", true);
      return;
    }
    const csvEscape = (v) => `"${String(v ?? "").replaceAll('"', '""')}"`;
    const header = ["Date", "Merchant", "Description", "Category", "Source", "Amount", "Currency", "Excluded"];
    const lines = [header.map(csvEscape).join(",")];
    rows.forEach((tx) => {
      lines.push([
        (tx.occurred_at || "").slice(0, 10),
        tx.merchant,
        tx.description || "",
        formatCategoryLabel(tx.category),
        tx.source,
        Number(tx.amount || 0).toFixed(2),
        tx.currency || "INR",
        tx.excluded_from_spend ? "Yes" : "No"
      ].map(csvEscape).join(","));
    });
    const blob = new Blob([lines.join("\n")], { type: "text/csv;charset=utf-8;" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = "finpulse-expenses-filtered.csv";
    document.body.appendChild(a);
    a.click();
    a.remove();
    URL.revokeObjectURL(url);
    showToast(`Exported ${rows.length} filtered transaction(s)`);
  });
  document.getElementById("refresh-expenses-btn").addEventListener("click", loadExpenses);
  document
    .getElementById("refresh-audit-logs-btn")
    ?.addEventListener("click", () => loadAuditTrail({ interactive: true }));
  document.getElementById("sim-zepto-cap-slider")?.addEventListener("input", renderWhatIfSimulator);
  document.getElementById("sim-dining-cut-slider")?.addEventListener("input", renderWhatIfSimulator);

  document.getElementById("cart-autobuild-btn").addEventListener("click", handleAutoBuildCart);
  document.getElementById("quick-autobuild-btn").addEventListener("click", async () => {
    await handleAutoBuildCart();
    switchPanel("smart-cart");
  });
  document.getElementById("cart-show-removed").addEventListener("change", loadSmartCart);

  document.getElementById("cart-approve-btn").addEventListener("click", async (e) => {
    clearAllToasts();
    const btn = e.currentTarget;
    const prevLabel = btn.textContent;
    btn.disabled = true;
    btn.textContent = "Logging Order...";
    const confirmBanner = document.getElementById("cart-confirm-banner");
    try {
      const res = await api("/api/smart-cart/confirm", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          cart_id: state.smartCart?.id || null
        })
      });
      state.smartCart = res.cart;
      await refreshAllData();
      const itemCount = (res.cart?.items || []).filter((i) => !i.is_removed).length;
      const loggedAmt = fmtInr(res.transaction.amount);
      if (confirmBanner) {
        confirmBanner.textContent = `Order confirmed & logged to Expenses: ${loggedAmt} (${itemCount} item${itemCount === 1 ? "" : "s"}). Monthly & weekly spend totals refreshed.`;
        confirmBanner.classList.remove("hidden");
      }
      showToast(`Order confirmed & logged (${loggedAmt})`);
    } catch (err) {
      if (confirmBanner) {
        confirmBanner.classList.add("hidden");
      }
      showToast(err.message, true);
    } finally {
      btn.textContent = prevLabel;
      renderSmartCart();
    }
  });

  document.getElementById("cart-sync-zepto-btn").addEventListener("click", () => syncToZeptoAndPay());
  const zeptoSigninBtn = document.getElementById("zepto-signin-btn");
  if (zeptoSigninBtn) zeptoSigninBtn.onclick = signInToZepto;
  const zeptoLoginLink = document.getElementById("zepto-login-link");
  if (zeptoLoginLink) zeptoLoginLink.onclick = signInToZepto;
  const zeptoAuthLink = document.getElementById("zepto-auth-link");
  if (zeptoAuthLink) zeptoAuthLink.onclick = signInToZepto;
  document
    .getElementById("zepto-demo-fallback-btn")
    ?.addEventListener("click", () => syncToZeptoAndPay({ allowFallback: true }));
  document
    .getElementById("open-zepto-cart-link")
    .addEventListener("click", () => generateZeptoCheckoutLink(false));
  document
    .getElementById("live-zepto-checkout-btn")
    ?.addEventListener("click", () => generateZeptoCheckoutLink(false));
  document
    .getElementById("refresh-zepto-account-btn")
    .addEventListener("click", () => loadZeptoAccountProof({ interactive: true }));

  document.getElementById("add-cart-item-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    const rawPrice = document.getElementById("add-item-price").value.trim();
    const parsedPrice = rawPrice !== "" ? Number(rawPrice) : null;
    try {
      const res = await api("/api/smart-cart/items", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          item_name: document.getElementById("add-item-name").value,
          brand: document.getElementById("add-item-brand").value || null,
          quantity: Number(document.getElementById("add-item-qty").value || 1),
          unit_price: parsedPrice && parsedPrice > 0 ? parsedPrice : null,
          cadence_days: Number(document.getElementById("add-item-cadence").value || 7)
        })
      });
      e.target.reset();
      document.getElementById("add-item-qty").value = "1";
      document.getElementById("add-item-price").value = "";
      document.getElementById("add-item-cadence").value = "7";
      state.smartCart = res.cart;
      renderSmartCart();
      await loadGuidanceSummary();
      renderKpis();
      showToast(`Added ${res.item.item_name} (${fmtInr(res.item.unit_price)}) & updated SKU cadence`);
    } catch (err) {
      showToast(err.message, true);
    }
  });

  window.addEventListener("message", async (event) => {
    const apiBase = getApiBaseUrl();
    let apiOrigin = "";
    if (apiBase) {
      try {
        apiOrigin = new URL(apiBase).origin;
      } catch {
        apiOrigin = "";
      }
    }
    const trustedOrigin =
      event.origin === window.location.origin || (apiOrigin && event.origin === apiOrigin);
    if (trustedOrigin && event.data?.type === "zepto-oauth-success") {
      document.getElementById("zepto-auth-prompt").classList.add("hidden");
      showToast("Zepto connected! Syncing cart...");
      await loadZeptoAccountProof({ interactive: false });
      await syncToZeptoAndPay();
    } else if (trustedOrigin && event.data?.type === "zepto-oauth-error") {
      document.getElementById("zepto-auth-prompt").classList.add("hidden");
      const errCode = event.data?.error || "invalid_client";
      showToast(`Zepto OAuth (${errCode}) unavailable — switching to Demo / Search Handoff Sync`);
      await syncToZeptoAndPay({ allowFallback: true });
    }
  });

  document.getElementById("refresh-guidance-btn").addEventListener("click", async (e) => {
    clearAllToasts();
    const btn = e.currentTarget;
    btn.disabled = true;
    btn.textContent = "Analyzing...";
    try {
      state.guidanceGeneratedAt = new Date();
      await Promise.all([loadGuidanceSummary(), loadOverview()]);
      renderKpis();
      const reportEl = document.getElementById("guidance-report-panel");
      if (reportEl) {
        reportEl.classList.remove("hidden");
        reportEl.classList.add("fresh-highlight");
        reportEl.scrollIntoView({ behavior: "smooth", block: "nearest" });
        setTimeout(() => reportEl.classList.remove("fresh-highlight"), 2200);
      }
      showToast("Financial guidance report generated");
    } catch (err) {
      showToast(err.message, true);
    } finally {
      btn.disabled = false;
      btn.textContent = "Generate Guidance";
    }
  });

  document.querySelectorAll(".chip-btn").forEach((btn) => {
    btn.addEventListener("click", () => askGuidance(btn.dataset.ask));
  });

  document.getElementById("chat-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    const input = document.getElementById("chat-input");
    const q = input.value;
    input.value = "";
    await askGuidance(q);
  });

  document.getElementById("save-zepto-device-id-btn").addEventListener("click", async () => {
    const input = document.getElementById("prof-zepto-device-id");
    const deviceId = input.value.trim() || "5316414682344553";
    input.value = deviceId;
    try {
      state.profile = await api("/api/profile", {
        method: "PUT",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ zepto_device_id: deviceId })
      });
      renderProfile();
      showToast("Zepto Browser Device ID saved");
    } catch (err) {
      showToast(err.message, true);
    }
  });

  async function saveProfileAndBudget(toastMessage) {
    clearAllToasts();
    const deviceIdInput = document.getElementById("prof-zepto-device-id");
    const zeptoDeviceId = deviceIdInput.value.trim() || "5316414682344553";
    deviceIdInput.value = zeptoDeviceId;

    const fbRaw = document.getElementById("prof-fixed-bills")?.value?.trim();
    const sgRaw = document.getElementById("prof-savings-goal")?.value?.trim();
    const rows = Array.from(document.querySelectorAll(".alloc-row"));
    const allocations = rows
      .map((row) => {
        const cat = row.querySelector(".alloc-cat").value.trim();
        const weeklyVal = row.querySelector(".alloc-weekly").value.trim();
        return {
          category: cat,
          monthly_limit: Number(row.querySelector(".alloc-monthly").value || 0),
          weekly_limit: weeklyVal ? Number(weeklyVal) : null
        };
      })
      .filter((a) => a.category.length > 0);

    try {
      const res = await api("/api/profile/budget", {
        method: "PUT",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          name: document.getElementById("prof-name").value,
          city: document.getElementById("prof-city").value,
          email: document.getElementById("prof-email").value,
          monthly_income: Number(document.getElementById("prof-income").value || 90000),
          weekly_grocery_cap: Number(document.getElementById("prof-cap").value || 3000),
          fixed_bills: fbRaw !== undefined && fbRaw !== "" ? Number(fbRaw) : 0,
          monthly_savings_goal: sgRaw !== undefined && sgRaw !== "" ? Number(sgRaw) : 0,
          zepto_device_id: zeptoDeviceId,
          allocations
        })
      });
      state.profile = res.profile;
      state.budget = res.budget;
      state.overview = res.overview;
      renderProfile();
      renderBudgetPanel();
      renderOverviewDashboard();
      await Promise.all([loadSmartCart(), loadGuidanceSummary()]);
      renderKpis();
      showToast(toastMessage);
    } catch (err) {
      showToast(err.message, true);
    }
  }

  document.getElementById("profile-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    await saveProfileAndBudget("Profile & baselines saved across all tabs");
  });

  document.getElementById("add-alloc-row-btn").addEventListener("click", () => appendAllocRow());

  document.getElementById("budget-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    await saveProfileAndBudget("Category caps & budget saved across all tabs");
  });
}

document.addEventListener("DOMContentLoaded", () => {
  if ("serviceWorker" in navigator) {
    navigator.serviceWorker.register("/static/sw.js").catch(() => {});
  }
  wireEvents();
  bootstrapSession();
});
