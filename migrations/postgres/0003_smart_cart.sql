CREATE TABLE IF NOT EXISTS sku_cadence_profiles (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    sku_key TEXT NOT NULL,
    item_name TEXT NOT NULL,
    brand TEXT NOT NULL DEFAULT '',
    category TEXT NOT NULL DEFAULT 'groceries',
    unit TEXT NOT NULL DEFAULT 'unit',
    preferred_qty BIGINT NOT NULL DEFAULT 1,
    cadence_days BIGINT NOT NULL DEFAULT 7,
    last_purchased_at TIMESTAMPTZ,
    next_due_at TIMESTAMPTZ,
    estimated_unit_price DOUBLE PRECISION NOT NULL DEFAULT 0.0,
    zepto_sku_id TEXT,
    confidence DOUBLE PRECISION NOT NULL DEFAULT 1.0,
    active BOOLEAN NOT NULL DEFAULT TRUE,
    created_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL,
    UNIQUE(user_id, sku_key)
);

CREATE INDEX IF NOT EXISTS idx_sku_cadence_user_due
    ON sku_cadence_profiles(user_id, active, next_due_at);

CREATE TABLE IF NOT EXISTS smart_cart_orders (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    status TEXT NOT NULL DEFAULT 'draft',
    source TEXT NOT NULL DEFAULT 'local_fallback',
    currency TEXT NOT NULL DEFAULT 'INR',
    subtotal DOUBLE PRECISION NOT NULL DEFAULT 0.0,
    weekly_grocery_cap DOUBLE PRECISION NOT NULL DEFAULT 0.0,
    spent_this_week DOUBLE PRECISION NOT NULL DEFAULT 0.0,
    projected_week_spend DOUBLE PRECISION NOT NULL DEFAULT 0.0,
    budget_warning BOOLEAN NOT NULL DEFAULT FALSE,
    warning_message TEXT,
    transaction_id TEXT REFERENCES transactions(id) ON DELETE SET NULL,
    approved_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_smart_cart_orders_user
    ON smart_cart_orders(user_id, status, created_at DESC);

CREATE TABLE IF NOT EXISTS smart_cart_items (
    id TEXT PRIMARY KEY NOT NULL,
    cart_id TEXT NOT NULL REFERENCES smart_cart_orders(id) ON DELETE CASCADE,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    sku_profile_id TEXT REFERENCES sku_cadence_profiles(id) ON DELETE SET NULL,
    sku_key TEXT NOT NULL,
    zepto_sku_id TEXT,
    item_name TEXT NOT NULL,
    brand TEXT NOT NULL DEFAULT '',
    category TEXT NOT NULL DEFAULT 'groceries',
    unit TEXT NOT NULL DEFAULT 'unit',
    quantity BIGINT NOT NULL,
    unit_price DOUBLE PRECISION NOT NULL,
    line_total DOUBLE PRECISION NOT NULL,
    is_removed BOOLEAN NOT NULL DEFAULT FALSE,
    source TEXT NOT NULL DEFAULT 'local_fallback',
    reason TEXT NOT NULL DEFAULT '',
    created_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_smart_cart_items_cart
    ON smart_cart_items(cart_id, is_removed);

CREATE INDEX IF NOT EXISTS idx_smart_cart_items_user
    ON smart_cart_items(user_id, id);

CREATE TABLE IF NOT EXISTS cart_modification_logs (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    cart_id TEXT NOT NULL REFERENCES smart_cart_orders(id) ON DELETE CASCADE,
    cart_item_id TEXT NOT NULL REFERENCES smart_cart_items(id) ON DELETE CASCADE,
    sku_profile_id TEXT REFERENCES sku_cadence_profiles(id) ON DELETE SET NULL,
    action TEXT NOT NULL,
    old_qty BIGINT,
    new_qty BIGINT,
    old_brand TEXT,
    new_brand TEXT,
    old_item_name TEXT,
    new_item_name TEXT,
    old_unit_price DOUBLE PRECISION,
    new_unit_price DOUBLE PRECISION,
    note TEXT NOT NULL DEFAULT '',
    created_at TIMESTAMPTZ NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_cart_mod_logs_user
    ON cart_modification_logs(user_id, created_at DESC);

CREATE INDEX IF NOT EXISTS idx_cart_mod_logs_cart
    ON cart_modification_logs(cart_id);
