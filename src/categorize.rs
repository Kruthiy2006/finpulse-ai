use chrono::{DateTime, NaiveDate, NaiveDateTime, TimeZone, Utc};
use sha2::{Digest, Sha256};

use crate::error::AppError;

/// Rule-based automatic merchant/narration categorizer tailored for bank & UPI transactions.
pub fn categorize_merchant(merchant: &str, description: &str) -> &'static str {
    let haystack = format!("{} {}", merchant, description).to_ascii_lowercase();

    const RULES: &[(&str, &[&str])] = &[
        (
            "groceries",
            &[
                "zepto",
                "blinkit",
                "instamart",
                "bigbasket",
                "bbnow",
                "dmart",
                "jiomart",
                "jio mart",
                "nature's basket",
                "natures basket",
                "more retail",
                "spencer",
                "reliance smart",
                "fresh",
                "supermarket",
                "grocery",
                "groceries",
                "kirana",
                "dairy",
                "milk",
                "vegetable",
                "fruit",
                "lulu",
                "ratnadeep",
                "star bazaar",
            ],
        ),
        (
            "dining",
            &[
                "swiggy",
                "zomato",
                "ubereats",
                "uber eats",
                "starbucks",
                "cafe coffee day",
                "ccd",
                "third wave",
                "blue tokai",
                "cafe",
                "coffee",
                "restaurant",
                "pizza",
                "domino",
                "mcdonald",
                "kfc",
                "burger",
                "biryani",
                "bakery",
                "chai",
                "tea",
                "dhaba",
                "bistro",
                "eatery",
            ],
        ),
        (
            "transport",
            &[
                "uber",
                "ola",
                "rapido",
                "namma yatri",
                "metro",
                "bmrc",
                "dmrc",
                "irctc",
                "railway",
                "petrol",
                "diesel",
                "fuel",
                "indian oil",
                "iocl",
                "hpcl",
                "bpcl",
                "shell",
                "fastag",
                "toll",
                "parking",
                "indigo",
                "air india",
                "vistara",
                "akasa",
                "flight",
                "cab",
                "auto",
                "redbus",
            ],
        ),
        (
            "utilities",
            &[
                "bescom",
                "tatapower",
                "tata power",
                "adani electricity",
                "electricity",
                "electric",
                "water",
                "bwssb",
                "indane",
                "bharatgas",
                "hp gas",
                "piped gas",
                "mahanagar gas",
                "jio",
                "airtel",
                "vodafone",
                "vi ",
                "bsnl",
                "broadband",
                "act fibernet",
                "internet",
                "wifi",
                "recharge",
                "billpay",
                "bbps",
                "rent",
                "nobroker",
                "maintenance",
                "mygate",
            ],
        ),
        (
            "health",
            &[
                "pharmeasy",
                "1mg",
                "tata 1mg",
                "apollo",
                "netmeds",
                "medplus",
                "pharmacy",
                "medical",
                "chemist",
                "clinic",
                "hospital",
                "doctor",
                "diagnostic",
                "thyrocare",
                "lal path",
                "dental",
                "practo",
                "cult.fit",
                "cultfit",
            ],
        ),
        (
            "shopping",
            &[
                "amazon",
                "flipkart",
                "myntra",
                "ajio",
                "nykaa",
                "meesho",
                "decathlon",
                "ikea",
                "croma",
                "reliance digital",
                "vijay sales",
                "apple",
                "zara",
                "h&m",
                "uniqlo",
                "westside",
                "tata cliq",
                "lenskart",
            ],
        ),
        (
            "entertainment",
            &[
                "netflix",
                "spotify",
                "prime video",
                "hotstar",
                "jiohotstar",
                "disney",
                "youtube",
                "bookmyshow",
                "pvr",
                "inox",
                "cinema",
                "movie",
                "steam",
                "playstation",
                "xbox",
                "zomato district",
            ],
        ),
        (
            "transfers",
            &[
                "neft",
                "imps",
                "rtgs",
                "self transfer",
                "wallet load",
                "atm withdrawal",
                "upi/p2p",
                "upi-p2p",
                "p2p",
                "fund transfer",
            ],
        ),
    ];

    for (category, keywords) in RULES {
        if keywords.iter().any(|kw| haystack.contains(kw)) {
            return category;
        }
    }

    "other"
}

