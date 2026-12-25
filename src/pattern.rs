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
    fn glob_question_mark_matches_single_non_slash_char() {
        let pat = PathPattern::parse_glob("img_?.jpg").unwrap();
        assert!(pat.matches(Path::new("/dir/img_1.jpg")));
        assert!(pat.matches(Path::new("/dir/img_a.jpg")));
        assert!(!pat.matches(Path::new("/dir/img_.jpg")));
        assert!(!pat.matches(Path::new("/dir/img_12.jpg")));

        let path_pat = PathPattern::parse_glob("a/?/b").unwrap();
        assert!(path_pat.matches(Path::new("a/x/b")));
        assert!(!path_pat.matches(Path::new("a/x/y/b")));
    }

    #[test]
    fn glob_character_classes_and_negation() {
        let digits = PathPattern::parse_glob("file_[0-9].txt").unwrap();
        assert!(digits.matches(Path::new("file_0.txt")));
        assert!(digits.matches(Path::new("file_9.txt")));
        assert!(!digits.matches(Path::new("file_a.txt")));

        let non_digits = PathPattern::parse_glob("file_[!0-9].txt").unwrap();
        assert!(non_digits.matches(Path::new("file_a.txt")));
        assert!(!non_digits.matches(Path::new("file_5.txt")));

        let caret_neg = PathPattern::parse_glob("file_[^abc].txt").unwrap();
        assert!(caret_neg.matches(Path::new("file_z.txt")));
        assert!(!caret_neg.matches(Path::new("file_b.txt")));

        // Unclosed bracket is treated as a literal `[`.
        let literal_bracket = PathPattern::parse_glob("draft_[1.txt").unwrap();
        assert!(literal_bracket.matches(Path::new("draft_[1.txt")));
        assert!(!literal_bracket.matches(Path::new("draft_1.txt")));
    }

    #[test]
    fn glob_double_star_handles_zero_one_and_many_segments() {
        let mid = PathPattern::parse_glob("a/**/b.rs").unwrap();
        assert!(mid.matches(Path::new("a/b.rs")));
        assert!(mid.matches(Path::new("a/x/b.rs")));
        assert!(mid.matches(Path::new("a/x/y/z/b.rs")));
        assert!(!mid.matches(Path::new("a/b.txt")));

        let prefix = PathPattern::parse_glob("**/*.rs").unwrap();
        assert!(prefix.matches(Path::new("main.rs")));
        assert!(prefix.matches(Path::new("src/main.rs")));
        assert!(prefix.matches(Path::new("/abs/src/mod/main.rs")));
        assert!(!prefix.matches(Path::new("src/main.rs.bak")));

        let suffix = PathPattern::parse_glob("logs/**").unwrap();
        assert!(suffix.matches(Path::new("logs/app.log")));
        assert!(suffix.matches(Path::new("logs/2025/01/app.log")));
        assert!(!suffix.matches(Path::new("other/logs/app.log")));
    }

    #[test]
    fn glob_escapes_regex_metacharacters_and_handles_unicode() {
        let meta = PathPattern::parse_glob("file+1(a)^${2}|\\?.txt").unwrap();
        assert!(meta.matches(Path::new("file+1(a)^${2}|\\x.txt")));
        assert!(!meta.matches(Path::new("file1a2.txt")));

        let unicode = PathPattern::parse_glob("émoji_*_日本語.txt").unwrap();
        assert!(unicode.matches(Path::new("/dir/émoji_🚀_日本語.txt")));
        assert!(!unicode.matches(Path::new("/dir/emoji_🚀_日本語.txt")));
    }

    #[test]
    fn glob_with_slash_matches_full_path() {
        let backup = PathPattern::parse("**/backup/**").unwrap();
        assert!(backup.matches(Path::new("/home/user/backup/2024/a.jpg")));
        assert!(backup.matches(Path::new("backup/a.jpg")));
        assert!(!backup.matches(Path::new("/home/user/photos/a.jpg")));
    }

    #[test]
    fn parse_glob_vs_parse_regex_and_empty_validation() {
        // Explicit parse_glob treats a literal "regex:..." filename as a glob.
        let literal_glob = PathPattern::parse_glob("regex:*.txt").unwrap();
        assert!(literal_glob.matches(Path::new("regex:notes.txt")));
        assert_eq!(literal_glob.raw(), "regex:*.txt");

        let explicit_re = PathPattern::parse_regex(r"IMG_\d+\.jpg$").unwrap();
        assert!(explicit_re.matches(Path::new("/photos/IMG_0042.jpg")));
        assert!(!explicit_re.matches(Path::new("/photos/IMG_0042.jpg.bak")));
        assert_eq!(explicit_re.raw(), r"regex:IMG_\d+\.jpg$");

        assert!(PathPattern::parse("").is_err());
        assert!(PathPattern::parse("   ").is_err());
        assert!(PathPattern::parse("regex:").is_err());
        assert!(PathPattern::parse("regex:   ").is_err());
        assert!(PathPattern::parse_glob("").is_err());
        assert!(PathPattern::parse_regex("").is_err());
        assert!(PathPattern::parse_regex("[unclosed").is_err());
    }

    #[test]
    fn regex_prefix_compiles_regular_expression() {
        let pat = PathPattern::parse(r"regex:.*\(\d+\)\.[^/]+$").unwrap();
        assert!(pat.matches(Path::new("/tmp/doc (2).pdf")));
        assert!(!pat.matches(Path::new("/tmp/doc.pdf")));
        assert!(PathPattern::parse("regex:[unclosed").is_err());
    }

    #[test]
    fn path_pattern_equality_compares_raw_strings() {
        let a = PathPattern::parse("*.jpg").unwrap();
        let b = PathPattern::parse(" *.jpg ").unwrap();
        let c = PathPattern::parse("*.png").unwrap();
        assert_eq!(a, b);
        assert_ne!(a, c);
    }
}
