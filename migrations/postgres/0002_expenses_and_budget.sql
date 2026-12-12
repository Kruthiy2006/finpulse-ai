CREATE TABLE IF NOT EXISTS transactions (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    occurred_at TIMESTAMPTZ NOT NULL,
    merchant TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    category TEXT NOT NULL,
    amount DOUBLE PRECISION NOT NULL,
    currency TEXT NOT NULL DEFAULT 'INR',
    source TEXT NOT NULL DEFAULT 'manual',
    external_ref TEXT,
    dedup_hash TEXT,
    created_at TIMESTAMPTZ NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_transactions_user_occurred
    ON transactions(user_id, occurred_at DESC);

CREATE INDEX IF NOT EXISTS idx_transactions_user_category
    ON transactions(user_id, category);

CREATE UNIQUE INDEX IF NOT EXISTS idx_transactions_user_dedup
    ON transactions(user_id, dedup_hash)
    WHERE dedup_hash IS NOT NULL;

CREATE TABLE IF NOT EXISTS budget_allocations (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    category TEXT NOT NULL,
    monthly_limit DOUBLE PRECISION NOT NULL,
    weekly_limit DOUBLE PRECISION,
    updated_at TIMESTAMPTZ NOT NULL,
    UNIQUE(user_id, category)
);

CREATE INDEX IF NOT EXISTS idx_budget_allocations_user
    ON budget_allocations(user_id);
