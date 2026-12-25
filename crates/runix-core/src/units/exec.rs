//! `ExecStart=` (and friends) parsing: prefixes, systemd-style quoting,
//! specifier expansion and basic environment variable substitution.

use std::collections::BTreeMap;

use super::specifiers::Specifiers;

/// Prefix flags understood on the executable token.
///
/// * `-` ignore failure
/// * `@` the next token is argv[0] instead of the executable path
/// * `+` run with full privileges
/// * `!` no privileges (ambient capabilities)
/// * `:` no environment variable expansion
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ExecFlags {
    pub ignore_failure: bool,
    pub argv0_override: bool,
    pub full_privileges: bool,
    pub no_privileges: bool,
    pub no_env_expansion: bool,
}

/// One parsed exec line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecCommand {
    /// Path passed to `execve` (the first token after prefix removal).
    pub executable: String,
    /// Arguments passed to the process, starting with argv[0].
    pub argv: Vec<String>,
    /// Prefix flags from the unit file.
    pub flags: ExecFlags,
}

impl ExecCommand {
    /// Replace the literal `$MAINPID` / `${MAINPID}` placeholders with `pid`.
    ///
    /// The parser leaves MAINPID unexpanded because the pid is only known at
    /// runtime (e.g. `ExecReload=/bin/kill -HUP $MAINPID`).
    pub fn with_main_pid(&mut self, pid: u32) {
        let pid_s = pid.to_string();
        for arg in &mut self.argv {
            *arg = arg
                .replace("${MAINPID}", &pid_s)
                .replace("$MAINPID", &pid_s);
        }
        if self.executable.contains("$MAINPID") || self.executable.contains("${MAINPID}") {
            self.executable = self
                .executable
                .replace("${MAINPID}", &pid_s)
                .replace("$MAINPID", &pid_s);
        }
    }
}

/// A token produced by [`tokenize`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    /// Unquoted text.
    pub text: String,
    /// True if any part of this token was quoted (used to keep empty quoted
    /// words during environment expansion).
    pub quoted: bool,
}

/// Split a systemd-style command line into words.
///
/// Rules implemented:
/// * whitespace separates words,
/// * single quotes preserve everything literally until the closing `'`,
/// * double quotes allow `\"`, `\\`, `\n`, `\t`, `\r`, `\s`,
/// * outside quotes `\` escapes the next character (`\ ` is a literal space),
/// * no shell operators (`;`, `|`, `&&`) are interpreted.
pub fn tokenize(input: &str) -> Result<Vec<Token>, String> {
    let mut tokens = Vec::new();
    let mut chars = input.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
            continue;
        }
        let mut text = String::new();
        let mut quoted = false;
        let mut started = false;
        loop {
            match chars.peek().copied() {
                None => break,
                Some(c) if c.is_whitespace() => break,
                Some('\'') => {
                    quoted = true;
                    started = true;
                    chars.next();
                    let mut closed = false;
                    for ch in chars.by_ref() {
                        if ch == '\'' {
                            closed = true;
                            break;
                        }
                        text.push(ch);
                    }
                    if !closed {
                        return Err("unterminated single quote".to_string());
                    }
                }
                Some('"') => {
                    quoted = true;
                    started = true;
                    chars.next();
                    let mut closed = false;
                    while let Some(ch) = chars.next() {
                        match ch {
                            '"' => {
                                closed = true;
                                break;
                            }
                            '\\' => match chars.next() {
                                Some(esc) => push_escape(&mut text, esc),
                                None => {
                                    return Err("unterminated escape in double quote".to_string());
                                }
                            },
                            other => text.push(other),
                        }
                    }
                    if !closed {
                        return Err("unterminated double quote".to_string());
                    }
                }
                Some('\\') => {
                    chars.next();
                    started = true;
                    match chars.next() {
                        Some(esc) => push_escape(&mut text, esc),
                        None => return Err("trailing backslash".to_string()),
                    }
                }
                Some(other) => {
                    chars.next();
                    started = true;
                    text.push(other);
                }
            }
        }
        if started {
            tokens.push(Token { text, quoted });
        }
    }
    Ok(tokens)
}

