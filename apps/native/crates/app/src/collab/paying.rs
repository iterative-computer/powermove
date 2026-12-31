//! What a workspace pays for on its page: storage past its plan, and
//! changing the plan, each for exactly the amount the person is shown.
use super::{
    ask_sheet::{self, Pick, Row, Said, Words},
    person::{At, agreed},
    settings::{For, PAYMENT_PAGE, begin, button, bytes, doing, dollars, finished, row, said, show_failure},
};
use gpui::App;
use pm_agents::inference::{Billing, PlanOffer, Status, grouped, short_day};
use pm_cloud_client::{
    person::Action,
    wire::{
        Time,
        billing::{ExtraStorage, PlanChange, PlanQuote, Trouble, When},
        people::{Workspace, WorkspaceRole},
        sync::{EndingWhy, Storage},
    },
};
use serde_json::{Value, json};

const GROUP: &str = "Cloud Storage";

/// A plan on sale: what it is for, its price, and its button.
pub fn offer(plan: &PlanOffer) -> Value {
    let mut one = row(&format!("buy.{}", plan.id), "Plan", &plan.name, "action");
    one["value"] = json!(format!("{} a month", dollars(plan.price_cents)));
    let with = if plan.id == super::AERO { " Invite people and share projects." } else { "" };
    one = said(one, format!("{} credits a month for the agent.{with}", grouped(plan.credits)));
    one["reading"] = json!(true);
    button(one, "buy", &format!("Get {}", plan.name), plan.id.as_str())
}
/// The credits a plan gives everyone in the workspace, and what an owner bought
/// past them.
pub fn credit_rows(billing: &Billing, owner: bool) -> Vec<Value> {
    const CREDITS: &str = "Credits";
    let extra = billing.extra.filter(|extra| extra.remaining > 0);
    if !billing.subscribed() {
        // Bought before, and kept for when there is a plan again.
        let kept = extra.map(|extra| {
            let mut kept = row("extra-usage", CREDITS, "Extra Usage", "status");
            kept["value"] = json!(format!("{} left", grouped(extra.remaining)));
            said(kept, "Never expires. It can be used while the workspace has a plan.")
        });
        return kept.into_iter().collect();
    }
    let resets = billing.period.map(|(_, end)| short_day(end)).unwrap_or_default();
    let usable = extra.is_some_and(|extra| extra.usable);
    let left = format!("{} of {} left", grouped(billing.remaining), grouped(billing.included));
    let mut left = row("credits", CREDITS, &left, "status");
    left["value"] = json!(format!("Resets {resets}"));
    left["meter"] = json!({"used": billing.used, "included": billing.included});
    if billing.remaining == 0 && !usable {
        left["error"] = json!(format!("Out of credits until {resets}."));
    }
    let mut daily = row("daily", CREDITS, "Daily Use", "status");
    daily["value"] = json!(format!("{} used", grouped(billing.used)));
    daily["days"] = billing.daily.iter().map(|(day, credits)| json!([short_day(*day), credits])).collect();
    // The period's length in days: the chart's slots.
    daily["slots"] = json!(billing.period.map(|(start, end)| {
        let days = pm_services::surfaces::store::civil_days;
        (days(end) - days(start)).max(0)
    }));
    // One pool: transcription's share beside inference's, once it used some.
    if billing.transcription > 0 {
        let speech = billing.transcription.min(billing.used);
        daily = said(daily, format!("Inference {} · Transcription {}", grouped(billing.used - speech), grouped(speech)));
        daily["reading"] = json!(true);
    }
    let mut rows = vec![left, daily];
    let pack = billing.extra_pack.filter(|_| owner);
    if extra.is_none() && pack.is_none() {
        return rows;
    }
    let mut bought = row("extra-usage", CREDITS, "Extra Usage", "status");
    bought["value"] = json!(match extra {
        Some(_) if usable && billing.remaining == 0 => "In use".to_owned(),
        extra => format!("{} left", grouped(extra.map_or(0, |extra| extra.remaining))),
    });
    let line = "Never expires. Used after the month’s credits.";
    bought = said(bought, match pack {
        Some(pack) => format!("{line} {} for {} credits.", dollars(pack.price_cents.into()), grouped(pack.credits.into())),
        None => line.to_owned(),
    });
    if billing.extra.is_some_and(|extra| extra.paused) {
        bought["error"] = json!("Paused while we look at a payment. Contact support.");
    } else if extra.is_some() && !usable {
        bought["error"] = json!(match billing.status {
            Some(Status::PastDue) => "It can be used again once the payment goes through.",
            _ => "It can be used again once the plan is paid.",
        });
    }
    rows.push(match pack {
        Some(_) => button(bought, "extra-usage", "Add Extra Usage…", Value::Null),
        None => bought,
    });
    rows
}

