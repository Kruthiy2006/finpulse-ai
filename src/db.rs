use std::str::FromStr;

use chrono::{DateTime, Utc};
use sqlx::{
    postgres::PgPoolOptions,
    sqlite::{SqliteConnectOptions, SqlitePoolOptions},
    PgPool, SqlitePool,
};

use crate::{
    auth::hash_password,
    error::AppError,
    models::{
        AuditLogEntry, BudgetAllocationRow, CartModificationLog, CategorySpendRow,
        MerchantSpendRow, Profile, SkuCadenceProfile, SmartCartItem, SmartCartOrder, Transaction,
        UserPublic, UserRow, ZeptoOAuthStateRow, ZeptoOAuthTokenRow, DEFAULT_ZEPTO_DEVICE_ID,
    },
};

pub const DEFAULT_SQLITE_URL: &str = "sqlite://app.db?mode=rwc";

#[derive(Clone)]
pub enum DbPool {
    Sqlite(SqlitePool),
    Postgres(PgPool),
}

macro_rules! with_pool {
    ($self:expr, $pool:ident => $body:expr) => {
        match $self {
            DbPool::Sqlite($pool) => $body,
            DbPool::Postgres($pool) => $body,
        }
    };
}

fn map_conflict(err: sqlx::Error, conflict_msg: &str) -> AppError {
    if let sqlx::Error::Database(ref db_err) = err {
        if db_err.is_unique_violation() {
            return AppError::Conflict(conflict_msg.to_string());
        }
    }
    AppError::Database(err)
}

impl DbPool {
    /// Connects to Postgres if `database_url` starts with `postgres://` or `postgresql://`,
    /// otherwise connects to SQLite (defaulting to `sqlite://app.db?mode=rwc`).
    pub async fn connect(database_url: Option<&str>) -> Result<Self, sqlx::Error> {
        let url = database_url
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_SQLITE_URL);