pub fn normalize_category(raw: &str) -> String {
    let trimmed = raw.trim().to_ascii_lowercase();
    match trimmed.as_str() {
        "" => "other".to_string(),
        "food & dining" | "food and dining" | "food_dining" | "food" => "dining".to_string(),
        _ => trimmed,
    }
}

fn clean_vpa_to_merchant(vpa: &str) -> String {
    let local = vpa.split('@').next().unwrap_or(vpa).trim();
    let tokens: Vec<String> = local
        .split(['.', '_', '-'])
        .map(str::trim)
        .filter(|t| !t.is_empty() && !t.chars().all(|c| c.is_ascii_digit()))
        .map(|t| {
            let mut chars = t.chars();
            match chars.next() {
                Some(first) => {
                    let mut s = first.to_uppercase().to_string();
                    s.push_str(&chars.as_str().to_ascii_lowercase());
                    s
                }
                None => String::new(),
            }
        })
        .collect();
    if tokens.is_empty() {
        vpa.to_string()
    } else {
        tokens.join(" ")
    }
}

fn is_narration_noise_token(token: &str) -> bool {
    let up = token.trim().to_ascii_uppercase();
    if up.is_empty() {
        return true;
    }
    if matches!(
        up.as_str(),
        "UPI"
            | "UPIAR"
            | "DR"
            | "CR"
            | "P2M"
            | "P2A"
            | "P2P"
            | "IMPS"
            | "NEFT"
            | "RTGS"
            | "BIL"
            | "POS"
            | "ACH"
            | "INB"
            | "HDFC"
            | "ICIC"
            | "ICICI"
            | "SBIN"
            | "SBI"
            | "AXIS"
            | "UTIB"
            | "KKBK"
            | "YESB"
            | "IDFB"
            | "INDB"
            | "BARB"
            | "CNRB"
            | "PUNB"
            | "IOBA"
            | "UBIN"
            | "PAYTM"
            | "OKICICI"
            | "OKAXIS"
            | "OKHDFCBANK"
            | "YBL"
    ) {
        return true;
    }
    token.chars().all(|c| c.is_ascii_digit())
}

/// Extracts a readable merchant name from raw UPI / Indian bank narration strings,
/// e.g. `UPI/DR/412345678/ZEPTO/HDFC/zepto@ybl/Groceries` -> `ZEPTO`,
/// `UPI/12345/Swiggy` -> `Swiggy`, `razorpay@hdfcbank` -> `Razorpay`.
pub fn extract_merchant_from_narration(narration: &str) -> String {
    let trimmed = narration.trim();
    if trimmed.is_empty() {
        return "Unknown".to_string();
    }

    let upper = trimmed.to_ascii_uppercase();
    if upper.starts_with("UPI/")
        || upper.starts_with("UPI-")
        || upper.starts_with("UPIAR/")
        || upper.starts_with("IMPS/")
        || upper.starts_with("IMPS-")
        || upper.starts_with("NEFT/")
        || upper.starts_with("NEFT-")
        || upper.starts_with("BIL/")
        || upper.starts_with("POS/")
    {
        let sep = if trimmed.contains('/') { '/' } else { '-' };
        let parts: Vec<&str> = trimmed
            .split(sep)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();

        let mut first_vpa: Option<&str> = None;
        // Prefer clean non-VPA merchant tokens first (preserving e.g. "ZEPTO", "Swiggy")
        for part in parts.iter().skip(1) {
            if part.contains('@') {
                if first_vpa.is_none() {
                    first_vpa = Some(*part);
                }
                continue;
            }
            if is_narration_noise_token(part) {
                continue;
            }
            return part.to_string();
        }
        if let Some(vpa) = first_vpa {
            return clean_vpa_to_merchant(vpa);
        }
    }

    if trimmed.contains('@') && !trimmed.contains(' ') {
        return clean_vpa_to_merchant(trimmed);
    }

    trimmed.to_string()
}

