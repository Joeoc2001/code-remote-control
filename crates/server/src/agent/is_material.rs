use std::path::Path;

use anyhow::{Result, bail};
use crc_protocol::prompts::IS_MATERIAL_PATH;
use serde_json::Value;

use super::text::{js_trim, read_optional};

pub fn read_is_material_change(path: &Path) -> Result<Option<bool>> {
    read_optional(path)?.map(|raw| parse_is_material(&raw)).transpose()
}

fn parse_is_material(raw: &str) -> Result<bool> {
    match js_trim(raw) {
        "true" => Ok(true),
        "false" => Ok(false),
        other => bail!("{IS_MATERIAL_PATH} must hold 'true' or 'false', but holds {}", Value::from(other)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(content: &str) -> Result<Option<bool>> {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("crc-is-material");
        std::fs::write(&file, content).unwrap();
        read_is_material_change(&file)
    }

    #[test]
    fn reads_the_path_the_prompts_tell_agents_to_write_to() {
        assert_eq!(IS_MATERIAL_PATH, "/run/crc-is-material");
    }

    #[test]
    fn maps_true_and_false_ignoring_surrounding_whitespace() {
        assert_eq!(read("true").unwrap(), Some(true));
        assert_eq!(read("false\n").unwrap(), Some(false));
        assert_eq!(read("  true  \n").unwrap(), Some(true));
    }

    #[test]
    fn reports_a_missing_file_as_not_reported() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read_is_material_change(&dir.path().join("absent")).unwrap(), None);
    }

    #[test]
    fn fails_loudly_on_garbage() {
        for garbage in ["", "yes", "TRUE", "true false", "1"] {
            let expected = format!("/run/crc-is-material must hold 'true' or 'false', but holds \"{garbage}\"");
            assert_eq!(read(garbage).unwrap_err().to_string(), expected);
        }
    }
}
