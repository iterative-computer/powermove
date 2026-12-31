//! What a kept fix changed, written down beside the notes: while it stands,
//! its note is done. Undone, or replaced by something else, it isn't.
use pm_model::{Node, NodeKind, Value, json::to_canonical_string};
use serde::{Deserialize, Serialize};

/// One step into a project: a member, or the item of a list that has this id.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Step {
    Member(String),
    Item(String),
}
/// A value as canonical JSON; `None` where there was none. What came or went
/// as a whole is known by being there: its own values are free to change.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Mark {
    at: Vec<Step>,
    was: Option<String>,
    is: Option<String>,
}
#[derive(Clone, Copy, Debug, PartialEq)]
enum Stands {
    Yes,
    /// It is as it was before.
    Undone,
    Replaced,
}

fn item_id(item: &Value) -> Option<String> {
    item.get("id")?.as_str().map(str::to_owned)
}
fn ids(list: &Value) -> Option<Vec<(String, &Value)>> {
    list.as_array()?.iter().map(|item| Some((item_id(item)?, item))).collect()
}
/// Every value that differs between two forms of a project.
pub fn marks(was: &Value, is: &Value) -> Vec<Mark> {
    let mut out = vec![];
    differing(was, is, &mut vec![], &mut out);
    out
}
fn differing(was: &Value, is: &Value, at: &mut Vec<Step>, out: &mut Vec<Mark>) {
    let mut inside = |step: Step, sides: [Option<&Value>; 2], at: &mut Vec<Step>| {
        at.push(step);
        match sides {
            [Some(was), Some(is)] => differing(was, is, at, out),
            [was, is] => out.push(Mark { at: at.clone(), was: was.map(|_| String::new()), is: is.map(|_| String::new()) }),
        }
        at.pop();
    };
    if let (Value::Object(a), Value::Object(b)) = (was, is) {
        for (key, value) in a.iter() {
            inside(Step::Member(key.to_string_lossy()), [Some(value), b.get_key(key)], at);
        }
        for (key, value) in b.iter().filter(|(key, _)| a.get_key(key).is_none()) {
            inside(Step::Member(key.to_string_lossy()), [None, Some(value)], at);
        }
    } else if let (Some(a), Some(b)) = (ids(was), ids(is))
        && !(a.is_empty() && b.is_empty())
    {
        let find = |list: &[(String, &Value)], id: &str| list.iter().position(|(one, _)| one == id);
        for (id, value) in &a {
            inside(Step::Item(id.clone()), [Some(value), find(&b, id).map(|n| b[n].1)], at);
        }
        for (id, value) in b.iter().filter(|(id, _)| find(&a, id).is_none()) {
            inside(Step::Item(id.clone()), [None, Some(value)], at);
        }
    } else {
        let [was, is] = [was, is].map(to_canonical_string);
        if was != is {
            out.push(Mark { at: at.clone(), was: Some(was), is: Some(is) });
        }
    }
}

fn step<'a>(node: &'a Node, step: &Step) -> Option<&'a Node> {
    match step {
        Step::Member(key) => node.get(key),
        Step::Item(id) => (0..).map_while(|n| node.at(n)).find(|item| {
            matches!(item.get("id").map(Node::kind), Some(NodeKind::String(one)) if one.to_string_lossy() == *id)
        }),
    }
}
impl Mark {
    fn stands(&self, root: &Node) -> Stands {
        let Some((last, above)) = self.at.split_last() else { return Stands::Replaced };
        // What it is part of is gone.
        let Some(above) = above.iter().try_fold(root, step) else { return Stands::Replaced };
        let now = step(above, last);
        match (&self.was, &self.is, now) {
            (None, _, now) => if now.is_some() { Stands::Yes } else { Stands::Undone },
            (_, None, now) => if now.is_none() { Stands::Yes } else { Stands::Undone },
            (_, _, None) => Stands::Replaced,
            (Some(was), Some(is), Some(now)) => match to_canonical_string(&now.to_value()) {
                now if now == *is => Stands::Yes,
                now if now == *was => Stands::Undone,
                _ => Stands::Replaced,
            },
        }
    }
}
/// Nothing of it was undone, and not all of it replaced.
pub fn stands(marks: &[Mark], root: &Node) -> bool {
    let now: Vec<_> = marks.iter().map(|mark| mark.stands(root)).collect();
    !now.contains(&Stands::Undone) && (now.is_empty() || now.contains(&Stands::Yes))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(text: &str, opacity: &str, more: &str) -> Value {
        let json = format!(r#"{{"comps":{{"main":{{"id":"main","layers":[{{"id":"t","d":{{"text":"{text}"}},"p":{{"opacity":{opacity}}}}}{more}]}}}}}}"#);
        pm_model::json::parse(&json).unwrap()
    }
    fn holds(marks: &[Mark], now: &Value) -> bool {
        stands(marks, &Node::from_value(now.clone(), 1))
    }

    #[test]
    fn a_fix_stands_until_it_is_undone_or_replaced() {
        let logo = r#",{"id":"logo","d":{}}"#;
        let was = project("Anna", "50", "");
        let is = project("Hannah", "80", "");
        let marks = marks(&was, &is);
        let kept: Vec<Mark> = serde_json::from_str(&serde_json::to_string(&marks).unwrap()).unwrap();
        assert_eq!((marks.len(), &kept), (2, &marks));
        assert!(holds(&marks, &is));
        assert!(holds(&marks, &project("Hannah", "80", logo)), "work beside it");
        assert!(holds(&marks, &project("Hannah", "90", "")), "one of two values set anew");
        assert!(!holds(&marks, &was));
        assert!(!holds(&marks, &project("Anna", "80", "")), "half of it undone");
        assert!(!holds(&marks, &project("Hana", "90", "")), "all of it replaced");
        assert!(!holds(&marks, &pm_model::json::parse(r#"{"comps":{"main":{"layers":[]}}}"#).unwrap()), "its layer went");
    }
    #[test]
    fn what_came_or_went_is_known_by_being_there() {
        let logo = |x: u32| format!(r#",{{"id":"logo","d":{{"x":{x}}}}}"#);
        let (without, with) = (project("Anna", "50", ""), project("Anna", "50", &logo(1)));
        let (came, went) = (marks(&without, &with), marks(&with, &without));
        assert!(holds(&came, &with) && holds(&came, &project("Anna", "50", &logo(2))) && !holds(&came, &without));
        assert!(holds(&went, &without) && !holds(&went, &with));
    }
}
