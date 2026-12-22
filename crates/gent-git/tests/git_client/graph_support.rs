use std::{
    collections::BTreeMap,
    fmt::Write as _,
    io::Write as _,
    path::Path,
    process::{Command, Stdio},
};

use gent_types::{
    WorkspaceGitFailure, WorkspaceGitGraphEdgeKind as Kind, WorkspaceGitGraphRefs as Refs,
    WorkspaceGitGraphRow as Row, WorkspaceGitOperation as Operation, WorkspaceGitResult,
};

use crate::support::Fixture;

pub struct Page {
    pub rows: Vec<Row>,
    pub cursor: Option<String>,
    pub refs_version: String,
}

pub fn read(
    root: &Path,
    limit: u32,
    cursor: Option<String>,
    refs: Refs,
    search: Option<&str>,
) -> Result<Page, WorkspaceGitFailure> {
    match gent_git::execute(
        root,
        &Operation::Graph {
            limit,
            cursor,
            refs,
            search: search.map(str::to_owned),
        },
    )? {
        WorkspaceGitResult::Graph {
            rows,
            cursor,
            refs_version,
        } => Ok(Page {
            rows,
            cursor,
            refs_version,
        }),
        other => panic!("expected a graph, got {other:?}"),
    }
}

pub fn first(root: &Path, limit: u32) -> Page {
    read(root, limit, None, Refs::default(), None).unwrap()
}

pub fn paged(root: &Path, limit: u32, refs: &Refs, search: Option<&str>) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut cursor = None;
    loop {
        let page = read(root, limit, cursor, refs.clone(), search).unwrap();
        assert!(page.rows.len() <= limit as usize);
        rows.extend(page.rows);
        match page.cursor {
            Some(next) => cursor = Some(next),
            None => return rows,
        }
    }
}

pub fn commit(fixture: &Fixture, message: &str) -> String {
    fixture.git(&["commit", "--quiet", "--allow-empty", "-m", message]);
    fixture.git(&["rev-parse", "HEAD"]).trim().to_owned()
}

pub fn merge(fixture: &Fixture, branches: &[&str], message: &str) {
    let mut args = vec!["merge", "--quiet", "--no-ff", "-m", message];
    args.extend_from_slice(branches);
    fixture.git(&args);
}

pub fn row<'a>(rows: &'a [Row], subject: &str) -> &'a Row {
    rows.iter()
        .find(|row| row.subject == subject)
        .unwrap_or_else(|| panic!("no row {subject}"))
}

pub fn width(rows: &[Row]) -> u32 {
    rows.iter()
        .flat_map(|row| row.edges.iter().flat_map(|edge| [edge.from, edge.to]))
        .chain(rows.iter().map(|row| row.lane))
        .max()
        .map_or(0, |lane| lane + 1)
}

pub fn check(rows: &[Row]) {
    let mut open = BTreeMap::<u32, (String, u32)>::new();
    for row in rows {
        let top = row
            .edges
            .iter()
            .filter(|edge| edge.kind != Kind::Merge)
            .map(|edge| (edge.from, edge.color))
            .collect::<BTreeMap<_, _>>();
        let expected = open
            .iter()
            .map(|(lane, (_, color))| (*lane, *color))
            .collect::<BTreeMap<_, _>>();
        assert_eq!(top, expected, "lanes entering {}", row.subject);
        let mut next = BTreeMap::new();
        for edge in &row.edges {
            match edge.kind {
                Kind::Straight => {
                    assert_eq!(edge.from, edge.to);
                    assert_ne!(
                        open[&edge.from].0, row.hash,
                        "{} passes its own lane",
                        row.subject
                    );
                    next.insert(edge.to, open[&edge.from].clone());
                }
                Kind::Fork => {
                    assert_eq!(
                        open[&edge.from].0, row.hash,
                        "{} forks a wrong lane",
                        row.subject
                    );
                    assert_eq!(edge.to, row.lane);
                    if edge.from == row.lane {
                        assert_eq!(edge.color, row.color);
                    }
                }
                Kind::Merge => {}
            }
        }
        let mut parents = Vec::<&String>::new();
        for parent in &row.parents {
            if !parents.contains(&parent) {
                parents.push(parent);
            }
        }
        let merges = row
            .edges
            .iter()
            .filter(|edge| edge.kind == Kind::Merge)
            .collect::<Vec<_>>();
        assert_eq!(
            merges.len(),
            parents.len(),
            "parent edges of {}",
            row.subject
        );
        for (edge, parent) in merges.into_iter().zip(parents) {
            assert_eq!(edge.from, row.lane);
            let awaited = next
                .entry(edge.to)
                .or_insert_with(|| ((*parent).clone(), edge.color));
            assert_eq!(
                &awaited.0, parent,
                "{} sends a parent into a busy lane",
                row.subject
            );
            assert_eq!(awaited.1, edge.color);
        }
        open = next;
    }
    assert!(
        open.is_empty(),
        "lanes left open after the last commit: {open:?}"
    );
}

#[derive(Default)]
pub struct History {
    stream: String,
    marks: u32,
}

impl History {
    pub fn commit(&mut self, reference: &str, parents: &[u32], message: &str) -> u32 {
        self.marks += 1;
        let mark = self.marks;
        let time = 1_700_000_000 + u64::from(mark) * 60;
        let _ = write!(
            self.stream,
            "commit {reference}\nmark :{mark}\nauthor Gent Test <gent@example.invalid> {time} +0000\ncommitter Gent Test <gent@example.invalid> {time} +0000\ndata {}\n{message}\n",
            message.len()
        );
        if let Some((first, rest)) = parents.split_first() {
            let _ = writeln!(self.stream, "from :{first}");
            for parent in rest {
                let _ = writeln!(self.stream, "merge :{parent}");
            }
        }
        mark
    }

    pub fn reset(&mut self, reference: &str, mark: u32) {
        let _ = write!(self.stream, "reset {reference}\nfrom :{mark}\n\n");
    }

    pub fn import(&self, root: &Path) {
        let mut child = Command::new("git")
            .args(["fast-import", "--quiet"])
            .current_dir(root)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(self.stream.as_bytes())
            .unwrap();
        assert!(child.wait().unwrap().success());
    }
}