/// Parses RFC3339 or common bank CSV date strings (`YYYY-MM-DD`, `DD/MM/YYYY`, `DD-MM-YYYY`, `DD MMM YYYY`, etc.).
pub fn parse_flexible_datetime(raw: &str) -> Result<DateTime<Utc>, AppError> {
    let s = raw.trim();
    if s.is_empty() {
        return Err(AppError::Validation("Empty transaction date".to_string()));
    }

    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Ok(dt.with_timezone(&Utc));
    }

    const DATETIME_FORMATS: &[&str] = &[
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S",
        "%d/%m/%Y %H:%M:%S",
        "%d-%m-%Y %H:%M:%S",
        "%d/%m/%Y %H:%M",
        "%d-%m-%Y %H:%M",
    ];
    for fmt in DATETIME_FORMATS {
        if let Ok(ndt) = NaiveDateTime::parse_from_str(s, fmt) {
            return Ok(Utc.from_utc_datetime(&ndt));
        }
    }

    const DATE_FORMATS: &[&str] = &[
        "%Y-%m-%d",
        "%d/%m/%Y",
        "%d-%m-%Y",
        "%Y/%m/%d",
        "%d %b %Y",
        "%d-%b-%Y",
        "%d-%b-%y",
        "%d %b %y",
        "%d/%b/%Y",
        "%d/%b/%y",
        "%d/%m/%y",
        "%d-%m-%y",
    ];
    for fmt in DATE_FORMATS {
        if let Ok(nd) = NaiveDate::parse_from_str(s, fmt) {
            let ndt = nd
                .and_hms_opt(0, 0, 0)
                .ok_or_else(|| AppError::Validation("Invalid date".to_string()))?;
            return Ok(Utc.from_utc_datetime(&ndt));
        }
    }

    Err(AppError::Validation(format!("Unrecognized date format: {s}")))
}

/// Parses currency-formatted numbers such as `"₹1,234.50"`, `"Rs. 450"`, `"(500.00)"`, `"-250.00"`.
pub fn parse_amount(raw: &str) -> Result<f64, AppError> {
    let mut s = raw.trim().to_string();
    if s.is_empty() {
        return Err(AppError::Validation("Empty amount".to_string()));
    }

    let is_paren_neg = s.starts_with('(') && s.ends_with(')');
    if is_paren_neg {
        s = s[1..s.len() - 1].to_string();
    }

    for token in ["₹", "Rs.", "RS.", "Rs", "INR", "inr", "$", ",", " "] {
        s = s.replace(token, "");
    }

    let val: f64 = s
        .parse()
        .map_err(|_| AppError::Validation(format!("Invalid amount: {raw}")))?;
    if !val.is_finite() {
        return Err(AppError::Validation(format!("Non-finite amount: {raw}")));
    }
    Ok(if is_paren_neg { -val.abs() } else { val })
}

/// Computes a deterministic per-user deduplication SHA-256 fingerprint for CSV-imported rows.
pub fn compute_dedup_hash(
    user_id: &str,
    occurred_at: DateTime<Utc>,
    amount: f64,
    merchant: &str,
    description: &str,
    external_ref: Option<&str>,
) -> String {
    let date_day = occurred_at.format("%Y-%m-%d").to_string();
    let amount_paise = (amount * 100.0).round() as i64;
    let norm_ref = external_ref
        .map(|r| r.trim().to_ascii_lowercase())
        .filter(|r| !r.is_empty());

    let canonical = if let Some(ref_id) = norm_ref {
        format!("ref|{user_id}|{ref_id}|{date_day}|{amount_paise}")
    } else {
        let norm_merchant = merchant.trim().to_ascii_lowercase();
        let norm_desc = description.trim().to_ascii_lowercase();
        format!("row|{user_id}|{date_day}|{amount_paise}|{norm_merchant}|{norm_desc}")
    };

    hex::encode(Sha256::digest(canonical.as_bytes()))
}

#[derive(Debug, Clone)]
pub struct ParsedCsvRow {
    pub occurred_at: DateTime<Utc>,
    pub merchant: String,
    pub description: String,
    pub category: String,
    pub amount: f64,
    pub external_ref: Option<String>,
}