/// What past the plan the page says, under what is in use. `links`: what of
/// that is in review links.
pub fn storage_rows(storage: &Storage, at: &Workspace, links: u64, day: &dyn Fn(Time) -> String) -> Vec<Value> {
    let mut rows = vec![];
    if let Some(ending) = &storage.ending {
        // The rest fits: only what a plan without links doesn't hold goes.
        let plan = at.plan.as_deref();
        let only = links > 0 && ending.why == EndingWhy::Plan && plan != Some(super::AERO) && storage.used.saturating_sub(links) <= storage.limit;
        let why = match ending.why {
            EndingWhy::Plan if plan.is_none() => "The workspace has no plan any more.",
            EndingWhy::Plan if only => "The workspace’s plan has no review links.",
            EndingWhy::Plan => "The workspace stores more than its plan holds.",
            EndingWhy::Extra => "What was paid for extra storage runs out.",
        };
        let on = day(ending.at);
        let (label, then) = match (ending.at.0 > pm_kernel::locks::now_ms() as i64, only) {
            (true, false) => (format!("Footage Leaves the Cloud on {on}"), "Until then all of it can be downloaded. The edit and its history stay."),
            (true, true) => (format!("Review Videos Leave the Cloud on {on}"), "Clients can watch them until then. Their comments stay."),
            (false, false) => ("Footage Is Leaving the Cloud".into(), "Paying for it keeps it, and brings back what left in the last two days. The edit and its history stay."),
            (false, true) => ("Review Videos Are Leaving the Cloud".into(), "Aero keeps them, and brings back what left in the last two days. Their comments stay."),
        };
        let line = format!("{why} {then}");
        rows.push(said(row("ending", GROUP, &label, "status"), line));
    }
    let Some(extra) = &storage.extra else {
        return rows;
    };
    if let Some(unpaid) = &extra.payment {
        let price = dollars(unpaid.cents);
        let label = match unpaid.trouble {
            Trouble::Bank => format!("Your Bank Wants You to Confirm {price}"),
            Trouble::Card => format!("{price} for Storage Wasn’t Paid"),
        };
        let one = row("unpaid", GROUP, &label, "status");
        rows.push(match &unpaid.url {
            Some(url) => {
                let what = if unpaid.trouble == Trouble::Bank { "Confirm…" } else { "Pay…" };
                said(button(one, "pay-storage", what, url.as_str()), "Nothing past what is paid for can be added until then.")
            }
            None => said(one, "Only the owner whose card it is can do that."),
        });
    }
    // Only an owner chooses how much, and pays for it.
    let sold = at.role == WorkspaceRole::Owner
        && extra.cents_per_gb.is_some()
        && at.plan.as_deref() == Some(super::AERO);
    if !sold && extra.limit == 0 && extra.stored == 0 {
        return rows;
    }
    let mut one = row("extra", GROUP, "Extra Storage", "status");
    one["value"] = json!(match extra.limit {
        0 => "Off".to_owned(),
        limit => format!("Up to {} · {} a month", bytes(limit), dollars(extra.limit_cents)),
    });
    let one = said(one, extra_line(extra, at.plan.is_some(), day));
    rows.push(match sold && !extra.disputed {
        true => button(one, "extra", "Change…", extra.limit),
        false => one,
    });
    rows
}

