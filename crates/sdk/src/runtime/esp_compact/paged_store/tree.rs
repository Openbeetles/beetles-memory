use super::codec::*;
use super::{Pages, Transaction};
use bm_core::Result;

const CHUNK: usize = PAGE - 5 - PTR;

impl Pages {
    fn descend(
        &self,
        mut page: PageRef,
        key: Option<&[u8]>,
        parents: &mut Vec<(PageRef, usize)>,
    ) -> Result<(PageRef, Node)> {
        loop {
            if parents.len() >= MAX_DEPTH {
                return Err(corrupt("index_depth_exceeded"));
            }
            let node = Node::decode(&self.read_page(page)?)?;
            if !node.branch {
                return Ok((page, node));
            }
            let index = key.map_or(0, |key| {
                node.entries
                    .partition_point(|e| e.key.as_slice() <= key)
                    .saturating_sub(1)
            });
            parents.push((page, index));
            page = node.entries[index].page;
        }
    }
    pub(super) fn value_ref(&self, root: Root, key: &[u8]) -> Result<Option<PageRef>> {
        if root.tree.id == 0 {
            return Ok(None);
        }
        let (_, leaf) = self.descend(root.tree, Some(key), &mut Vec::new())?;
        Ok(leaf
            .entries
            .binary_search_by(|e| e.key.as_slice().cmp(key))
            .ok()
            .map(|i| leaf.entries[i].page))
    }
    pub(super) fn value(&self, mut page: PageRef, max: usize) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        let mut expected = None;
        loop {
            let bytes = self.read_page(page)?;
            let (remaining, next, chunk) = value_parts(&bytes)?;
            if let Some(left) = expected {
                if left != remaining {
                    return Err(corrupt("fragment_length_mismatch"));
                }
            } else {
                if remaining > max {
                    return Err(capacity("record_exceeds_working_set"));
                }
                out.try_reserve_exact(remaining)
                    .map_err(|_| capacity("record_allocation_failed"))?;
            }
            out.extend_from_slice(chunk);
            if next.id == 0 {
                return Ok(out);
            }
            expected = Some(remaining - chunk.len());
            page = next;
        }
    }
    pub(super) fn get(&self, root: Root, key: &[u8], max: usize) -> Result<Option<Vec<u8>>> {
        self.value_ref(root, key)?
            .map(|page| self.value(page, max))
            .transpose()
    }

    /// Search from the logical lower bound, then walk the parent path to the
    /// next leaf. Only page references (never sibling nodes) stay on the path.
    pub(super) fn scan(
        &self,
        root: Root,
        prefix: &[u8],
        after: Option<&[u8]>,
        mut visit: impl FnMut(&[u8], PageRef) -> Result<bool>,
    ) -> Result<()> {
        if root.tree.id == 0 {
            return Ok(());
        }
        let start = after.unwrap_or(prefix);
        let mut parents = Vec::new();
        let (_, mut leaf) = self.descend(root.tree, Some(start), &mut parents)?;
        let mut index = leaf.entries.partition_point(|e| {
            e.key.as_slice() < start || (after.is_some() && e.key.as_slice() == start)
        });
        loop {
            for e in &leaf.entries[index..] {
                if !e.key.starts_with(prefix) || !visit(&e.key, e.page)? {
                    return Ok(());
                }
            }
            let next = loop {
                let Some((parent, old)) = parents.pop() else {
                    return Ok(());
                };
                let node = Node::decode(&self.read_page(parent)?)?;
                if let Some(entry) = node.entries.get(old + 1) {
                    parents.push((parent, old + 1));
                    break entry.page;
                }
            };
            (_, leaf) = self.descend(next, None, &mut parents)?;
            index = 0;
        }
    }
}

impl Transaction<'_> {
    fn write_value(&mut self, bytes: &[u8]) -> Result<PageRef> {
        let mut next = PageRef::default();
        let mut total = 0;
        if bytes.is_empty() {
            return self.write_page(&value_page(0, next, &[])?);
        }
        for chunk in bytes.rchunks(CHUNK) {
            total += chunk.len();
            next = self.write_page(&value_page(total, next, chunk)?)?;
        }
        Ok(next)
    }
    fn retire_value(&mut self, mut page: PageRef) -> Result<()> {
        let mut expected = None;
        while page.id != 0 {
            let bytes = self.pages.read_page(page)?;
            let (remaining, next, chunk) = value_parts(&bytes)?;
            if expected.is_some_and(|left| left != remaining) {
                return Err(corrupt("retired_fragment_length_mismatch"));
            }
            expected = Some(remaining - chunk.len());
            self.retire(page, bytes.len())?;
            page = next;
        }
        Ok(())
    }
    fn write_nodes(&mut self, mut node: Node) -> Result<Vec<Entry>> {
        if node.entries.is_empty() {
            return Ok(Vec::new());
        }
        let right = if node.encoded_len() > PAGE {
            let total = node.encoded_len();
            let mut size = 3;
            let mut best = None;
            for (i, entry) in node.entries[..node.entries.len() - 1].iter().enumerate() {
                size += 2 + entry.key.len() + PTR;
                let other = total + 3 - size;
                if size <= PAGE && other <= PAGE {
                    let distance = size.abs_diff(other);
                    if best.is_none_or(|(_, d)| distance < d) {
                        best = Some((i + 1, distance));
                    }
                }
            }
            let split = best.ok_or_else(|| capacity("no_valid_index_page_split"))?.0;
            Some(Node {
                branch: node.branch,
                entries: node.entries.split_off(split),
            })
        } else {
            None
        };
        let mut out = Vec::with_capacity(if right.is_some() { 2 } else { 1 });
        for n in std::iter::once(node).chain(right) {
            let bytes = n.encode()?;
            let page = self.write_page(&bytes)?;
            out.push(Entry {
                key: n.entries.into_iter().next().unwrap().key,
                page,
            });
        }
        Ok(out)
    }
    pub(super) fn set(&mut self, key: Vec<u8>, value: Option<&[u8]>) -> Result<()> {
        if key.len() + PTR + 5 > PAGE / 2 {
            return Err(capacity("index_key_exceeds_page"));
        }
        let mut parents = Vec::new();
        let (old_page, mut node) = if self.root.tree.id == 0 {
            (PageRef::default(), Node::empty())
        } else {
            self.pages
                .descend(self.root.tree, Some(&key), &mut parents)?
        };
        let original_size = node.encoded_len();
        let found = node.entries.binary_search_by(|e| e.key.cmp(&key));
        match (found, value) {
            (Err(_), None) => return Ok(()),
            (Ok(i), None) => {
                self.retire_value(node.entries.remove(i).page)?;
            }
            (Ok(i), Some(raw)) => {
                self.retire_value(node.entries[i].page)?;
                node.entries[i].page = self.write_value(raw)?;
            }
            (Err(i), Some(raw)) => {
                let page = self.write_value(raw)?;
                node.entries.insert(i, Entry { key, page });
            }
        }
        self.retire(old_page, original_size)?;
        let mut children = self.write_nodes(node)?;
        while let Some((p, index)) = parents.pop() {
            let bytes = self.pages.read_page(p)?;
            let mut parent = Node::decode(&bytes)?;
            self.retire(p, bytes.len())?;
            parent.entries.splice(index..=index, children);
            children = self.write_nodes(parent)?;
        }
        self.root.tree = match children.len() {
            0 => PageRef::default(),
            1 => children.pop().unwrap().page,
            _ => {
                let node = Node {
                    branch: true,
                    entries: children,
                };
                self.write_page(&node.encode()?)?
            }
        };
        Ok(())
    }
}
