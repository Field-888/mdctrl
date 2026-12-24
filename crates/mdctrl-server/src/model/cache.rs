//! Shared document models and layouts.
//!
//! Entries depend on the content only, not on a path or revision. So a content that returns, or
//! that several documents share, is parsed once.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use mdctrl_core::ErrorReport;
use mdctrl_render::{DocLayout, DocLayoutKey, DocModel, DocModelKey, layout};

use crate::dispatch::internal;
use crate::media::placeholder_metrics;

const MODEL_CAPACITY: u64 = 128 * 1024 * 1024;
const LAYOUT_CAPACITY: u64 = 64 * 1024 * 1024;
/// Estimated memory of a model for each byte of its source.
const MODEL_FACTOR: u64 = 6;
/// Estimated memory of a model without content.
const MODEL_BASE: u64 = 1024;
/// Estimated memory of a line and of a span without its text.
const LINE_COST: u64 = 128;
const SPAN_COST: u64 = 96;
const MAX_WIDTHS: usize = 4;

struct Layout {
    width: u32,
    layout: Arc<DocLayout>,
    cost: u64,
    used: u64,
}

struct Entry {
    model: Arc<DocModel>,
    cost: u64,
    used: u64,
    /// Removed together with the model.
    layouts: Vec<Layout>,
}

#[derive(Default)]
struct Entries {
    models: HashMap<DocModelKey, Entry>,
    /// Keys by last use, the oldest one first. Every use has its own number.
    models_by_use: BTreeMap<u64, DocModelKey>,
    layouts_by_use: BTreeMap<u64, DocLayoutKey>,
    model_bytes: u64,
    layout_bytes: u64,
    last_use: u64,
}

pub(crate) struct ModelCache {
    entries: Mutex<Entries>,
    model_capacity: u64,
    layout_capacity: u64,
}

impl Default for ModelCache {
    fn default() -> Self {
        Self::new(MODEL_CAPACITY, LAYOUT_CAPACITY)
    }
}

impl ModelCache {
    fn new(model_capacity: u64, layout_capacity: u64) -> Self {
        Self {
            entries: Mutex::default(),
            model_capacity,
            layout_capacity,
        }
    }

    fn entries(&self) -> MutexGuard<'_, Entries> {
        // Nothing in here panics between two changes that belong together.
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn get(&self, key: &DocModelKey) -> Option<Arc<DocModel>> {
        self.entries().use_model(key)
    }

    /// Keeps a model, unless it is larger than the whole cache. A model that is there already stays
    /// with its layouts.
    pub(crate) fn insert(&self, key: DocModelKey, model: &Arc<DocModel>) {
        let mut entries = self.entries();
        if entries.use_model(&key).is_some() {
            return;
        }
        let cost = model_cost(model);
        if cost > self.model_capacity {
            return;
        }
        let used = entries.next_use();
        entries.models_by_use.insert(used, key.clone());
        entries.model_bytes += cost;
        let entry = Entry {
            model: Arc::clone(model),
            cost,
            used,
            layouts: Vec::new(),
        };
        entries.models.insert(key, entry);
        entries.shrink_models(self.model_capacity);
    }

    /// Returns the layout of a model for one width. Computed outside of the lock, so two threads may
    /// do the same work. Both use the result that was finished first.
    #[cfg_attr(not(test), expect(dead_code, reason = "called by views, SV-06"))]
    pub(crate) fn layout(
        &self,
        key: &DocLayoutKey,
        model: &DocModel,
    ) -> Result<Arc<DocLayout>, ErrorReport> {
        if let Some(found) = self.entries().use_layout(key) {
            return Ok(found);
        }
        let metrics = placeholder_metrics(model);
        let created = Arc::new(layout(model, key.width, &metrics).map_err(internal)?);
        let mut entries = self.entries();
        if let Some(found) = entries.use_layout(key) {
            return Ok(found);
        }
        entries.insert_layout(key, &created, self.layout_capacity);
        Ok(created)
    }

    /// Drops every model that is not in use.
    #[cfg(test)]
    pub(crate) fn clear(&self) {
        self.entries().shrink_models(0);
    }
}

impl Entries {
    fn next_use(&mut self) -> u64 {
        self.last_use += 1;
        self.last_use
    }

