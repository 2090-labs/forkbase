//! The price table (`gateway.prices`): what each model costs per million tokens, for metering model calls and their
//! budgets. Forkbase ships prices for Anthropic's current models (`source = default`, updated by each version); an
//! admin sets any other model's (an OpenAI model, a local one at 0) or changes a default one (`source = admin`, kept).

use crate::Gateway;
use fb_agents::usage::{Price, micros, usd};
use fb_agents::{Fail, Res};
use serde_json::{Value, json};

/// Default prices, in dollars per million tokens: (model, input, output, cached input read).
const DEFAULTS: &[(&str, f64, f64, f64)] = &[
    ("claude-fable-5-2", 8.0, 40.0, 0.20),
    ("claude-mythos-5-2", 8.0, 40.0, 0.20),
    ("claude-fable-5-1", 10.0, 50.0, 0.25),
    ("claude-mythos-5-1", 10.0, 50.0, 0.25),
    ("claude-fable-5", 10.0, 50.0, 1.00),
    ("claude-opus-5-5", 4.0, 20.0, 0.20),
    ("claude-opus-5", 5.0, 25.0, 0.50),
    ("claude-opus-4-8", 5.0, 25.0, 0.50),
    ("claude-opus-4-7", 5.0, 25.0, 0.50),
    ("claude-opus-4-6", 5.0, 25.0, 0.50),
    ("claude-sonnet-5-5", 2.0, 10.0, 0.10),
    ("claude-sonnet-5", 2.0, 10.0, 0.20),
    ("claude-sonnet-4-6", 3.0, 15.0, 0.30),
    ("claude-haiku-5-5", 0.10, 0.50, 0.01),
    ("claude-haiku-4-5", 1.0, 5.0, 0.10),
];

/// A model name a price may be kept for: 1 to 200 printable characters, no spaces.
fn valid_model(m: &str) -> bool {
    !m.is_empty() && m.len() <= 200 && m.chars().all(|c| c.is_ascii_graphic())
}

impl Gateway {
    /// Writes the default prices: new models are added, default rows follow this version, admin rows are kept.
    pub async fn seed_prices(&self) -> Result<(), String> {
        let c = self.db().conn().await.map_err(|e| e.to_string())?;
        let now = crate::now_ms();
        for (model, i, o, r) in DEFAULTS {
            let (i, o, r) = (micros(*i), micros(*o), micros(*r));
            c.execute(
                "insert into gateway.prices (model, input_micros, output_micros, cached_input_micros, source, updated_at) \
                 values ($1, $2, $3, $4, 'default', $5) on conflict (model) do nothing",
                &[model, &i, &o, &r, &now],
            )
            .await
            .map_err(|e| e.to_string())?;
            c.execute(
                "update gateway.prices set input_micros = $2, output_micros = $3, cached_input_micros = $4 \
                 where model = $1 and source = 'default' and (input_micros <> $2 or output_micros <> $3 or cached_input_micros <> $4)",
                &[model, &i, &o, &r],
            )
            .await
            .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// `GET /prices`: every price, per million tokens, in dollars.
    pub(crate) async fn list_prices(&self) -> Res<Value> {
        let c = self.db().conn().await?;
        let rows = c
            .query(
                "select model, input_micros, output_micros, cached_input_micros, source, updated_at from gateway.prices order by model",
                &[],
            )
            .await?;
        let prices: Vec<Value> = rows
            .iter()
            .map(|r| {
                json!({
                    "model": r.get::<_, String>(0),
                    "input_usd": usd(r.get(1)),
                    "output_usd": usd(r.get(2)),
                    "cached_input_usd": r.get::<_, Option<i64>>(3).map(usd),
                    "source": r.get::<_, String>(4),
                    "updated_at": r.get::<_, i64>(5),
                })
            })
            .collect();
        Ok(json!({ "prices": prices, "per": "1M tokens" }))
    }

    /// `PUT /prices/{model} {input_usd, output_usd, cached_input_usd?}`: dollars per million tokens.
    pub(crate) async fn put_price(&self, model: &str, b: &Value) -> Res<Value> {
        if !valid_model(model) {
            return Err(Fail::bad("a model's name: 1 to 200 characters, no spaces"));
        }
        let amount = |k: &str, required: bool| -> Res<Option<i64>> {
            match &b[k] {
                Value::Null if !required => Ok(None),
                v => v
                    .as_f64()
                    .filter(|n| (0.0..=100_000.0).contains(n))
                    .map(|n| Some(micros(n)))
                    .ok_or_else(|| Fail::bad(format!("{k}: dollars per million tokens, 0 to 100000"))),
            }
        };
        let p = Price {
            input: amount("input_usd", true)?.unwrap_or(0),
            output: amount("output_usd", true)?.unwrap_or(0),
            cached_input: amount("cached_input_usd", false)?,
        };
        let now = crate::now_ms();
        let c = self.db().conn().await?;
        c.execute(
            "insert into gateway.prices (model, input_micros, output_micros, cached_input_micros, source, updated_at) \
             values ($1, $2, $3, $4, 'admin', $5) on conflict (model) do update set input_micros = excluded.input_micros, \
             output_micros = excluded.output_micros, cached_input_micros = excluded.cached_input_micros, source = 'admin', \
             updated_at = excluded.updated_at",
            &[&model, &p.input, &p.output, &p.cached_input, &now],
        )
        .await?;
        Ok(json!({ "model": model, "input_usd": usd(p.input), "output_usd": usd(p.output), "cached_input_usd": p.cached_input.map(usd), "source": "admin" }))
    }

    /// `DELETE /prices/{model}`: an admin's price goes; a default one comes back at the next start.
    pub(crate) async fn delete_price(&self, model: &str) -> Res<Value> {
        let c = self.db().conn().await?;
        let n = c.execute("delete from gateway.prices where model = $1", &[&model]).await?;
        if n == 0 {
            return Err(Fail::not_found(format!("there is no price for {model}")));
        }
        if DEFAULTS.iter().any(|d| d.0 == model) {
            self.seed_prices().await.map_err(Fail::internal)?;
        }
        Ok(json!({ "deleted": model }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_sane() {
        for (m, i, o, r) in DEFAULTS {
            assert!(valid_model(m));
            assert!(*i > 0.0 && o > i && r <= i, "{m}");
        }
        assert!(!valid_model("has space") && !valid_model(""));
    }
}
