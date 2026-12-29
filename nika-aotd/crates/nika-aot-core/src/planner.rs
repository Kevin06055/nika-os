use std::collections::BTreeMap;
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ProfileKind {
    Performance,
    Balanced,
    Battery,
}

impl ProfileKind {
    pub const ALL: [ProfileKind; 3] = [
        ProfileKind::Performance,
        ProfileKind::Balanced,
        ProfileKind::Battery,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Performance => "performance",
            Self::Balanced => "balanced",
            Self::Battery => "battery",
        }
    }
}

impl fmt::Display for ProfileKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// Numeric modes matching the `org.scx.Loader` D-Bus contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum ScxMode {
    Auto = 0,
    Gaming = 1,
    PowerSave = 2,
    LowLatency = 3,
    Server = 4,
}

impl ScxMode {
    pub fn as_u32(self) -> u32 {
        self as u32
    }

    pub fn from_u32(value: u32) -> Option<Self> {
        match value {
            0 => Some(Self::Auto),
            1 => Some(Self::Gaming),
            2 => Some(Self::PowerSave),
            3 => Some(Self::LowLatency),
            4 => Some(Self::Server),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Gaming => "Gaming",
            Self::PowerSave => "PowerSave",
            Self::LowLatency => "LowLatency",
            Self::Server => "Server",
        }
    }
}

impl fmt::Display for ScxMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.label(), self.as_u32())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScxScheduler {
    KernelDefault,
    Lavd,
    Bpfland,
    Rusty,
}

