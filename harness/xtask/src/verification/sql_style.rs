//! SQL layout for the hot-retention adapter and its referenced query files.

use std::{
    collections::BTreeSet,
    path::{Component, Path},
    process::Command,
};

use syn::{
    Expr, ExprCall, Lit, LitStr, Macro, Token, Type,
    parse::{ParseStream, Parser},
    visit::{self, Visit},
};

use super::read_regular;

const SOURCE: &str = "crates/postgres/src/history/hot_retention.rs";
const SOURCE_DIRECTORY: &str = "crates/postgres/src/history";
const CRATE_DIRECTORY: &str = "crates/postgres";
const QUERY_DIRECTORY: &str = "crates/postgres/src/history/hot_retention";
const ARCHIVE_SELECTION: &str = "crates/postgres/src/history/archive_work/selection.sql";
const INLINE_LIMIT: usize = 100;
const CONFIG: &str = "harness/sql-style/pg_format.conf";
const FORMATTER: &str = "target/tools/pgformatter/pg_format";
pub(super) const VERSION: &str = "5.11";

pub(crate) fn check(root: &Path) -> Result<(), String> {
    let source = read_regular(root, SOURCE)?;
    let source = syn::parse_file(&source).map_err(|error| format!("{SOURCE}: {error}"))?;
    let mut queries = Queries::default();
    queries.visit_file(&source);
    if !queries.errors.is_empty() {
        return Err(queries.errors.join("\n"));
    }
    version(root)?;
    read_regular(root, CONFIG)?;
    let mut errors = Vec::new();
    for path in queries.files {
        if let Err(error) = check_file(root, &path) {
            errors.push(error);
        }
    }
    if errors.is_empty() {
        println!("hot-retention SQL style passed");
        Ok(())
    } else {
        Err(errors.join("\n"))
    }
}

fn formatter(root: &Path) -> Command {
    let mut command = Command::new("perl");
    command
        .arg(root.join(FORMATTER))
        .current_dir(root)
        .env_remove("PERL5OPT")
        .env_remove("PERL5LIB")
        .env_remove("PERLLIB");
    command
}

pub(super) fn version(root: &Path) -> Result<String, String> {
    let output = formatter(root).arg("--version").output();
    if let Ok(output) = output
        && output.status.success()
        && std::str::from_utf8(&output.stdout)
            .ok()
            .and_then(|line| line.trim().strip_prefix("pg_format version "))
            == Some(VERSION)
    {
        return Ok(VERSION.to_owned());
    }
    Err(format!(
        "pgFormatter {VERSION} is required; run bash scripts/install-pgformatter.sh"
    ))
}

fn check_file(root: &Path, path: &str) -> Result<(), String> {
    let actual = read_regular(root, path)?;
    let output = formatter(root)
        .args(["--no-rcfile", "--config", CONFIG, path])
        .output()
        .map_err(|error| format!("{path}: pgFormatter could not start: {}", error.kind()))?;
    if !output.status.success() {
        return Err(format!("{path}: pgFormatter failed with {}", output.status));
    }
    let formatted = std::str::from_utf8(&output.stdout)
        .map_err(|_| format!("{path}: pgFormatter output was not UTF-8"))?;
    if formatted == actual {
        return Ok(());
    }

    let mut old_lines = actual.split('\n');
    let mut new_lines = formatted.split('\n');
    let mut line = 1;
    let (old, new) = loop {
        let old = old_lines.next();
        let new = new_lines.next();
        if old != new {
            break (old.unwrap_or_default(), new.unwrap_or_default());
        }
        line += 1;
    };
    Err(format!(
        "{path}:{line}: SQL differs from pgFormatter {VERSION}\n-{old}\n+{new}\n\
         See docs/development/harness.md#sql-formatting for the formatter command."
    ))
}

#[derive(Default)]
struct Queries {
    files: BTreeSet<String>,
    errors: Vec<String>,
}

