use domain::ModelUsage;
use serde_json::Value;
use std::sync::OnceLock;

pub fn nano_usd(dollars: f64) -> Option<u64> {
    let n = (dollars * 1e9).round();
    (dollars >= 0.0 && n < u64::MAX as f64).then_some(n as u64)
}

// Flat USD rates per million tokens from models.dev. Never match by model alone.
pub fn price(usage: &mut ModelUsage, base: &str, model: &str) {
    if usage.nano_usd.is_some() {
        return;
    }
    let custom = std::env::var("ASTER_PRICES")
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok());
    apply_rates(usage, base, model, custom.as_ref());
}

fn apply_rates(usage: &mut ModelUsage, base: &str, model: &str, custom: Option<&Value>) {
    static CATALOG: OnceLock<Value> = OnceLock::new();
    let catalog = CATALOG
        .get_or_init(|| serde_json::from_str(include_str!("prices.json")).expect("price snapshot"));
    let official = if base == "https://api.deepseek.com/v1" {
        "https://api.deepseek.com"
    } else {
        base
    };
    let rate = custom
        .and_then(|v| v.get(base)?.get(model))
        .unwrap_or(&catalog[official][model]);
    if let Some(cost) = estimate(usage, rate) {
        usage.nano_usd = Some(cost);
        usage.estimated = true;
    }
}

fn estimate(u: &ModelUsage, rate: &Value) -> Option<u64> {
    let read = |key: &str| rate.get(key)?.as_f64().filter(|n| *n >= 0.0);
    let input = read("input")?;
    let output = read("output")?;
    let cached = match u.cached_tokens {
        Some(0) => 0,
        Some(n) => n,
        None if rate.get("cache_read").is_none() || read("cache_read") == Some(input) => 0,
        None => return None,
    };
    let regular = u.input_tokens?.checked_sub(cached)?;
    let discount = if cached > 0 && rate.get("cache_read").is_some() {
        read("cache_read")?
    } else {
        input
    };
    nano_usd(
        (regular as f64 * input + cached as f64 * discount + u.output_tokens? as f64 * output)
            / 1e6,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cached_input_is_charged_once_and_unknown_proxies_do_not_inherit_prices() {
        let mut u = ModelUsage {
            input_tokens: Some(100),
            output_tokens: Some(10),
            ..Default::default()
        };
        let rates = serde_json::json!({"input":2,"output":8,"cache_read":0.5});
        assert_eq!(estimate(&u, &rates), None);
        u.cached_tokens = Some(60);
        assert_eq!(estimate(&u, &rates), Some(190000));
        price(&mut u, "https://custom.example/v1", "gpt-4.1");
        assert_eq!(u.nano_usd, None);
        let mut proxy = u;
        let custom =
            serde_json::json!({"https://custom.example/v1":{"gpt-4.1":{"input":1,"output":2}}});
        apply_rates(
            &mut proxy,
            "https://custom.example/v1",
            "gpt-4.1",
            Some(&custom),
        );
        assert_eq!(proxy.nano_usd, Some(120000));
        assert!(proxy.estimated);
        apply_rates(&mut u, "https://api.openai.com/v1", "gpt-4.1", None);
        assert_eq!(u.nano_usd, Some(190000));
        assert!(u.estimated);
        u.nano_usd = Some(123);
        price(&mut u, "https://api.openai.com/v1", "gpt-4.1");
        assert_eq!(u.nano_usd, Some(123));
    }
}