/// What is stored past the plan, and who pays for it.
fn extra_line(extra: &ExtraStorage, plan: bool, day: &dyn Fn(Time) -> String) -> String {
    if extra.disputed {
        return "A payment for it is disputed, so nothing more can be added.".into();
    }
    if extra.stored == 0 {
        return "Room past the plan, paid for by what is stored.".into();
    }
    let stored = bytes(extra.stored);
    // Nothing chosen and nothing paid ahead: no card is charged.
    if extra.limit == 0 && extra.balance_cents == 0 {
        let past = if plan { "past the plan" } else { "more than fits without a plan" };
        return format!("{stored} {past} is stored now. Nobody is charged for it.");
    }
    // So little that it lasts for years isn't worth a date.
    let soon = pm_kernel::locks::now_ms() as i64 + 366 * 24 * 60 * 60 * 1000;
    let until = extra.paid_until.filter(|at| at.0 < soon).map(|at| format!(" Paid until {}.", day(at)));
    format!("{stored} of it is used now, {} a month.{}", dollars(extra.stored_cents), until.unwrap_or_default())
}

pub(super) const GB: u64 = 1_000_000_000;
const SIZES: [u64; 8] = [100, 250, 500, 1_000, 2_000, 3_000, 5_000, 10_000];
/// A month of `bytes`, as the server's `monthlyCents` has it: the yes to a
/// limit is signed with it.
fn monthly_cents(bytes: u64, per_gb: f64) -> u64 {
    (bytes as f64 * per_gb / GB as f64).ceil() as u64
}
/// The limits to choose from, today's first: as the cloud's own sum has
/// each one's price.
pub(super) fn limits(extra: &ExtraStorage) -> Vec<(u64, u64)> {
    let price = |bytes| monthly_cents(bytes, extra.cents_per_gb.unwrap_or_default());
    let mut all: Vec<u64> = SIZES.map(|gb| gb * GB).into_iter().filter(|b| *b <= extra.most).collect();
    all.extend([0, extra.limit]);
    all.sort_unstable();
    all.dedup();
    all.into_iter().map(|bytes| (bytes, price(bytes))).collect()
}
/// `at`: the one chosen at first.
fn limit_words(extra: &ExtraStorage, at: u64, workspace: &str) -> Words<(u64, u64)> {
    let each = extra.cents_per_gb.unwrap_or_default();
    let mut words = Words::new(
        format!("Extra Storage for {workspace}"),
        format!("{each}¢ a GB a month plus tax, only for what is stored past the plan. You never pay for more than you choose here."),
    );
    let limits = limits(extra);
    words.chosen = limits.iter().position(|(bytes, _)| *bytes == at).unwrap_or_default();
    words.options = (limits.into_iter())
        .map(|(limit, cents)| Pick {
            answer: (limit, cents),
            title: match limit {
                0 => "None".into(),
                _ => format!("Up to {}", bytes(limit)),
            },
            note: match limit {
                0 if extra.stored > 0 => "Nothing more can be added. What is stored already goes on being paid for.".into(),
                0 => "Nothing can be added once the plan is full.".into(),
                _ => format!("{} a month when it’s full", dollars(cents)),
            },
        })
        .collect();
    words.yes = Some(("Save", None));
    words
}
/// Extra Storage ▸ Change…. `chosen`: another than today's to start with.
pub fn ask_limit(who: For, extra: ExtraStorage, chosen: Option<u64>, workspace: Workspace, at: At, cx: &mut App) {
    let words = limit_words(&extra, chosen.unwrap_or(extra.limit), &workspace.name);
    let asks = at.clone();
    ask_sheet::open(words, &at, cx, move |said, cx| {
        let Said::Answer((limit, cents)) = said else { return };
        if limit == extra.limit {
            return;
        }
        if limit < extra.limit {
            return doing(who, cx, move |c| c.set_storage_limit(&workspace.id, limit, None), |_, _| {});
        }
        let action = Action::RaiseStorageLimit { workspace: workspace.id.clone(), bytes: limit, cents };
        let reason = format!(
            "let {} store up to {} past its plan, for up to {} a month before tax",
            workspace.name,
            bytes(limit),
            dollars(cents)
        );
        begin(&who, cx);
        agreed(
            asks,
            action,
            &reason,
            cx,
            move |c, yes| c.set_storage_limit(&workspace.id, limit, Some(yes)),
            move |answer, cx| finished(&who, answer, cx, |_, _| {}),
        );
    });
}

