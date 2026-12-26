//! Which cloud a project file is shared in, said in the file itself beside its
//! project ([`MEMBER`]): the one thing about it that another app sees too,
//! with a cloud of its own. It names the project it is about, so a copy,
//! which is another project, says nothing.
use crate::{SavePlan, model::str_of, session::SessionSave};
use pm_model::{Map, Node, Value};

/// The envelope's member.
pub const MEMBER: &str = "cloud";

/// The cloud that `extra`, of a project file, names for the project `root`.
pub(crate) fn named(extra: &Map, root: Option<&Node>) -> Option<String> {
    let says = extra.get(MEMBER)?;
    let of = |member| says.get(member).and_then(Value::as_str);
    let its = str_of(root?.get("id")?)?;
    of("name").filter(|_| of("project") == Some(its)).map(str::to_owned)
}

impl SavePlan {
    /// Has the file this writes say that its project is shared in `cloud`.
    fn shared_in(&mut self, cloud: &str) {
        let root = self.document.root();
        let id = root.and_then(|root| str_of(root.get("id")?)).map(str::to_owned);
        let Some(id) = id.filter(|_| named(&self.extra, root).as_deref() != Some(cloud)) else { return };
        let says = [("name", cloud), ("project", &id)];
        let says: Map = says.into_iter().map(|(member, said)| (member.into(), said.into())).collect();
        self.extra.insert(MEMBER, Value::from(says));
        self.write_anyway();
    }
}
impl SessionSave {
    /// See [`SavePlan::shared_in`]; every later save keeps it.
    pub fn shared_in(&mut self, cloud: &str) {
        self.plan.shared_in(cloud);
    }
}
