//! String similarity calculation algorithms for FastVM.

/// Calculate string similarity as Levenshtein distance over characters (normalized to 0.0 - 1.0)
pub fn calculate_similarity(s1: &str, s2: &str) -> f64 {
    let chars1: Vec<char> = s1.chars().collect();
    let chars2: Vec<char> = s2.chars().collect();
    let distance = levenshtein(&chars1, &chars2);

    let max_len = chars1.len().max(chars2.len());
    if max_len == 0 {
        return 1.0;
    }

    // Normalize to 0.0 - 1.0 range where 1.0 is identical
    1.0 - (distance as f64 / max_len as f64)
}

/// Dynamic programming Levenshtein distance
fn levenshtein(chars1: &[char], chars2: &[char]) -> usize {
    let len1 = chars1.len();
    let len2 = chars2.len();

    if len1 == 0 {
        return len2;
    }
    if len2 == 0 {
        return len1;
    }

    let mut prev = vec![0; len2 + 1];
    let mut curr = vec![0; len2 + 1];

    // Initialize first row
    for (j, slot) in prev.iter_mut().enumerate() {
        *slot = j;
    }

    for i in 1..=len1 {
        curr[0] = i;

        for j in 1..=len2 {
            let cost = if chars1[i - 1] == chars2[j - 1] { 0 } else { 1 };

            curr[j] = (prev[j] + 1) // deletion
                .min(curr[j - 1] + 1) // insertion
                .min(prev[j - 1] + cost); // substitution
        }

        prev.copy_from_slice(&curr);
    }

    curr[len2]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn similarity_is_one_minus_normalized_edit_distance() {
        let long = "x".repeat(65);
        for (a, b, distance, max_len) in [
            ("", "", 0, 1),
            ("", "ab", 2, 2),
            ("hello", "hello", 0, 5),
            ("hello", "world", 4, 5),
            ("kitten", "sitting", 3, 7),
            ("abc", "abcd", 1, 4),
            // U+0169 and `i` share a low byte.
            ("\u{169}", "i", 1, 1),
            (&long, &long, 0, 65),
        ] {
            let expected = 1.0 - f64::from(distance) / f64::from(max_len);
            assert_eq!(calculate_similarity(a, b), expected, "{a:?} {b:?}");
            assert_eq!(calculate_similarity(b, a), expected, "{b:?} {a:?}");
        }
    }
}