/// The plans to change to, and none.
fn plan_words(billing: &Billing, workspace: &Workspace, next: Option<&str>) -> Words<Option<String>> {
    let now = billing.plan.as_ref();
    let on = |id: &str| now.is_some_and(|plan| plan.id == id);
    let mut words = Words::new(format!("Change {} Plan", super::whose(&workspace.name)), "You see what it costs before anything changes.");
    let mut plans: Vec<(String, String, u64)> = (billing.plans.iter())
        .map(|plan| (plan.id.clone(), plan.name.clone(), plan.price_cents))
        .collect();
    // Theirs, though nobody can start it any more.
    if let Some(plan) = now.filter(|now| plans.iter().all(|(id, ..)| *id != now.id)) {
        plans.push((plan.id.clone(), plan.name.clone(), plan.price_cents));
    }
    plans.sort_by_key(|(.., cents)| *cents);
    words.options = (plans.into_iter())
        .map(|(id, title, cents)| Pick {
            note: match on(&id) {
                true => format!("{} a month · What you have now", dollars(cents)),
                false => format!("{} a month", dollars(cents)),
            },
            title,
            answer: Some(id),
        })
        .collect();
    words.options.push(Pick { answer: None, title: "No Plan".into(), note: "You keep what you have until the end of what you paid for.".into() });
    let coming = match (billing.cancel_at_period_end, next) {
        (true, _) => None,
        (_, Some(next)) => Some(next),
        _ => now.map(|plan| plan.id.as_str()),
    };
    words.chosen = words.options.iter().position(|o| o.answer.as_deref() == coming).unwrap_or_default();
    words.yes = Some(("Continue", None));
    words
}
/// As a receipt writes it, cents and all.
fn exact(cents: u64) -> String {
    format!("${}.{:02}", cents / 100, cents % 100)
}
/// What the change costs and does, for the last yes. `links`: there are review
/// links.
fn quote_words(quote: &PlanQuote, from: &str, name: Option<&str>, workspace: &str, links: bool, day: &dyn Fn(Time) -> String) -> Words<()> {
    let on = day(quote.at);
    let monthly = format!("{} a month", exact(quote.monthly_cents));
    let over = quote.storage.used > quote.storage.limit;
    let footage = match over {
        true => format!(
            " It holds {} and {workspace} stores {}: some footage leaves the cloud after that, unless you make room.",
            bytes(quote.storage.limit),
            bytes(quote.storage.used)
        ),
        false => String::new(),
    };
    let (mut words, yes) = match (quote.when, name) {
        (When::Now, Some(name)) => {
            // What the due amount is made of, so its sum can be followed.
            let price = (quote.due_cents + quote.credited_cents).saturating_sub(quote.tax_cents);
            let mut rows = vec![Row::new(name, exact(price), "")];
            if quote.credited_cents > 0 {
                rows.push(Row::new(format!("Left of {from}"), format!("−{}", exact(quote.credited_cents)), ""));
            }
            if quote.tax_cents > 0 {
                rows.push(Row::new("Tax", exact(quote.tax_cents), ""));
            }
            rows.push(Row::new("Due Now", exact(quote.due_cents), ""));
            rows.push(Row::new("From Then On", monthly, ""));
            let text = format!("{name} starts today, with {} credits and {} of storage. Your card is charged now.", grouped(quote.credits as u64), bytes(quote.storage.limit));
            (Words::new(format!("Change to {name} for {}?", exact(quote.due_cents)), text).rows("", rows), "Pay and Change")
        }
        (_, Some(name)) if name == from => {
            (Words::new(format!("Keep {name}?"), format!("It goes on after {on}, at {monthly}.")), "Keep It")
        }
        (_, Some(name)) => {
            let links = match links && quote.plan.as_deref() != Some(super::AERO) {
                true => format!(" {name} has no review links, so they stop working 30 days later. Their comments stay."),
                false => String::new(),
            };
            let text = format!("You keep {from} until {on}, and nothing is charged now. Then it’s {name}, at {monthly}.{footage}{links}");
            (Words::new(format!("Change to {name} on {on}?"), text), "Change")
        }
        (_, None) => {
            let (footage, stay) = match links {
                true => ("footage leaves the cloud and review links stop", "The edits, their history and clients’ comments stay."),
                false => ("footage leaves the cloud", "The edits and their history stay."),
            };
            let text = format!("You keep {from} until {on}, and nothing more is charged. After that nothing new can be stored, and {footage} 30 days later. {stay}");
            (Words::new(format!("End {from} on {on}?"), text), "End Plan")
        }
    };
    words.yes = Some((yes, Some(())));
    words
}
/// Plan ▸ Change…. `chosen`: another than what is coming to start with.
pub fn ask_plan(
    who: For,
    billing: Billing,
    next: Option<String>,
    chosen: Option<Option<String>>,
    workspace: Workspace,
    at: At,
    cx: &mut App,
) {
    let mut words = plan_words(&billing, &workspace, next.as_deref());
    let coming = words.options.get(words.chosen).and_then(|now| now.answer.clone());
    if let Some(at) = chosen.and_then(|plan| words.options.iter().position(|o| o.answer == plan)) {
        words.chosen = at;
    }
    let asks = at.clone();
    ask_sheet::open(words, &at, cx, move |said, cx| {
        let Said::Answer(plan) = said else { return };
        if plan == coming {
            return;
        }
        let name = |id: &str| {
            let now = billing.plan.iter().map(|p| (&p.id, &p.name));
            let mut all = now.chain(billing.plans.iter().map(|p| (&p.id, &p.name)));
            all.find(|(known, _)| *known == id).map(|(_, name)| name.clone())
        };
        let from = billing.plan.as_ref().map(|p| p.name.clone()).unwrap_or_default();
        let to = plan.as_deref().and_then(name);
        let (of, wanted) = (workspace.id.clone(), plan.clone());
        let quoted = move |c: &pm_cloud_client::Cloud| {
            let links = super::review_links::read(c, &of).is_ok_and(|all| !all.is_empty());
            Ok((c.plan_quote(&of, wanted.as_deref())?, links))
        };
        doing(who.step(), cx, quoted, move |(quote, links), cx| {
            let words = quote_words(&quote, &from, to.as_deref(), &workspace.name, links, &super::day);
            let sign = asks.clone();
            cx.defer(move |cx| {
                ask_sheet::open(words, &asks, cx, move |said, cx| {
                    if said == Said::Answer(()) {
                        change_plan(who, quote, to, workspace, sign, cx);
                    }
                });
            });
        });
    });
}
fn change_plan(who: For, quote: PlanQuote, name: Option<String>, workspace: Workspace, at: At, cx: &mut App) {
    let (Some(token), Some(plan)) = (quote.quote, quote.plan.clone()) else {
        let call = move |c: &pm_cloud_client::Cloud| c.change_plan(&workspace.id, quote.plan.as_deref(), None);
        return doing(who, cx, call, |_, _| {});
    };
    let action = Action::ChangePlan { workspace: workspace.id.clone(), plan: plan.clone(), cents: quote.due_cents };
    let reason = format!("pay {} and change {} to {}", exact(quote.due_cents), workspace.name, name.unwrap_or_default());
    begin(&who, cx);
    agreed(
        at,
        action,
        &reason,
        cx,
        move |c, yes| c.change_plan(&workspace.id, Some(&plan), Some((&token, yes))),
        move |answer, cx| {
            finished(&who, answer, cx, |change, cx| {
                // The bank wants the person to say so there as well.
                if let PlanChange::Confirm { url } = change
                    && visit(&who, &url, cx)
                {
                    who.told().done(json!({"opened": PAYMENT_PAGE}));
                }
            })
        },
    );
}
/// Opens a page of the payment company's in the browser.
pub fn visit(who: &For, url: &str, cx: &mut App) -> bool {
    let opened = crate::cloud::billing_url(url).is_some_and(|url| crate::platform::open_url(&url));
    if !opened {
        show_failure(who, "Powermove couldn’t open your browser. Try again.", cx);
    }
    opened
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_cloud_client::wire::billing::PlanStorage;
    fn extra(limit: u64, stored: u64) -> ExtraStorage {
        ExtraStorage {
            limit: limit * GB,
            limit_cents: monthly_cents(limit * GB, 2.5),
            most: 1_000 * GB,
            stored: stored * GB,
            stored_cents: monthly_cents(stored * GB, 2.5),
            balance_cents: 0,
            paid_until: Some(Time(0)),
            cents_per_gb: Some(2.5),
            disputed: false,
            payment: None,
        }
    }
    #[test]
    fn a_limit_is_space_with_its_price_and_never_past_what_is_allowed() {
        let words = limit_words(&extra(300, 0), 300 * GB, "Studio");
        let titles: Vec<&str> = words.options.iter().map(|o| o.title.as_str()).collect();
        assert_eq!(titles, ["None", "Up to 100 GB", "Up to 250 GB", "Up to 300 GB", "Up to 500 GB", "Up to 1 TB"]);
        assert_eq!(words.options[words.chosen].answer, (300 * GB, 750));
        assert_eq!(words.options[5].note, "$25 a month when it’s full");
        assert!(words.text.starts_with("2.5¢ a GB a month plus tax"), "{}", words.text);
        assert_eq!(limit_words(&extra(333, 0), 333 * GB, "Studio").options[3].note, "$8.33 a month when it’s full");
    }
    #[test]
    fn what_nobody_pays_for_is_given_no_price() {
        let day = |_: Time| "Jan 12".to_owned();
        assert_eq!(extra_line(&extra(0, 3), false, &day), "3 GB more than fits without a plan is stored now. Nobody is charged for it.");
        assert_eq!(extra_line(&extra(0, 3), true, &day), "3 GB past the plan is stored now. Nobody is charged for it.");
        let paid = ExtraStorage { balance_cents: 5, ..extra(0, 100) };
        assert_eq!(extra_line(&paid, true, &day), "100 GB of it is used now, $2.50 a month. Paid until Jan 12.");
        assert_eq!(extra_line(&extra(300, 0), true, &day), "Room past the plan, paid for by what is stored.");
    }
    /// The server's test reads the same prices.
    #[test]
    fn every_size_costs_what_the_server_says() {
        let list: Value = serde_json::from_str(include_str!(
            "../../../../../../packages/registry/test/fixtures/storage-prices.json"
        ))
        .unwrap();
        let per_gb = list["centsPerGb"].as_f64().unwrap();
        let prices: Vec<(u64, u64)> = serde_json::from_value(list["prices"].clone()).unwrap();
        for (gb, cents) in &prices {
            assert_eq!(monthly_cents(gb * GB, per_gb), *cents, "{gb} GB");
        }
        assert!(SIZES.iter().all(|size| prices.iter().any(|(gb, _)| gb == size)));
    }
    fn quote(when: When, plan: Option<&str>) -> PlanQuote {
        PlanQuote {
            plan: plan.map(str::to_owned),
            monthly_cents: 1999,
            credits: 2000.,
            storage: PlanStorage { used: 12 * GB, limit: 10 * GB },
            when,
            at: Time(0),
            due_cents: 1487,
            credited_cents: 612,
            tax_cents: 100,
            quote: (when == When::Now).then(|| "q".into()),
        }
    }
    #[test]
    fn a_change_says_exactly_what_is_paid_and_when() {
        let day = |_: Time| "Jan 12".to_owned();
        let now = quote_words(&quote(When::Now, Some("aero")), "Aerolite", Some("Aero"), "Mine", false, &day);
        assert_eq!(now.title, "Change to Aero for $14.87?");
        let rows: Vec<(&str, &str)> = now.parts[0].rows.iter().map(|r| (&*r.label, &*r.value)).collect();
        assert_eq!(rows, [("Aero", "$19.99"), ("Left of Aerolite", "−$6.12"), ("Tax", "$1.00"), ("Due Now", "$14.87"), ("From Then On", "$19.99 a month")]);
        let later = quote_words(&quote(When::PeriodEnd, Some("aerolite")), "Aero", Some("Aerolite"), "Mine", false, &day);
        assert_eq!(later.title, "Change to Aerolite on Jan 12?");
        assert!(later.text.contains("nothing is charged now") && later.text.contains("stores 12 GB"));
        let end = quote_words(&quote(When::PeriodEnd, None), "Aero", None, "Mine", false, &day);
        assert_eq!((&*end.title, end.yes.unwrap().0), ("End Aero on Jan 12?", "End Plan"));
    }
    #[test]
    fn paying_less_says_that_review_links_stop() {
        let day = |_: Time| "Jan 12".to_owned();
        let says = |when, plan: Option<&str>, name: Option<&str>, links| quote_words(&quote(when, plan), "Aero", name, "Mine", links, &day).text;
        let less = says(When::PeriodEnd, Some("aerolite"), Some("Aerolite"), true);
        assert!(less.ends_with("Aerolite has no review links, so they stop working 30 days later. Their comments stay."), "{less}");
        let none = says(When::PeriodEnd, None, None, true);
        assert!(none.ends_with("footage leaves the cloud and review links stop 30 days later. The edits, their history and clients’ comments stay."), "{none}");
        // Not where there are none, or where they go on.
        for text in [says(When::PeriodEnd, Some("aerolite"), Some("Aerolite"), false), says(When::PeriodEnd, None, None, false), says(When::PeriodEnd, Some("aero"), Some("Aero"), true)] {
            assert!(!text.contains("review links"), "{text}");
        }
    }
    #[test]
    fn what_leaves_the_cloud_is_called_what_it_is() {
        let ending = |plan: Option<&str>, used: u64, links: u64, why: &str, at: &str| {
            let storage: Storage = serde_json::from_value(json!({
                "used": used * GB, "uploading": 0, "held": 0, "limit": if plan.is_some() { 10 * GB } else { 0 }, "ending": {"at": at, "why": why}, "extra": null,
            })).unwrap();
            let fake = pm_cloud_client::Cloud::new(std::sync::Arc::new(super::super::fake::Fake::studio()));
            let at = Workspace { plan: plan.map(str::to_owned), ..fake.workspaces().unwrap()[0].clone() };
            let one = storage_rows(&storage, &at, links * GB, &|_| "Jan 12".to_owned()).remove(0);
            (one["label"].as_str().unwrap().to_owned(), one["detail"].as_str().unwrap().to_owned())
        };
        let (later, before) = ("2100-01-12T09:00:00.000Z", "2020-01-12T09:00:00.000Z");
        let (label, line) = ending(Some("aerolite"), 12, 5, "plan", later);
        assert_eq!((&*label, &*line), ("Review Videos Leave the Cloud on Jan 12", "The workspace’s plan has no review links. Clients can watch them until then. Their comments stay."));
        assert_eq!(ending(Some("aerolite"), 12, 5, "plan", before).0, "Review Videos Are Leaving the Cloud");
        assert!(ending(None, 5, 5, "plan", later).1.starts_with("The workspace has no plan any more."));
        // More goes than what was sent, or something else.
        for (plan, used, links, why) in [(Some("aerolite"), 20, 5, "plan"), (None, 20, 5, "plan"), (Some("aero"), 12, 5, "plan"), (Some("aerolite"), 12, 5, "extra"), (Some("aerolite"), 12, 0, "plan")] {
            assert_eq!(ending(plan, used, links, why, later).0, "Footage Leaves the Cloud on Jan 12");
        }
    }
}
