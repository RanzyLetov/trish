//! Поиск и ранжирование приложений.

/// Ранжирует записи по заранее нормализованному (нижний регистр) ключу.
///
/// Точные совпадения идут раньше префиксов, префиксы — раньше совпадений
/// на границе слова, остальные вхождения — последними. При равном ранге
/// сохраняется исходный порядок записей.
pub(crate) fn rank<'a, T>(
    entries: &'a [T],
    query_lc: &str,
    limit: usize,
    key: impl Fn(&T) -> &str,
) -> Vec<&'a T> {
    if query_lc.is_empty() || limit == 0 {
        return Vec::new();
    }

    let mut found: Vec<(u8, usize, &'a T)> = entries
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| {
            match_rank(key(entry), query_lc).map(|rank| (rank, index, entry))
        })
        .collect();

    found.sort_by_key(|(rank, index, _)| (*rank, *index));
    found.truncate(limit);
    found.into_iter().map(|(_, _, entry)| entry).collect()
}

fn match_rank(haystack: &str, query: &str) -> Option<u8> {
    if haystack == query {
        return Some(0);
    }
    if haystack.starts_with(query) {
        return Some(1);
    }
    if boundary_match(haystack, query) {
        return Some(2);
    }
    haystack.contains(query).then_some(3)
}

fn boundary_match(haystack: &str, query: &str) -> bool {
    haystack.match_indices(query).any(|(index, _)| {
        index > 0
            && haystack[..index]
                .chars()
                .next_back()
                .is_some_and(|ch| !ch.is_alphanumeric())
    })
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