fn push_escape(out: &mut String, c: char) {
    match c {
        'n' => out.push('\n'),
        't' => out.push('\t'),
        'r' => out.push('\r'),
        's' => out.push(' '),
        other => out.push(other),
    }
}

/// True if `name` is a valid shell-like environment variable name.
pub fn is_valid_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Parse one raw `Exec*=` value into an [`ExecCommand`].
///
/// `specs` expands `%`-specifiers; `env` is the unit environment (from
/// `Environment=` plus `EnvironmentFile=`). A literal `$MAINPID` /
/// `${MAINPID}` stays unexpanded when `MAINPID` is not in `env`, so it can be
/// substituted later with [`ExecCommand::with_main_pid`].
pub fn parse_exec_line(
    raw: &str,
    specs: &Specifiers,
    env: &BTreeMap<String, String>,
) -> Result<ExecCommand, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("empty command".to_string());
    }

    let mut flags = ExecFlags::default();
    let mut rest = trimmed;
    loop {
        let mut chars = rest.chars();
        match chars.next() {
            Some('-') => flags.ignore_failure = true,
            Some('@') => flags.argv0_override = true,
            Some('+') => flags.full_privileges = true,
            Some('!') => flags.no_privileges = true,
            Some(':') => flags.no_env_expansion = true,
            _ => break,
        }
        rest = chars.as_str();
    }

    let raw_tokens = tokenize(rest)?;
    if raw_tokens.is_empty() {
        return Err("empty command".to_string());
    }

    // Expand %-specifiers per token first so spaces inside %I stay inside one
    // argument.
    let spec_tokens: Vec<Token> = raw_tokens
        .into_iter()
        .map(|t| Token {
            text: specs.expand(&t.text),
            quoted: t.quoted,
        })
        .collect();

    let expanded: Vec<Token> = if flags.no_env_expansion {
        spec_tokens
    } else {
        expand_env_tokens(&spec_tokens, env)
    };

    if expanded.is_empty() {
        return Err("command expanded to nothing".to_string());
    }

    let executable = expanded[0].text.clone();
    if executable.is_empty() {
        return Err("empty executable path".to_string());
    }

    let argv: Vec<String> = if flags.argv0_override {
        if expanded.len() < 2 {
            return Err("'@' prefix requires a token to use as argv[0]".to_string());
        }
        expanded[1..].iter().map(|t| t.text.clone()).collect()
    } else {
        expanded.iter().map(|t| t.text.clone()).collect()
    };

    Ok(ExecCommand {
        executable,
        argv,
        flags,
    })
}

/// Expand `$VAR` / `${VAR}` references using `env`.
fn expand_env_tokens(tokens: &[Token], env: &BTreeMap<String, String>) -> Vec<Token> {
    let mut out = Vec::new();
    for token in tokens {
        if let Some((name, braced)) = pure_variable(&token.text) {
            if name == "MAINPID" && !env.contains_key(&name) {
                out.push(token.clone());
                continue;
            }
            let value = env.get(&name).map(String::as_str).unwrap_or("");
            if value.is_empty() {
                if token.quoted {
                    out.push(Token {
                        text: String::new(),
                        quoted: true,
                    });
                }
                continue;
            }
            if braced {
                out.push(Token {
                    text: value.to_string(),
                    quoted: token.quoted,
                });
            } else {
                // Unbraced standalone $VAR: split the value on whitespace.
                match tokenize(value) {
                    Ok(words) if !words.is_empty() => out.extend(words),
                    _ => out.push(Token {
                        text: value.to_string(),
                        quoted: token.quoted,
                    }),
                }
            }
        } else {
            out.push(Token {
                text: expand_env_inline(&token.text, env),
                quoted: token.quoted,
            });
        }
    }
    out
}

