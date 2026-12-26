//! Project formatting settings. Only match the current file, never walk a glob.
use globset::{GlobBuilder, GlobSetBuilder};
use lsp_types::FormattingOptions;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// Effective settings after applying the project defaults and matching overrides.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Rules {
    pub align_declarations: bool,
    pub align_assignments: bool,
    pub align_inline_comments: bool,
    pub compact_power: bool,
    pub indent_multiline_signatures: bool,
    pub space_after_pragma_hash: Option<bool>,
    pub top_level_blank_lines: Option<u8>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    #[serde(default)]
    format: Format,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Format {
    #[serde(flatten)]
    style: Style,
    profiles: BTreeMap<String, Style>,
    overrides: Vec<Override>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Override {
    files: Vec<String>,
    profile: Option<String>,
    #[serde(flatten)]
    style: Style,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Style {
    #[serde(default, deserialize_with = "indent_width")]
    indent_width: Option<u32>,
    use_tabs: Option<bool>,
    align_declarations: Option<bool>,
    align_assignments: Option<bool>,
    align_inline_comments: Option<bool>,
    compact_power: Option<bool>,
    indent_multiline_signatures: Option<bool>,
    space_after_pragma_hash: Option<bool>,
    #[serde(default, deserialize_with = "top_level_blank_lines")]
    top_level_blank_lines: Option<u8>,
}

// Check every width, including those in unused profiles and unmatched rules.
fn indent_width<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<u32>, D::Error> {
    let width = u32::deserialize(input)?;
    if !(1..=16).contains(&width) {
        return Err(serde::de::Error::custom(
            "indent_width must be between 1 and 16",
        ));
    }
    Ok(Some(width))
}

fn top_level_blank_lines<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<Option<u8>, D::Error> {
    let count = u8::deserialize(input)?;
    if count > 3 {
        return Err(serde::de::Error::custom(
            "top_level_blank_lines must be between 0 and 3",
        ));
    }
    Ok(Some(count))
}

impl Style {
    fn apply(&self, options: &mut FormattingOptions, rules: &mut Rules) {
        if let Some(width) = self.indent_width {
            options.tab_size = width;
        }
        if let Some(tabs) = self.use_tabs {
            options.insert_spaces = !tabs;
        }
        *rules = Rules {
            align_declarations: self.align_declarations.unwrap_or(rules.align_declarations),
            align_assignments: self.align_assignments.unwrap_or(rules.align_assignments),
            align_inline_comments: self
                .align_inline_comments
                .unwrap_or(rules.align_inline_comments),
            compact_power: self.compact_power.unwrap_or(rules.compact_power),
            indent_multiline_signatures: self
                .indent_multiline_signatures
                .unwrap_or(rules.indent_multiline_signatures),
            space_after_pragma_hash: self
                .space_after_pragma_hash
                .or(rules.space_after_pragma_hash),
            top_level_blank_lines: self.top_level_blank_lines.or(rules.top_level_blank_lines),
        };
    }
}

#[cfg(test)]
pub(crate) fn for_test(value: serde_json::Value) -> Rules {
    let style: Style = serde_json::from_value(value).unwrap();
    let mut rules = Rules::default();
    style.apply(&mut FormattingOptions::default(), &mut rules);
    rules
}

impl Override {
    fn matches(&self, file: &Path) -> Result<bool, String> {
        if self.files.is_empty() || self.files.iter().any(|p| p.trim().is_empty()) {
            return Err("format.overrides.files requires nonempty patterns".into());
        }
        let mut globs = GlobSetBuilder::new();
        for pattern in &self.files {
            let glob = GlobBuilder::new(pattern)
                .literal_separator(true)
                .build()
                .map_err(|e| e.to_string())?;
            globs.add(glob);
        }
        Ok(globs.build().map_err(|e| e.to_string())?.is_match(file))
    }
}

fn settings(
    text: &str,
    file: &Path,
    mut options: FormattingOptions,
) -> Result<(FormattingOptions, Rules), String> {
    let Config { format } = toml::from_str(text).map_err(|e| e.to_string())?;
    let mut rules = Rules::default();
    format.style.apply(&mut options, &mut rules);
    for rule in format.overrides {
        let matches = rule.matches(file)?;
        if let Some(name) = rule.profile {
            let profile = format
                .profiles
                .get(&name)
                .ok_or_else(|| format!("unknown format profile {name:?}"))?;
            if matches {
                profile.apply(&mut options, &mut rules);
            }
        }
        if matches {
            rule.style.apply(&mut options, &mut rules);
        }
    }
    Ok((options, rules))
}

/// Read the nearest config within the most specific workspace folder. For
/// standalone documents, only the file's own directory is in scope.
pub(crate) fn resolve(
    file: &Path,
    roots: &[PathBuf],
    options: FormattingOptions,
) -> Result<(FormattingOptions, Rules), String> {
    let parent = file.parent().unwrap_or(file);
    let root = roots
        .iter()
        .filter(|root| parent.starts_with(root))
        .max_by_key(|root| root.components().count())
        .map_or(parent, PathBuf::as_path);
    for dir in parent.ancestors().take_while(|dir| dir.starts_with(root)) {
        let path = dir.join("snekplate.toml");
        match path.metadata() {
            Ok(meta) if meta.is_file() => {}
            Ok(_) => return Err(format!("{} is not a regular file", path.display())),
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
        let text =
            std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        return settings(&text, file.strip_prefix(dir).unwrap(), options)
            .map_err(|e| format!("{}: {e}", path.display()));
    }
    Ok((options, Rules::default()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_and_profiles_layer_over_editor_options_in_order() {
        let config = r#"
            [format]
            use_tabs = false
            [format.profiles.interface]
            indent_width = 2
            use_tabs = true
            align_declarations = true
            [[format.overrides]]
            files = ["**/*.vyi", "interfaces/*.vy"]
            profile = "interface"
            use_tabs = false
            [[format.overrides]]
            files = ["interfaces/Token.vyi"]
            align_declarations = false
        "#;
        let editor = FormattingOptions {
            tab_size: 8,
            insert_final_newline: Some(true),
            ..FormattingOptions::default()
        };
        for (file, width, align) in [
            ("Token.vyi", 2, true),
            ("interfaces/erc/Token.vyi", 2, true),
            ("interfaces/Token.vyi", 2, false),
            ("interfaces/Token.vy", 2, true),
            ("interfaces/erc/Token.vy", 8, false),
        ] {
            let mut expected = editor.clone();
            expected.tab_size = width;
            expected.insert_spaces = true;
            assert_eq!(
                settings(config, Path::new(file), editor.clone()).unwrap(),
                (
                    expected,
                    Rules {
                        align_declarations: align,
                        ..Rules::default()
                    }
                ),
                "{file}"
            );
        }
    }

    #[test]
    fn explicit_false_and_zero_override_only_the_selected_rules() {
        let config = r#"
            [format]
            align_assignments = true
            compact_power = true
            space_after_pragma_hash = true
            top_level_blank_lines = 3
            [format.profiles.special]
            align_inline_comments = true
            compact_power = false
            indent_multiline_signatures = true
            [[format.overrides]]
            files = ["special.vy"]
            profile = "special"
            space_after_pragma_hash = false
            top_level_blank_lines = 0
        "#;
        let rules = |file: &str| {
            settings(config, Path::new(file), FormattingOptions::default())
                .unwrap()
                .1
        };
        assert_eq!(
            rules("ordinary.vy"),
            Rules {
                align_assignments: true,
                compact_power: true,
                space_after_pragma_hash: Some(true),
                top_level_blank_lines: Some(3),
                ..Rules::default()
            }
        );
        assert_eq!(
            rules("special.vy"),
            Rules {
                align_assignments: true,
                align_inline_comments: true,
                indent_multiline_signatures: true,
                space_after_pragma_hash: Some(false),
                top_level_blank_lines: Some(0),
                ..Rules::default()
            }
        );
    }

    #[test]
    fn invalid_options_and_unmatched_rules_are_rejected() {
        for config in [
            "[format]\nindnt_width = 2",
            "[format]\nindent_width = 0",
            "[format.profiles.invalid]\nindent_width = 17",
            "[format.profiles.invalid]\nuse_tabs = 1",
            "[format]\ntop_level_blank_lines = -1",
            "[format.profiles.invalid]\ntop_level_blank_lines = 4",
            "[[format.overrides]]\nfiles = ['*.vyi']\ntop_level_blank_lines = 4",
            "[[format.overrides]]\nfiles = []",
            "[[format.overrides]]\nfiles = ['*.vyi', '[']",
            "[[format.overrides]]\nfiles = ['*.vyi']\nprofile = 'missing'",
            "[[format.overrides]]\nfiles = ['*.vyi']\nuse_tab = true",
        ] {
            assert!(
                settings(config, Path::new("x.vy"), FormattingOptions::default()).is_err(),
                "{config}"
            );
        }
    }
}
