//! Dependency graph over parsed units.
//!
//! Two independent edge kinds are tracked:
//!
//! * **Ordering** edges come from `After=` and `Before=`. They must form a
//!   directed acyclic graph; `start_order()` returns a deterministic
//!   topological order (ties broken alphabetically by unit name) and
//!   `stop_order()` returns the reverse.
//! * **Requirements** come from `Requires=` (hard) and `Wants=` (soft). As in
//!   systemd they do not imply ordering; they record which units must be
//!   started/stopped together and which references are missing.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use super::{Unit, normalize_unit_name};

/// Kind of requirement edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RequirementKind {
    Requires,
    Wants,
}

/// Errors from resolving the graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GraphError {
    /// A dependency cycle exists in the ordering edges. `path` starts and ends
    /// with the same unit, e.g. `["a.service", "b.service", "a.service"]`.
    Cycle { path: Vec<String> },
}

impl fmt::Display for GraphError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GraphError::Cycle { path } => {
                write!(f, "dependency cycle: {}", path.join(" -> "))
            }
        }
    }
}

impl std::error::Error for GraphError {}

/// In-memory directed acyclic graph of units.
#[derive(Debug, Clone, Default)]
pub struct UnitGraph {
    units: BTreeMap<String, Unit>,
    /// `(before, after)` ordering edges.
    ordering: BTreeSet<(String, String)>,
    /// `(unit, dependency, kind)` for resolved requirement edges.
    requirements: BTreeSet<(String, String, RequirementKind)>,
    /// `(unit, missing dependency, kind)` for unresolved requirements.
    missing_requirements: BTreeSet<(String, String, RequirementKind)>,
}

impl UnitGraph {
    pub fn new() -> Self {
        Self::default()
    }

    /// Build a graph from an iterator of units.
    pub fn from_units<I: IntoIterator<Item = Unit>>(units: I) -> Self {
        let mut graph = Self::new();
        for unit in units {
            graph.add_unit(unit);
        }
        graph
    }

    /// Add (or replace) a unit and rebuild the derived edges.
    pub fn add_unit(&mut self, unit: Unit) {
        self.units.insert(unit.name.clone(), unit);
        self.rebuild_edges();
    }

    pub fn len(&self) -> usize {
        self.units.len()
    }

    pub fn is_empty(&self) -> bool {
        self.units.is_empty()
    }

    pub fn contains(&self, name: &str) -> bool {
        self.units.contains_key(&normalize_unit_name(name))
    }

    pub fn get(&self, name: &str) -> Option<&Unit> {
        self.units.get(&normalize_unit_name(name))
    }

    pub fn units(&self) -> &BTreeMap<String, Unit> {
        &self.units
    }

    /// All `(before, after)` ordering edges between loaded units.
    pub fn ordering_edges(&self) -> &BTreeSet<(String, String)> {
        &self.ordering
    }

    /// All resolved `(unit, dependency, kind)` requirement edges.
    pub fn requirements(&self) -> &BTreeSet<(String, String, RequirementKind)> {
        &self.requirements
    }

    /// Requirements pointing at units that are not loaded.
    pub fn missing_requirements(&self) -> &BTreeSet<(String, String, RequirementKind)> {
        &self.missing_requirements
    }

    /// Units that directly require/want `name` (reverse lookup).
    pub fn dependents_of(&self, name: &str) -> Vec<(String, RequirementKind)> {
        let name = normalize_unit_name(name);
        self.requirements
            .iter()
            .filter(|(_, dep, _)| dep == &name)
            .map(|(unit, _, kind)| (unit.clone(), *kind))
            .collect()
    }

