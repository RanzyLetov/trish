//! Application search and ranking.

/// Ranks entries by a pre-normalized (lowercase) key.
///
/// Exact matches come before prefixes, prefixes before word-boundary matches,
/// and other occurrences last. Equal ranks preserve the original entry order.
pub(crate) fn rank<'a, T>(
    entries: &'a [T],
    query_lc: &str,
    limit: usize,
    key: impl Fn(&T) -> &str,
) -> Vec<&'a T> {
    if query_lc.is_empty() || limit == 0 {
        return Vec::new();
    }

    // Bucket by rank instead of sorting: four passes over the matches in
    // rank order preserve the original entry order within each rank in O(n).
    let mut buckets: [Vec<&'a T>; 4] = std::array::from_fn(|_| Vec::new());
    for entry in entries {
        if let Some(rank) = match_rank(key(entry), query_lc) {
            buckets[rank as usize].push(entry);
        }
    }

    let mut found = Vec::with_capacity(limit.min(entries.len()));
    for bucket in buckets {
        for entry in bucket {
            if found.len() >= limit {
                return found;
            }
            found.push(entry);
        }
    }
    found
}

fn match_rank(haystack: &str, query: &str) -> Option<u8> {
    if haystack == query {
        return Some(0);
    }
    if haystack.starts_with(query) {
        return Some(1);
    }
    let mut found = false;
    for (index, _) in haystack.match_indices(query) {
        found = true;
        if index > 0
            && haystack[..index]
                .chars()
                .next_back()
                .is_some_and(|ch| !ch.is_alphanumeric())
        {
            return Some(2);
        }
    }
    found.then_some(3)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Entry {
        name: &'static str,
        name_lc: String,
    }

    fn entry(name: &'static str) -> Entry {
        Entry {
            name,
            name_lc: name.to_lowercase(),
        }
    }

    fn filter<'a>(entries: &'a [Entry], query: &str, limit: usize) -> Vec<&'a str> {
        let query = query.trim().to_lowercase();
        rank(entries, &query, limit, |entry| entry.name_lc.as_str())
            .into_iter()
            .map(|entry| entry.name)
            .collect()
    }

    #[test]
    fn empty_query_returns_no_suggestions() {
        let entries = vec![entry("Alacritty"), entry("Foot")];
        assert!(filter(&entries, "", 8).is_empty());
        assert!(filter(&entries, "   ", 8).is_empty());
    }

    #[test]
    fn ranks_prefix_matches_first() {
        let entries = vec![entry("Alacritty"), entry("Foot"), entry("Fuzzel")];
        assert_eq!(filter(&entries, "f", 8), vec!["Foot", "Fuzzel"]);
    }

    #[test]
    fn ranks_exact_and_word_boundary_matches() {
        let entries = vec![entry("Visual Studio Code"), entry("Code"), entry("Encode")];
        assert_eq!(
            filter(&entries, "code", 8),
            vec!["Code", "Visual Studio Code", "Encode"]
        );
    }

    #[test]
    fn respects_limit() {
        let entries = vec![entry("One"), entry("Two"), entry("Three")];
        let found = filter(&entries, "t", 1);
        assert_eq!(found, vec!["Two"]);
    }
}