    fn use_model(&mut self, key: &DocModelKey) -> Option<Arc<DocModel>> {
        let used = self.next_use();
        let entry = self.models.get_mut(key)?;
        self.models_by_use.remove(&entry.used);
        self.models_by_use.insert(used, key.clone());
        entry.used = used;
        Some(Arc::clone(&entry.model))
    }

    fn use_layout(&mut self, key: &DocLayoutKey) -> Option<Arc<DocLayout>> {
        let used = self.next_use();
        let entry = self.models.get_mut(&key.doc_model_key)?;
        let mut layouts = entry.layouts.iter_mut();
        let found = layouts.find(|found| found.width == key.width)?;
        self.layouts_by_use.remove(&found.used);
        self.layouts_by_use.insert(used, key.clone());
        found.used = used;
        Some(Arc::clone(&found.layout))
    }

    fn insert_layout(&mut self, key: &DocLayoutKey, layout: &Arc<DocLayout>, capacity: u64) {
        let cost = layout_cost(layout);
        let used = self.next_use();
        // The model may have been removed while the layout was computed.
        let Some(entry) = self.models.get_mut(&key.doc_model_key) else {
            return;
        };
        if cost > capacity {
            return;
        }
        let oldest = entry.layouts.iter().map(|found| found.used).min();
        let has_all_widths = entry.layouts.len() >= MAX_WIDTHS;
        entry.layouts.push(Layout {
            width: key.width,
            layout: Arc::clone(layout),
            cost,
            used,
        });
        self.layouts_by_use.insert(used, key.clone());
        self.layout_bytes += cost;
        if let Some(oldest) = oldest.filter(|_| has_all_widths) {
            self.remove_layout(oldest);
        }
        while self.layout_bytes > capacity
            && let Some(oldest) = self.layouts_by_use.keys().next().copied()
        {
            self.remove_layout(oldest);
        }
    }

    fn remove_layout(&mut self, used: u64) {
        let Some(key) = self.layouts_by_use.remove(&used) else {
            return;
        };
        if let Some(entry) = self.models.get_mut(&key.doc_model_key)
            && let Some(index) = entry.layouts.iter().position(|found| found.used == used)
        {
            self.layout_bytes -= entry.layouts.swap_remove(index).cost;
        }
    }

    /// Removes the models that were not used for the longest time. A model that a query or the
    /// pipeline holds stays, because removing it would not free its memory.
    fn shrink_models(&mut self, capacity: u64) {
        let mut excess = self.model_bytes.saturating_sub(capacity);
        let mut removed = Vec::new();
        for (used, key) in &self.models_by_use {
            if excess == 0 {
                break;
            }
            if let Some(entry) = self.models.get(key)
                && Arc::strong_count(&entry.model) == 1
            {
                excess = excess.saturating_sub(entry.cost);
                removed.push(*used);
            }
        }
        for used in removed {
            if let Some(key) = self.models_by_use.remove(&used)
                && let Some(entry) = self.models.remove(&key)
            {
                self.model_bytes -= entry.cost;
                for layout in entry.layouts {
                    self.layouts_by_use.remove(&layout.used);
                    self.layout_bytes -= layout.cost;
                }
            }
        }
    }
}

fn model_cost(model: &DocModel) -> u64 {
    MODEL_BASE + MODEL_FACTOR * count(model.source_map.as_str().len())
}

fn layout_cost(layout: &DocLayout) -> u64 {
    let spans = layout.lines.iter().flat_map(|line| &line.spans);
    let text: u64 = spans.map(|span| SPAN_COST + count(span.text.len())).sum();
    LINE_COST * count(layout.lines.len()) + text
}

