//! How wide a plan is: its longest chain, its layers and what can start at
//! once. `/epic` shows them before its leaves are approved, `/implement-epic`
//! when a plan is drafted, both from here (#10466).

/// The figures of a plan whose items wait for one another.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlanShape {
    /// The longest chain, first item first; the first in plan order of several.
    pub chain: Vec<usize>,
    /// How many items each layer has. An item is in the layer after the last
    /// one it waits for, so the first layer is what can start at once.
    pub layers: Vec<usize>,
}

impl PlanShape {
    /// The shape of a plan where item `i` waits for each of `blockers[i]`,
    /// `None` when items wait for each other in a cycle or for no item.
    #[must_use]
    pub fn of(blockers: &[Vec<usize>]) -> Option<Self> {
        let mut layer_of = vec![0_usize; blockers.len()];
        let mut layers = Vec::new();
        loop {
            let done = |item: &usize| layer_of.get(*item).is_some_and(|layer| *layer != 0);
            let ready: Vec<usize> = (0..blockers.len())
                .filter(|item| !done(item) && blockers[*item].iter().all(done))
                .collect();
            if ready.is_empty() {
                break;
            }
            layers.push(ready.len());
            for item in ready {
                layer_of[item] = layers.len();
            }
        }
        if layer_of.contains(&0) {
            return None;
        }
        let mut chain: Vec<usize> = Vec::new();
        let mut candidates: Vec<usize> = (0..blockers.len()).collect();
        for layer in (1..=layers.len()).rev() {
            let item = candidates
                .into_iter()
                .find(|item| layer_of[*item] == layer)?;
            candidates = blockers[item].clone();
            chain.push(item);
        }
        chain.reverse();
        Some(Self { chain, layers })
    }

    /// The figures as `(name, value)` rows, `names[i]` naming item `i`. A last
    /// row, `PLAN_HINT`, is there when the longest chain holds more than a
    /// third of the items.
    #[must_use]
    pub fn rows(&self, names: &[String]) -> Vec<(&'static str, String)> {
        let of = names.len();
        let long = self.chain.len();
        let chain: Vec<&str> = self
            .chain
            .iter()
            .filter_map(|item| names.get(*item).map(String::as_str))
            .collect();
        let layers: Vec<String> = self.layers.iter().map(ToString::to_string).collect();
        let first = self.layers.first().copied().unwrap_or_default();
        let mut rows = vec![
            (
                "LONGEST_CHAIN",
                format!("{long} of {of}: {}", chain.join(" > ")),
            ),
            ("CAN_START", first.to_string()),
            ("LAYERS", layers.join(" ")),
        ];
        if long > 1 && long * 3 > of {
            rows.push((
                "PLAN_HINT",
                "the longest chain holds more than a third of the plan: look again at each of its blockers".to_owned(),
            ));
        }
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chain_a_diamond_and_free_items_give_their_figures() {
        let plan = wide_plan();
        let shape = PlanShape::of(&plan).expect("no cycle");
        assert_eq!(shape.chain, (0..10).collect::<Vec<_>>());
        assert_eq!(shape.layers, [5, 3, 2, 1, 1, 1, 1, 1, 1, 1]);
        let names: Vec<String> = (1..=17).map(|n| format!("s{n}")).collect();
        let rows = shape.rows(&names);
        assert_eq!(
            rows[0].1,
            "10 of 17: s1 > s2 > s3 > s4 > s5 > s6 > s7 > s8 > s9 > s10"
        );
        assert_eq!(rows[1], ("CAN_START", "5".to_owned()));
        assert_eq!(rows[2], ("LAYERS", "5 3 2 1 1 1 1 1 1 1".to_owned()));
        assert_eq!(rows[3].0, "PLAN_HINT");
    }

    /// A chain of ten, a diamond and three free items.
    fn wide_plan() -> Vec<Vec<usize>> {
        let mut plan = vec![vec![]];
        plan.extend((0..9).map(|item| vec![item]));
        plan.extend([vec![], vec![10], vec![10], vec![11, 12]]);
        plan.extend([vec![], vec![], vec![]]);
        plan
    }

    #[test]
    fn a_third_gives_no_hint_and_a_cycle_no_shape() {
        let names = |n: usize| vec![String::new(); n];
        let third = [vec![], vec![0], vec![], vec![], vec![], vec![]];
        assert_eq!(
            PlanShape::of(&third).expect("shape").rows(&names(6)).len(),
            3
        );
        let more = &third[..5];
        assert_eq!(PlanShape::of(more).expect("shape").rows(&names(5)).len(), 4);
        // One item alone is no chain.
        assert_eq!(
            PlanShape::of(&[vec![]])
                .expect("shape")
                .rows(&names(1))
                .len(),
            3
        );
        assert_eq!(PlanShape::of(&[vec![1], vec![0], vec![]]), None);
        assert_eq!(PlanShape::of(&[vec![4]]), None);
    }
}
