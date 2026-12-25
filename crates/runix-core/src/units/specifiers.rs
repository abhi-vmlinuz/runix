//! systemd unit-name specifier expansion (`%n`, `%p`, `%i`, ...).
//!
//! Only specifiers that can be derived from the unit name or fixed paths are
//! implemented; unknown specifiers are passed through unchanged.

/// Parsed pieces of a unit name, e.g. `getty@ttyS0.service`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Specifiers {
    full: String,
    stem: String,
    prefix: String,
    instance: Option<String>,
}

impl Specifiers {
    /// Parse `unit_name` (already canonical, e.g. with `.service` suffix).
    pub fn new(unit_name: &str) -> Self {
        let full = unit_name.to_string();
        // Strip the unit type suffix (".service", ".target", ...).
        let stem = match full.rfind('.') {
            Some(pos) if pos > 0 => full[..pos].to_string(),
            _ => full.clone(),
        };
        // Split "prefix@instance" on the first '@'.
        let (prefix, instance) = match stem.find('@') {
            Some(pos) => (stem[..pos].to_string(), Some(stem[pos + 1..].to_string())),
            None => (stem.clone(), None),
        };
        Self {
            full,
            stem,
            prefix,
            instance,
        }
    }

    /// `%n`: full unit name, e.g. `getty@ttyS0.service`.
    pub fn full_name(&self) -> &str {
        &self.full
    }

    /// `%N`: full unit name without the type suffix.
    pub fn stem(&self) -> &str {
        &self.stem
    }

    /// `%p`: prefix before `@`.
    pub fn prefix(&self) -> &str {
        &self.prefix
    }

    /// `%i`: instance name (still escaped), empty when not templated.
    pub fn instance(&self) -> Option<&str> {
        self.instance.as_deref()
    }

    /// `%I`: instance name with systemd escaping removed.
    pub fn instance_unescaped(&self) -> Option<String> {
        self.instance.as_deref().map(unescape_component)
    }

    /// Expand specifiers in `input`.
    ///
    /// Supported: `%%`, `%n`, `%N`, `%p`, `%P`, `%i`, `%I`, `%j`, `%J`,
    /// `%t` (`/run`), `%T` (`/tmp`), `%V` (`/var/tmp`), `%s` (`/bin/sh`).
    /// Anything else is left verbatim (including a trailing lone `%`).
    pub fn expand(&self, input: &str) -> String {
        let chars: Vec<char> = input.chars().collect();
        let mut out = String::new();
        let mut i = 0;
        while i < chars.len() {
            if chars[i] != '%' {
                out.push(chars[i]);
                i += 1;
                continue;
            }
            if i + 1 >= chars.len() {
                out.push('%');
                break;
            }
            match chars[i + 1] {
                '%' => out.push('%'),
                'n' => out.push_str(&self.full),
                'N' => out.push_str(&self.stem),
                'p' => out.push_str(&self.prefix),
                'P' => out.push_str(&unescape_component(&self.prefix)),
                'i' => out.push_str(self.instance.as_deref().unwrap_or("")),
                'I' => out.push_str(&self.instance_unescaped().unwrap_or_default()),
                'j' => {
                    let last = self.prefix.rsplit('-').next().unwrap_or(&self.prefix);
                    out.push_str(last);
                }
                'J' => {
                    let last = self.prefix.rsplit('-').next().unwrap_or(&self.prefix);
                    out.push_str(&unescape_component(last));
                }
                't' => out.push_str("/run"),
                'T' => out.push_str("/tmp"),
                'V' => out.push_str("/var/tmp"),
                's' => out.push_str("/bin/sh"),
                other => {
                    out.push('%');
                    out.push(other);
                }
            }
            i += 2;
        }
        out
    }
}

/// Undo basic systemd unit-name escaping: `-` becomes `/` and `\xNN` becomes
/// the byte with that hex value.
pub fn unescape_component(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'-' {
            out.push('/');
            i += 1;
        } else if bytes[i] == b'\\'
            && i + 3 < bytes.len()
            && bytes[i + 1] == b'x'
            && let Ok(hex) = std::str::from_utf8(&bytes[i + 2..i + 4])
            && let Ok(value) = u8::from_str_radix(hex, 16)
        {
            out.push(value as char);
            i += 4;
        } else {
            out.push(bytes[i] as char);
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_specifiers() {
        let s = Specifiers::new("getty@ttyS0.service");
        assert_eq!(s.full_name(), "getty@ttyS0.service");
        assert_eq!(s.stem(), "getty@ttyS0");
        assert_eq!(s.prefix(), "getty");
        assert_eq!(s.instance(), Some("ttyS0"));
        assert_eq!(s.instance_unescaped().as_deref(), Some("ttyS0"));
        assert_eq!(
            s.expand("%n|%N|%p|%P|%i|%I|%t|%T|%V|%s|%%"),
            "getty@ttyS0.service|getty@ttyS0|getty|getty|ttyS0|ttyS0|/run|/tmp|/var/tmp|/bin/sh|%"
        );
    }

    #[test]
    fn non_template_specifiers() {
        let s = Specifiers::new("sshd.service");
        assert_eq!(s.prefix(), "sshd");
        assert_eq!(s.instance(), None);
        assert_eq!(s.expand("%n %N %p %i %I"), "sshd.service sshd sshd  ");
    }

    #[test]
    fn instance_escaping_and_components() {
        let s = Specifiers::new("foo@bar-baz.service");
        assert_eq!(s.instance(), Some("bar-baz"));
        assert_eq!(s.instance_unescaped().as_deref(), Some("bar/baz"));
        // %j / %J: last component of the prefix after '-'
        let j = Specifiers::new("systemd-fsck@dev-sda1.service");
        assert_eq!(j.expand("%j"), "fsck");
        let k = Specifiers::new("getty@tty1.service");
        assert_eq!(k.expand("%j"), "getty");
    }

    #[test]
    fn unknown_specifier_is_kept() {
        let s = Specifiers::new("sshd.service");
        assert_eq!(s.expand("%q and %"), "%q and %");
    }

    #[test]
    fn hex_escape_unescape() {
        assert_eq!(unescape_component("a\\x20b-c"), "a b/c");
        assert_eq!(unescape_component("plain"), "plain");
        assert_eq!(unescape_component("trailing\\x2"), "trailing\\x2");
    }
}