    fn rebuild_edges(&mut self) {
        self.ordering.clear();
        self.requirements.clear();
        self.missing_requirements.clear();

        // Collect first so we can iterate immutably while mutating self.
        let units: Vec<&Unit> = self.units.values().collect();
        let mut ordering = BTreeSet::new();
        let mut requirements = BTreeSet::new();
        let mut missing = BTreeSet::new();

        for unit in &units {
            let name = &unit.name;

            // Ordering edges: After=X => X before name; Before=X => name before X.
            // Self-references and references to units outside the graph are
            // ignored for ordering.
            for other in &unit.unit.after {
                if other != name && self.units.contains_key(other) {
                    ordering.insert((other.clone(), name.clone()));
                }
            }
            for other in &unit.unit.before {
                if other != name && self.units.contains_key(other) {
                    ordering.insert((name.clone(), other.clone()));
                }
            }

            for dep in &unit.unit.requires {
                if dep == name {
                    continue;
                }
                if self.units.contains_key(dep) {
                    requirements.insert((name.clone(), dep.clone(), RequirementKind::Requires));
                } else {
                    missing.insert((name.clone(), dep.clone(), RequirementKind::Requires));
                }
            }
            for dep in &unit.unit.wants {
                if dep == name {
                    continue;
                }
                if self.units.contains_key(dep) {
                    requirements.insert((name.clone(), dep.clone(), RequirementKind::Wants));
                } else {
                    missing.insert((name.clone(), dep.clone(), RequirementKind::Wants));
                }
            }
        }

        self.ordering = ordering;
        self.requirements = requirements;
        self.missing_requirements = missing;
    }

    /// Topological start order over the ordering edges.
    ///
    /// Ties are broken lexicographically so the result is deterministic.
    /// Returns [`GraphError::Cycle`] with an explicit cycle path if the
    /// ordering constraints are cyclic.
    pub fn start_order(&self) -> Result<Vec<String>, GraphError> {
        let mut indegree: BTreeMap<&str, usize> =
            self.units.keys().map(|name| (name.as_str(), 0)).collect();
        let mut adjacency: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for (from, to) in &self.ordering {
            adjacency
                .entry(from.as_str())
                .or_default()
                .push(to.as_str());
            if let Some(deg) = indegree.get_mut(to.as_str()) {
                *deg += 1;
            }
        }

        let mut ready: BTreeSet<&str> = indegree
            .iter()
            .filter(|(_, deg)| **deg == 0)
            .map(|(name, _)| *name)
            .collect();

        let mut order = Vec::with_capacity(self.units.len());
        while let Some(node) = ready.pop_first() {
            order.push(node.to_string());
            if let Some(nexts) = adjacency.get(node) {
                for next in nexts {
                    if let Some(deg) = indegree.get_mut(*next) {
                        *deg -= 1;
                        if *deg == 0 {
                            ready.insert(*next);
                        }
                    }
                }
            }
        }

        if order.len() == self.units.len() {
            return Ok(order);
        }

        // Nodes left with nonzero indegree are part of (or downstream of) a
        // cycle. Walk deterministically from the smallest remaining node to
        // extract one concrete cycle path.
        let remaining: BTreeSet<&str> = indegree
            .iter()
            .filter(|(_, deg)| **deg > 0)
            .map(|(name, _)| *name)
            .collect();
        let path = self
            .find_cycle_path(&remaining, &adjacency)
            .unwrap_or_else(|| {
                let start = *remaining
                    .iter()
                    .next()
                    .expect("cycle implies remaining nodes");
                vec![start.to_string(), start.to_string()]
            });
        Err(GraphError::Cycle { path })
    }

    fn find_cycle_path(
        &self,
        allowed: &BTreeSet<&str>,
        adjacency: &BTreeMap<&str, Vec<&str>>,
    ) -> Option<Vec<String>> {
        for &start in allowed {
            if let Some(path) = self.find_cycle_from(start, allowed, adjacency) {
                return Some(path);
            }
        }
        None
    }

