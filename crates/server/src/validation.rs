use crc_protocol::{RepoRef, RepoSource};

pub fn is_valid_container_id(id: &str) -> bool {
    (12..=64).contains(&id.len()) && id.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_path_segment(segment: &str) -> bool {
    !segment.is_empty() && segment.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

pub fn repo_name_error(repo: &RepoRef) -> Option<&'static str> {
    let segments: Vec<&str> = repo.repo_full_name.split('/').collect();
    let well_formed = segments.iter().all(|segment| is_path_segment(segment));
    match repo.repo_source {
        RepoSource::Github if well_formed && segments.len() == 2 => None,
        RepoSource::Github => Some("GitHub repoFullName must be in owner/repo format"),
        RepoSource::Gitlab if well_formed && segments.len() >= 2 => None,
        RepoSource::Gitlab => Some("GitLab repoFullName must be in namespace/repo format"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_docker_container_ids() {
        for (id, valid) in [
            ("c0ffee000000", true),
            (&"a".repeat(64), true),
            ("c0ffee00000", false),
            (&"a".repeat(65), false),
            ("C0FFEE000000", false),
            ("../etc", false),
        ] {
            assert_eq!(is_valid_container_id(id), valid, "{id}");
        }
    }

    #[test]
    fn accepts_only_the_repository_names_each_forge_uses() {
        for (repo_full_name, on_github, on_gitlab) in [
            ("acme/widgets", true, true),
            ("a.b_c-d/E9", true, true),
            ("group/sub/repo", false, true),
            ("widgets", false, false),
            ("", false, false),
            ("acme/", false, false),
            ("acme//widgets", false, false),
            ("acme/wid gets", false, false),
        ] {
            for (repo_source, valid) in [(RepoSource::Github, on_github), (RepoSource::Gitlab, on_gitlab)] {
                let repo = RepoRef { repo_source, repo_full_name: repo_full_name.into() };
                assert_eq!(repo_name_error(&repo).is_none(), valid, "{repo:?}");
            }
        }
    }
}
