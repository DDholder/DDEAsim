use crate::Result;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    pub id: String,
    pub dependencies: Vec<String>,
}
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Component {
    pub members: Vec<usize>,
    pub cycle: Vec<usize>,
}

/// Iterative Kosaraju: long signal chains must not use the host call stack.
fn finish_order(ids: &BTreeMap<&str, usize>, consumers: &[Vec<usize>]) -> Vec<usize> {
    let mut seen = vec![false; ids.len()];
    let mut order = Vec::with_capacity(ids.len());
    let mut stack = Vec::new();
    for &root in ids.values() {
        if seen[root] {
            continue;
        }
        seen[root] = true;
        stack.push((root, consumers[root].iter()));
        while let Some((v, next)) = stack.last_mut() {
            if let Some(&w) = next.next() {
                if !seen[w] {
                    seen[w] = true;
                    stack.push((w, consumers[w].iter()));
                }
            } else {
                order.push(*v);
                stack.pop();
            }
        }
    }
    order
}

/// Each group contains declaration indices in stable ID order and, for a
/// direct loop, an actual closed signal path (not just the sorted members).
pub fn analyze_graph(outputs: &[Output]) -> Result<Vec<Component>> {
    let n = outputs.len();
    let mut ids = BTreeMap::new();
    for (i, out) in outputs.iter().enumerate() {
        let id = out.id.as_str();
        if !id.contains('.')
            || id.split('.').any(str::is_empty)
            || id.bytes().any(|b| b.is_ascii_whitespace() || b == 11)
        {
            return Err(format!(
                "invalid output[{i}]: '{id}' (expected instance.port)"
            ));
        }
        if ids.insert(id, i).is_some() {
            return Err(format!("duplicate output: {id}"));
        }
    }
    let mut consumers = vec![Vec::new(); n];
    let mut inputs = vec![Vec::new(); n];
    for (&id, &i) in &ids {
        for dep in &outputs[i].dependencies {
            let &j = ids
                .get(dep.as_str())
                .ok_or_else(|| format!("unknown dependency: {dep} -> {id}"))?;
            if consumers[j].last() == Some(&i) {
                return Err(format!("duplicate dependency: {dep} -> {id}"));
            }
            consumers[j].push(i);
        }
    }
    for &i in ids.values() {
        for &j in &consumers[i] {
            inputs[j].push(i);
        }
    }
    let mut groups = Vec::new();
    let mut group = vec![n; n];
    let mut parent = vec![0; n];
    let mut stack = Vec::new();
    for root in finish_order(&ids, &consumers).into_iter().rev() {
        if group[root] != n {
            continue;
        }
        let g = groups.len();
        group[root] = g;
        stack.push(root);
        while let Some(v) = stack.pop() {
            for &w in &inputs[v] {
                if group[w] == n {
                    group[w] = g;
                    parent[w] = v;
                    stack.push(w);
                }
            }
        }
        let mut component = Component::default();
        if let Some(&start) = consumers[root].iter().find(|&&w| group[w] == g) {
            component.cycle.push(root);
            let mut w = start;
            while w != root {
                component.cycle.push(w);
                w = parent[w];
            }
            component.cycle.push(root);
        }
        groups.push(component);
    }
    // Topologically release the condensation graph, breaking ties by minimum ID.
    let mut pending = vec![0; groups.len()];
    for &i in ids.values() {
        groups[group[i]].members.push(i);
        pending[group[i]] += inputs[i].iter().filter(|&&j| group[j] != group[i]).count();
    }
    let mut ready = BTreeSet::new();
    for (g, c) in groups.iter().enumerate() {
        if pending[g] == 0 {
            ready.insert((&outputs[c.members[0]].id, g));
        }
    }
    let mut order = Vec::with_capacity(groups.len());
    while let Some((_, g)) = ready.pop_first() {
        let component = std::mem::take(&mut groups[g]);
        for &i in &component.members {
            for &j in &consumers[i] {
                let next = group[j];
                if next != g {
                    pending[next] -= 1;
                    if pending[next] == 0 {
                        ready.insert((&outputs[groups[next].members[0]].id, next));
                    }
                }
            }
        }
        order.push(component);
    }
    Ok(order)
}

pub fn compile_order(outputs: &[Output]) -> Result<Vec<usize>> {
    analyze_graph(outputs)?
        .into_iter()
        .map(|component| {
            if component.cycle.is_empty() {
                return Ok(component.members[0]);
            }
            let path = component
                .cycle
                .iter()
                .map(|&i| outputs[i].id.as_str())
                .collect::<Vec<_>>()
                .join(" -> ");
            Err(format!("unsupported direct feedthrough loop: {path}"))
        })
        .collect()
}
