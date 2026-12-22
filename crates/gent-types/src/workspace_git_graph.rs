use serde::{Deserialize, Serialize};

pub const WORKSPACE_GIT_GRAPH_COLORS: u32 = 12;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkspaceGitGraphScope {
    All,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(untagged)]
pub enum WorkspaceGitGraphRefs {
    Scope(WorkspaceGitGraphScope),
    Names(Vec<String>),
}

impl Default for WorkspaceGitGraphRefs {
    fn default() -> Self {
        Self::Scope(WorkspaceGitGraphScope::All)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkspaceGitGraphRefKind {
    Head,
    LocalBranch,
    RemoteBranch,
    Tag,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceGitGraphRef {
    pub name: String,
    pub kind: WorkspaceGitGraphRefKind,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkspaceGitGraphEdgeKind {
    Straight,
    Fork,
    Merge,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceGitGraphEdge {
    pub from: u32,
    pub to: u32,
    pub kind: WorkspaceGitGraphEdgeKind,
    pub color: u32,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceGitGraphRow {
    pub hash: String,
    pub short_hash: String,
    pub parents: Vec<String>,
    pub author_name: String,
    pub author_email: String,
    pub authored_at: String,
    pub subject: String,
    pub refs: Vec<WorkspaceGitGraphRef>,
    pub lane: u32,
    pub color: u32,
    pub edges: Vec<WorkspaceGitGraphEdge>,
}

#[cfg(test)]
mod tests {
    use super::{WorkspaceGitGraphRefs, WorkspaceGitGraphScope};
    use serde_json::json;

    #[test]
    fn refs_are_the_word_all_or_a_list_of_names() {
        assert_eq!(
            serde_json::from_value::<WorkspaceGitGraphRefs>(json!("all")).unwrap(),
            WorkspaceGitGraphRefs::Scope(WorkspaceGitGraphScope::All)
        );
        assert_eq!(
            serde_json::from_value::<WorkspaceGitGraphRefs>(json!(["main", "origin/main"]))
                .unwrap(),
            WorkspaceGitGraphRefs::Names(vec!["main".into(), "origin/main".into()])
        );
        assert!(serde_json::from_value::<WorkspaceGitGraphRefs>(json!("everything")).is_err());
        assert_eq!(
            serde_json::to_value(WorkspaceGitGraphRefs::default()).unwrap(),
            json!("all")
        );
    }
}
