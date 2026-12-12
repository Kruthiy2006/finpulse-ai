CREATE TABLE IF NOT EXISTS zepto_device_profiles (
    user_id TEXT PRIMARY KEY NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    device_id TEXT NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL
);
