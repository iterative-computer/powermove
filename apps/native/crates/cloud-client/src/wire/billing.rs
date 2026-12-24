//! What a workspace pays for, of what the server changes for an owner whose
//! card pays: `BillingStorage` in `wire/sync.ts` and the plan routes in the
//! server's `routes/billing.ts`. Money is in cents, before tax where it says
//! so.
use super::Time;
use serde::{Deserialize, Deserializer};

/// Storage past the plan, paid for a month ahead within a limit the
/// cardholder set.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtraStorage {
    /// Bytes, and what they cost a month when it is full, before tax.
    pub limit: u64,
    pub limit_cents: u64,
    /// The most it can be set to now.
    pub most: u64,
    pub stored: u64,
    pub stored_cents: u64,
    pub balance_cents: u64,
    /// How long the balance lasts for what is stored now.
    pub paid_until: Option<Time>,
    /// `None`: not sold here.
    pub cents_per_gb: Option<f64>,
    pub disputed: bool,
    /// One that didn't go through.
    pub payment: Option<Unpaid>,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Unpaid {
    pub trouble: Trouble,
    pub cents: u64,
    /// Where to make it, for the cardholder alone.
    #[serde(deserialize_with = "links")]
    pub url: Option<String>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Trouble {
    /// The bank wants the person to confirm it.
    Bank,
    Card,
}
/// What another plan costs, and when it starts.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanQuote {
    /// `None`: no plan any more.
    pub plan: Option<String>,
    pub monthly_cents: u64,
    pub credits: f64,
    pub storage: PlanStorage,
    pub when: When,
    pub at: Time,
    /// Due now, tax included, with what is left of the old plan taken off.
    pub due_cents: u64,
    pub credited_cents: u64,
    pub tax_cents: u64,
    /// What to change the plan with, when it is `Now`.
    pub quote: Option<String>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub struct PlanStorage {
    pub used: u64,
    pub limit: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum When {
    Now,
    PeriodEnd,
}
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum PlanChange {
    Done,
    /// The bank wants the person to confirm the payment there.
    Confirm {
        #[serde(deserialize_with = "link")]
        url: String,
    },
}
/// A page to open: never anything but one on the web.
fn link<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let url = String::deserialize(d)?;
    if !url.starts_with("https://") || url.chars().any(char::is_control) {
        return Err(serde::de::Error::custom("not a web page"));
    }
    Ok(url)
}
fn links<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    #[derive(Deserialize)]
    struct Link(#[serde(deserialize_with = "link")] String);
    Ok(Option::<Link>::deserialize(d)?.map(|link| link.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_a_web_page_is_ever_opened() {
        let read = |url: &str| {
            serde_json::from_value::<PlanChange>(json!({ "state": "confirm", "url": url })).ok()
        };
        assert!(read("https://pay.example/1").is_some());
        assert!(read("file:///Applications").is_none());
        let unpaid = |url| {
            let said = json!({ "trouble": "bank", "cents": 200, "url": url });
            serde_json::from_value::<Unpaid>(said).map(|unpaid| unpaid.url)
        };
        assert_eq!(unpaid(None).unwrap(), None);
        assert!(unpaid(Some("javascript:1")).is_err());
    }
}
