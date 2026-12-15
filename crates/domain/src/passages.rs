//! Match the parts of a message that still need interpretation.
/// Byte offsets within the exact original message.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct ByteRange {
    /// Inclusive start offset.
    pub start: usize,
    /// Exclusive end offset.
    pub end: usize,
}

/// Locate each passage in order, skipping previously resolved occurrences.
///
/// # Errors
/// A passage is blank or cannot be matched to unresolved text.
pub fn match_passages<'a>(
    text: &str,
    parts: impl Iterator<Item = &'a str>,
    resolved: &[(usize, usize)],
) -> Result<Vec<ByteRange>, String> {
    let mut ranges = Vec::new();
    let mut cursor = 0;
    for passage in parts {
        if passage.is_empty() {
            return Err("passage must not be empty".into());
        }
        if passage.trim().is_empty() {
            return Err("passage must contain non-whitespace text".into());
        }
        let (start, end) = loop {
            let Some(relative) = text.get(cursor..).and_then(|tail| tail.find(passage)) else {
                return Err(format!("no unresolved occurrence in order: {passage}"));
            };
            let start = cursor + relative;
            let end = start + passage.len();
            match resolved.iter().find(|&&(a, b)| start < b && a < end) {
                Some(&(_, covered_end)) => cursor = covered_end,
                None => break (start, end),
            }
        };
        ranges.push(ByteRange { start, end });
        cursor = end;
    }
    Ok(ranges)
}

/// Return remaining nonblank text after removing resolved byte intervals.
///
/// # Panics
/// Panics if a stored offset splits a Unicode character.
pub fn unresolved_segments(text: &str, resolved: &[(usize, usize)]) -> Vec<String> {
    let mut intervals = resolved.to_vec();
    intervals.sort_unstable();
    let mut pending = Vec::new();
    let mut cursor = 0;
    for (start, end) in intervals {
        let start = start.min(text.len());
        let end = end.min(text.len());
        if start > cursor {
            let segment = text[cursor..start].trim();
            if !segment.is_empty() {
                pending.push(segment.to_owned());
            }
        }
        cursor = cursor.max(end);
    }
    if cursor < text.len() {
        let segment = text[cursor..].trim();
        if !segment.is_empty() {
            pending.push(segment.to_owned());
        }
    }
    pending
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passages_match_in_order_and_ignore_whitespace_between() {
        let text = "First.   Second.";
        let parts = ["First.", "Second."];
        let ranges = match_passages(text, parts.into_iter(), &[]).expect("ordered passages match");
        assert_eq!(ranges.len(), 2, "both passages are covered");
        let resolved: Vec<(usize, usize)> = ranges
            .iter()
            .map(|range| (range.start, range.end))
            .collect();
        assert!(
            unresolved_segments(text, &resolved).is_empty(),
            "whitespace between passages is not pending"
        );
    }

    #[test]
    fn passages_reject_changed_text_and_reordered_parts() {
        let text = "Alpha beta gamma";
        assert!(
            match_passages(text, ["gamma", "Alpha"].into_iter(), &[]).is_err(),
            "out of order passages are rejected"
        );
        assert!(
            match_passages(text, ["Alpha delta"].into_iter(), &[]).is_err(),
            "changed wording is rejected"
        );
    }

    #[test]
    fn passages_skip_already_resolved_duplicate_occurrences() {
        let text = "ตรวจสอบ ตรวจสอบ";
        let first =
            match_passages(text, ["ตรวจสอบ"].into_iter(), &[]).expect("first occurrence matches");
        let resolved = vec![(first[0].start, first[0].end)];
        let second = match_passages(text, ["ตรวจสอบ"].into_iter(), &resolved)
            .expect("later unresolved occurrence matches");
        assert!(
            second[0].start >= first[0].end,
            "the second occurrence must follow the resolved one"
        );
        let all_resolved = vec![
            (first[0].start, first[0].end),
            (second[0].start, second[0].end),
        ];
        assert!(
            match_passages(text, ["ตรวจสอบ"].into_iter(), &all_resolved).is_err(),
            "all occurrences resolved is rejected"
        );
    }

    #[test]
    fn unresolved_segments_keep_uncovered_input_pending() {
        let text = "One two three";
        let partial = unresolved_segments(text, &[(0, 3)]);
        assert_eq!(
            partial,
            vec!["two three".to_owned()],
            "uncovered remainder stays visible"
        );
        let middle = unresolved_segments(text, &[(0, 3), (8, 13)]);
        assert_eq!(
            middle,
            vec!["two".to_owned()],
            "uncovered middle remains pending"
        );
        assert!(
            unresolved_segments("One   Three", &[(0, 3), (6, 11)]).is_empty(),
            "whitespace-only gaps are ignored"
        );
    }
}