    fn find_cycle_from(
        &self,
        start: &str,
        allowed: &BTreeSet<&str>,
        adjacency: &BTreeMap<&str, Vec<&str>>,
    ) -> Option<Vec<String>> {
        // DFS with an explicit stack of (node, next neighbor index) and path.
        let mut path: Vec<&str> = vec![start];
        let mut on_path: BTreeSet<&str> = BTreeSet::from([start]);
        let mut stack: Vec<(&str, usize)> = vec![(start, 0)];

        while let Some((node, idx)) = stack.last().copied() {
            let neighbors: Vec<&str> = adjacency
                .get(node)
                .map(|v| v.iter().copied().filter(|n| allowed.contains(*n)).collect())
                .unwrap_or_default();
            if idx >= neighbors.len() {
                stack.pop();
                path.pop();
                on_path.remove(node);
                continue;
            }
            // Advance the iterator index for this stack frame.
            if let Some(frame) = stack.last_mut() {
                frame.1 += 1;
            }
            let next = neighbors[idx];
            if next == start {
                let mut cycle: Vec<String> = path.iter().map(|s| s.to_string()).collect();
                cycle.push(start.to_string());
                return Some(cycle);
            }
            if on_path.contains(next) {
                // Cycle not including start: return the sub-cycle.
                let pos = path.iter().position(|n| *n == next).unwrap_or(0);
                let mut cycle: Vec<String> = path[pos..].iter().map(|s| s.to_string()).collect();
                cycle.push(next.to_string());
                return Some(cycle);
            }
            if !allowed.contains(next) {
                continue;
            }
            stack.push((next, 0));
            path.push(next);
            on_path.insert(next);
        }
        None
    }

