use gent_types::{
    WorkspaceGitErrorCode, WorkspaceGitFailure, WorkspaceGitGraphRefs as Refs,
    WorkspaceGitGraphRow as Row, WorkspaceGitResult,
};

use crate::{
    commit_graph,
    graph_cursor::{Cursor, fingerprint},
    graph_layout::{Layout, Placement},
    graph_refs::{DECORATIONS, labels, refs_version},
    repository::Repository,
    runner::{Git, git},
    stream,
};

pub const MAX_GRAPH_PAGE: u32 = 1_000;

const FIELDS: &str = "%H%x1f%h%x1f%P%x1f%an%x1f%ae%x1f%aI%x1f%D%x1f%s";
const FIELD_COUNT: usize = 8;

#[derive(Clone, Copy, Debug)]
pub struct GraphRead<'a> {
    pub limit: u32,
    pub cursor: Option<&'a str>,
    pub refs: &'a Refs,
    pub search: Option<&'a str>,
}

pub fn graph(
    repository: &Repository,
    request: &GraphRead<'_>,
    known_refs_version: Option<String>,
) -> Result<WorkspaceGitResult, WorkspaceGitFailure> {
    if let Refs::Names(names) = request.refs {
        names.iter().try_for_each(|name| require_ref_name(name))?;
    }
    let limit = request.limit.clamp(1, MAX_GRAPH_PAGE) as usize;
    let version = match known_refs_version {
        Some(version) => version,
        None => refs_version(repository)?,
    };
    let search = request
        .search
        .map(str::trim)
        .filter(|search| !search.is_empty())
        .map(str::to_lowercase);
    let query = query(request.refs, search.as_deref());
    let mut cursor = match request.cursor {
        Some(text) => resume(text, &version, &query)?,
        None => Cursor {
            refs_version: version.clone(),
            query,
            skip: 0,
            layout: Layout::default(),
        },
    };
    let read = if let Some(search) = &search {
        matching(repository, request.refs, search, limit, &mut cursor)
    } else {
        commit_graph::prepare_graph(repository);
        page(repository, request.refs, limit, &mut cursor)
    };
    let (rows, more) = read.map_err(|failure| unknown_ref(failure, request.refs))?;
    Ok(WorkspaceGitResult::Graph {
        rows,
        cursor: more.then(|| cursor.encode()),
        refs_version: version,
    })
}

fn query(refs: &Refs, search: Option<&str>) -> String {
    let names = match refs {
        Refs::Scope(_) => vec!["\u{1}all"],
        Refs::Names(names) => names.iter().map(String::as_str).collect(),
    };
    fingerprint(names.into_iter().chain(["\u{2}", search.unwrap_or("")]))
}

fn resume(text: &str, version: &str, query: &str) -> Result<Cursor, WorkspaceGitFailure> {
    let cursor = Cursor::decode(text)?;
    if cursor.query != query {
        return Err(invalid(
            "the graph cursor belongs to another filter or search",
        ));
    }
    if cursor.refs_version != version {
        return Err(WorkspaceGitFailure::new(
            WorkspaceGitErrorCode::GraphChanged,
            "branches or tags changed since the first page was read",
        ));
    }
    Ok(cursor)
}

fn require_ref_name(name: &str) -> Result<(), WorkspaceGitFailure> {
    if name.is_empty()
        || name.starts_with('-')
        || name.len() > 1024
        || name.contains("..")
        || name.contains("@{")
        || name
            .chars()
            .any(|value| value.is_control() || " ~^:?*[\\".contains(value))
    {
        return Err(invalid(format!("{name:?} is not a branch, tag or HEAD")));
    }
    Ok(())
}

fn unknown_ref(failure: WorkspaceGitFailure, refs: &Refs) -> WorkspaceGitFailure {
    if matches!(refs, Refs::Names(_))
        && (failure.message.contains("bad revision")
            || failure.message.contains("unknown revision"))
    {
        return invalid(format!("{}: not a branch, tag or HEAD", failure.message));
    }
    failure
}

fn invalid(message: impl Into<String>) -> WorkspaceGitFailure {
    WorkspaceGitFailure::new(WorkspaceGitErrorCode::InvalidRequest, message)
}