        if url.starts_with("postgres://") || url.starts_with("postgresql://") {
            let pool = PgPoolOptions::new().max_connections(10).connect(url).await?;
            Ok(Self::Postgres(pool))
        } else {
            let max_conns = if url.contains(":memory:") { 1 } else { 5 };
            let options = SqliteConnectOptions::from_str(url)?
                .create_if_missing(true)
                .foreign_keys(true);
            let pool = SqlitePoolOptions::new()
                .max_connections(max_conns)
                .connect_with(options)
                .await?;
            Ok(Self::Sqlite(pool))
        }
    }

    /// Runs embedded migrations for the active database backend and seeds demo data.
    pub async fn migrate(&self) -> Result<(), sqlx::migrate::MigrateError> {
        match self {
            Self::Sqlite(pool) => sqlx::migrate!("./migrations/sqlite").run(pool).await?,
            Self::Postgres(pool) => sqlx::migrate!("./migrations/postgres").run(pool).await?,
        }
        if let Err(err) = self.seed_demo_account().await {
            tracing::warn!(error = ?err, "Failed to auto-seed permanent demo account");
        }
        Ok(())
    }

    async fn seed_demo_account(&self) -> Result<(), AppError> {
        const DEMO_EMAIL: &str = "shree@finpulse.ai";
        const DEMO_USERNAME: &str = "shree";
        const DEMO_PASSWORD: &str = "shree123";
        const DEMO_ID: &str = "00000000-0000-4000-8000-000000000001";

        let now = Utc::now();
        let existing_id: Option<String> = with_pool!(self, pool => {
            sqlx::query_scalar("SELECT id FROM users WHERE email = $1")
                .bind(DEMO_EMAIL)
                .fetch_optional(pool)
                .await?
        });

        let user_id = if let Some(id) = existing_id {
            id
        } else {
            let password_hash = hash_password(DEMO_PASSWORD.to_string()).await?;
            match self {
                Self::Sqlite(pool) => {
                    sqlx::query(
                        "INSERT OR IGNORE INTO users (id, email, password_hash, created_at)
                         VALUES ($1, $2, $3, $4)",
                    )
                    .bind(DEMO_ID)
                    .bind(DEMO_EMAIL)
                    .bind(&password_hash)
                    .bind(now)
                    .execute(pool)
                    .await?;
                }
                Self::Postgres(pool) => {
                    sqlx::query(
                        "INSERT INTO users (id, email, password_hash, created_at)
                         VALUES ($1, $2, $3, $4)
                         ON CONFLICT (email) DO NOTHING",
                    )
                    .bind(DEMO_ID)
                    .bind(DEMO_EMAIL)
                    .bind(&password_hash)
                    .bind(now)
                    .execute(pool)
                    .await?;
                }
            }
            with_pool!(self, pool => {
                sqlx::query_scalar::<_, String>("SELECT id FROM users WHERE email = $1")
                    .bind(DEMO_EMAIL)
                    .fetch_one(pool)
                    .await?
            })
        };

        match self {
            Self::Sqlite(pool) => {
                sqlx::query(
                    "INSERT OR IGNORE INTO profiles (
                         user_id, name, email, city, monthly_income, weekly_grocery_cap, zepto_device_id, updated_at
                     )
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
                )
                .bind(&user_id)
                .bind(DEMO_USERNAME)
                .bind(DEMO_EMAIL)
                .bind("Bengaluru")
                .bind(90_000.0_f64)
                .bind(3_000.0_f64)
                .bind(DEFAULT_ZEPTO_DEVICE_ID)
                .bind(now)
                .execute(pool)
                .await?;
            }
            Self::Postgres(pool) => {
                sqlx::query(
                    "INSERT INTO profiles (
                         user_id, name, email, city, monthly_income, weekly_grocery_cap, zepto_device_id, updated_at
                     )
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
                     ON CONFLICT (user_id) DO NOTHING",
                )
                .bind(&user_id)
                .bind(DEMO_USERNAME)
                .bind(DEMO_EMAIL)
                .bind("Bengaluru")
                .bind(90_000.0_f64)
                .bind(3_000.0_f64)
                .bind(DEFAULT_ZEPTO_DEVICE_ID)
                .bind(now)
                .execute(pool)
                .await?;
            }
        }

        Ok(())
    }

    pub async fn create_user_with_profile(
        &self,
        user: &UserRow,
        profile: &Profile,
    ) -> Result<(), AppError> {
        with_pool!(self, pool => {
            let mut tx = pool.begin().await?;

            sqlx::query(
                "INSERT INTO users (id, email, password_hash, created_at)
                 VALUES ($1, $2, $3, $4)",
            )
            .bind(&user.id)
            .bind(&user.email)
            .bind(&user.password_hash)
            .bind(user.created_at)
            .execute(&mut *tx)
            .await
            .map_err(|e| map_conflict(e, "An account with this email already exists"))?;

            sqlx::query(
                "INSERT INTO profiles (
                     user_id, name, email, city, monthly_income, weekly_grocery_cap, zepto_device_id, updated_at
                 )
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
            )
            .bind(&profile.user_id)
            .bind(&profile.name)
            .bind(&profile.email)
            .bind(&profile.city)
            .bind(profile.monthly_income)
            .bind(profile.weekly_grocery_cap)
            .bind(&profile.zepto_device_id)
            .bind(profile.updated_at)
            .execute(&mut *tx)
            .await?;

            tx.commit().await?;
            Ok(())
        })
    }

    pub async fn get_user_by_id(&self, user_id: &str) -> Result<Option<UserPublic>, AppError> {
        with_pool!(self, pool => {
            let user = sqlx::query_as::<_, UserPublic>(
                "SELECT id, email, created_at
                 FROM users
                 WHERE id = $1",
            )
            .bind(user_id)
            .fetch_optional(pool)
            .await?;
            Ok(user)
        })
    }

    pub async fn get_most_recent_active_user(&self) -> Result<Option<UserPublic>, AppError> {
        with_pool!(self, pool => {
            let from_cart = sqlx::query_as::<_, UserPublic>(
                "SELECT u.id, u.email, u.created_at
                 FROM smart_cart_orders o
                 INNER JOIN users u ON u.id = o.user_id
                 ORDER BY o.updated_at DESC
                 LIMIT 1",
            )
            .fetch_optional(pool)
            .await?;
            if from_cart.is_some() {
                return Ok(from_cart);
            }

            let from_session = sqlx::query_as::<_, UserPublic>(
                "SELECT u.id, u.email, u.created_at
                 FROM sessions s
                 INNER JOIN users u ON u.id = s.user_id
                 ORDER BY s.created_at DESC
                 LIMIT 1",
            )
            .fetch_optional(pool)
            .await?;
            if from_session.is_some() {
                return Ok(from_session);
            }

            let from_users = sqlx::query_as::<_, UserPublic>(
                "SELECT id, email, created_at
                 FROM users
                 ORDER BY created_at DESC
                 LIMIT 1",
            )
            .fetch_optional(pool)
            .await?;
            Ok(from_users)
        })
    }

    pub async fn find_user_by_email(&self, email: &str) -> Result<Option<UserRow>, AppError> {
        with_pool!(self, pool => {
            let user = sqlx::query_as::<_, UserRow>(
                "SELECT id, email, password_hash, created_at
                 FROM users
                 WHERE email = $1",
            )
            .bind(email)
            .fetch_optional(pool)
            .await?;
            Ok(user)
        })
    }

    pub async fn create_session(
        &self,
        session_id: &str,
        user_id: &str,
        token_hash: &str,
        expires_at: DateTime<Utc>,
        created_at: DateTime<Utc>,
    ) -> Result<(), AppError> {
        with_pool!(self, pool => {
            sqlx::query(
                "INSERT INTO sessions (id, user_id, token_hash, expires_at, created_at)
                 VALUES ($1, $2, $3, $4, $5)",
            )
            .bind(session_id)
            .bind(user_id)
            .bind(token_hash)
            .bind(expires_at)
            .bind(created_at)
            .execute(pool)
            .await?;
            Ok(())
        })
    }

    pub async fn get_user_by_session_hash(
        &self,
        token_hash: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<UserPublic>, AppError> {
        with_pool!(self, pool => {
            let user = sqlx::query_as::<_, UserPublic>(
                "SELECT u.id, u.email, u.created_at
                 FROM sessions s
                 INNER JOIN users u ON u.id = s.user_id
                 WHERE s.token_hash = $1 AND s.expires_at > $2",
            )
            .bind(token_hash)
            .bind(now)
            .fetch_optional(pool)
            .await?;
            Ok(user)
        })
    }

    pub async fn delete_session_by_hash(&self, token_hash: &str) -> Result<(), AppError> {
        with_pool!(self, pool => {
            sqlx::query("DELETE FROM sessions WHERE token_hash = $1")
                .bind(token_hash)
                .execute(pool)
                .await?;
            Ok(())
        })
    }

    /// Strictly fetches only the profile owned by `user_id`.
    pub async fn get_profile_for_user(&self, user_id: &str) -> Result<Option<Profile>, AppError> {
        with_pool!(self, pool => {
            let profile = sqlx::query_as::<_, Profile>(
                "SELECT user_id, name, email, city, monthly_income, weekly_grocery_cap, zepto_device_id, updated_at
                 FROM profiles
                 WHERE user_id = $1",
            )
            .bind(user_id)
            .fetch_optional(pool)
            .await?;
            Ok(profile)
        })
    }

    /// Strictly updates only the profile and user record owned by `user_id`.
    pub async fn update_profile_for_user(&self, profile: &Profile) -> Result<Profile, AppError> {
        with_pool!(self, pool => {
            let mut tx = pool.begin().await?;

            let user_result = sqlx::query("UPDATE users SET email = $1 WHERE id = $2")
                .bind(&profile.email)
                .bind(&profile.user_id)
                .execute(&mut *tx)
                .await
                .map_err(|e| map_conflict(e, "An account with this email already exists"))?;

            if user_result.rows_affected() == 0 {
                return Err(AppError::NotFound);
            }

            let updated = sqlx::query_as::<_, Profile>(
                "UPDATE profiles
                 SET name = $1,
                     email = $2,
                     city = $3,
                     monthly_income = $4,
                     weekly_grocery_cap = $5,
                     zepto_device_id = $6,
                     updated_at = $7
                 WHERE user_id = $8
                 RETURNING user_id, name, email, city, monthly_income, weekly_grocery_cap, zepto_device_id, updated_at",
            )
            .bind(&profile.name)
            .bind(&profile.email)
            .bind(&profile.city)
            .bind(profile.monthly_income)
            .bind(profile.weekly_grocery_cap)
            .bind(&profile.zepto_device_id)
            .bind(profile.updated_at)
            .bind(&profile.user_id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(AppError::NotFound)?;

            tx.commit().await?;
            Ok(updated)
        })
    }

    pub async fn insert_expense(&self, tx_row: &Transaction) -> Result<(), AppError> {
        with_pool!(self, pool => {
            sqlx::query(
                "INSERT INTO transactions (
                     id, user_id, occurred_at, merchant, description, category,
                     amount, currency, source, external_ref, dedup_hash, excluded_from_spend, created_at
                 )
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)",
            )
            .bind(&tx_row.id)
            .bind(&tx_row.user_id)
            .bind(tx_row.occurred_at)
            .bind(&tx_row.merchant)
            .bind(&tx_row.description)
            .bind(&tx_row.category)
            .bind(tx_row.amount)
            .bind(&tx_row.currency)
            .bind(&tx_row.source)
            .bind(&tx_row.external_ref)
            .bind(&tx_row.dedup_hash)
            .bind(tx_row.excluded_from_spend)
            .bind(tx_row.created_at)
            .execute(pool)
            .await?;
            Ok(())
        })
    }

    pub async fn list_expenses_for_user(
        &self,
        user_id: &str,
        category: Option<&str>,
        search: Option<&str>,
        from: Option<DateTime<Utc>>,
        to: Option<DateTime<Utc>>,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<Transaction>, AppError> {
        let search_pattern = search
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| format!("%{}%", s.to_ascii_lowercase()));
        with_pool!(self, pool => {
            let rows = sqlx::query_as::<_, Transaction>(
                "SELECT id, user_id, occurred_at, merchant, description, category,
                        amount, currency, source, external_ref, dedup_hash, excluded_from_spend, created_at
                 FROM transactions
                 WHERE user_id = $1
                   AND (
                       $2 IS NULL
                       OR category = $2
                       OR ($2 = 'bills' AND category = 'utilities')
                       OR ($2 = 'utilities' AND category = 'bills')
                   )
                   AND (
                       $3 IS NULL
                       OR LOWER(merchant) LIKE $3
                       OR LOWER(description) LIKE $3
                       OR LOWER(category) LIKE $3
                       OR LOWER(COALESCE(external_ref, '')) LIKE $3
                   )
                   AND ($4 IS NULL OR occurred_at >= $4)
                   AND ($5 IS NULL OR occurred_at <= $5)
                 ORDER BY occurred_at DESC, created_at DESC
                 LIMIT $6 OFFSET $7",
            )
            .bind(user_id)
            .bind(category)
            .bind(search_pattern)
            .bind(from)
            .bind(to)
            .bind(limit)
            .bind(offset)
            .fetch_all(pool)
            .await?;
            Ok(rows)
        })
    }

    pub async fn list_included_expenses_for_user(
        &self,
        user_id: &str,
        limit: i64,
    ) -> Result<Vec<Transaction>, AppError> {
        with_pool!(self, pool => {
            let rows = sqlx::query_as::<_, Transaction>(
                "SELECT id, user_id, occurred_at, merchant, description, category,
                        amount, currency, source, external_ref, dedup_hash, excluded_from_spend, created_at
                 FROM transactions
                 WHERE user_id = $1 AND excluded_from_spend = $2
                 ORDER BY occurred_at DESC, created_at DESC
                 LIMIT $3",
            )
            .bind(user_id)
            .bind(false)
            .bind(limit)
            .fetch_all(pool)
            .await?;
            Ok(rows)
        })
    }

    pub async fn set_expense_excluded_for_user(
        &self,
        user_id: &str,
        expense_id: &str,
        excluded: bool,
    ) -> Result<Option<Transaction>, AppError> {
        with_pool!(self, pool => {
            let updated = sqlx::query_as::<_, Transaction>(
                "UPDATE transactions
                 SET excluded_from_spend = $1
                 WHERE id = $2 AND user_id = $3
                 RETURNING id, user_id, occurred_at, merchant, description, category,
                           amount, currency, source, external_ref, dedup_hash, excluded_from_spend, created_at",
            )
            .bind(excluded)
            .bind(expense_id)
            .bind(user_id)
            .fetch_optional(pool)
            .await?;
            Ok(updated)
        })
    }

    pub async fn clean_duplicate_test_expenses_for_user(
        &self,
        user_id: &str,
    ) -> Result<usize, AppError> {
        with_pool!(self, pool => {
            let rows = sqlx::query_as::<_, Transaction>(
                "SELECT id, user_id, occurred_at, merchant, description, category,
                        amount, currency, source, external_ref, dedup_hash, excluded_from_spend, created_at
                 FROM transactions
                 WHERE user_id = $1
                 ORDER BY created_at ASC, occurred_at ASC",
            )
            .bind(user_id)
            .fetch_all(pool)
            .await?;

            let mut seen = std::collections::HashSet::<(String, i64, String)>::new();
            let mut to_delete = Vec::new();
            for row in rows {
                let norm_m = row.merchant.trim().to_ascii_lowercase();
                let norm_d = row.description.trim().to_ascii_lowercase();
                let is_synthetic_test = norm_m == "test"
                    || norm_m == "test merchant"
                    || norm_m == "dummy"
                    || norm_m.starts_with("test_")
                    || norm_d.contains("test row")
                    || norm_d.contains("dummy row");
                let day = row.occurred_at.format("%Y-%m-%d").to_string();
                let paise = (row.amount * 100.0).round() as i64;
                let key = (day, paise, norm_m);
                if is_synthetic_test || !seen.insert(key) {
                    to_delete.push(row.id);
                }
            }

            if to_delete.is_empty() {
                return Ok(0);
            }

            let mut db_tx = pool.begin().await?;
            let mut deleted = 0usize;
            for id in to_delete {
                let res = sqlx::query("DELETE FROM transactions WHERE id = $1 AND user_id = $2")
                    .bind(&id)
                    .bind(user_id)
                    .execute(&mut *db_tx)
                    .await?;
                deleted += res.rows_affected() as usize;
            }
            db_tx.commit().await?;
            Ok(deleted)
        })
    }

    pub async fn delete_expense_for_user(
        &self,
        user_id: &str,
        expense_id: &str,
    ) -> Result<bool, AppError> {
        with_pool!(self, pool => {
            let res = sqlx::query("DELETE FROM transactions WHERE id = $1 AND user_id = $2")
                .bind(expense_id)
                .bind(user_id)
                .execute(pool)
                .await?;
            Ok(res.rows_affected() > 0)
        })
    }

    /// Inserts CSV-imported transactions atomically, skipping per-user duplicates via `dedup_hash`.
    pub async fn import_expenses_dedup(
        &self,
        rows: &[Transaction],
    ) -> Result<(Vec<Transaction>, usize), AppError> {
        with_pool!(self, pool => {
            let mut db_tx = pool.begin().await?;
            let mut inserted = Vec::with_capacity(rows.len());
            let mut duplicate_count = 0usize;

            for item in rows {
                let res = sqlx::query(
                    "INSERT INTO transactions (
                         id, user_id, occurred_at, merchant, description, category,
                         amount, currency, source, external_ref, dedup_hash, excluded_from_spend, created_at
                     )
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)
                     ON CONFLICT (user_id, dedup_hash) WHERE dedup_hash IS NOT NULL DO NOTHING",
                )
                .bind(&item.id)
                .bind(&item.user_id)
                .bind(item.occurred_at)
                .bind(&item.merchant)
                .bind(&item.description)
                .bind(&item.category)
                .bind(item.amount)
                .bind(&item.currency)
                .bind(&item.source)
                .bind(&item.external_ref)
                .bind(&item.dedup_hash)
                .bind(item.excluded_from_spend)
                .bind(item.created_at)
                .execute(&mut *db_tx)
                .await?;

                if res.rows_affected() == 1 {
                    inserted.push(item.clone());
                } else {
                    duplicate_count += 1;
                }
            }

            db_tx.commit().await?;
            Ok((inserted, duplicate_count))
        })
    }

    pub async fn get_budget_allocations_for_user(
        &self,
        user_id: &str,
    ) -> Result<Vec<BudgetAllocationRow>, AppError> {
        with_pool!(self, pool => {
            let rows = sqlx::query_as::<_, BudgetAllocationRow>(
                "SELECT id, user_id, category, monthly_limit, weekly_limit, updated_at
                 FROM budget_allocations
                 WHERE user_id = $1
                 ORDER BY category ASC",
            )
            .bind(user_id)
            .fetch_all(pool)
            .await?;
            Ok(rows)
        })
    }

    pub async fn get_monthly_spend_by_category(
        &self,
        user_id: &str,
        month_start: DateTime<Utc>,
        month_end: DateTime<Utc>,
    ) -> Result<Vec<CategorySpendRow>, AppError> {
        with_pool!(self, pool => {
            let rows = sqlx::query_as::<_, CategorySpendRow>(
                "SELECT category, COALESCE(SUM(amount), 0.0) AS total_spent
                 FROM transactions
                 WHERE user_id = $1 AND occurred_at >= $2 AND occurred_at < $3 AND excluded_from_spend = $4
                 GROUP BY category",
            )
            .bind(user_id)
            .bind(month_start)
            .bind(month_end)
            .bind(false)
            .fetch_all(pool)
            .await?;
            Ok(rows)
        })
    }

    pub async fn replace_budget_allocations_for_user(
        &self,
        user_id: &str,
        allocations: &[BudgetAllocationRow],
    ) -> Result<(), AppError> {
        with_pool!(self, pool => {
            let mut db_tx = pool.begin().await?;

            sqlx::query("DELETE FROM budget_allocations WHERE user_id = $1")
                .bind(user_id)
                .execute(&mut *db_tx)
                .await?;

            for item in allocations {
                sqlx::query(
                    "INSERT INTO budget_allocations (
                         id, user_id, category, monthly_limit, weekly_limit, updated_at
                     )
                     VALUES ($1, $2, $3, $4, $5, $6)",
                )
                .bind(&item.id)
                .bind(&item.user_id)
                .bind(&item.category)
                .bind(item.monthly_limit)
                .bind(item.weekly_limit)
                .bind(item.updated_at)
                .execute(&mut *db_tx)
                .await?;
            }

            db_tx.commit().await?;
            Ok(())
        })
    }

    pub async fn list_sku_cadence_profiles_for_user(
        &self,
        user_id: &str,
    ) -> Result<Vec<SkuCadenceProfile>, AppError> {
        with_pool!(self, pool => {
            let rows = sqlx::query_as::<_, SkuCadenceProfile>(
                "SELECT id, user_id, sku_key, item_name, brand, category, unit,
                        preferred_qty, cadence_days, last_purchased_at, next_due_at,
                        estimated_unit_price, zepto_sku_id, confidence, active,
                        created_at, updated_at
                 FROM sku_cadence_profiles
                 WHERE user_id = $1
                 ORDER BY sku_key ASC",
            )
            .bind(user_id)
            .fetch_all(pool)
            .await?;
            Ok(rows)
        })
    }

    pub async fn insert_sku_cadence_profiles_if_missing(
        &self,
        profiles: &[SkuCadenceProfile],
    ) -> Result<(), AppError> {
        with_pool!(self, pool => {
            let mut db_tx = pool.begin().await?;
            for p in profiles {
                sqlx::query(
                    "INSERT INTO sku_cadence_profiles (
                         id, user_id, sku_key, item_name, brand, category, unit,
                         preferred_qty, cadence_days, last_purchased_at, next_due_at,
                         estimated_unit_price, zepto_sku_id, confidence, active,
                         created_at, updated_at
                     )
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17)
                     ON CONFLICT (user_id, sku_key) DO NOTHING",
                )
                .bind(&p.id)
                .bind(&p.user_id)
                .bind(&p.sku_key)
                .bind(&p.item_name)
                .bind(&p.brand)
                .bind(&p.category)
                .bind(&p.unit)
                .bind(p.preferred_qty)
                .bind(p.cadence_days)
                .bind(p.last_purchased_at)
                .bind(p.next_due_at)
                .bind(p.estimated_unit_price)
                .bind(&p.zepto_sku_id)
                .bind(p.confidence)
                .bind(p.active)
                .bind(p.created_at)
                .bind(p.updated_at)
                .execute(&mut *db_tx)
                .await?;
            }
            db_tx.commit().await?;
            Ok(())
        })
    }

    pub async fn upsert_sku_cadence_profiles(
        &self,
        profiles: &[SkuCadenceProfile],
    ) -> Result<(), AppError> {
        with_pool!(self, pool => {
            let mut db_tx = pool.begin().await?;
            for p in profiles {
                sqlx::query(
                    "INSERT INTO sku_cadence_profiles (
                         id, user_id, sku_key, item_name, brand, category, unit,
                         preferred_qty, cadence_days, last_purchased_at, next_due_at,
                         estimated_unit_price, zepto_sku_id, confidence, active,
                         created_at, updated_at
                     )
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17)
                     ON CONFLICT (user_id, sku_key) DO UPDATE SET
                         item_name = EXCLUDED.item_name,
                         brand = EXCLUDED.brand,
                         category = EXCLUDED.category,
                         unit = EXCLUDED.unit,
                         preferred_qty = EXCLUDED.preferred_qty,
                         cadence_days = EXCLUDED.cadence_days,
                         estimated_unit_price = EXCLUDED.estimated_unit_price,
                         active = EXCLUDED.active,
                         updated_at = EXCLUDED.updated_at",
                )
                .bind(&p.id)
                .bind(&p.user_id)
                .bind(&p.sku_key)
                .bind(&p.item_name)
                .bind(&p.brand)
                .bind(&p.category)
                .bind(&p.unit)
                .bind(p.preferred_qty)
                .bind(p.cadence_days)
                .bind(p.last_purchased_at)
                .bind(p.next_due_at)
                .bind(p.estimated_unit_price)
                .bind(&p.zepto_sku_id)
                .bind(p.confidence)
                .bind(p.active)
                .bind(p.created_at)
                .bind(p.updated_at)
                .execute(&mut *db_tx)
                .await?;
            }
            db_tx.commit().await?;
            Ok(())
        })
    }

    pub async fn get_grocery_weekly_cap_override(
        &self,
        user_id: &str,
    ) -> Result<Option<f64>, AppError> {
        with_pool!(self, pool => {
            let row: Option<Option<f64>> = sqlx::query_scalar(
                "SELECT weekly_limit
                 FROM budget_allocations
                 WHERE user_id = $1 AND category = 'groceries'",
            )
            .bind(user_id)
            .fetch_optional(pool)
            .await?;
            Ok(row.flatten())
        })
    }

    pub async fn get_weekly_grocery_spend(
        &self,
        user_id: &str,
        week_start: DateTime<Utc>,
        week_end: DateTime<Utc>,
    ) -> Result<f64, AppError> {
        with_pool!(self, pool => {
            let total: Option<f64> = sqlx::query_scalar(
                "SELECT SUM(amount)
                 FROM transactions
                 WHERE user_id = $1
                   AND category = 'groceries'
                   AND occurred_at >= $2
                   AND occurred_at < $3
                   AND excluded_from_spend = $4",
            )
            .bind(user_id)
            .bind(week_start)
            .bind(week_end)
            .bind(false)
            .fetch_one(pool)
            .await?;
            Ok(total.unwrap_or(0.0))
        })
    }

    pub async fn get_weekly_grocery_spend_breakdown(
        &self,
        user_id: &str,
        week_start: DateTime<Utc>,
        week_end: DateTime<Utc>,
    ) -> Result<(f64, f64), AppError> {
        with_pool!(self, pool => {
            let zepto_total: Option<f64> = sqlx::query_scalar(
                "SELECT SUM(amount)
                 FROM transactions
                 WHERE user_id = $1
                   AND category = 'groceries'
                   AND occurred_at >= $2
                   AND occurred_at < $3
                   AND excluded_from_spend = $4
                   AND (source IN ('smart_cart', 'zepto_sync', 'zepto_order_status') OR LOWER(merchant) LIKE '%zepto%')",
            )
            .bind(user_id)
            .bind(week_start)
            .bind(week_end)
            .bind(false)
            .fetch_one(pool)
            .await?;

            let csv_other_total: Option<f64> = sqlx::query_scalar(
                "SELECT SUM(amount)
                 FROM transactions
                 WHERE user_id = $1
                   AND category = 'groceries'
                   AND occurred_at >= $2
                   AND occurred_at < $3
                   AND excluded_from_spend = $4
                   AND NOT (source IN ('smart_cart', 'zepto_sync', 'zepto_order_status') OR LOWER(merchant) LIKE '%zepto%')",
            )
            .bind(user_id)
            .bind(week_start)
            .bind(week_end)
            .bind(false)
            .fetch_one(pool)
            .await?;

            Ok((zepto_total.unwrap_or(0.0), csv_other_total.unwrap_or(0.0)))
        })
    }

    pub async fn create_smart_cart_order(
        &self,
        order: &SmartCartOrder,
        items: &[SmartCartItem],
        cancel_existing_drafts: bool,
    ) -> Result<(), AppError> {
        with_pool!(self, pool => {
            let mut db_tx = pool.begin().await?;

            if cancel_existing_drafts {
                sqlx::query(
                    "UPDATE smart_cart_orders
                     SET status = 'cancelled', updated_at = $1
                     WHERE user_id = $2 AND status = 'draft'",
                )
                .bind(order.updated_at)
                .bind(&order.user_id)
                .execute(&mut *db_tx)
                .await?;
            }

            sqlx::query(
                "INSERT INTO smart_cart_orders (
                     id, user_id, status, source, currency, subtotal,
                     weekly_grocery_cap, spent_this_week, projected_week_spend,
                     budget_warning, warning_message, transaction_id,
                     approved_at, created_at, updated_at
                 )
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15)",
            )
            .bind(&order.id)
            .bind(&order.user_id)
            .bind(&order.status)
            .bind(&order.source)
            .bind(&order.currency)
            .bind(order.subtotal)
            .bind(order.weekly_grocery_cap)
            .bind(order.spent_this_week)
            .bind(order.projected_week_spend)
            .bind(order.budget_warning)
            .bind(&order.warning_message)
            .bind(&order.transaction_id)
            .bind(order.approved_at)
            .bind(order.created_at)
            .bind(order.updated_at)
            .execute(&mut *db_tx)
            .await?;

            for item in items {
                sqlx::query(
                    "INSERT INTO smart_cart_items (
                         id, cart_id, user_id, sku_profile_id, sku_key, zepto_sku_id,
                         item_name, brand, category, unit, quantity, unit_price, line_total,
                         is_removed, source, reason, created_at, updated_at
                     )
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18)",
                )
                .bind(&item.id)
                .bind(&item.cart_id)
                .bind(&item.user_id)
                .bind(&item.sku_profile_id)
                .bind(&item.sku_key)
                .bind(&item.zepto_sku_id)
                .bind(&item.item_name)
                .bind(&item.brand)
                .bind(&item.category)
                .bind(&item.unit)
                .bind(item.quantity)
                .bind(item.unit_price)
                .bind(item.line_total)
                .bind(item.is_removed)
                .bind(&item.source)
                .bind(&item.reason)
                .bind(item.created_at)
                .bind(item.updated_at)
                .execute(&mut *db_tx)
                .await?;
            }

            db_tx.commit().await?;
            Ok(())
        })
    }

    pub async fn get_smart_cart_by_id(
        &self,
        order_id: &str,
    ) -> Result<Option<SmartCartOrder>, AppError> {
        with_pool!(self, pool => {
            let order = sqlx::query_as::<_, SmartCartOrder>(
                "SELECT id, user_id, status, source, currency, subtotal,
                        weekly_grocery_cap, spent_this_week, projected_week_spend,
                        budget_warning, warning_message, transaction_id,
                        approved_at, created_at, updated_at
                 FROM smart_cart_orders
                 WHERE id = $1",
            )
            .bind(order_id)
            .fetch_optional(pool)
            .await?;
            Ok(order)
        })
    }

    pub async fn mark_smart_cart_synced_mcp(
        &self,
        user_id: &str,
        order_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<SmartCartOrder>, AppError> {
        with_pool!(self, pool => {
            sqlx::query(
                "UPDATE smart_cart_orders
                 SET status = 'synced_via_mcp',
                     approved_at = COALESCE(approved_at, $1),
                     updated_at = $1
                 WHERE id = $2 AND user_id = $3",
            )
            .bind(now)
            .bind(order_id)
            .bind(user_id)
            .execute(pool)
            .await?;

            let updated = sqlx::query_as::<_, SmartCartOrder>(
                "SELECT id, user_id, status, source, currency, subtotal,
                        weekly_grocery_cap, spent_this_week, projected_week_spend,
                        budget_warning, warning_message, transaction_id,
                        approved_at, created_at, updated_at
                 FROM smart_cart_orders
                 WHERE id = $1 AND user_id = $2",
            )
            .bind(order_id)
            .bind(user_id)
            .fetch_optional(pool)
            .await?;
            Ok(updated)
        })
    }

    pub async fn get_smart_cart_for_user(
        &self,
        user_id: &str,
        cart_id: Option<&str>,
    ) -> Result<Option<SmartCartOrder>, AppError> {
        with_pool!(self, pool => {
            if let Some(cid) = cart_id {
                let order = sqlx::query_as::<_, SmartCartOrder>(
                    "SELECT id, user_id, status, source, currency, subtotal,
                            weekly_grocery_cap, spent_this_week, projected_week_spend,
                            budget_warning, warning_message, transaction_id,
                            approved_at, created_at, updated_at
                     FROM smart_cart_orders
                     WHERE id = $1 AND user_id = $2",
                )
                .bind(cid)
                .bind(user_id)
                .fetch_optional(pool)
                .await?;
                return Ok(order);
            }

            let draft = sqlx::query_as::<_, SmartCartOrder>(
                "SELECT id, user_id, status, source, currency, subtotal,
                        weekly_grocery_cap, spent_this_week, projected_week_spend,
                        budget_warning, warning_message, transaction_id,
                        approved_at, created_at, updated_at
                 FROM smart_cart_orders
                 WHERE user_id = $1 AND status = 'draft'
                 ORDER BY created_at DESC
                 LIMIT 1",
            )
            .bind(user_id)
            .fetch_optional(pool)
            .await?;

            if draft.is_some() {
                return Ok(draft);
            }

            let latest = sqlx::query_as::<_, SmartCartOrder>(
                "SELECT id, user_id, status, source, currency, subtotal,
                        weekly_grocery_cap, spent_this_week, projected_week_spend,
                        budget_warning, warning_message, transaction_id,
                        approved_at, created_at, updated_at
                 FROM smart_cart_orders
                 WHERE user_id = $1
                 ORDER BY created_at DESC
                 LIMIT 1",
            )
            .bind(user_id)
            .fetch_optional(pool)
            .await?;

            Ok(latest)
        })
    }

    pub async fn list_smart_cart_items(
        &self,
        user_id: &str,
        cart_id: &str,
        include_removed: bool,
    ) -> Result<Vec<SmartCartItem>, AppError> {
        with_pool!(self, pool => {
            let rows = if include_removed {
                sqlx::query_as::<_, SmartCartItem>(
                    "SELECT id, cart_id, user_id, sku_profile_id, sku_key, zepto_sku_id,
                            item_name, brand, category, unit, quantity, unit_price, line_total,
                            is_removed, source, reason, created_at, updated_at
                     FROM smart_cart_items
                     WHERE user_id = $1 AND cart_id = $2
                     ORDER BY created_at ASC, sku_key ASC",
                )
                .bind(user_id)
                .bind(cart_id)
                .fetch_all(pool)
                .await?
            } else {
                sqlx::query_as::<_, SmartCartItem>(
                    "SELECT id, cart_id, user_id, sku_profile_id, sku_key, zepto_sku_id,
                            item_name, brand, category, unit, quantity, unit_price, line_total,
                            is_removed, source, reason, created_at, updated_at
                     FROM smart_cart_items
                     WHERE user_id = $1 AND cart_id = $2 AND is_removed = $3
                     ORDER BY created_at ASC, sku_key ASC",
                )
                .bind(user_id)
                .bind(cart_id)
                .bind(false)
                .fetch_all(pool)
                .await?
            };
            Ok(rows)
        })
    }

    pub async fn list_cart_modification_logs(
        &self,
        user_id: &str,
        cart_id: &str,
        limit: i64,
    ) -> Result<Vec<CartModificationLog>, AppError> {
        with_pool!(self, pool => {
            let rows = sqlx::query_as::<_, CartModificationLog>(
                "SELECT id, user_id, cart_id, cart_item_id, sku_profile_id, action,
                        old_qty, new_qty, old_brand, new_brand, old_item_name, new_item_name,
                        old_unit_price, new_unit_price, note, created_at
                 FROM cart_modification_logs
                 WHERE user_id = $1 AND cart_id = $2
                 ORDER BY created_at DESC
                 LIMIT $3",
            )
            .bind(user_id)
            .bind(cart_id)
            .bind(limit)
            .fetch_all(pool)
            .await?;
            Ok(rows)
        })
    }

    pub async fn get_smart_cart_item_for_user(
        &self,
        user_id: &str,
        item_id: &str,
    ) -> Result<Option<SmartCartItem>, AppError> {
        with_pool!(self, pool => {
            let item = sqlx::query_as::<_, SmartCartItem>(
                "SELECT id, cart_id, user_id, sku_profile_id, sku_key, zepto_sku_id,
                        item_name, brand, category, unit, quantity, unit_price, line_total,
                        is_removed, source, reason, created_at, updated_at
                 FROM smart_cart_items
                 WHERE id = $1 AND user_id = $2",
            )
            .bind(item_id)
            .bind(user_id)
            .fetch_optional(pool)
            .await?;
            Ok(item)
        })
    }

    pub async fn get_sku_cadence_profile_by_id(
        &self,
        user_id: &str,
        profile_id: &str,
    ) -> Result<Option<SkuCadenceProfile>, AppError> {
        with_pool!(self, pool => {
            let profile = sqlx::query_as::<_, SkuCadenceProfile>(
                "SELECT id, user_id, sku_key, item_name, brand, category, unit,
                        preferred_qty, cadence_days, last_purchased_at, next_due_at,
                        estimated_unit_price, zepto_sku_id, confidence, active,
                        created_at, updated_at
                 FROM sku_cadence_profiles
                 WHERE id = $1 AND user_id = $2",
            )
            .bind(profile_id)
            .bind(user_id)
            .fetch_optional(pool)
            .await?;
            Ok(profile)
        })
    }

    pub async fn apply_smart_cart_item_patch(
        &self,
        item: &SmartCartItem,
        logs: &[CartModificationLog],
        updated_profile: Option<&SkuCadenceProfile>,
        updated_order: &SmartCartOrder,
    ) -> Result<(), AppError> {
        with_pool!(self, pool => {
            let mut db_tx = pool.begin().await?;

            let item_res = sqlx::query(
                "UPDATE smart_cart_items
                 SET zepto_sku_id = $1,
                     item_name = $2,
                     brand = $3,
                     unit = $4,
                     quantity = $5,
                     unit_price = $6,
                     line_total = $7,
                     is_removed = $8,
                     updated_at = $9
                 WHERE id = $10 AND user_id = $11",
            )
            .bind(&item.zepto_sku_id)
            .bind(&item.item_name)
            .bind(&item.brand)
            .bind(&item.unit)
            .bind(item.quantity)
            .bind(item.unit_price)
            .bind(item.line_total)
            .bind(item.is_removed)
            .bind(item.updated_at)
            .bind(&item.id)
            .bind(&item.user_id)
            .execute(&mut *db_tx)
            .await?;

            if item_res.rows_affected() == 0 {
                return Err(AppError::NotFound);
            }

            for log in logs {
                sqlx::query(
                    "INSERT INTO cart_modification_logs (
                         id, user_id, cart_id, cart_item_id, sku_profile_id, action,
                         old_qty, new_qty, old_brand, new_brand, old_item_name, new_item_name,
                         old_unit_price, new_unit_price, note, created_at
                     )
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16)",
                )
                .bind(&log.id)
                .bind(&log.user_id)
                .bind(&log.cart_id)
                .bind(&log.cart_item_id)
                .bind(&log.sku_profile_id)
                .bind(&log.action)
                .bind(log.old_qty)
                .bind(log.new_qty)
                .bind(&log.old_brand)
                .bind(&log.new_brand)
                .bind(&log.old_item_name)
                .bind(&log.new_item_name)
                .bind(log.old_unit_price)
                .bind(log.new_unit_price)
                .bind(&log.note)
                .bind(log.created_at)
                .execute(&mut *db_tx)
                .await?;
            }

            if let Some(p) = updated_profile {
                sqlx::query(
                    "UPDATE sku_cadence_profiles
                     SET item_name = $1,
                         brand = $2,
                         unit = $3,
                         preferred_qty = $4,
                         cadence_days = $5,
                         next_due_at = $6,
                         estimated_unit_price = $7,
                         zepto_sku_id = $8,
                         confidence = $9,
                         active = $10,
                         updated_at = $11
                     WHERE id = $12 AND user_id = $13",
                )
                .bind(&p.item_name)
                .bind(&p.brand)
                .bind(&p.unit)
                .bind(p.preferred_qty)
                .bind(p.cadence_days)
                .bind(p.next_due_at)
                .bind(p.estimated_unit_price)
                .bind(&p.zepto_sku_id)
                .bind(p.confidence)
                .bind(p.active)
                .bind(p.updated_at)
                .bind(&p.id)
                .bind(&p.user_id)
                .execute(&mut *db_tx)
                .await?;
            }

            sqlx::query(
                "UPDATE smart_cart_orders
                 SET subtotal = $1,
                     weekly_grocery_cap = $2,
                     spent_this_week = $3,
                     projected_week_spend = $4,
                     budget_warning = $5,
                     warning_message = $6,
                     updated_at = $7
                 WHERE id = $8 AND user_id = $9",
            )
            .bind(updated_order.subtotal)
            .bind(updated_order.weekly_grocery_cap)
            .bind(updated_order.spent_this_week)
            .bind(updated_order.projected_week_spend)
            .bind(updated_order.budget_warning)
            .bind(&updated_order.warning_message)
            .bind(updated_order.updated_at)
            .bind(&updated_order.id)
            .bind(&updated_order.user_id)
            .execute(&mut *db_tx)
            .await?;

            db_tx.commit().await?;
            Ok(())
        })
    }

    pub async fn approve_smart_cart_order(
        &self,
        order: &SmartCartOrder,
        tx_row: &Transaction,
        profile_updates: &[SkuCadenceProfile],
    ) -> Result<(), AppError> {
        with_pool!(self, pool => {
            let mut db_tx = pool.begin().await?;

            sqlx::query(
                "INSERT INTO transactions (
                     id, user_id, occurred_at, merchant, description, category,
                     amount, currency, source, external_ref, dedup_hash, created_at
                 )
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
            )
            .bind(&tx_row.id)
            .bind(&tx_row.user_id)
            .bind(tx_row.occurred_at)
            .bind(&tx_row.merchant)
            .bind(&tx_row.description)
            .bind(&tx_row.category)
            .bind(tx_row.amount)
            .bind(&tx_row.currency)
            .bind(&tx_row.source)
            .bind(&tx_row.external_ref)
            .bind(&tx_row.dedup_hash)
            .bind(tx_row.created_at)
            .execute(&mut *db_tx)
            .await?;

            let res = sqlx::query(
                "UPDATE smart_cart_orders
                 SET status = 'approved',
                     subtotal = $1,
                     weekly_grocery_cap = $2,
                     spent_this_week = $3,
                     projected_week_spend = $4,
                     budget_warning = $5,
                     warning_message = $6,
                     transaction_id = $7,
                     approved_at = $8,
                     updated_at = $9
                 WHERE id = $10 AND user_id = $11 AND status = 'draft'",
            )
            .bind(order.subtotal)
            .bind(order.weekly_grocery_cap)
            .bind(order.spent_this_week)
            .bind(order.projected_week_spend)
            .bind(order.budget_warning)
            .bind(&order.warning_message)
            .bind(&order.transaction_id)
            .bind(order.approved_at)
            .bind(order.updated_at)
            .bind(&order.id)
            .bind(&order.user_id)
            .execute(&mut *db_tx)
            .await?;

            if res.rows_affected() == 0 {
                return Err(AppError::Conflict(
                    "Smart cart is no longer in draft status".to_string(),
                ));
            }

            for p in profile_updates {
                sqlx::query(
                    "UPDATE sku_cadence_profiles
                     SET item_name = $1,
                         brand = $2,
                         unit = $3,
                         preferred_qty = $4,
                         last_purchased_at = $5,
                         next_due_at = $6,
                         estimated_unit_price = $7,
                         zepto_sku_id = $8,
                         confidence = $9,
                         updated_at = $10
                     WHERE id = $11 AND user_id = $12",
                )
                .bind(&p.item_name)
                .bind(&p.brand)
                .bind(&p.unit)
                .bind(p.preferred_qty)
                .bind(p.last_purchased_at)
                .bind(p.next_due_at)
                .bind(p.estimated_unit_price)
                .bind(&p.zepto_sku_id)
                .bind(p.confidence)
                .bind(p.updated_at)
                .bind(&p.id)
                .bind(&p.user_id)
                .execute(&mut *db_tx)
                .await?;
            }

            db_tx.commit().await?;
            Ok(())
        })
    }

    pub async fn update_sku_cadence_profile(
        &self,
        profile: &SkuCadenceProfile,
    ) -> Result<(), AppError> {
        with_pool!(self, pool => {
            let res = sqlx::query(
                "UPDATE sku_cadence_profiles
                 SET item_name = $1,
                     brand = $2,
                     unit = $3,
                     preferred_qty = $4,
                     cadence_days = $5,
                     next_due_at = $6,
                     estimated_unit_price = $7,
                     zepto_sku_id = $8,
                     confidence = $9,
                     active = $10,
                     updated_at = $11
                 WHERE id = $12 AND user_id = $13",
            )
            .bind(&profile.item_name)
            .bind(&profile.brand)
            .bind(&profile.unit)
            .bind(profile.preferred_qty)
            .bind(profile.cadence_days)
            .bind(profile.next_due_at)
            .bind(profile.estimated_unit_price)
            .bind(&profile.zepto_sku_id)
            .bind(profile.confidence)
            .bind(profile.active)
            .bind(profile.updated_at)
            .bind(&profile.id)
            .bind(&profile.user_id)
            .execute(pool)
            .await?;

            if res.rows_affected() == 0 {
                return Err(AppError::NotFound);
            }
            Ok(())
        })
    }

    pub async fn delete_sku_cadence_profile(
        &self,
        user_id: &str,
        profile_id: &str,
    ) -> Result<bool, AppError> {
        with_pool!(self, pool => {
            let res = sqlx::query(
                "DELETE FROM sku_cadence_profiles WHERE id = $1 AND user_id = $2",
            )
            .bind(profile_id)
            .bind(user_id)
            .execute(pool)
            .await?;
            Ok(res.rows_affected() > 0)
        })
    }

    pub async fn confirm_smart_cart_order(
        &self,
        order: &SmartCartOrder,
        tx_row: &Transaction,
        profile_updates: &[SkuCadenceProfile],
    ) -> Result<(), AppError> {
        with_pool!(self, pool => {
            let mut db_tx = pool.begin().await?;

            let upd = sqlx::query(
                "UPDATE transactions
                 SET occurred_at = $1,
                     merchant = $2,
                     description = $3,
                     category = $4,
                     amount = $5,
                     currency = $6,
                     source = $7
                 WHERE id = $8 AND user_id = $9",
            )
            .bind(tx_row.occurred_at)
            .bind(&tx_row.merchant)
            .bind(&tx_row.description)
            .bind(&tx_row.category)
            .bind(tx_row.amount)
            .bind(&tx_row.currency)
            .bind(&tx_row.source)
            .bind(&tx_row.id)
            .bind(&tx_row.user_id)
            .execute(&mut *db_tx)
            .await?;

            if upd.rows_affected() == 0 {
                sqlx::query(
                    "INSERT INTO transactions (
                         id, user_id, occurred_at, merchant, description, category,
                         amount, currency, source, external_ref, dedup_hash, created_at
                     )
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
                )
                .bind(&tx_row.id)
                .bind(&tx_row.user_id)
                .bind(tx_row.occurred_at)
                .bind(&tx_row.merchant)
                .bind(&tx_row.description)
                .bind(&tx_row.category)
                .bind(tx_row.amount)
                .bind(&tx_row.currency)
                .bind(&tx_row.source)
                .bind(&tx_row.external_ref)
                .bind(&tx_row.dedup_hash)
                .bind(tx_row.created_at)
                .execute(&mut *db_tx)
                .await?;
            }

            let res = sqlx::query(
                "UPDATE smart_cart_orders
                 SET status = $1,
                     subtotal = $2,
                     weekly_grocery_cap = $3,
                     spent_this_week = $4,
                     projected_week_spend = $5,
                     budget_warning = $6,
                     warning_message = $7,
                     transaction_id = $8,
                     approved_at = $9,
                     updated_at = $10
                 WHERE id = $11 AND user_id = $12 AND status IN ('draft', 'approved', 'synced', 'synced_via_mcp')",
            )
            .bind(&order.status)
            .bind(order.subtotal)
            .bind(order.weekly_grocery_cap)
            .bind(order.spent_this_week)
            .bind(order.projected_week_spend)
            .bind(order.budget_warning)
            .bind(&order.warning_message)
            .bind(&order.transaction_id)
            .bind(order.approved_at)
            .bind(order.updated_at)
            .bind(&order.id)
            .bind(&order.user_id)
            .execute(&mut *db_tx)
            .await?;

            if res.rows_affected() == 0 {
                return Err(AppError::Conflict(
                    "Smart cart cannot be confirmed in its current state".to_string(),
                ));
            }

            for p in profile_updates {
                sqlx::query(
                    "UPDATE sku_cadence_profiles
                     SET item_name = $1,
                         brand = $2,
                         unit = $3,
                         preferred_qty = $4,
                         last_purchased_at = $5,
                         next_due_at = $6,
                         estimated_unit_price = $7,
                         zepto_sku_id = $8,
                         confidence = $9,
                         updated_at = $10
                     WHERE id = $11 AND user_id = $12",
                )
                .bind(&p.item_name)
                .bind(&p.brand)
                .bind(&p.unit)
                .bind(p.preferred_qty)
                .bind(p.last_purchased_at)
                .bind(p.next_due_at)
                .bind(p.estimated_unit_price)
                .bind(&p.zepto_sku_id)
                .bind(p.confidence)
                .bind(p.updated_at)
                .bind(&p.id)
                .bind(&p.user_id)
                .execute(&mut *db_tx)
                .await?;
            }

            db_tx.commit().await?;
            Ok(())
        })
    }

    pub async fn list_recent_cart_modifications_for_user(
        &self,
        user_id: &str,
        limit: i64,
    ) -> Result<Vec<CartModificationLog>, AppError> {
        with_pool!(self, pool => {
            let rows = sqlx::query_as::<_, CartModificationLog>(
                "SELECT id, user_id, cart_id, cart_item_id, sku_profile_id, action,
                        old_qty, new_qty, old_brand, new_brand, old_item_name, new_item_name,
                        old_unit_price, new_unit_price, note, created_at
                 FROM cart_modification_logs
                 WHERE user_id = $1
                 ORDER BY created_at DESC
                 LIMIT $2",
            )
            .bind(user_id)
            .bind(limit)
            .fetch_all(pool)
            .await?;
            Ok(rows)
        })
    }

    pub async fn get_top_merchants_for_month(
        &self,
        user_id: &str,
        month_start: DateTime<Utc>,
        month_end: DateTime<Utc>,
        limit: i64,
    ) -> Result<Vec<MerchantSpendRow>, AppError> {
        with_pool!(self, pool => {
            let rows = sqlx::query_as::<_, MerchantSpendRow>(
                "SELECT merchant, category, SUM(amount) AS total_spent, COUNT(*) AS tx_count
                 FROM transactions
                 WHERE user_id = $1 AND occurred_at >= $2 AND occurred_at < $3 AND excluded_from_spend = $4
                 GROUP BY merchant, category
                 ORDER BY total_spent DESC
                 LIMIT $5",
            )
            .bind(user_id)
            .bind(month_start)
            .bind(month_end)
            .bind(false)
            .bind(limit)
            .fetch_all(pool)
            .await?;
            Ok(rows)
        })
    }

    pub async fn get_sku_cadence_profile_by_key(
        &self,
        user_id: &str,
        sku_key: &str,
    ) -> Result<Option<SkuCadenceProfile>, AppError> {
        with_pool!(self, pool => {
            let row = sqlx::query_as::<_, SkuCadenceProfile>(
                "SELECT id, user_id, sku_key, item_name, brand, category, unit,
                        preferred_qty, cadence_days, last_purchased_at, next_due_at,
                        estimated_unit_price, zepto_sku_id, confidence, active,
                        created_at, updated_at
                 FROM sku_cadence_profiles
                 WHERE user_id = $1 AND sku_key = $2",
            )
            .bind(user_id)
            .bind(sku_key)
            .fetch_optional(pool)
            .await?;
            Ok(row)
        })
    }

    pub async fn get_smart_cart_item_by_sku_key(
        &self,
        user_id: &str,
        cart_id: &str,
        sku_key: &str,
    ) -> Result<Option<SmartCartItem>, AppError> {
        with_pool!(self, pool => {
            let row = sqlx::query_as::<_, SmartCartItem>(
                "SELECT id, cart_id, user_id, sku_profile_id, sku_key, zepto_sku_id,
                        item_name, brand, category, unit, quantity, unit_price, line_total,
                        is_removed, source, reason, created_at, updated_at
                 FROM smart_cart_items
                 WHERE user_id = $1 AND cart_id = $2 AND sku_key = $3",
            )
            .bind(user_id)
            .bind(cart_id)
            .bind(sku_key)
            .fetch_optional(pool)
            .await?;
            Ok(row)
        })
    }

    pub async fn add_item_to_smart_cart(
        &self,
        profile: &SkuCadenceProfile,
        item: &SmartCartItem,
        is_existing_item: bool,
        log: &CartModificationLog,
        updated_order: &SmartCartOrder,
    ) -> Result<(), AppError> {
        with_pool!(self, pool => {
            let mut db_tx = pool.begin().await?;

            sqlx::query(
                "INSERT INTO sku_cadence_profiles (
                     id, user_id, sku_key, item_name, brand, category, unit,
                     preferred_qty, cadence_days, last_purchased_at, next_due_at,
                     estimated_unit_price, zepto_sku_id, confidence, active,
                     created_at, updated_at
                 )
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17)
                 ON CONFLICT (user_id, sku_key) DO UPDATE SET
                     item_name = EXCLUDED.item_name,
                     brand = EXCLUDED.brand,
                     category = EXCLUDED.category,
                     unit = EXCLUDED.unit,
                     preferred_qty = EXCLUDED.preferred_qty,
                     cadence_days = EXCLUDED.cadence_days,
                     next_due_at = EXCLUDED.next_due_at,
                     estimated_unit_price = EXCLUDED.estimated_unit_price,
                     zepto_sku_id = COALESCE(EXCLUDED.zepto_sku_id, sku_cadence_profiles.zepto_sku_id),
                     confidence = EXCLUDED.confidence,
                     active = EXCLUDED.active,
                     updated_at = EXCLUDED.updated_at",
            )
            .bind(&profile.id)
            .bind(&profile.user_id)
            .bind(&profile.sku_key)
            .bind(&profile.item_name)
            .bind(&profile.brand)
            .bind(&profile.category)
            .bind(&profile.unit)
            .bind(profile.preferred_qty)
            .bind(profile.cadence_days)
            .bind(profile.last_purchased_at)
            .bind(profile.next_due_at)
            .bind(profile.estimated_unit_price)
            .bind(&profile.zepto_sku_id)
            .bind(profile.confidence)
            .bind(profile.active)
            .bind(profile.created_at)
            .bind(profile.updated_at)
            .execute(&mut *db_tx)
            .await?;

            if is_existing_item {
                sqlx::query(
                    "UPDATE smart_cart_items
                     SET sku_profile_id = $1,
                         zepto_sku_id = $2,
                         item_name = $3,
                         brand = $4,
                         category = $5,
                         unit = $6,
                         quantity = $7,
                         unit_price = $8,
                         line_total = $9,
                         is_removed = $10,
                         source = $11,
                         reason = $12,
                         updated_at = $13
                     WHERE id = $14 AND user_id = $15",
                )
                .bind(&item.sku_profile_id)
                .bind(&item.zepto_sku_id)
                .bind(&item.item_name)
                .bind(&item.brand)
                .bind(&item.category)
                .bind(&item.unit)
                .bind(item.quantity)
                .bind(item.unit_price)
                .bind(item.line_total)
                .bind(item.is_removed)
                .bind(&item.source)
                .bind(&item.reason)
                .bind(item.updated_at)
                .bind(&item.id)
                .bind(&item.user_id)
                .execute(&mut *db_tx)
                .await?;
            } else {
                sqlx::query(
                    "INSERT INTO smart_cart_items (
                         id, cart_id, user_id, sku_profile_id, sku_key, zepto_sku_id,
                         item_name, brand, category, unit, quantity, unit_price, line_total,
                         is_removed, source, reason, created_at, updated_at
                     )
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18)",
                )
                .bind(&item.id)
                .bind(&item.cart_id)
                .bind(&item.user_id)
                .bind(&item.sku_profile_id)
                .bind(&item.sku_key)
                .bind(&item.zepto_sku_id)
                .bind(&item.item_name)
                .bind(&item.brand)
                .bind(&item.category)
                .bind(&item.unit)
                .bind(item.quantity)
                .bind(item.unit_price)
                .bind(item.line_total)
                .bind(item.is_removed)
                .bind(&item.source)
                .bind(&item.reason)
                .bind(item.created_at)
                .bind(item.updated_at)
                .execute(&mut *db_tx)
                .await?;
            }

            sqlx::query(
                "INSERT INTO cart_modification_logs (
                     id, user_id, cart_id, cart_item_id, sku_profile_id, action,
                     old_qty, new_qty, old_brand, new_brand, old_item_name, new_item_name,
                     old_unit_price, new_unit_price, note, created_at
                 )
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16)",
            )
            .bind(&log.id)
            .bind(&log.user_id)
            .bind(&log.cart_id)
            .bind(&log.cart_item_id)
            .bind(&log.sku_profile_id)
            .bind(&log.action)
            .bind(log.old_qty)
            .bind(log.new_qty)
            .bind(&log.old_brand)
            .bind(&log.new_brand)
            .bind(&log.old_item_name)
            .bind(&log.new_item_name)
            .bind(log.old_unit_price)
            .bind(log.new_unit_price)
            .bind(&log.note)
            .bind(log.created_at)
            .execute(&mut *db_tx)
            .await?;

            sqlx::query(
                "UPDATE smart_cart_orders
                 SET subtotal = $1,
                     weekly_grocery_cap = $2,
                     spent_this_week = $3,
                     projected_week_spend = $4,
                     budget_warning = $5,
                     warning_message = $6,
                     updated_at = $7
                 WHERE id = $8 AND user_id = $9",
            )
            .bind(updated_order.subtotal)
            .bind(updated_order.weekly_grocery_cap)
            .bind(updated_order.spent_this_week)
            .bind(updated_order.projected_week_spend)
            .bind(updated_order.budget_warning)
            .bind(&updated_order.warning_message)
            .bind(updated_order.updated_at)
            .bind(&updated_order.id)
            .bind(&updated_order.user_id)
            .execute(&mut *db_tx)
            .await?;

            db_tx.commit().await?;
            Ok(())
        })
    }

    pub async fn save_zepto_oauth_state(&self, row: &ZeptoOAuthStateRow) -> Result<(), AppError> {
        with_pool!(self, pool => {
            sqlx::query(
                "INSERT INTO zepto_oauth_states (
                     state, user_id, code_verifier, redirect_uri, token_endpoint,
                     client_id, expires_at, created_at
                 )
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
            )
            .bind(&row.state)
            .bind(&row.user_id)
            .bind(&row.code_verifier)
            .bind(&row.redirect_uri)
            .bind(&row.token_endpoint)
            .bind(&row.client_id)
            .bind(row.expires_at)
            .bind(row.created_at)
            .execute(pool)
            .await?;
            Ok(())
        })
    }

    pub async fn consume_zepto_oauth_state(
        &self,
        state_val: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<ZeptoOAuthStateRow>, AppError> {
        with_pool!(self, pool => {
            let mut db_tx = pool.begin().await?;
            let row = sqlx::query_as::<_, ZeptoOAuthStateRow>(
                "SELECT state, user_id, code_verifier, redirect_uri, token_endpoint,
                        client_id, expires_at, created_at
                 FROM zepto_oauth_states
                 WHERE state = $1 AND expires_at > $2",
            )
            .bind(state_val)
            .bind(now)
            .fetch_optional(&mut *db_tx)
            .await?;

            if row.is_some() {
                sqlx::query("DELETE FROM zepto_oauth_states WHERE state = $1")
                    .bind(state_val)
                    .execute(&mut *db_tx)
                    .await?;
            }

            db_tx.commit().await?;
            Ok(row)
        })
    }

    pub async fn upsert_zepto_oauth_token(&self, token: &ZeptoOAuthTokenRow) -> Result<(), AppError> {
        with_pool!(self, pool => {
            sqlx::query(
                "INSERT INTO zepto_oauth_tokens (
                     user_id, access_token, refresh_token, token_type, scope, expires_at, updated_at
                 )
                 VALUES ($1, $2, $3, $4, $5, $6, $7)
                 ON CONFLICT (user_id) DO UPDATE SET
                     access_token = EXCLUDED.access_token,
                     refresh_token = COALESCE(EXCLUDED.refresh_token, zepto_oauth_tokens.refresh_token),
                     token_type = EXCLUDED.token_type,
                     scope = EXCLUDED.scope,
                     expires_at = EXCLUDED.expires_at,
                     updated_at = EXCLUDED.updated_at",
            )
            .bind(&token.user_id)
            .bind(&token.access_token)
            .bind(&token.refresh_token)
            .bind(&token.token_type)
            .bind(&token.scope)
            .bind(token.expires_at)
            .bind(token.updated_at)
            .execute(pool)
            .await?;
            Ok(())
        })
    }

    pub async fn get_zepto_oauth_token_for_user(
        &self,
        user_id: &str,
    ) -> Result<Option<ZeptoOAuthTokenRow>, AppError> {
        with_pool!(self, pool => {
            let row = sqlx::query_as::<_, ZeptoOAuthTokenRow>(
                "SELECT user_id, access_token, refresh_token, token_type, scope, expires_at, updated_at
                 FROM zepto_oauth_tokens
                 WHERE user_id = $1",
            )
            .bind(user_id)
            .fetch_optional(pool)
            .await?;
            Ok(row)
        })
    }

    pub async fn delete_zepto_oauth_token_for_user(&self, user_id: &str) -> Result<(), AppError> {
        with_pool!(self, pool => {
            sqlx::query("DELETE FROM zepto_oauth_tokens WHERE user_id = $1")
                .bind(user_id)
                .execute(pool)
                .await?;
            Ok(())
        })
    }

    pub async fn get_transaction_by_id_for_user(
        &self,
        user_id: &str,
        tx_id: &str,
    ) -> Result<Option<Transaction>, AppError> {
        with_pool!(self, pool => {
            let row = sqlx::query_as::<_, Transaction>(
                "SELECT id, user_id, occurred_at, merchant, description, category,
                        amount, currency, source, external_ref, dedup_hash, excluded_from_spend, created_at
                 FROM transactions
                 WHERE id = $1 AND user_id = $2",
            )
            .bind(tx_id)
            .bind(user_id)
            .fetch_optional(pool)
            .await?;
            Ok(row)
        })
    }

    pub async fn get_or_create_zepto_device_id(
        &self,
        user_id: &str,
        fallback_uuid: &str,
        now: DateTime<Utc>,
    ) -> Result<String, AppError> {
        with_pool!(self, pool => {
            sqlx::query(
                "INSERT INTO zepto_device_profiles (user_id, device_id, updated_at)
                 VALUES ($1, $2, $3)
                 ON CONFLICT (user_id) DO NOTHING",
            )
            .bind(user_id)
            .bind(fallback_uuid)
            .bind(now)
            .execute(pool)
            .await?;

            let device_id: String = sqlx::query_scalar(
                "SELECT device_id FROM zepto_device_profiles WHERE user_id = $1",
            )
            .bind(user_id)
            .fetch_one(pool)
            .await?;
            Ok(device_id)
        })
    }

    pub async fn upsert_zepto_device_id(
        &self,
        user_id: &str,
        device_id: &str,
        now: DateTime<Utc>,
    ) -> Result<(), AppError> {
        with_pool!(self, pool => {
            sqlx::query(
                "INSERT INTO zepto_device_profiles (user_id, device_id, updated_at)
                 VALUES ($1, $2, $3)
                 ON CONFLICT (user_id) DO UPDATE SET
                     device_id = EXCLUDED.device_id,
                     updated_at = EXCLUDED.updated_at",
            )
            .bind(user_id)
            .bind(device_id)
            .bind(now)
            .execute(pool)
            .await?;
            Ok(())
        })
    }

    pub async fn insert_audit_log(&self, entry: &AuditLogEntry) -> Result<(), AppError> {
        with_pool!(self, pool => {
            sqlx::query(
                "INSERT INTO audit_logs (id, trace_id, user_id, action, details, created_at)
                 VALUES ($1, $2, $3, $4, $5, $6)",
            )
            .bind(&entry.id)
            .bind(&entry.trace_id)
            .bind(&entry.user_id)
            .bind(&entry.action)
            .bind(&entry.details)
            .bind(entry.created_at)
            .execute(pool)
            .await?;
            Ok(())
        })
    }

    pub async fn list_audit_logs_for_user(
        &self,
        user_id: &str,
        limit: i64,
    ) -> Result<Vec<AuditLogEntry>, AppError> {
        with_pool!(self, pool => {
            let rows = sqlx::query_as::<_, AuditLogEntry>(
                "SELECT id, trace_id, user_id, action, details, created_at
                 FROM audit_logs
                 WHERE user_id = $1
                 ORDER BY created_at DESC
                 LIMIT $2",
            )
            .bind(user_id)
            .bind(limit)
            .fetch_all(pool)
            .await?;
            Ok(rows)
        })
    }
}