fn norm_header(h: &str) -> String {
    h.trim()
        .trim_start_matches('\u{feff}')
        .to_ascii_lowercase()
        .replace(['_', '-', '/', '.', '(', ')'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn find_col(headers: &[String], candidates: &[&str]) -> Option<usize> {
    for candidate in candidates {
        if let Some(idx) = headers.iter().position(|h| h == candidate) {
            return Some(idx);
        }
    }
    for candidate in candidates {
        if let Some(idx) = headers.iter().position(|h| h.contains(candidate)) {
            return Some(idx);
        }
    }
    None
}

fn strip_bank_statement_preamble(csv_text: &str) -> &str {
    let mut offset = 0usize;
    for (idx, line) in csv_text.split_inclusive('\n').enumerate() {
        if idx >= 35 {
            break;
        }
        let lower_cols: Vec<String> = line.split(',').map(norm_header).collect();
        let has_date = find_col(
            &lower_cols,
            &[
                "date",
                "txn date",
                "tran date",
                "trans date",
                "transaction date",
                "value date",
                "value dt",
                "occurred at",
                "timestamp",
            ],
        )
        .is_some();
        let has_amount_or_desc = find_col(
            &lower_cols,
            &[
                "narration",
                "description",
                "particulars",
                "transaction remarks",
                "merchant",
                "debit",
                "withdrawal",
                "withdrawal amt",
                "withdrawal amount",
                "amount",
            ],
        )
        .is_some();
        if has_date && has_amount_or_desc {
            return &csv_text[offset..];
        }
        offset += line.len();
    }
    csv_text
}

fn is_refund_or_reversal(narration: &str, merchant: &str) -> bool {
    let hay = format!("{} {}", narration, merchant).to_ascii_lowercase();
    hay.contains("refund")
        || hay.contains("reversal")
        || hay.starts_with("rev/")
        || hay.starts_with("rev-")
        || hay.contains("/rev/")
        || hay.contains(" rev ")
}

fn is_statement_summary_row(date_raw: &str, narration: &str) -> bool {
    let low_date = date_raw.trim().to_ascii_lowercase();
    let low_nar = narration.trim().to_ascii_lowercase();
    low_date.is_empty()
        || low_date.contains("balance")
        || low_date.contains("total")
        || low_nar.starts_with("opening balance")
        || low_nar.starts_with("closing balance")
        || low_nar.starts_with("brought forward")
        || low_nar.starts_with("carried forward")
}

pub struct CsvParseOutput {
    pub rows: Vec<ParsedCsvRow>,
    pub skipped_non_debit: usize,
}

/// Parses bank / UPI CSV text into normalized debit transactions with automatic categorization.
pub fn parse_bank_csv(csv_text: &str) -> Result<CsvParseOutput, AppError> {
    let trimmed = csv_text.trim();
    if trimmed.is_empty() {
        return Err(AppError::Validation("CSV payload is empty".to_string()));
    }

    let csv_body = strip_bank_statement_preamble(trimmed);

    let mut reader = csv::ReaderBuilder::new()
        .flexible(true)
        .trim(csv::Trim::All)
        .from_reader(csv_body.as_bytes());

    let raw_headers = reader
        .headers()
        .map_err(|e| AppError::Validation(format!("Invalid CSV headers: {e}")))?
        .clone();

    let headers: Vec<String> = raw_headers.iter().map(norm_header).collect();

    let date_col = find_col(
        &headers,
        &[
            "date",
            "txn date",
            "tran date",
            "trans date",
            "transaction date",
            "posting date",
            "value date",
            "value dt",
            "occurred at",
            "timestamp",
        ],
    )
    .ok_or_else(|| {
        AppError::Validation("CSV must contain a date column (e.g. Date, Txn Date)".to_string())
    })?;

    let merchant_col = find_col(&headers, &["merchant", "payee", "recipient", "to"]);
    let desc_col = find_col(
        &headers,
        &[
            "narration",
            "description",
            "particulars",
            "remarks",
            "transaction remarks",
            "details",
            "upi id",
            "vpa",
        ],
    );

    if merchant_col.is_none() && desc_col.is_none() {
        return Err(AppError::Validation(
            "CSV must contain a merchant or narration/description column".to_string(),
        ));
    }

    let debit_col = find_col(
        &headers,
        &[
            "debit",
            "withdrawal",
            "withdrawal amt",
            "withdrawal amount",
            "withdrawal dr",
            "debit amount",
            "debit inr",
            "dr",
        ],
    );
    let credit_col = find_col(
        &headers,
        &[
            "credit",
            "deposit",
            "deposit amt",
            "deposit amount",
            "deposit cr",
            "credit amount",
            "credit inr",
            "cr",
        ],
    );
    let amount_col = find_col(
        &headers,
        &["amount", "txn amount", "transaction amount", "amt"],
    );

    if debit_col.is_none() && amount_col.is_none() {
        return Err(AppError::Validation(
            "CSV must contain an Amount or Debit/Withdrawal column".to_string(),
        ));
    }

    let type_col = find_col(&headers, &["type", "dr cr", "txn type", "transaction type"]);
    let category_col = find_col(&headers, &["category"]);
    let ref_col = find_col(
        &headers,
        &[
            "ref",
            "ref no",
            "chq ref no",
            "ref no cheque no",
            "cheque number",
            "cheque no",
            "chqno",
            "reference",
            "utr",
            "utr no",
            "upi ref",
            "transaction id",
            "txn id",
        ],
    );

    let mut rows = Vec::new();
    let mut skipped_non_debit = 0usize;

    for (line_idx, result) in reader.records().enumerate() {
        let record = result.map_err(|e| {
            AppError::Validation(format!("CSV parse error on row {}: {e}", line_idx + 2))
        })?;

        // Skip completely blank lines
        if record.iter().all(|f| f.trim().is_empty()) {
            continue;
        }

        let date_raw = record.get(date_col).unwrap_or("");
        let raw_desc_peek = desc_col
            .and_then(|i| record.get(i))
            .map(str::trim)
            .unwrap_or("");
        if is_statement_summary_row(date_raw, raw_desc_peek) {
            continue;
        }

        let occurred_at = parse_flexible_datetime(date_raw)?;

        let amount_opt: Option<f64> = if let Some(d_idx) = debit_col {
            let debit_raw = record.get(d_idx).unwrap_or("").trim();
            if debit_raw.is_empty() {
                // Check if credit column has value -> skip credit/refund row
                let has_credit = credit_col
                    .and_then(|c| record.get(c))
                    .map(|v| !v.trim().is_empty())
                    .unwrap_or(false);
                if has_credit {
                    skipped_non_debit += 1;
                    continue;
                }
                None
            } else {
                let amt = parse_amount(debit_raw)?.abs();
                if amt == 0.0 {
                    skipped_non_debit += 1;
                    continue;
                }
                Some(amt)
            }
        } else if let Some(a_idx) = amount_col {
            let amt_raw = record.get(a_idx).unwrap_or("").trim();
            if amt_raw.is_empty() {
                skipped_non_debit += 1;
                continue;
            }
            let raw_val = parse_amount(amt_raw)?;
            if raw_val == 0.0 {
                skipped_non_debit += 1;
                continue;
            }
            if let Some(t_idx) = type_col {
                let kind = record.get(t_idx).unwrap_or("").trim().to_ascii_uppercase();
                if matches!(kind.as_str(), "CR" | "CREDIT" | "INCOME" | "DEPOSIT") {
                    skipped_non_debit += 1;
                    continue;
                }
            }
            // Positive amounts or signed negative-debit amounts are both treated as expense magnitude
            // unless a Type/Credit column indicates otherwise.
            Some(raw_val.abs())
        } else {
            None
        };

        let Some(amount) = amount_opt else {
            skipped_non_debit += 1;
            continue;
        };

        let raw_merchant = merchant_col
            .and_then(|i| record.get(i))
            .map(str::trim)
            .unwrap_or("");
        let raw_desc = desc_col
            .and_then(|i| record.get(i))
            .map(str::trim)
            .unwrap_or("");

        if is_refund_or_reversal(raw_desc, raw_merchant) {
            skipped_non_debit += 1;
            continue;
        }

        let merchant = if !raw_merchant.is_empty() {
            raw_merchant.to_string()
        } else {
            extract_merchant_from_narration(raw_desc)
        };

        let description = if !raw_desc.is_empty() {
            raw_desc.to_string()
        } else {
            merchant.clone()
        };

        let explicit_cat = category_col
            .and_then(|i| record.get(i))
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let category = match explicit_cat {
            Some(c) => normalize_category(c),
            None => categorize_merchant(&merchant, &description).to_string(),
        };

        let external_ref = ref_col
            .and_then(|i| record.get(i))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        rows.push(ParsedCsvRow {
            occurred_at,
            merchant,
            description,
            category,
            amount,
            external_ref,
        });
    }

    Ok(CsvParseOutput {
        rows,
        skipped_non_debit,
    })
}
