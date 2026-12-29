use crc_protocol::RepoWorkItem;

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn occurs_bounded(
    text: &str,
    needle: &str,
    allowed_before: impl Fn(char) -> bool,
    allowed_after: impl Fn(char) -> bool,
) -> bool {
    text.char_indices().any(|(start, _)| {
        text[start..].starts_with(needle)
            && text[..start].chars().next_back().is_none_or(&allowed_before)
            && text[start + needle.len()..].chars().next().is_none_or(&allowed_after)
    })
}

fn mentions_url(text: &str, url: &str) -> bool {
    occurs_bounded(text, url, |_| true, |after| !is_word(after) && after != '/' && after != '-')
}

fn mentions_reference(text: &str, reference: &str) -> bool {
    let is_number_reference = reference
        .strip_prefix('#')
        .is_some_and(|number| !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit()));
    is_number_reference
        && occurs_bounded(
            text,
            reference,
            |before| !is_word(before) && before != '/' && before != '&',
            |after| !after.is_ascii_digit(),
        )
}

pub fn mentions(title: &str, body: Option<&str>, item: &RepoWorkItem) -> bool {
    let text = format!("{title}\n{}", body.unwrap_or_default());
    mentions_url(&text, &item.url) || mentions_reference(&text, &item.reference)
}

pub fn mentioned_work_items<'a>(title: &str, body: Option<&str>, items: &'a [RepoWorkItem]) -> Vec<&'a RepoWorkItem> {
    items.iter().filter(|item| mentions(title, body, item)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::parity;

    #[test]
    fn matches_the_recorded_typescript_mentions() {
        for case in parity("mentions") {
            let (review_request, items) = (&case["args"][0], &case["args"][1]);
            let items: Vec<RepoWorkItem> = serde_json::from_value(items.clone()).unwrap();
            let found = mentioned_work_items(
                review_request["title"].as_str().unwrap(),
                review_request["body"].as_str(),
                &items,
            );
            assert_eq!(serde_json::to_value(found).unwrap(), case["output"], "{case}");
        }
    }

    #[test]
    fn survives_multibyte_text_around_a_reference() {
        let item = RepoWorkItem {
            id: "7".into(),
            reference: "#7".into(),
            title: String::new(),
            url: "https://example.test/issues/7".into(),
            body: None,
            kind: crc_protocol::WorkItemKind::Issue,
        };
        assert!(mentions("é", Some("→#7←"), &item));
    }
}
