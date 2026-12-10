//! SQL layout for the hot-retention adapter and its referenced query files.

use std::{
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

use syn::{
    Expr, ExprCall, Lit, LitStr, Macro, Token, Type,
    parse::{ParseStream, Parser},
    visit::{self, Visit},
};

use super::read_regular;

const SOURCE: &str = "crates/postgres/src/history/hot_retention.rs";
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
    for (name, sql) in queries.multiline {
        if let Err(error) = check_layout(root, &name, &sql) {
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

fn check_layout(root: &Path, name: &str, actual: &str) -> Result<(), String> {
    let context = format!("{SOURCE}: {name}");
    let mut child = formatter(root)
        .args(["--no-rcfile", "--config", CONFIG, "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("{context}: pgFormatter could not start: {}", error.kind()))?;
    let input = child
        .stdin
        .take()
        .ok_or_else(|| format!("{context}: pgFormatter input is unavailable"))?
        .write_all(actual.as_bytes());
    let output = child
        .wait_with_output()
        .map_err(|error| format!("{context}: pgFormatter could not finish: {}", error.kind()))?;
    input.map_err(|error| {
        format!(
            "{context}: could not send SQL to pgFormatter: {}",
            error.kind()
        )
    })?;
    if !output.status.success() {
        return Err(format!(
            "{context}: pgFormatter failed with {}",
            output.status
        ));
    }
    let formatted = std::str::from_utf8(&output.stdout)
        .map_err(|_| format!("{context}: pgFormatter output was not UTF-8"))?;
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
        "{context}: SQL line {line} differs from pgFormatter {VERSION}\n-{old}\n+{new}\n\
         See docs/development/harness.md#sql-formatting for the formatter command."
    ))
}

#[derive(Default)]
struct Queries {
    multiline: Vec<(String, String)>,
    errors: Vec<String>,
}

impl Queries {
    fn inspect(&mut self, name: &str, expression: &Expr, checked: bool) {
        match sql_source(name, expression, checked) {
            Ok(Some(sql)) => self.multiline.push((name.to_owned(), sql)),
            Ok(None) => {}
            Err(message) => self.errors.push(format!("{SOURCE}: {name}: {message}")),
        }
    }
}

fn sql_source(
    name: &str,
    expression: &Expr,
    checked: bool,
) -> Result<Option<String>, &'static str> {
    if !checked
        && let Expr::Macro(mac) = expression
        && (mac.mac.path.is_ident("indoc") || qualified_indoc(&mac.mac.path))
    {
        let literal = mac
            .mac
            .parse_body::<LitStr>()
            .map_err(|_| "expected a raw SQL string inside indoc!")?;
        return multiline_sql(&literal).map(Some);
    }
    let literal = literal(expression)?;
    if name == "raw_sql" {
        return Err("put raw_sql statements in an indoc! multiline block");
    }
    let sql = literal.value();
    if sql.contains(['\n', '\r']) || sql.chars().count() > INLINE_LIMIT {
        if checked {
            multiline_sql(literal).map(Some)
        } else {
            Err(
                "use indoc! with a multiline raw string when inline SQL exceeds one line or 100 characters",
            )
        }
    } else {
        Ok(None)
    }
}

fn qualified_indoc(path: &syn::Path) -> bool {
    let mut identifiers = path.segments.iter().map(|segment| &segment.ident);
    identifiers.next().is_some_and(|name| name == "indoc")
        && identifiers.next().is_some_and(|name| name == "indoc")
        && identifiers.next().is_none()
}

fn multiline_sql(literal: &LitStr) -> Result<String, &'static str> {
    let sql = literal.value();
    let body = sql
        .strip_prefix('\n')
        .filter(|_| literal.token().to_string().starts_with('r'))
        .ok_or("start multiline SQL on a new line in a raw string")?;
    let margin = body
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| line.len() - line.trim_start_matches(' ').len())
        .min()
        .ok_or("SQL must contain a statement")?;
    let mut normalized = String::new();
    for line in body.trim_end_matches(' ').lines() {
        normalized.push_str(line.get(margin..).unwrap_or_default());
        normalized.push('\n');
    }
    Ok(normalized)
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
        if let Some(name) = sqlx_name(&mac.path)
            && matches!(name.as_str(), "query" | "query_as" | "query_scalar")
        {
            let parse = |input: ParseStream<'_>| {
                if name == "query_as" {
                    input.parse::<Type>()?;
                    input.parse::<Token![,]>()?;
                }
                input.parse_terminated(Expr::parse_without_eager_brace, Token![,])
            };
            match parse.parse2(mac.tokens.clone()) {
                Ok(args) => {
                    if let Some(first) = args.first() {
                        self.inspect(&name, first, true);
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
        _ => Err("keep SQL inline as a string literal or indoc! block"),
    }
}
