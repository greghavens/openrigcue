//! Depth-limited raw-tree search for a window control by exact name.
/// Walk children in raw-view order, requiring both the window type and exact name.
pub(crate) fn window<N: Clone, E>(
    root: &N,
    name: &str,
    first: &impl Fn(&N) -> Result<Option<N>, E>,
    next: &impl Fn(&N) -> Result<Option<N>, E>,
    is_window: &impl Fn(&N) -> Result<bool, E>,
    node_name: &impl Fn(&N) -> Result<String, E>,
) -> Result<Option<N>, E> {
    search(root, name, 2, first, next, is_window, node_name)
}

fn search<N: Clone, E>(
    root: &N,
    name: &str,
    remaining: u32,
    first: &impl Fn(&N) -> Result<Option<N>, E>,
    next: &impl Fn(&N) -> Result<Option<N>, E>,
    is_window: &impl Fn(&N) -> Result<bool, E>,
    node_name: &impl Fn(&N) -> Result<String, E>,
) -> Result<Option<N>, E> {
    if remaining == 0 {
        return Ok(None);
    }
    let mut node = first(root)?;
    while let Some(current) = node {
        if node_name(&current)? == name && is_window(&current)? {
            return Ok(Some(current));
        }
        // The sibling is obtained before descending into this node.
        node = next(&current)?;
        if let Some(found) = search(&current, name, remaining - 1, first, next, is_window, node_name)? {
            return Ok(Some(found));
        }
    }
    Ok(None)
}
