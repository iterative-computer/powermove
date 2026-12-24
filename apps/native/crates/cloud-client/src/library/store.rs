//! The Store extensions of a Library: only which ones, never their files.
//! Each Mac installs them from the Store itself, which asks what it asks.
use crate::wire::{Uuid, library::StoreItem};

/// What brings this Mac and the list together.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Plan {
    /// The list as this Mac changed it, when it did.
    pub list: Option<Vec<StoreItem>>,
    /// In the list and not here, or here in another release.
    pub install: Vec<StoreItem>,
    /// Taken out of the list on another Mac.
    pub remove: Vec<Uuid>,
}
/// `before`: what was here when the two were last the same. What changed here
/// since goes into the list; where nothing did, the list says.
pub(super) fn plan(before: &[StoreItem], here: &[StoreItem], list: &[StoreItem]) -> Plan {
    let find = |of: &[StoreItem], repo: &Uuid| of.iter().find(|x| x.repo_id == *repo).cloned();
    let (mut now, mut out) = (vec![], Plan::default());
    for there in list {
        let repo = &there.repo_id;
        match (find(before, repo), find(here, repo)) {
            (Some(_), None) => {}
            (None, None) => {
                out.install.push(there.clone());
                now.push(there.clone());
            }
            // Two Macs that never compared: the list stays until one of them
            // moves on.
            (was, Some(here)) if was.as_ref() == Some(&here) || was.is_none() => {
                if here.release != there.release {
                    out.install.push(there.clone());
                }
                now.push(there.clone());
            }
            (_, Some(here)) => now.push(here),
        }
    }
    for here in here.iter().filter(|here| find(list, &here.repo_id).is_none()) {
        match find(before, &here.repo_id) {
            // Edited since: like any edit, it outlives a removal elsewhere.
            Some(was) if was.edited || !here.edited => out.remove.push(here.repo_id.clone()),
            _ => now.push(here.clone()),
        }
    }
    out.list = (now != list).then_some(now);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(repo: u8, release: u8, edited: bool) -> StoreItem {
        let id = |n: u8| Uuid::new(format!("00000000-0000-4000-8000-0000000000{n:02}")).unwrap();
        StoreItem { repo_id: id(repo), release: id(release), edited }
    }
    #[test]
    fn what_changed_here_goes_out_and_the_rest_comes_in() {
        let (one, two, three) = (item(1, 1, false), item(2, 1, false), item(3, 1, false));
        // Two Macs join with one of their own each and one in common.
        let list = [one.clone(), two.clone()];
        let first = plan(&[], &[two.clone(), three.clone()], &list);
        assert_eq!(first.list, Some(vec![one.clone(), two.clone(), three.clone()]));
        assert_eq!((first.install, first.remove), (vec![one.clone()], vec![]));
        // Not installed yet isn't removed.
        let all = [one.clone(), two.clone(), three.clone()];
        let here = [two.clone(), three.clone()];
        let still = plan(&here, &here, &all);
        assert_eq!((still.list, still.install), (None, vec![one.clone()]));
        // Removed here, then there.
        let gone = plan(&all, &here, &all);
        assert_eq!((gone.list, gone.install), (Some(here.to_vec()), vec![]));
        let gone = plan(&all, &all, &here);
        assert_eq!((gone.list, gone.remove), (None, vec![one.repo_id.clone()]));
        // An update here goes out; one elsewhere is to install.
        let newer = item(2, 2, false);
        let up = plan(&here, &[newer.clone(), three.clone()], &here);
        assert_eq!((up.list, up.install), (Some(vec![newer.clone(), three.clone()]), vec![]));
        let up = plan(&here, &here, &[newer.clone(), three.clone()]);
        assert_eq!((up.list, up.install), (None, vec![newer]));
        // Edited here while it was removed there: it stays, and is listed.
        let edited = item(2, 1, true);
        let kept = plan(&here, &[edited.clone(), three.clone()], &[three.clone()]);
        assert_eq!((kept.list, kept.remove), (Some(vec![three, edited]), vec![]));
    }
}