    /// Stop order: reverse of [`UnitGraph::start_order`].
    pub fn stop_order(&self) -> Result<Vec<String>, GraphError> {
        let mut order = self.start_order()?;
        order.reverse();
        Ok(order)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::units::{ServiceType, parse_unit};

    fn unit(name: &str, text: &str) -> Unit {
        parse_unit(name, text).unwrap()
    }

    fn make(units: &[(&str, &str)]) -> UnitGraph {
        UnitGraph::from_units(units.iter().map(|(name, extra)| {
            unit(
                name,
                &format!("[Unit]\n{extra}\n[Service]\nType=oneshot\nExecStart=/bin/true\n"),
            )
        }))
    }

    #[test]
    fn after_orders_dependency_first() {
        let graph = make(&[("web.service", "After=db.service"), ("db.service", "")]);
        assert_eq!(
            graph.start_order().unwrap(),
            vec!["db.service", "web.service"]
        );
        assert_eq!(
            graph.stop_order().unwrap(),
            vec!["web.service", "db.service"]
        );
        assert_eq!(
            graph.ordering_edges().iter().next().unwrap(),
            &("db.service".to_string(), "web.service".to_string())
        );
    }

    #[test]
    fn before_is_the_inverse_of_after() {
        let graph = make(&[("a.service", "Before=b.service"), ("b.service", "")]);
        assert_eq!(graph.start_order().unwrap(), vec!["a.service", "b.service"]);
    }

    #[test]
    fn chain_and_deterministic_tie_break() {
        let graph = make(&[
            ("c.service", "After=b.service"),
            ("b.service", "After=a.service"),
            ("a.service", ""),
            ("z.service", ""),
        ]);
        assert_eq!(
            graph.start_order().unwrap(),
            vec!["a.service", "b.service", "c.service", "z.service"]
        );
    }

    #[test]
    fn unconstrained_units_are_sorted_by_name() {
        let graph = make(&[
            ("zeta.service", ""),
            ("alpha.service", ""),
            ("mid.service", ""),
        ]);
        assert_eq!(
            graph.start_order().unwrap(),
            vec!["alpha.service", "mid.service", "zeta.service"]
        );
    }

    #[test]
    fn requirements_do_not_imply_ordering() {
        let graph = make(&[
            ("app.service", "Requires=db.service\nWants=cache.service"),
            ("db.service", ""),
            ("cache.service", ""),
        ]);
        // No After=/Before=, so alphabetical order wins; requirements are
        // recorded separately.
        assert_eq!(
            graph.start_order().unwrap(),
            vec!["app.service", "cache.service", "db.service"]
        );
        assert_eq!(graph.requirements().len(), 2);
        assert!(graph.requirements().contains(&(
            "app.service".to_string(),
            "db.service".to_string(),
            RequirementKind::Requires
        )));
        assert!(graph.requirements().contains(&(
            "app.service".to_string(),
            "cache.service".to_string(),
            RequirementKind::Wants
        )));
        assert_eq!(
            graph.dependents_of("db.service"),
            vec![("app.service".to_string(), RequirementKind::Requires)]
        );
    }

    #[test]
    fn missing_requirements_are_reported_but_do_not_block() {
        let graph = make(&[(
            "app.service",
            "Requires=missing.service\nWants=absent.service",
        )]);
        assert_eq!(graph.start_order().unwrap(), vec!["app.service"]);
        assert_eq!(graph.missing_requirements().len(), 2);
        assert!(graph.missing_requirements().contains(&(
            "app.service".to_string(),
            "missing.service".to_string(),
            RequirementKind::Requires
        )));
        assert!(graph.missing_requirements().contains(&(
            "app.service".to_string(),
            "absent.service".to_string(),
            RequirementKind::Wants
        )));
    }

    #[test]
    fn external_ordering_references_are_ignored() {
        let graph = make(&[("sshd.service", "After=network.target sshd-keygen.target")]);
        assert!(graph.ordering_edges().is_empty());
        assert_eq!(graph.start_order().unwrap(), vec!["sshd.service"]);
    }

    #[test]
    fn two_node_cycle_is_reported() {
        let graph = make(&[
            ("a.service", "After=b.service"),
            ("b.service", "After=a.service"),
        ]);
        let err = graph.start_order().unwrap_err();
        assert!(err.to_string().starts_with("dependency cycle: "));
        match err {
            GraphError::Cycle { path } => {
                assert_eq!(path.first().unwrap(), "a.service");
                assert_eq!(path.last().unwrap(), "a.service");
                assert!(path.contains(&"b.service".to_string()));
            }
        }
        assert!(graph.stop_order().is_err());
    }

    #[test]
    fn three_node_cycle_is_reported() {
        let graph = make(&[
            ("a.service", "After=c.service"),
            ("b.service", "After=a.service"),
            ("c.service", "After=b.service"),
        ]);
        let GraphError::Cycle { path } = graph.start_order().unwrap_err();
        assert_eq!(path.len(), 4);
        assert_eq!(path.first(), path.last());
        for name in ["a.service", "b.service", "c.service"] {
            assert!(path.contains(&name.to_string()));
        }
    }

    #[test]
    fn self_ordering_is_ignored() {
        let graph = make(&[("a.service", "After=a.service\nBefore=a.service")]);
        assert!(graph.ordering_edges().is_empty());
        assert_eq!(graph.start_order().unwrap(), vec!["a.service"]);
    }

    #[test]
    fn mixed_cycle_and_acyclic_nodes() {
        // a <-> b is a cycle; c is acyclic and should still be in `order`,
        // but start_order returns an error for the whole graph.
        let graph = make(&[
            ("a.service", "After=b.service"),
            ("b.service", "After=a.service"),
            ("c.service", ""),
        ]);
        let GraphError::Cycle { path } = graph.start_order().unwrap_err();
        assert_eq!(path.first(), path.last());
        assert!(!path.contains(&"c.service".to_string()));
    }

    #[test]
    fn graph_retains_unit_definitions() {
        let graph = make(&[("oneshot.service", "")]);
        let unit = graph.get("oneshot").unwrap();
        assert_eq!(unit.name, "oneshot.service");
        assert_eq!(unit.service.service_type, ServiceType::Oneshot);
        assert!(graph.contains("oneshot.service"));
        assert!(!graph.contains("missing.service"));
        assert_eq!(graph.len(), 1);
        assert!(!graph.is_empty());
    }
}
