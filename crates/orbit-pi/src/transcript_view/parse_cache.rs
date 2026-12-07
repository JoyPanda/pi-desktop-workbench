//! Bounded history of parsed bodies. Eviction drops only the cache's Rc;
//! elements already using a body retain their snapshot.
use std::{
    collections::{hash_map::DefaultHasher, VecDeque},
    hash::{Hash, Hasher},
    mem::size_of,
    rc::Rc,
};

use crate::markdown::{Block, MdBlock, RichText};

pub(super) struct ParseCache {
    entries: VecDeque<Entry>,
    bytes: usize,
    max_entries: usize,
    max_bytes: usize,
}

struct Entry {
    hash: u64,
    generation: u64,
    source: String,
    blocks: Rc<Vec<MdBlock>>,
    bytes: usize,
}

impl Default for ParseCache {
    fn default() -> Self {
        Self::new(64, 8 * 1024 * 1024)
    }
}

impl ParseCache {
    fn new(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            entries: VecDeque::new(),
            bytes: 0,
            max_entries,
            max_bytes,
        }
    }

    pub(super) fn get(&mut self, source: &str, generation: u64) -> Option<Rc<Vec<MdBlock>>> {
        let hash = source_hash(source);
        // At most 64 entries; exact equality avoids content-hash collisions.
        let ix = self.entries.iter().position(|entry| {
            entry.hash == hash && entry.generation == generation && entry.source == source
        })?;
        let entry = self.entries.remove(ix)?;
        let blocks = entry.blocks.clone();
        self.entries.push_back(entry);
        Some(blocks)
    }

    pub(super) fn insert(&mut self, source: &str, generation: u64, blocks: Rc<Vec<MdBlock>>) {
        let hash = source_hash(source);
        let bytes = source.len() + blocks_bytes(&blocks) + size_of::<Entry>();
        // An oversized body must not flush useful small bodies on every frame.
        if self.max_entries == 0 || bytes > self.max_bytes {
            return;
        }
        if let Some(ix) = self.entries.iter().position(|entry| {
            entry.hash == hash && entry.generation == generation && entry.source == source
        }) {
            if let Some(entry) = self.entries.remove(ix) {
                self.bytes -= entry.bytes;
            }
        }
        while self.entries.len() >= self.max_entries || self.bytes + bytes > self.max_bytes {
            if let Some(entry) = self.entries.pop_front() {
                self.bytes -= entry.bytes;
            } else {
                break;
            }
        }
        self.bytes += bytes;
        self.entries.push_back(Entry {
            hash,
            generation,
            source: source.to_owned(),
            blocks,
            bytes,
        });
    }
}

fn source_hash(source: &str) -> u64 {
    let mut hash = DefaultHasher::new();
    source.hash(&mut hash);
    hash.finish()
}

// Account for owned capacities, including nested containers and duplicated link
// targets. Allocator metadata and Rc control blocks are not included: this is
// a retained-data budget, not a bound on total process memory.
fn rich_bytes(rich: &RichText) -> usize {
    rich.spans.capacity() * size_of::<crate::markdown::InlineSpan>()
        + rich
            .spans
            .iter()
            .map(|span| span.text.capacity() + span.link.as_ref().map_or(0, String::capacity))
            .sum::<usize>()
}

fn blocks_bytes(blocks: &Vec<MdBlock>) -> usize {
    blocks.capacity() * size_of::<MdBlock>()
        + blocks
            .iter()
            .map(|block| match &block.kind {
                Block::Paragraph(rich) | Block::Heading(_, rich) => rich_bytes(rich),
                Block::Code(language, lines) => {
                    language.as_ref().map_or(0, String::capacity)
                        + lines.capacity() * size_of::<String>()
                        + lines.iter().map(String::capacity).sum::<usize>()
                }
                Block::List(items) => {
                    items.capacity() * size_of::<crate::markdown::ListItem>()
                        + items
                            .iter()
                            .map(|item| rich_bytes(&item.text))
                            .sum::<usize>()
                }
                Block::Quote(children) | Block::Alert(_, children) => blocks_bytes(children),
                Block::Rule => 0,
                Block::Table {
                    header,
                    rows,
                    aligns,
                } => {
                    header.capacity() * size_of::<RichText>()
                        + header.iter().map(rich_bytes).sum::<usize>()
                        + rows.capacity() * size_of::<Vec<RichText>>()
                        + rows
                            .iter()
                            .map(|row| {
                                row.capacity() * size_of::<RichText>()
                                    + row.iter().map(rich_bytes).sum::<usize>()
                            })
                            .sum::<usize>()
                        + aligns.capacity() * size_of::<crate::markdown::TableAlign>()
                }
                Block::Image { alt, url } => alt.capacity() + url.capacity(),
            })
            .sum::<usize>()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markdown::parse_blocks;

    fn load(cache: &mut ParseCache, text: &str, generation: u64) -> Rc<Vec<MdBlock>> {
        cache.get(text, generation).unwrap_or_else(|| {
            let blocks = Rc::new(parse_blocks(text));
            cache.insert(text, generation, blocks.clone());
            blocks
        })
    }

    #[test]
    fn revisited_body_survives_capacity_pressure() {
        let mut cache = ParseCache::new(2, usize::MAX);
        let a = load(&mut cache, "a", 1);
        let b = load(&mut cache, "b", 1);
        assert!(Rc::ptr_eq(&a, &load(&mut cache, "a", 1)));
        load(&mut cache, "c", 1);
        assert!(Rc::ptr_eq(&a, &load(&mut cache, "a", 1)));
        assert!(!Rc::ptr_eq(&b, &load(&mut cache, "b", 1)));
    }

    #[test]
    fn byte_budget_evicts_oldest_and_oversized_body_preserves_hot_entries() {
        let body = Rc::new(parse_blocks("a"));
        let budget = 1 + blocks_bytes(&body) + size_of::<Entry>();
        let mut cache = ParseCache::new(64, budget);
        cache.insert("a", 1, body.clone());
        load(&mut cache, "b", 1);
        assert!(cache.get("a", 1).is_none());
        let b = cache.get("b", 1).unwrap();
        load(&mut cache, &"long".repeat(1000), 1);
        assert!(Rc::ptr_eq(&b, &cache.get("b", 1).unwrap()));
        assert!(cache.bytes <= budget);
        assert_eq!(cache.entries.len(), 1);
    }

    #[test]
    fn same_length_edits_and_new_generations_do_not_reuse_a_body() {
        let mut cache = ParseCache::default();
        let first = load(&mut cache, "aaaa", 1);
        assert!(!Rc::ptr_eq(&first, &load(&mut cache, "bbbb", 1)));
        assert!(!Rc::ptr_eq(&first, &load(&mut cache, "aaaa", 2)));
        assert_eq!(cache.entries.len(), 3);
    }

    #[test]
    fn nested_content_counts_toward_budget() {
        let blocks = parse_blocks("> **bold** [link](https://example.com)\n\n| a | b |\n|---|---|\n| c | d |\n\n```rust\nfn main() {}\n```\n");
        assert!(blocks_bytes(&blocks) > blocks.capacity() * size_of::<MdBlock>());
        let mut cache = ParseCache::new(64, blocks_bytes(&blocks) - 1);
        cache.insert("source", 1, Rc::new(blocks));
        assert!(cache.entries.is_empty());
    }
}
