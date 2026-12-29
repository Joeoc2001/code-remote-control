use sha2::{Digest, Sha256};

pub fn hash_diff_text(text: &str) -> String {
    Sha256::digest(text).iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIFF: &str = "diff --git a/src/widget.ts b/src/widget.ts
index 1111111..2222222 100644
--- a/src/widget.ts
+++ b/src/widget.ts
@@ -1,3 +1,4 @@
 context
+added
 context
";

    #[test]
    fn hashes_identical_diffs_identically_whatever_commits_produced_them() {
        assert_eq!(hash_diff_text(DIFF), hash_diff_text(&String::from(DIFF)));
        assert_eq!(hash_diff_text(""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
    }

    #[test]
    fn changes_when_a_single_character_of_the_diff_changes() {
        assert_ne!(hash_diff_text(DIFF), hash_diff_text(&DIFF.replace("+added", "+addedd")));
    }
}
