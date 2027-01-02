use std::io;

use crate::ConfigLayerSource;
use crate::ConfigLayerStack;
use crate::merge_toml_values;
use toml::Value as TomlValue;

const DEFAULT_PROJECT_ROOT_MARKERS: &[&str] = &[".git"];

/// Reads `project_root_markers` from a merged `config.toml` [toml::Value].
///
/// Invariants:
/// - If `project_root_markers` is not specified, returns `Ok(None)`.
/// - If `project_root_markers` is specified, returns `Ok(Some(markers))` where
///   `markers` is a `Vec<String>` (including `Ok(Some(Vec::new()))` for an
///   empty array, which indicates that root detection should be disabled).
/// - Returns an error if `project_root_markers` is specified but is not an
///   array of strings.
pub fn project_root_markers_from_config(config: &TomlValue) -> io::Result<Option<Vec<String>>> {
    let Some(table) = config.as_table() else {
        return Ok(None);
    };
    let Some(markers_value) = table.get("project_root_markers") else {
        return Ok(None);
    };
    let TomlValue::Array(entries) = markers_value else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "project_root_markers must be an array of strings",
        ));
    };
    if entries.is_empty() {
        return Ok(Some(Vec::new()));
    }
    let mut markers = Vec::new();
    for entry in entries {
        let Some(marker) = entry.as_str() else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "project_root_markers must be an array of strings",
            ));
        };
        markers.push(marker.to_string());
    }
    Ok(Some(markers))
}

/// Resolves effective `project_root_markers` across all non-project layers of a
/// [`ConfigLayerStack`], warning and falling back to [`default_project_root_markers`]
/// when the configured value is invalid.
pub fn project_root_markers_from_layer_stack(config_layer_stack: &ConfigLayerStack) -> Vec<String> {
    let mut merged = TomlValue::Table(toml::map::Map::new());
    for layer in config_layer_stack.layers_low_to_high() {
        if matches!(layer.name, ConfigLayerSource::Project { .. }) {
            continue;
        }
        merge_toml_values(&mut merged, &layer.config);
    }

    match project_root_markers_from_config(&merged) {
        Ok(Some(markers)) => markers,
        Ok(None) => default_project_root_markers(),
        Err(err) => {
            tracing::warn!("invalid project_root_markers: {err}");
            default_project_root_markers()
        }
    }
}

pub fn default_project_root_markers() -> Vec<String> {
    DEFAULT_PROJECT_ROOT_MARKERS
        .iter()
        .map(ToString::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::default_project_root_markers;
    use super::project_root_markers_from_layer_stack;
    use crate::ConfigLayerEntry;
    use crate::ConfigLayerSource;
    use crate::ConfigLayerStack;
    use omc_utils_absolute_path::AbsolutePathBuf;
    use pretty_assertions::assert_eq;

    #[test]
    fn layer_stack_ignores_project_layers_for_root_markers() {
        let user_path = AbsolutePathBuf::try_from(std::env::temp_dir().join("omc-user.toml"))
            .expect("absolute path");
        let project_root =
            AbsolutePathBuf::try_from(std::env::temp_dir().join("omc-project")).expect("abs path");
        let stack = ConfigLayerStack::new(
            vec![
                ConfigLayerEntry::new(
                    ConfigLayerSource::User {
                        file: user_path,
                        profile: None,
                    },
                    toml::toml! { project_root_markers = [".workspace"] }.into(),
                ),
                ConfigLayerEntry::new(
                    ConfigLayerSource::Project {
                        dot_codex_folder: project_root,
                    },
                    toml::toml! { project_root_markers = [".evil-override"] }.into(),
                ),
            ],
            Default::default(),
            Default::default(),
        )
        .expect("layer stack");
        assert_eq!(
            project_root_markers_from_layer_stack(&stack),
            vec![".workspace".to_string()]
        );

        let empty_stack =
            ConfigLayerStack::new(vec![], Default::default(), Default::default())
                .expect("empty stack");
        assert_eq!(
            project_root_markers_from_layer_stack(&empty_stack),
            default_project_root_markers()
        );
    }
}
