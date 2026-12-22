//! Linux can exercise the actual shell's pure resolver without linking the
//! macOS-only pm-shell crate. This compiles its source in place, never a copy or
//! alternative dispatcher. Command effects and AppKit focus still need macOS.
#[path = "../../shell/src/keyboard.rs"]
#[allow(dead_code)]
pub mod production;
use production::{Binding, Effect, Key, Resolver};

const CONTEXTS: &[&str] = &[
    "normal",
    "held",
    "extra-modifier",
    "input",
    "contenteditable",
    "prior-decline",
    "key-up",
];
/// The shipped binding with this id is `binding`, and the real resolver routes
/// its key as its flags say in every context.
pub fn check(binding: &Binding) -> Result<(), String> {
    let real = production::shipped()
        .into_iter()
        .find(|b| b.id == binding.id)
        .ok_or("not shipped")?;
    if real != *binding {
        return Err(format!("is {real:?}, recorded {binding:?}"));
    }
    CONTEXTS
        .iter()
        .try_for_each(|context| route(binding, context))
}
fn route(binding: &Binding, context: &str) -> Result<(), String> {
    let mut resolver = Resolver::new();
    resolver.bindings = vec![binding.clone()];
    let mut key = Key {
        token: 73,
        chord: binding.chord.clone(),
        field: false,
        repeat: false,
        up: false,
        compat: false,
    };
    let expected = match context {
        "normal" => true,
        "held" => {
            key.repeat = true;
            binding.repeat
        }
        "input" | "contenteditable" => {
            key.field = true;
            binding.in_fields
        }
        "key-up" => {
            key.up = true;
            false
        }
        "extra-modifier" => {
            let modifier = ["alt", "shift", "ctrl", "cmd"]
                .into_iter()
                .find(|m| !binding.chord.split('+').any(|p| p == *m))
                .ok_or("no unused modifier")?;
            key.chord = format!("{modifier}+{}", key.chord);
            binding.loose
        }
        "prior-decline" => {
            let mut prior = binding.clone();
            prior.id = "synthetic.decline".into();
            prior.command = "synthetic.decline".into();
            prior.priority -= 1;
            resolver.bindings.push(prior);
            true
        }
        _ => return Err("unknown routing context".into()),
    };
    let mut effects = resolver.submit(key);
    if context == "prior-decline" {
        assert!(
            matches!(&effects[..],[Effect::Dispatch{command,..}] if command=="synthetic.decline")
        );
        effects = resolver.resolve(73, false);
    }
    if expected {
        assert!(
            matches!(&effects[..],[Effect::Dispatch{token:73,command,args,..}] if command==&binding.command && *args==binding.args),
            "{} {context}: {effects:?}",
            binding.id
        );
        let next = resolver.resolve(73, true);
        assert!(
            !next
                .iter()
                .any(|effect| matches!(effect, Effect::Dispatch { .. })),
            "no double execution"
        );
    } else {
        assert_eq!(
            effects,
            vec![Effect::Replay(73)],
            "{} {context}",
            binding.id
        );
        assert!(resolver.replayed(73).is_empty());
    }
    // Exercise the physical-key production entry without substituting it for
    // keyboard-layout/IME verification on macOS.
    assert_eq!(production::physical_fallback("!".into(), 18, true), "1");
    Ok(())
}
