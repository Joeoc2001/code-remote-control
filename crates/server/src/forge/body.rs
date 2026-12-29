pub fn is_stdin_placeholder_body(body: &str) -> bool {
    matches!(body.trim(), "@-" | "@" | "-")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_only_bodies_that_are_nothing_but_a_placeholder() {
        for body in ["@-", "@", "-", " @- \n"] {
            assert!(is_stdin_placeholder_body(body), "{body:?}");
        }
        for body in ["", "- item", "@someone", "--", "Pass `@-` to gh"] {
            assert!(!is_stdin_placeholder_body(body), "{body:?}");
        }
    }
}