impl Queries {
    fn inspect(&mut self, name: &str, expression: &Expr, checked_file: bool) {
        let result = if checked_file {
            literal(expression).and_then(|path| self.add_file(CRATE_DIRECTORY, &path.value()))
        } else if let Expr::Macro(include) = expression
            && include.mac.path.is_ident("include_str")
        {
            include
                .mac
                .parse_body::<LitStr>()
                .map_err(|_| "expected a literal include_str! path")
                .and_then(|path| self.add_file(SOURCE_DIRECTORY, &path.value()))
        } else {
            literal(expression).and_then(|literal| {
                let sql = literal.value();
                if sql.contains(['\n', '\r']) || sql.chars().count() > INLINE_LIMIT {
                    Err("inline SQL must fit on one line within 100 characters; move it to a colocated .sql file")
                } else {
                    Ok(())
                }
            })
        };
        if let Err(message) = result {
            self.errors.push(format!("{SOURCE}: {name}: {message}"));
        }
    }

    fn add_file(&mut self, directory: &str, path: &str) -> Result<(), &'static str> {
        let path = Path::new(path);
        if path
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
        {
            return Err("SQL file path must be relative without parent components");
        }
        let path = Path::new(directory).join(path);
        if !(path.starts_with(QUERY_DIRECTORY) || path == Path::new(ARCHIVE_SELECTION))
            || path.extension().and_then(std::ffi::OsStr::to_str) != Some("sql")
        {
            return Err("SQL file must be colocated under history/hot_retention");
        }
        self.files.insert(path.to_string_lossy().into_owned());
        Ok(())
    }
}

impl<'ast> Visit<'ast> for Queries {
    fn visit_expr_call(&mut self, call: &'ast ExprCall) {
        if let Expr::Path(function) = call.func.as_ref()
            && let Some(name) = sqlx_name(&function.path)
            && matches!(
                name.as_str(),
                "query"
                    | "query_as"
                    | "query_scalar"
                    | "query_with"
                    | "query_as_with"
                    | "query_scalar_with"
                    | "raw_sql"
            )
            && let Some(first) = call.args.first()
        {
            self.inspect(&name, first, false);
        }
        visit::visit_expr_call(self, call);
    }

    fn visit_macro(&mut self, mac: &'ast Macro) {
        if let Some(name) = sqlx_name(&mac.path) {
            let checked_file = matches!(
                name.as_str(),
                "query_file" | "query_file_as" | "query_file_scalar"
            );
            if checked_file || matches!(name.as_str(), "query" | "query_as" | "query_scalar") {
                let parse = |input: ParseStream<'_>| {
                    if matches!(name.as_str(), "query_as" | "query_file_as") {
                        input.parse::<Type>()?;
                        input.parse::<Token![,]>()?;
                    }
                    input.parse_terminated(Expr::parse_without_eager_brace, Token![,])
                };
                match parse.parse2(mac.tokens.clone()) {
                    Ok(args) => {
                        if let Some(first) = args.first() {
                            self.inspect(&name, first, checked_file);
                        } else {
                            self.errors
                                .push(format!("{SOURCE}: {name}!: missing SQL argument"));
                        }
                    }
                    Err(_) => self
                        .errors
                        .push(format!("{SOURCE}: {name}!: cannot read SQL argument")),
                }
            }
        }
        visit::visit_macro(self, mac);
    }
}

fn sqlx_name(path: &syn::Path) -> Option<String> {
    let mut segments = path.segments.iter();
    let namespace = segments.next()?;
    let name = segments.next()?;
    (namespace.ident == "sqlx" && segments.next().is_none()).then(|| name.ident.to_string())
}

fn literal(expression: &Expr) -> Result<&LitStr, &'static str> {
    match expression {
        Expr::Lit(expression) if let Lit::Str(literal) = &expression.lit => Ok(literal),
        _ => Err("expected a SQL string literal or a colocated SQL file"),
    }
}
