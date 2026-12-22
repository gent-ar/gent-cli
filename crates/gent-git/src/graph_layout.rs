use gent_types::{
    WORKSPACE_GIT_GRAPH_COLORS, WorkspaceGitGraphEdge as Edge, WorkspaceGitGraphEdgeKind as Kind,
};

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct Layout {
    pub(crate) lanes: Vec<Option<Lane>>,
    pub(crate) turn: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Lane {
    pub(crate) expects: String,
    pub(crate) color: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Placement {
    pub(crate) lane: u32,
    pub(crate) color: u32,
    pub(crate) edges: Vec<Edge>,
}

impl Layout {
    pub(crate) fn place(&mut self, hash: &str, parents: &[String]) -> Placement {
        let mut edges = Vec::new();
        let mut incoming = Vec::new();
        for (index, lane) in self.lanes.iter().enumerate() {
            match lane {
                Some(lane) if lane.expects == hash => incoming.push(index),
                Some(lane) => edges.push(edge(index, index, Kind::Straight, lane.color)),
                None => {}
            }
        }
        let lane = match incoming.first() {
            Some(&lane) => lane,
            None => self.open(hash.to_owned()),
        };
        let color = self.color_of(lane);
        for &index in &incoming {
            edges.push(edge(index, lane, Kind::Fork, self.color_of(index)));
            if index != lane {
                self.lanes[index] = None;
            }
        }
        self.lanes[lane] = None;
        let mut placed = Vec::<&str>::new();
        for parent in parents {
            if placed.contains(&parent.as_str()) {
                continue;
            }
            let target = if placed.is_empty() {
                self.lanes[lane] = Some(Lane {
                    expects: parent.clone(),
                    color,
                });
                lane
            } else {
                self.expecting(parent)
                    .unwrap_or_else(|| self.open(parent.clone()))
            };
            placed.push(parent);
            edges.push(edge(lane, target, Kind::Merge, self.color_of(target)));
        }
        while matches!(self.lanes.last(), Some(None)) {
            self.lanes.pop();
        }
        Placement {
            lane: number(lane),
            color,
            edges,
        }
    }

    fn open(&mut self, expects: String) -> usize {
        let color = self.next_color();
        let lane = Some(Lane { expects, color });
        if let Some(free) = self.lanes.iter().position(Option::is_none) {
            self.lanes[free] = lane;
            return free;
        }
        self.lanes.push(lane);
        self.lanes.len() - 1
    }

    fn next_color(&mut self) -> u32 {
        let held = |color: u32| self.lanes.iter().flatten().any(|lane| lane.color == color);
        if let Some(free) = (0..WORKSPACE_GIT_GRAPH_COLORS).find(|color| !held(*color)) {
            return free;
        }
        let color = self.turn % WORKSPACE_GIT_GRAPH_COLORS;
        self.turn = self.turn.wrapping_add(1);
        color
    }

    fn expecting(&self, hash: &str) -> Option<usize> {
        self.lanes
            .iter()
            .position(|lane| lane.as_ref().is_some_and(|lane| lane.expects == hash))
    }

    fn color_of(&self, lane: usize) -> u32 {
        self.lanes[lane].as_ref().map_or(0, |lane| lane.color)
    }
}

fn number(lane: usize) -> u32 {
    u32::try_from(lane).unwrap_or(u32::MAX)
}

fn edge(from: usize, to: usize, kind: Kind, color: u32) -> Edge {
    Edge {
        from: number(from),
        to: number(to),
        kind,
        color,
    }
}

#[cfg(test)]
#[path = "graph_layout_tests.rs"]
mod tests;
