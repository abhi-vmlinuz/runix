//! Environment handling: `Environment=` assignments and `EnvironmentFile=`.

use std::collections::BTreeMap;

use super::exec::{is_valid_env_name, tokenize};
use super::specifiers::Specifiers;

/// Parse the value of an `Environment=` directive.
///
/// Shell-like quoting is honoured (`Environment="A=1" B="two words"`).
/// Specifiers are expanded in keys and values. Each token must contain `=`.
pub fn parse_environment_line(
    raw: &str,
    specs: &Specifiers,
) -> Result<Vec<(String, String)>, String> {
    let tokens = tokenize(raw)?;
    let mut out = Vec::with_capacity(tokens.len());
    for token in tokens {
        let Some((key, value)) = token.text.split_once('=') else {
            return Err(format!(
                "missing '=' in environment assignment '{}'",
                token.text
            ));
        };
        let key = specs.expand(key);
        let value = specs.expand(value);
        if !is_valid_env_name(&key) {
            return Err(format!("invalid environment variable name '{key}'"));
        }
        out.push((key, value));
    }
    Ok(out)
}

/// Parse the contents of an `EnvironmentFile=` file.
///
/// Supported syntax: `KEY=VALUE`, `export KEY=VALUE`, blank lines, `#` and
/// `;` comments, single/double quoted values, basic C escapes inside double
/// quotes, and inline ` #` comments on unquoted values.
pub fn parse_env_file(content: &str) -> Result<Vec<(String, String)>, String> {
    let mut out = Vec::new();
    for (idx, raw_line) in content.lines().enumerate() {
        let line_no = idx + 1;
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        let line = line
            .strip_prefix("export ")
            .map(str::trim_start)
            .unwrap_or(line);
        let Some((key, value)) = line.split_once('=') else {
            return Err(format!(
                "line {line_no}: missing '=' in environment assignment"
            ));
        };
        let key = key.trim();
        if !is_valid_env_name(key) {
            return Err(format!(
                "line {line_no}: invalid environment variable name '{key}'"
            ));
        }
        let value = parse_env_value(value.trim())
            .map_err(|message| format!("line {line_no}: {message}"))?;
        out.push((key.to_string(), value));
    }
    Ok(out)
}

fn parse_env_value(value: &str) -> Result<String, String> {
    if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') {
        let inner = &value[1..value.len() - 1];
        let mut out = String::new();
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some('r') => out.push('\r'),
                    Some(other) => out.push(other),
                    None => return Err("unterminated escape sequence".to_string()),
                }
            } else {
                out.push(c);
            }
        }
        Ok(out)
    } else if value.len() >= 2 && value.starts_with('\'') && value.ends_with('\'') {
        Ok(value[1..value.len() - 1].to_string())
    } else if let Some(pos) = value.find(" #") {
        Ok(value[..pos].trim_end().to_string())
    } else {
        Ok(value.to_string())
    }
}

/// Apply the parsed assignments of an environment file on top of `env`.
pub fn apply_env_file(content: &str, env: &mut BTreeMap<String, String>) -> Result<(), String> {
    for (key, value) in parse_env_file(content)? {
        env.insert(key, value);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn environment_line_with_quotes_and_specifiers() {
        let specs = Specifiers::new("getty@ttyS0.service");
        let pairs = parse_environment_line(r#""OPTIONS=" "A=hello world" B=%i"#, &specs).unwrap();
        assert_eq!(
            pairs,
            vec![
                ("OPTIONS".to_string(), String::new()),
                ("A".to_string(), "hello world".to_string()),
                ("B".to_string(), "ttyS0".to_string()),
            ]
        );
    }

    #[test]
    fn environment_line_errors() {
        let specs = Specifiers::new("a.service");
        assert!(parse_environment_line("NO_EQUALS", &specs).is_err());
        assert!(parse_environment_line("1BAD=value", &specs).is_err());
    }

    #[test]
    fn env_file_parsing() {
        let content = r#"
# a comment
; another comment
OPTIONS=-4 -p 2222
export QUOTED="hello world"
SINGLE='literal $notexpanded'
EMPTY=
INLINE=value # trailing comment
"#;
        let pairs = parse_env_file(content).unwrap();
        assert_eq!(
            pairs,
            vec![
                ("OPTIONS".to_string(), "-4 -p 2222".to_string()),
                ("QUOTED".to_string(), "hello world".to_string()),
                ("SINGLE".to_string(), "literal $notexpanded".to_string()),
                ("EMPTY".to_string(), String::new()),
                ("INLINE".to_string(), "value".to_string()),
            ]
        );
    }

    #[test]
    fn env_file_errors() {
        assert!(parse_env_file("NO_EQUALS").unwrap_err().contains("line 1"));
        assert!(
            parse_env_file("BAD=1\n1BAD=x")
                .unwrap_err()
                .contains("line 2")
        );
    }

    #[test]
    fn apply_env_file_overrides_existing() {
        let mut env = BTreeMap::new();
        env.insert("A".to_string(), "old".to_string());
        env.insert("B".to_string(), "keep".to_string());
        apply_env_file("A=new\nC=added\n", &mut env).unwrap();
        assert_eq!(env.get("A").map(String::as_str), Some("new"));
        assert_eq!(env.get("B").map(String::as_str), Some("keep"));
        assert_eq!(env.get("C").map(String::as_str), Some("added"));
    }
}