fn count(length: usize) -> u64 {
    u64::try_from(length).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use mdctrl_protocol::DocumentFingerprint;

    use super::*;
    use crate::model::{model_key, parse_document};

    fn model(text: &str) -> (DocModelKey, Arc<DocModel>) {
        let fingerprint = DocumentFingerprint::new(crate::util::fingerprint(text.as_bytes()));
        let model = parse_document(text.into()).unwrap();
        (model_key(&fingerprint.unwrap()), Arc::new(model))
    }

    fn width(key: &DocModelKey, width: u32) -> DocLayoutKey {
        DocLayoutKey {
            doc_model_key: key.clone(),
            width,
        }
    }

    fn assert_consistent(cache: &ModelCache) {
        let entries = cache.entries();
        let models: u64 = entries.models.values().map(|entry| entry.cost).sum();
        let layouts = || entries.models.values().flat_map(|entry| &entry.layouts);
        assert_eq!(entries.model_bytes, models);
        assert_eq!(
            entries.layout_bytes,
            layouts().map(|found| found.cost).sum::<u64>()
        );
        assert_eq!(entries.models_by_use.len(), entries.models.len());
        assert_eq!(entries.layouts_by_use.len(), layouts().count());
    }

    /// D-17: models.
    #[test]
    fn the_model_that_was_not_used_for_the_longest_time_goes_first() {
        let [a, b, c, d] = ["aaaa", "bbbb", "cccc", "dddd"].map(model);
        let cache = ModelCache::new(3 * model_cost(&a.1), LAYOUT_CAPACITY);
        let keys = [&a, &b, &c, &d].map(|(key, _)| key.clone());
        let held = Arc::clone(&b.1);
        for (key, model) in [a, b, c] {
            cache.insert(key, &model);
        }
        // `a` was used last and `b` is in use, so `c` goes although `b` is older.
        assert!(cache.get(&keys[0]).is_some());
        cache.insert(d.0, &d.1);
        let present = keys.each_ref().map(|key| cache.get(key).is_some());
        assert_eq!(present, [true, true, false, true]);
        assert_consistent(&cache);

        // Only models in use can exceed the capacity.
        drop(held);
        cache.clear();
        let present = keys.map(|key| cache.get(&key).is_some());
        assert_eq!(present, [false, false, false, true]);
        drop(d.1);
        cache.clear();
        assert_eq!(cache.entries().model_bytes, 0);
        assert_consistent(&cache);
    }

    #[test]
    fn a_model_larger_than_the_cache_is_not_kept() {
        let (small, large) = (model("a"), model(&"b".repeat(1000)));
        let cache = ModelCache::new(model_cost(&small.1), LAYOUT_CAPACITY);
        cache.insert(small.0.clone(), &small.1);
        cache.insert(large.0.clone(), &large.1);
        assert!(cache.get(&small.0).is_some() && cache.get(&large.0).is_none());
        // Its layout can be used all the same.
        let layout = cache.layout(&width(&large.0, 80), &large.1).unwrap();
        assert!(layout.total_lines > 0);
        assert_consistent(&cache);
    }

    /// D-17: layouts.
    #[test]
    fn a_model_keeps_four_widths_and_takes_them_along() {
        let cache = ModelCache::default();
        let (key, model) = model("# Title\n\ntext");
        cache.insert(key.clone(), &model);
        let first = cache.layout(&width(&key, 40), &model).unwrap();
        let again = cache.layout(&width(&key, 40), &model).unwrap();
        assert!(Arc::ptr_eq(&first, &again));
        for other in [60, 80, 100] {
            cache.layout(&width(&key, other), &model).unwrap();
        }
        cache.layout(&width(&key, 40), &model).unwrap();
        cache.layout(&width(&key, 120), &model).unwrap();
        let mut widths: Vec<_> = {
            let entries = cache.entries();
            let layouts = entries.models[&key].layouts.iter();
            layouts.map(|layout| layout.width).collect()
        };
        widths.sort_unstable();
        assert_eq!(widths, [40, 80, 100, 120]);
        assert_consistent(&cache);
        drop(model);
        cache.clear();
        assert_eq!(cache.entries().layout_bytes, 0);
        assert_consistent(&cache);
    }

    #[test]
    fn layouts_have_a_limit_of_their_own() {
        let (one, two) = (model("one"), model("two"));
        let cost = {
            let cache = ModelCache::default();
            layout_cost(&cache.layout(&width(&one.0, 80), &one.1).unwrap())
        };
        let cache = ModelCache::new(MODEL_CAPACITY, cost);
        for (key, model) in [&one, &two] {
            cache.insert(key.clone(), model);
            cache.layout(&width(key, 80), model).unwrap();
        }
        let entries = cache.entries();
        assert!(entries.models[&one.0].layouts.is_empty());
        assert_eq!(entries.models[&two.0].layouts.len(), 1);
        drop(entries);
        assert_consistent(&cache);
    }
}
