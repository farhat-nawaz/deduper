use std::io::{self, BufRead, Write};

use deduper::DeletionPlan;

use crate::cli::output::format_size;

pub fn confirm_deletion(plan: &DeletionPlan) -> io::Result<bool> {
    let stdin = io::stdin();
    let stderr = io::stderr();
    confirm_deletion_with(plan, stdin.lock(), stderr.lock())
}

pub fn confirm_deletion_with<R: BufRead, W: Write>(
    plan: &DeletionPlan,
    mut reader: R,
    mut writer: W,
) -> io::Result<bool> {
    let count = plan.total_deletable_files();
    let bytes = plan.total_reclaimable_bytes();

    write!(
        writer,
        "\n{count} file(s) will be deleted ({}). Continue? [y/N] ",
        format_size(bytes)
    )?;
    writer.flush()?;

    let mut response = String::new();
    let bytes_read = reader.read_line(&mut response)?;
    if bytes_read == 0 {
        return Ok(false);
    }

    Ok(matches!(
        response.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn accepts_y_and_yes_case_insensitively() {
        let plan = DeletionPlan::default();
        for input in ["y\n", "Y\n", "yes\n", "  YES  \n"] {
            let mut out = Vec::new();
            let confirmed = confirm_deletion_with(&plan, Cursor::new(input), &mut out).unwrap();
            assert!(confirmed, "expected `{input:?}` to confirm");
        }
    }

    #[test]
    fn declines_empty_no_unknown_and_eof() {
        let plan = DeletionPlan::default();
        for input in ["", "\n", "n\n", "no\n", "maybe\n"] {
            let mut out = Vec::new();
            let confirmed = confirm_deletion_with(&plan, Cursor::new(input), &mut out).unwrap();
            assert!(!confirmed, "expected `{input:?}` to decline");
        }
    }
}