impl ScxScheduler {
    pub fn dbus_name(self) -> Option<&'static str> {
        match self {
            Self::KernelDefault => None,
            Self::Lavd => Some("scx_lavd"),
            Self::Bpfland => Some("scx_bpfland"),
            Self::Rusty => Some("scx_rusty"),
        }
    }

    pub fn node_id(self) -> &'static str {
        match self {
            Self::KernelDefault => "kernel-default",
            Self::Lavd => "scx_lavd",
            Self::Bpfland => "scx_bpfland",
            Self::Rusty => "scx_rusty",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::KernelDefault => "KernelDefault",
            Self::Lavd => "scx_lavd",
            Self::Bpfland => "scx_bpfland",
            Self::Rusty => "scx_rusty",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SchedulerPlan {
    pub scheduler: ScxScheduler,
    pub mode: ScxMode,
}

impl SchedulerPlan {
    pub fn for_profile(profile: ProfileKind) -> Self {
        match profile {
            ProfileKind::Performance => Self::for_target(ScxScheduler::Lavd, profile),
            ProfileKind::Balanced => Self::for_target(ScxScheduler::Bpfland, profile),
            ProfileKind::Battery => Self::for_target(ScxScheduler::Lavd, profile),
        }
    }

    pub fn for_target(scheduler: ScxScheduler, profile: ProfileKind) -> Self {
        let mode = match (scheduler, profile) {
            (ScxScheduler::KernelDefault, _) => ScxMode::Auto,
            (ScxScheduler::Lavd, ProfileKind::Performance) => ScxMode::Gaming,
            (ScxScheduler::Lavd, ProfileKind::Balanced) => ScxMode::Auto,
            (ScxScheduler::Lavd, ProfileKind::Battery) => ScxMode::PowerSave,
            (ScxScheduler::Bpfland, ProfileKind::Performance) => ScxMode::LowLatency,
            (ScxScheduler::Bpfland, ProfileKind::Balanced) => ScxMode::Auto,
            (ScxScheduler::Bpfland, ProfileKind::Battery) => ScxMode::PowerSave,
            (ScxScheduler::Rusty, ProfileKind::Performance) => ScxMode::Gaming,
            (ScxScheduler::Rusty, ProfileKind::Balanced) => ScxMode::Auto,
            (ScxScheduler::Rusty, ProfileKind::Battery) => ScxMode::PowerSave,
        };
        Self { scheduler, mode }
    }

    pub fn kernel_default() -> Self {
        Self {
            scheduler: ScxScheduler::KernelDefault,
            mode: ScxMode::Auto,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlannerError {
    DuplicateNode(String),
    UnknownNode(String),
    MissingProfile(ProfileKind),
    InvalidMatrix(String),
    NoReachableTarget(ProfileKind),
}

impl fmt::Display for PlannerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateNode(node) => write!(f, "duplicate meta-graph node: {node}"),
            Self::UnknownNode(node) => write!(f, "unknown meta-graph node: {node}"),
            Self::MissingProfile(profile) => {
                write!(f, "missing cost matrix for profile: {profile}")
            }
            Self::InvalidMatrix(reason) => write!(f, "invalid cost matrix: {reason}"),
            Self::NoReachableTarget(profile) => {
                write!(f, "no reachable scheduler target for profile: {profile}")
            }
        }
    }
}

impl std::error::Error for PlannerError {}

#[derive(Debug, Clone)]
pub struct MetaGraph {
    nodes: Vec<String>,
    index: BTreeMap<String, usize>,
}

impl MetaGraph {
    pub fn new<I, S>(nodes: I) -> Result<Self, PlannerError>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut list = Vec::new();
        let mut index = BTreeMap::new();
        for node in nodes {
            let node = node.into();
            if index.contains_key(&node) {
                return Err(PlannerError::DuplicateNode(node));
            }
            let idx = list.len();
            index.insert(node.clone(), idx);
            list.push(node);
        }
        Ok(Self { nodes: list, index })
    }

    pub fn nodes(&self) -> &[String] {
        &self.nodes
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn index_of(&self, node: &str) -> Result<usize, PlannerError> {
        self.index
            .get(node)
            .copied()
            .ok_or_else(|| PlannerError::UnknownNode(node.to_string()))
    }

    pub fn node_name(&self, index: usize) -> Option<&str> {
        self.nodes.get(index).map(String::as_str)
    }
}

/// Dense row-major cost matrix. `f64::INFINITY` means the edge does not exist.
#[derive(Debug, Clone, PartialEq)]
pub struct CostMatrix {
    size: usize,
    weights: Vec<f64>,
}

impl CostMatrix {
    pub fn new(size: usize, weights: Vec<f64>) -> Result<Self, PlannerError> {
        if weights.len() != size.saturating_mul(size) {
            return Err(PlannerError::InvalidMatrix(format!(
                "expected {} weights for a {size}x{size} matrix, got {}",
                size * size,
                weights.len()
            )));
        }
        for weight in &weights {
            if weight.is_nan() || *weight < 0.0 {
                return Err(PlannerError::InvalidMatrix(
                    "weights must be non-negative and not NaN".to_string(),
                ));
            }
        }
        Ok(Self { size, weights })
    }

    pub fn size(&self) -> usize {
        self.size
    }

    pub fn weight(&self, from: usize, to: usize) -> f64 {
        if from >= self.size || to >= self.size {
            return f64::INFINITY;
        }
        self.weights[from * self.size + to]
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProfilePlan {
    pub profile: ProfileKind,
    pub target_node: String,
    pub scheduler_plan: SchedulerPlan,
    pub cost: f64,
    pub path: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Planner {
    graph: MetaGraph,
    matrices: BTreeMap<ProfileKind, CostMatrix>,
    start: String,
    targets: BTreeMap<String, ScxScheduler>,
}

impl Planner {
    pub fn new(
        graph: MetaGraph,
        matrices: BTreeMap<ProfileKind, CostMatrix>,
        start: &str,
        targets: BTreeMap<String, ScxScheduler>,
    ) -> Result<Self, PlannerError> {
        let size = graph.len();
        graph.index_of(start)?;
        for matrix in matrices.values() {
            if matrix.size() != size {
                return Err(PlannerError::InvalidMatrix(format!(
                    "matrix size {} does not match graph size {size}",
                    matrix.size()
                )));
            }
        }
        for node in targets.keys() {
            graph.index_of(node)?;
        }
        Ok(Self {
            graph,
            matrices,
            start: start.to_string(),
            targets,
        })
    }

    pub fn default_planner() -> Result<Self, PlannerError> {
        let graph = MetaGraph::new([
            "baseline",
            "kernel-default",
            "scx_lavd",
            "scx_bpfland",
            "scx_rusty",
        ])?;
        let mut matrices = BTreeMap::new();
        matrices.insert(ProfileKind::Performance, performance_matrix()?);
        matrices.insert(ProfileKind::Balanced, balanced_matrix()?);
        matrices.insert(ProfileKind::Battery, battery_matrix()?);
        let mut targets = BTreeMap::new();
        targets.insert("kernel-default".to_string(), ScxScheduler::KernelDefault);
        targets.insert("scx_lavd".to_string(), ScxScheduler::Lavd);
        targets.insert("scx_bpfland".to_string(), ScxScheduler::Bpfland);
        targets.insert("scx_rusty".to_string(), ScxScheduler::Rusty);
        Self::new(graph, matrices, "baseline", targets)
    }

    pub fn graph(&self) -> &MetaGraph {
        &self.graph
    }

    pub fn solve(&self, profile: ProfileKind) -> Result<ProfilePlan, PlannerError> {
        let matrix = self
            .matrices
            .get(&profile)
            .ok_or(PlannerError::MissingProfile(profile))?;
        let start_index = self.graph.index_of(&self.start)?;
        let (distances, previous) = self.dijkstra(matrix, start_index);

        let mut best: Option<(f64, String, ScxScheduler)> = None;
        for (node, scheduler) in &self.targets {
            let index = self.graph.index_of(node)?;
            let cost = distances[index];
            if !cost.is_finite() {
                continue;
            }
            let is_better = match &best {
                None => true,
                Some((best_cost, best_node, _)) => {
                    cost < *best_cost || (cost == *best_cost && node < best_node)
                }
            };
            if is_better {
                best = Some((cost, node.clone(), *scheduler));
            }
        }

        let Some((cost, target_node, scheduler)) = best else {
            return Err(PlannerError::NoReachableTarget(profile));
        };
        let target_index = self.graph.index_of(&target_node)?;
        let path = self.reconstruct_path(&previous, target_index);
        Ok(ProfilePlan {
            profile,
            target_node,
            scheduler_plan: SchedulerPlan::for_target(scheduler, profile),
            cost,
            path,
        })
    }

    fn dijkstra(&self, matrix: &CostMatrix, start: usize) -> (Vec<f64>, Vec<Option<usize>>) {
        let n = self.graph.len();
        let mut distances = vec![f64::INFINITY; n];
        let mut previous = vec![None; n];
        let mut visited = vec![false; n];
        distances[start] = 0.0;

        for _ in 0..n {
            let mut current: Option<usize> = None;
            for index in 0..n {
                if visited[index] || !distances[index].is_finite() {
                    continue;
                }
                let is_better = match current {
                    None => true,
                    Some(best) => distances[index] < distances[best],
                };
                if is_better {
                    current = Some(index);
                }
            }
            let Some(current) = current else {
                break;
            };
            visited[current] = true;

            for neighbor in 0..n {
                if visited[neighbor] {
                    continue;
                }
                let weight = matrix.weight(current, neighbor);
                if !weight.is_finite() {
                    continue;
                }
                let candidate = distances[current] + weight;
                if candidate < distances[neighbor] {
                    distances[neighbor] = candidate;
                    previous[neighbor] = Some(current);
                }
            }
        }
        (distances, previous)
    }

    fn reconstruct_path(&self, previous: &[Option<usize>], target: usize) -> Vec<String> {
        let mut path = Vec::new();
        let mut cursor = Some(target);
        while let Some(index) = cursor {
            if let Some(name) = self.graph.node_name(index) {
                path.push(name.to_string());
            }
            cursor = previous[index];
        }
        path.reverse();
        path
    }
}

fn matrix_from_rows(rows: &[[f64; 5]; 5]) -> Result<CostMatrix, PlannerError> {
    let mut weights = Vec::with_capacity(25);
    for row in rows {
        weights.extend_from_slice(row);
    }
    CostMatrix::new(5, weights)
}

fn performance_matrix() -> Result<CostMatrix, PlannerError> {
    matrix_from_rows(&[
        [0.0, 10.0, 1.0, 2.0, 4.0],
        [10.0, 0.0, 8.0, 9.0, 9.0],
        [8.0, 8.0, 0.0, 5.0, 4.0],
        [9.0, 9.0, 5.0, 0.0, 4.0],
        [9.0, 9.0, 4.0, 4.0, 0.0],
    ])
}

fn balanced_matrix() -> Result<CostMatrix, PlannerError> {
    matrix_from_rows(&[
        [0.0, 8.0, 3.0, 1.0, 4.0],
        [8.0, 0.0, 7.0, 7.0, 8.0],
        [7.0, 7.0, 0.0, 5.0, 3.0],
        [7.0, 7.0, 5.0, 0.0, 3.0],
        [8.0, 8.0, 3.0, 3.0, 0.0],
    ])
}

fn battery_matrix() -> Result<CostMatrix, PlannerError> {
    matrix_from_rows(&[
        [0.0, 9.0, 1.0, 3.0, 5.0],
        [9.0, 0.0, 8.0, 8.0, 9.0],
        [8.0, 8.0, 0.0, 5.0, 4.0],
        [8.0, 8.0, 5.0, 0.0, 4.0],
        [9.0, 9.0, 4.0, 4.0, 0.0],
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_planner_maps_profiles_to_scx_schedulers() {
        let planner = Planner::default_planner().expect("default planner builds");
        let performance = planner.solve(ProfileKind::Performance).expect("solves");
        assert_eq!(performance.scheduler_plan.scheduler, ScxScheduler::Lavd);
        assert_eq!(performance.scheduler_plan.mode, ScxMode::Gaming);
        assert_eq!(performance.cost, 1.0);
        assert_eq!(performance.path, vec!["baseline", "scx_lavd"]);

        let balanced = planner.solve(ProfileKind::Balanced).expect("solves");
        assert_eq!(balanced.scheduler_plan.scheduler, ScxScheduler::Bpfland);
        assert_eq!(balanced.scheduler_plan.mode, ScxMode::Auto);

        let battery = planner.solve(ProfileKind::Battery).expect("solves");
        assert_eq!(battery.scheduler_plan.scheduler, ScxScheduler::Lavd);
        assert_eq!(battery.scheduler_plan.mode, ScxMode::PowerSave);
    }

    #[test]
    fn dijkstra_prefers_shorter_indirect_path() {
        let graph = MetaGraph::new(["start", "mid", "target"]).expect("graph");
        let matrix = CostMatrix::new(3, vec![
            0.0, 1.0, 10.0, // start -> mid 1, start -> target 10
            f64::INFINITY, 0.0, 1.0, // mid -> target 1
            f64::INFINITY, f64::INFINITY, 0.0,
        ])
        .expect("matrix");
        let mut matrices = BTreeMap::new();
        matrices.insert(ProfileKind::Balanced, matrix);
        let mut targets = BTreeMap::new();
        targets.insert("target".to_string(), ScxScheduler::Rusty);
        let planner = Planner::new(graph, matrices, "start", targets).expect("planner");
        let plan = planner.solve(ProfileKind::Balanced).expect("solves");
        assert_eq!(plan.cost, 2.0);
        assert_eq!(plan.path, vec!["start", "mid", "target"]);
        assert_eq!(plan.scheduler_plan.scheduler, ScxScheduler::Rusty);
        assert_eq!(plan.scheduler_plan.mode, ScxMode::Auto);
    }

    #[test]
    fn reports_missing_profile_and_unreachable_target() {
        let graph = MetaGraph::new(["start", "target"]).expect("graph");
        let mut matrices = BTreeMap::new();
        matrices.insert(
            ProfileKind::Performance,
            CostMatrix::new(2, vec![0.0, f64::INFINITY, f64::INFINITY, 0.0]).expect("matrix"),
        );
        let mut targets = BTreeMap::new();
        targets.insert("target".to_string(), ScxScheduler::Lavd);
        let planner = Planner::new(graph, matrices, "start", targets).expect("planner");

        assert_eq!(
            planner.solve(ProfileKind::Battery),
            Err(PlannerError::MissingProfile(ProfileKind::Battery))
        );
        assert_eq!(
            planner.solve(ProfileKind::Performance),
            Err(PlannerError::NoReachableTarget(ProfileKind::Performance))
        );
    }

    #[test]
    fn rejects_bad_matrices_and_duplicate_nodes() {
        assert_eq!(
            CostMatrix::new(2, vec![0.0, 1.0]),
            Err(PlannerError::InvalidMatrix(
                "expected 4 weights for a 2x2 matrix, got 2".to_string()
            ))
        );
        assert_eq!(
            CostMatrix::new(1, vec![-1.0]),
            Err(PlannerError::InvalidMatrix(
                "weights must be non-negative and not NaN".to_string()
            ))
        );
        assert!(matches!(
            MetaGraph::new(["a", "a"]),
            Err(PlannerError::DuplicateNode(node)) if node == "a"
        ));
        assert_eq!(
            MetaGraph::new(["a"]).and_then(|graph| graph.index_of("b")),
            Err(PlannerError::UnknownNode("b".to_string()))
        );
    }

    #[test]
    fn scx_mode_round_trips_numeric_contract() {
        for value in 0..=4 {
            let mode = ScxMode::from_u32(value).expect("valid mode");
            assert_eq!(mode.as_u32(), value);
        }
        assert_eq!(ScxMode::from_u32(5), None);
        assert_eq!(ScxMode::Auto.label(), "Auto");
        assert_eq!(ScxMode::LowLatency.as_u32(), 3);
        assert!(SchedulerPlan::kernel_default().scheduler == ScxScheduler::KernelDefault);
        assert_eq!(ScxScheduler::Lavd.dbus_name(), Some("scx_lavd"));
        assert_eq!(ScxScheduler::KernelDefault.dbus_name(), None);
    }
}
