//! Discovers pinned tools and validates safe version metadata.
//!
//! Compatibility with individual tool version formats stays separate from
//! source context, database prerequisites, command execution, and reports.

use std::{path::Path, process::Command};

use super::isolate_cargo_context;
use crate::verification::catalogue::Tool;
pub(super) fn probe(root: &Path, tool: Tool) -> Result<String, String> {
    let (program, args): (&str, &[&str]) = match tool {
        Tool::Rust => ("rustc", &["--version"]),
        Tool::Git => ("git", &["--version"]),
        Tool::Gitleaks => {
            let name = "gitleaks";
            let local = root.join("target/tools/gitleaks").join(name);
            let program = if local.is_file() {
                local.into_os_string()
            } else {
                "gitleaks".into()
            };
            return probe_command(Command::new(program).arg("version"), tool);
        }
        Tool::Deny => ("cargo", &["deny", "--version"]),
        Tool::Machete => ("cargo", &["machete", "--version"]),
        Tool::Sqlx => ("cargo", &["sqlx", "--version"]),
        Tool::Nextest => ("cargo", &["nextest", "--version"]),
        Tool::LlvmCov => ("cargo", &["llvm-cov", "--version"]),
        Tool::Mutants => ("cargo", &["mutants", "--version"]),
        Tool::Node => ("node", &["--version"]),
        Tool::Pnpm => ("pnpm", &["--version"]),
        Tool::Curl => ("curl", &["--disable", "--version"]),
        Tool::Tar => ("tar", &["--version"]),
        Tool::Gzip => ("gzip", &["--version"]),
        Tool::Python => ("python3", &["--version"]),
        Tool::PgFormatter => return super::super::sql_style::version(root),
    };
    probe_command(Command::new(program).current_dir(root).args(args), tool)
}

fn probe_command(command: &mut Command, tool: Tool) -> Result<String, String> {
    isolate_cargo_context(command);
    let output = command
        .output()
        .map_err(|_| format!("{} unavailable; requires {}", tool.name(), tool.expected()))?;
    let version = std::str::from_utf8(&output.stdout)
        .ok()
        .and_then(|stdout| parse_version(tool, stdout));
    let version = version.filter(|_| output.status.success()).ok_or_else(|| {
        format!(
            "{} version probe failed; requires {}",
            tool.name(),
            tool.expected()
        )
    })?;
    if !version_matches(tool, version) {
        return Err(format!(
            "{} has unsupported version {version}; required {}",
            tool.name(),
            tool.expected()
        ));
    }
    Ok(version.to_owned())
}

/// Only numeric version tokens may enter the metadata report. Arbitrary
/// subprocess diagnostics, credentials, and environment values stay out.
fn parse_version(tool: Tool, value: &str) -> Option<&str> {
    let value = match tool {
        Tool::Curl => value.lines().next()?.strip_prefix("curl ")?,
        Tool::Tar => value.lines().next()?.strip_prefix("tar (GNU tar) ")?,
        Tool::Gzip => value.lines().next()?.strip_prefix("gzip ")?,
        Tool::Python => value.lines().next()?.strip_prefix("Python ")?,
        _ => value,
    };
    value
        .split_whitespace()
        .map(|part| part.strip_prefix('v').unwrap_or(part))
        .find(|part| {
            let part = *part;
            let fields: Vec<_> = part.split('.').collect();
            (fields.len() == 3 || (matches!(tool, Tool::Tar | Tool::Gzip) && fields.len() == 2))
                && fields.iter().all(|field| {
                    !field.is_empty() && field.bytes().all(|byte| byte.is_ascii_digit())
                })
        })
}

fn version_matches(tool: Tool, version: &str) -> bool {
    match tool {
        Tool::Git | Tool::Tar | Tool::Gzip | Tool::Curl => true,
        Tool::Node | Tool::Python => version.split('.').next() == Some(tool.expected()),
        _ => version == tool.expected(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrong_version_or_untrusted_version_text_cannot_pass_or_enter_report() {
        assert!(version_matches(Tool::Rust, "1.100.1"));
        assert!(!version_matches(Tool::Rust, "1.100.0"));
        assert!(version_matches(Tool::Nextest, "0.9.145"));
        assert!(!version_matches(Tool::Nextest, "0.9.144"));
        assert!(!version_matches(Tool::Rust, "1.99.1"));
        assert!(version_matches(Tool::Node, "24.18.0"));
        assert!(!version_matches(Tool::Node, "25.0.0"));
        assert_eq!(
            parse_version(Tool::Rust, "token=secret not-a-version"),
            None
        );
        assert_eq!(
            parse_version(Tool::Rust, "rustc 1.100.1 (hash date)"),
            Some("1.100.1")
        );
        assert_eq!(parse_version(Tool::Node, "v24.18.0"), Some("24.18.0"));
        assert_eq!(
            parse_version(Tool::Git, "git version 2.55.0.windows.3"),
            None
        );
        assert!(!version_matches(Tool::Rust, "1.100.1.windows.3"));
    }

    #[test]
    fn fizzbee_tool_probes_expect_gnu_tar_and_python_three() {
        assert_eq!(
            parse_version(Tool::Gzip, "gzip 1.14\nCopyright"),
            Some("1.14")
        );
        assert_eq!(parse_version(Tool::Gzip, "other 1.14"), None);
        assert_eq!(
            parse_version(Tool::Tar, "tar (GNU tar) 1.35\nCopyright 2023"),
            Some("1.35")
        );
        assert_eq!(
            parse_version(Tool::Tar, "tar (GNU tar) 1.35.1"),
            Some("1.35.1")
        );
        assert_eq!(
            parse_version(Tool::Tar, "bsdtar 3.8.4 - libarchive 3.8.4"),
            None
        );
        assert_eq!(parse_version(Tool::Python, "Python 3.14.4"), Some("3.14.4"));
        assert_eq!(
            parse_version(Tool::Curl, "curl 8.19.0 (x86_64-pc-linux-gnu)"),
            Some("8.19.0")
        );
        assert!(version_matches(Tool::Python, "3.14.4"));
        assert!(!version_matches(Tool::Python, "2.7.18"));
    }
}
