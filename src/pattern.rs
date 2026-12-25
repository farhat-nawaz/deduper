use std::path::Path;
use std::str::FromStr;

use regex::Regex;

use crate::error::{DedupError, DedupResult};

/// A compiled glob or regular-expression pattern matched against file paths.
///
/// - Strings prefixed with `regex:` are compiled as regular expressions and
///   matched against the full path.
/// - All other strings are compiled as glob patterns (`*`, `?`, `**`, `[abc]`):
///   patterns containing `/` match the full path, while patterns without `/`
///   match the file name.
#[derive(Debug, Clone)]
pub struct PathPattern {
    raw: String,
    match_full_path: bool,
    regex: Regex,
}

impl PartialEq for PathPattern {
    fn eq(&self, other: &Self) -> bool {
        self.raw == other.raw
    }
}

impl Eq for PathPattern {}

impl PathPattern {
    /// Parses a pattern string: `regex:<EXPR>` compiles as a regular expression;
    /// all other strings compile as glob patterns.
    pub fn parse(raw: &str) -> DedupResult<Self> {
        let trimmed = raw.trim();
        if let Some(expr) = trimmed.strip_prefix("regex:") {
            Self::parse_regex(expr)
        } else {
            Self::parse_glob(trimmed)
        }
    }

    /// Compiles a glob pattern (`*`, `?`, `**`, `[abc]`). Patterns containing `/`
    /// match against the full path; patterns without `/` match against the filename.
    pub fn parse_glob(raw: &str) -> DedupResult<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(DedupError::InvalidArgument {
                message: "pattern cannot be empty".to_string(),
            });
        }

        let match_full_path = trimmed.contains('/');
        let regex_src = glob_to_regex(trimmed);
        let regex = Regex::new(&regex_src).map_err(|err| DedupError::InvalidArgument {
            message: format!("invalid glob pattern `{trimmed}`: {err}"),
        })?;

        Ok(Self {
            raw: trimmed.to_string(),
            match_full_path,
            regex,
        })
    }

    /// Compiles a regular expression matched against the full path.
    pub fn parse_regex(expr: &str) -> DedupResult<Self> {
        let trimmed = expr.trim();
        if trimmed.is_empty() {
            return Err(DedupError::InvalidArgument {
                message: "regex pattern cannot be empty".to_string(),
            });
        }

        let regex = Regex::new(trimmed).map_err(|err| DedupError::InvalidArgument {
            message: format!("invalid regex pattern `{trimmed}`: {err}"),
        })?;

        Ok(Self {
            raw: format!("regex:{trimmed}"),
            match_full_path: true,
            regex,
        })
    }

    pub fn raw(&self) -> &str {
        &self.raw
    }

    pub fn matches(&self, path: &Path) -> bool {
        if self.match_full_path {
            self.regex.is_match(&path.to_string_lossy())
        } else {
            path.file_name()
                .is_some_and(|name| self.regex.is_match(&name.to_string_lossy()))
        }
    }
}

impl FromStr for PathPattern {
    type Err = DedupError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

fn glob_to_regex(glob: &str) -> String {
    let mut out = String::with_capacity(glob.len() * 2 + 2);
    out.push('^');

    let chars: Vec<char> = glob.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        match chars[i] {
            '*' => {
                if i + 1 < chars.len() && chars[i + 1] == '*' {
                    // `**/` matches zero or more path segments.
                    if i + 2 < chars.len() && chars[i + 2] == '/' {
                        out.push_str("(?:.*/)?");
                        i += 3;
                    } else {
                        out.push_str(".*");
                        i += 2;
                    }
                } else {
                    out.push_str("[^/]*");
                    i += 1;
                }
            }
            '?' => {
                out.push_str("[^/]");
                i += 1;
            }
            '[' => {
                if let Some(end) = chars[i + 1..].iter().position(|&c| c == ']') {
                    let end_idx = i + 1 + end;
                    out.push('[');
                    let mut j = i + 1;
                    if j < end_idx && (chars[j] == '!' || chars[j] == '^') {
                        out.push('^');
                        j += 1;
                    }
                    while j < end_idx {
                        out.push(chars[j]);
                        j += 1;
                    }
                    out.push(']');
                    i = end_idx + 1;
                } else {
                    out.push_str("\\[");
                    i += 1;
                }
            }
            c => {
                if "\\.+^$|(){}".contains(c) {
                    out.push('\\');
                }
                out.push(c);
                i += 1;
            }
        }
    }

    out.push('$');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glob_matches_filenames_and_special_chars() {
        let copy_pat = PathPattern::parse("*copy*").unwrap();
        assert!(copy_pat.matches(Path::new("/a/b/report_copy.pdf")));
        assert!(!copy_pat.matches(Path::new("/copy_dir/report.pdf")));

        let numbered = PathPattern::parse("* (1).*").unwrap();
        assert!(numbered.matches(Path::new("/downloads/photo (1).jpg")));
        assert!(!numbered.matches(Path::new("/downloads/photo.jpg")));
    }

    #[test]
    fn glob_with_slash_matches_full_path() {
        let backup = PathPattern::parse("**/backup/**").unwrap();
        assert!(backup.matches(Path::new("/home/user/backup/2024/a.jpg")));
        assert!(backup.matches(Path::new("backup/a.jpg")));
        assert!(!backup.matches(Path::new("/home/user/photos/a.jpg")));
    }

    #[test]
    fn regex_prefix_compiles_regular_expression() {
        let pat = PathPattern::parse(r"regex:.*\(\d+\)\.[^/]+$").unwrap();
        assert!(pat.matches(Path::new("/tmp/doc (2).pdf")));
        assert!(!pat.matches(Path::new("/tmp/doc.pdf")));
        assert!(PathPattern::parse("regex:[unclosed").is_err());
    }
}