fn walk(refs: &Refs, skip: u64, format: &str) -> Git {
    let walk = git([
        "log".to_owned(),
        "--topo-order".to_owned(),
        "--no-color".to_owned(),
        "--no-show-signature".to_owned(),
        "-z".to_owned(),
        format!("--format={format}"),
        format!("--skip={skip}"),
    ])
    .args(DECORATIONS.iter().copied());
    match refs {
        Refs::Scope(_) => walk.args([
            "--exclude=refs/*",
            "--all",
            "--branches",
            "--remotes",
            "--tags",
        ]),
        Refs::Names(names) => walk.args(["--stdin"]).stdin(names.join("\n") + "\n"),
    }
}

fn page(
    repository: &Repository,
    refs: &Refs,
    limit: usize,
    cursor: &mut Cursor,
) -> Result<(Vec<Row>, bool), WorkspaceGitFailure> {
    let output = walk(refs, cursor.skip, FIELDS)
        .args([format!("--max-count={}", limit + 1)])
        .succeed(repository.root())?;
    let text = String::from_utf8_lossy(&output.stdout);
    let records = text
        .split('\0')
        .map(|record| record.trim_start_matches('\n'))
        .filter(|record| !record.is_empty())
        .collect::<Vec<_>>();
    let more = records.len() > limit;
    let mut rows = Vec::with_capacity(limit.min(records.len()));
    for record in records.into_iter().take(limit) {
        let mut row = row(record)?;
        let Placement { lane, color, edges } = cursor.layout.place(&row.hash, &row.parents);
        row.lane = lane;
        row.color = color;
        row.edges = edges;
        rows.push(row);
    }
    cursor.skip += rows.len() as u64;
    Ok((rows, more))
}

fn matching(
    repository: &Repository,
    refs: &Refs,
    search: &str,
    limit: usize,
    cursor: &mut Cursor,
) -> Result<(Vec<Row>, bool), WorkspaceGitFailure> {
    let mut rows = Vec::new();
    let mut more = false;
    let mut failure = None;
    let mut scanned = cursor.skip;
    let format = format!("{FIELDS}%x1f%B");
    stream::records(
        walk(refs, cursor.skip, &format),
        repository.root(),
        |record| {
            let record = String::from_utf8_lossy(record);
            let record = record.trim_start_matches('\n');
            let Some((split, _)) = record.match_indices('\x1f').nth(FIELD_COUNT - 1) else {
                scanned += 1;
                return true;
            };
            let (fields, message) = (&record[..split], &record[split + 1..]);
            if !found(fields, message, search) {
                scanned += 1;
                return true;
            }
            if rows.len() == limit {
                more = true;
                return false;
            }
            scanned += 1;
            match row(fields) {
                Ok(row) => rows.push(row),
                Err(error) => {
                    failure = Some(error);
                    return false;
                }
            }
            true
        },
    )?;
    if let Some(failure) = failure {
        return Err(failure);
    }
    cursor.skip = scanned;
    Ok((rows, more))
}

fn found(fields: &str, message: &str, search: &str) -> bool {
    let mut parts = fields.split('\x1f');
    let hash = parts.next().unwrap_or_default();
    let author = parts.nth(2).unwrap_or_default();
    let email = parts.next().unwrap_or_default();
    hash.starts_with(search)
        || [author, email, message]
            .iter()
            .any(|text| text.to_lowercase().contains(search))
}

fn row(record: &str) -> Result<Row, WorkspaceGitFailure> {
    let fields = record.splitn(FIELD_COUNT, '\x1f').collect::<Vec<_>>();
    let [
        hash,
        short_hash,
        parents,
        author_name,
        author_email,
        authored_at,
        decorations,
        subject,
    ] = fields[..]
    else {
        return Err(WorkspaceGitFailure::new(
            WorkspaceGitErrorCode::GitFailed,
            "git returned malformed graph output",
        ));
    };
    Ok(Row {
        hash: hash.to_owned(),
        short_hash: short_hash.to_owned(),
        parents: parents.split_whitespace().map(str::to_owned).collect(),
        author_name: author_name.to_owned(),
        author_email: author_email.to_owned(),
        authored_at: authored_at.to_owned(),
        subject: subject.to_owned(),
        refs: labels(decorations),
        lane: 0,
        color: 0,
        edges: Vec::new(),
    })
}