/// If `text` is exactly `$NAME` or `${NAME}`, return `(NAME, braced)`.
fn pure_variable(text: &str) -> Option<(String, bool)> {
    if let Some(rest) = text.strip_prefix("${") {
        if let Some(name) = rest.strip_suffix('}')
            && is_valid_env_name(name)
        {
            return Some((name.to_string(), true));
        }
        return None;
    }
    if let Some(name) = text.strip_prefix('$')
        && is_valid_env_name(name)
    {
        return Some((name.to_string(), false));
    }
    None
}

/// Expand `$VAR` / `${VAR}` occurrences embedded inside a word.
fn expand_env_inline(text: &str, env: &BTreeMap<String, String>) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '$' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        // "$$" is a literal dollar sign.
        if i + 1 < chars.len() && chars[i + 1] == '$' {
            out.push('$');
            i += 2;
            continue;
        }
        // "${NAME}"
        if i + 1 < chars.len() && chars[i + 1] == '{' {
            if let Some(end_rel) = chars[i + 2..].iter().position(|&c| c == '}') {
                let end = i + 2 + end_rel;
                let name: String = chars[i + 2..end].iter().collect();
                if is_valid_env_name(&name) {
                    match env.get(&name) {
                        Some(v) => out.push_str(v),
                        None if name == "MAINPID" => out.push_str("${MAINPID}"),
                        None => {}
                    }
                    i = end + 1;
                    continue;
                }
            }
            out.push('$');
            i += 1;
            continue;
        }
        // "$NAME"
        let mut j = i + 1;
        while j < chars.len() && (chars[j].is_ascii_alphanumeric() || chars[j] == '_') {
            j += 1;
        }
        if j > i + 1 {
            let name: String = chars[i + 1..j].iter().collect();
            if is_valid_env_name(&name) {
                match env.get(&name) {
                    Some(v) => out.push_str(v),
                    None if name == "MAINPID" => out.push_str("$MAINPID"),
                    None => {}
                }
                i = j;
                continue;
            }
        }
        out.push('$');
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn specs() -> Specifiers {
        Specifiers::new("sshd.service")
    }

    fn env(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn tokenize_quotes_and_escapes() {
        let tokens = tokenize(r#"foo --msg="hello world" 'a b' c\ d "" "#).unwrap();
        let texts: Vec<&str> = tokens.iter().map(|t| t.text.as_str()).collect();
        assert_eq!(texts, vec!["foo", "--msg=hello world", "a b", "c d", ""]);
        assert!(tokens[4].quoted);
    }

    #[test]
    fn tokenize_errors() {
        assert_eq!(
            tokenize("echo 'unterminated").unwrap_err(),
            "unterminated single quote"
        );
        assert_eq!(
            tokenize("echo \"unterminated").unwrap_err(),
            "unterminated double quote"
        );
    }

    #[test]
    fn prefixes_are_parsed() {
        let cmd = parse_exec_line("-/usr/bin/foo --bar", &specs(), &env(&[])).unwrap();
        assert!(cmd.flags.ignore_failure);
        assert!(!cmd.flags.argv0_override);
        assert_eq!(cmd.executable, "/usr/bin/foo");
        assert_eq!(cmd.argv, vec!["/usr/bin/foo", "--bar"]);

        let cmd = parse_exec_line("+/usr/bin/foo", &specs(), &env(&[])).unwrap();
        assert!(cmd.flags.full_privileges);

        let cmd = parse_exec_line("!/usr/bin/foo", &specs(), &env(&[])).unwrap();
        assert!(cmd.flags.no_privileges);

        let cmd =
            parse_exec_line(":/usr/bin/foo $HOME", &specs(), &env(&[("HOME", "/root")])).unwrap();
        assert!(cmd.flags.no_env_expansion);
        assert_eq!(cmd.argv, vec!["/usr/bin/foo", "$HOME"]);
    }

    #[test]
    fn argv0_override() {
        let cmd = parse_exec_line("@/usr/bin/foo custom-argv0 arg1", &specs(), &env(&[])).unwrap();
        assert!(cmd.flags.argv0_override);
        assert_eq!(cmd.executable, "/usr/bin/foo");
        assert_eq!(cmd.argv, vec!["custom-argv0", "arg1"]);

        assert!(
            parse_exec_line("@/usr/bin/foo", &specs(), &env(&[]))
                .unwrap_err()
                .contains("argv[0]")
        );
    }

    #[test]
    fn standalone_env_var_splits_and_drops() {
        // OPTIONS="" -> the standalone word disappears
        let cmd = parse_exec_line(
            "/usr/sbin/sshd -D $OPTIONS",
            &specs(),
            &env(&[("OPTIONS", "")]),
        )
        .unwrap();
        assert_eq!(cmd.argv, vec!["/usr/sbin/sshd", "-D"]);

        // OPTIONS="-4 -p 2222" -> split into separate words
        let cmd = parse_exec_line(
            "/usr/sbin/sshd -D $OPTIONS",
            &specs(),
            &env(&[("OPTIONS", "-4 -p 2222")]),
        )
        .unwrap();
        assert_eq!(cmd.argv, vec!["/usr/sbin/sshd", "-D", "-4", "-p", "2222"]);
    }

    #[test]
    fn braced_env_var_is_not_split() {
        let cmd = parse_exec_line(
            "/usr/bin/foo --msg=${MSG}",
            &specs(),
            &env(&[("MSG", "hello world")]),
        )
        .unwrap();
        assert_eq!(cmd.argv, vec!["/usr/bin/foo", "--msg=hello world"]);

        // ${MISSING} stands alone unquoted: removed
        let cmd = parse_exec_line("/usr/bin/foo ${MISSING}", &specs(), &env(&[])).unwrap();
        assert_eq!(cmd.argv, vec!["/usr/bin/foo"]);

        // Quoted empty stays as an empty argument
        let cmd = parse_exec_line("/usr/bin/foo \"$MISSING\"", &specs(), &env(&[])).unwrap();
        assert_eq!(cmd.argv, vec!["/usr/bin/foo", ""]);
    }

    #[test]
    fn mainpid_stays_literal_until_runtime() {
        let mut cmd = parse_exec_line("/bin/kill -HUP $MAINPID", &specs(), &env(&[])).unwrap();
        assert_eq!(cmd.argv, vec!["/bin/kill", "-HUP", "$MAINPID"]);
        cmd.with_main_pid(1234);
        assert_eq!(cmd.argv, vec!["/bin/kill", "-HUP", "1234"]);

        let mut cmd = parse_exec_line("/bin/kill -HUP ${MAINPID}", &specs(), &env(&[])).unwrap();
        assert_eq!(cmd.argv, vec!["/bin/kill", "-HUP", "${MAINPID}"]);
        cmd.with_main_pid(4321);
        assert_eq!(cmd.argv, vec!["/bin/kill", "-HUP", "4321"]);
    }

    #[test]
    fn dollar_escape_and_specifiers() {
        let s = Specifiers::new("getty@ttyS0.service");
        let cmd = parse_exec_line("-/usr/sbin/agetty --noclear - ${TERM}", &s, &env(&[])).unwrap();
        assert_eq!(cmd.argv, vec!["/usr/sbin/agetty", "--noclear", "-"]);
        assert!(cmd.flags.ignore_failure);

        let cmd = parse_exec_line("/bin/echo $$HOME %i", &s, &env(&[])).unwrap();
        assert_eq!(cmd.argv, vec!["/bin/echo", "$HOME", "ttyS0"]);
    }
}
