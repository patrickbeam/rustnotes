use std::collections::BTreeMap;
use std::time::Duration;

use thiserror::Error;

use crate::domain::Settings;

pub const DEFAULT_RATES_ENDPOINT: &str = "https://open.er-api.com/v6/latest/USD";

#[derive(Debug, Error)]
pub enum CurrencyError {
    #[error("Currency rate fetching is blocked by Privacy settings")]
    BlockedByPrivacy,
    #[error("Daily currency updates are disabled in Math settings")]
    DisabledInMathSettings,
    #[error("HTTP error fetching currency rates: {0}")]
    Http(String),
    #[error("Failed to parse currency rates response: {0}")]
    Parse(String),
}

pub fn parse_rates_json(raw_json: &str) -> Result<BTreeMap<String, f64>, CurrencyError> {
    let root: serde_json::Value =
        serde_json::from_str(raw_json).map_err(|err| CurrencyError::Parse(err.to_string()))?;

    let rates_obj = root
        .get("rates")
        .or_else(|| root.get("conversion_rates"))
        .or_else(|| root.get("usd"))
        .and_then(|v| v.as_object())
        .ok_or_else(|| CurrencyError::Parse("Missing 'rates' object in JSON payload".into()))?;

    let mut rates = BTreeMap::new();
    for (code, val) in rates_obj {
        if let Some(num) = val.as_f64() {
            if num.is_finite() && num > 0.0 {
                rates.insert(code.trim().to_ascii_uppercase(), num);
            }
        }
    }

    if rates.is_empty() {
        return Err(CurrencyError::Parse(
            "No valid positive currency rates found in payload".into(),
        ));
    }

    rates.entry("USD".into()).or_insert(1.0);
    Ok(rates)
}

pub fn fetch_daily_rates(settings: &Settings) -> Result<BTreeMap<String, f64>, CurrencyError> {
    if !settings.privacy_allow_currency_rates {
        return Err(CurrencyError::BlockedByPrivacy);
    }
    if !settings.math_update_currency_daily {
        return Err(CurrencyError::DisabledInMathSettings);
    }

    let response = ureq::get(DEFAULT_RATES_ENDPOINT)
        .timeout(Duration::from_secs(10))
        .call()
        .map_err(|err| CurrencyError::Http(err.to_string()))?;

    let body = response
        .into_string()
        .map_err(|err| CurrencyError::Http(err.to_string()))?;

    parse_rates_json(&body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn privacy_gate_blocks_currency_fetch_by_default() {
        let settings = Settings::default();
        assert!(!settings.privacy_allow_currency_rates);
        let err = fetch_daily_rates(&settings).unwrap_err();
        assert!(matches!(err, CurrencyError::BlockedByPrivacy));
    }

    #[test]
    fn math_toggle_blocks_currency_fetch_when_disabled() {
        let mut settings = Settings::default();
        settings.privacy_allow_currency_rates = true;
        settings.math_update_currency_daily = false;
        let err = fetch_daily_rates(&settings).unwrap_err();
        assert!(matches!(err, CurrencyError::DisabledInMathSettings));
    }

    #[test]
    fn parse_rates_json_extracts_normalized_uppercase_codes() {
        let sample = r#"{
            "result": "success",
            "base_code": "USD",
            "rates": {
                "usd": 1.0,
                "eur": 0.92,
                "JPY": 154.5,
                "BAD": -3.0
            }
        }"#;

        let rates = parse_rates_json(sample).unwrap();
        assert_eq!(rates.get("USD"), Some(&1.0));
        assert_eq!(rates.get("EUR"), Some(&0.92));
        assert_eq!(rates.get("JPY"), Some(&154.5));
        assert!(!rates.contains_key("BAD"));
    }
}
