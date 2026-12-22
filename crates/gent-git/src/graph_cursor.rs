use gent_types::{WorkspaceGitErrorCode, WorkspaceGitFailure};

use crate::graph_layout::{Lane, Layout};

const VERSION: &str = "g1";

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Cursor {
    pub(crate) refs_version: String,
    pub(crate) query: String,
    pub(crate) skip: u64,
    pub(crate) layout: Layout,
}

impl Cursor {
    pub(crate) fn encode(&self) -> String {
        let lanes = self
            .layout
            .lanes
            .iter()
            .map(|lane| {
                lane.as_ref().map_or_else(
                    || "-".to_owned(),
                    |lane| format!("{}:{}", lane.expects, lane.color),
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "{VERSION}.{}.{}.{}.{}.{lanes}",
            self.refs_version, self.query, self.skip, self.layout.turn
        )
    }

    pub(crate) fn decode(text: &str) -> Result<Self, WorkspaceGitFailure> {
        let fields = text.split('.').collect::<Vec<_>>();
        let [VERSION, refs_version, query, skip, turn, lanes] = fields[..] else {
            return Err(invalid());
        };
        let lanes = if lanes.is_empty() {
            Vec::new()
        } else {
            lanes.split(',').map(lane).collect::<Result<Vec<_>, _>>()?
        };
        if !hex(refs_version) || !hex(query) {
            return Err(invalid());
        }
        Ok(Self {
            refs_version: refs_version.to_owned(),
            query: query.to_owned(),
            skip: skip.parse().map_err(|_| invalid())?,
            layout: Layout {
                lanes,
                turn: turn.parse().map_err(|_| invalid())?,
            },
        })
    }
}

fn lane(text: &str) -> Result<Option<Lane>, WorkspaceGitFailure> {
    if text == "-" {
        return Ok(None);
    }
    let (expects, color) = text.split_once(':').ok_or_else(invalid)?;
    if !hex(expects) {
        return Err(invalid());
    }
    Ok(Some(Lane {
        expects: expects.to_owned(),
        color: color.parse().map_err(|_| invalid())?,
    }))
}

fn hex(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn invalid() -> WorkspaceGitFailure {
    WorkspaceGitFailure::new(
        WorkspaceGitErrorCode::InvalidRequest,
        "the graph cursor is not valid",
    )
}

pub(crate) fn fingerprint<'a>(parts: impl IntoIterator<Item = &'a str>) -> String {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for part in parts {
        for byte in part.bytes().chain([0]) {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    }
    format!("{hash:016x}")
}

#[cfg(test)]
mod tests {
    use super::{Cursor, fingerprint};
    use crate::graph_layout::{Lane, Layout};

    #[test]
    fn a_cursor_round_trips_its_layout_and_rejects_anything_else() {
        let cursor = Cursor {
            refs_version: fingerprint(["a", "b"]),
            query: fingerprint(["all"]),
            skip: 400,
            layout: Layout {
                lanes: vec![
                    Some(Lane {
                        expects: "ab12".into(),
                        color: 3,
                    }),
                    None,
                    Some(Lane {
                        expects: "cd34".into(),
                        color: 11,
                    }),
                ],
                turn: 7,
            },
        };
        assert_eq!(Cursor::decode(&cursor.encode()).unwrap(), cursor);
        let empty = Cursor {
            layout: Layout::default(),
            ..cursor
        };
        assert_eq!(Cursor::decode(&empty.encode()).unwrap(), empty);
        for broken in [
            "",
            "g1",
            "g2.aa.bb.0.0.",
            "g1.aa.bb.x.0.",
            "g1.aa.bb.0.0.zz:1",
            "g1..bb.0.0.",
        ] {
            assert!(Cursor::decode(broken).is_err(), "{broken}");
        }
        assert_ne!(fingerprint(["ab", "c"]), fingerprint(["a", "bc"]));
    }
}
