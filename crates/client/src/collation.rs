use std::cmp::Ordering;

const PUNCTUATION: &str = "_-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";

fn primary_weight(character: char) -> (u8, u32) {
    match PUNCTUATION.find(character) {
        Some(position) => (0, position as u32),
        None if character.is_ascii_digit() => (1, character as u32),
        None => (2, character.to_ascii_lowercase() as u32),
    }
}

pub fn locale_compare(a: &str, b: &str) -> Ordering {
    let primary = a.chars().map(primary_weight).cmp(b.chars().map(primary_weight));
    primary.then_with(|| a.chars().map(|c| c.is_uppercase()).cmp(b.chars().map(|c| c.is_uppercase())))
}

#[cfg(test)]
mod tests {
    use super::locale_compare;

    #[test]
    fn orders_repository_names_as_the_browser_does() {
        let mut names =
            ["b/a", "B/a", "a.b/x", "a-b/x", "a_b/x", "a/x", "a1/x", "A/x", "ab/x", "Zeta/x", "github:a", "gitlab:a"];
        names.sort_by(|a, b| locale_compare(a, b));
        assert_eq!(
            names,
            ["a_b/x", "a-b/x", "a.b/x", "a/x", "A/x", "a1/x", "ab/x", "b/a", "B/a", "github:a", "gitlab:a", "Zeta/x"]
        );
    }
}
