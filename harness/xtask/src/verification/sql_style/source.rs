//! SQL literals and their surrounding Rust syntax.

use std::collections::BTreeSet;

use proc_macro2::{Span, TokenStream, TokenTree};
use syn::{
    Expr, ExprCall, Lit, LitStr, Macro, Token, Type,
    parse::{ParseStream, Parser},
    spanned::Spanned,
    visit::{self, Visit},
};

const INLINE_LIMIT: usize = 100;
const QUERIES: &[&str] = &["query", "query_as", "query_scalar"];
const RUNTIME: &[&str] = &[
    "query_with",
    "query_as_with",
    "query_scalar_with",
    "raw_sql",
];
const CHAIN_STEPS: &[&str] = &[
    "bind",
    "execute",
    "execute_many",
    "fetch",
    "fetch_all",
    "fetch_many",
    "fetch_one",
    "fetch_optional",
    "map_err",
    "or_else",
    "unwrap",
    "unwrap_err",
    "expect",
    "expect_err",
];

pub(super) struct Query {
    pub(super) location: String,
    pub(super) sql: String,
    pub(super) multiline: bool,
}

#[derive(Default)]
pub(super) struct Queries {
    pub(super) found: Vec<Query>,
    pub(super) errors: Vec<String>,
}

impl Queries {
    pub(super) fn find(path: &str, code: &str) -> Result<Self, String> {
        let rust = syn::parse_file(code).map_err(|error| format!("{path}: {error}"))?;
        let mut scanner = Scanner {
            path,
            lines: code.lines().collect(),
            queries: Self::default(),
            handled: BTreeSet::new(),
        };
        scanner.visit_file(&rust);
        Ok(scanner.queries)
    }
}

struct Scanner<'a> {
    path: &'a str,
    lines: Vec<&'a str>,
    queries: Queries,
    handled: BTreeSet<usize>,
}

impl Scanner<'_> {
    fn location(&self, span: Span, name: &str) -> String {
        format!("{}:{}: {name}", self.path, span.start().line)
    }

    fn error(&mut self, span: Span, name: &str, message: &str) {
        self.queries
            .errors
            .push(format!("{}: {message}", self.location(span, name)));
    }

    fn inspect(&mut self, name: &str, sql: &LitStr, checked: bool, indoc: bool) {
        let span = sql.span();
        if !self.handled.insert(span.byte_range().start) {
            return;
        }
        if span
            .start()
            .line
            .checked_sub(2)
            .and_then(|i| self.lines.get(i))
            .is_some_and(|line| {
                line.trim_start()
                    .strip_prefix("// sql-style: preserve bytes because ")
                    .is_some_and(|reason| !reason.trim().is_empty())
            })
        {
            return;
        }
        let value = sql.value();
        let multiline = indoc
            || value.contains(['\n', '\r'])
            || name == "raw_sql"
            || value.trim_end().chars().count() > INLINE_LIMIT;
        let result = if multiline {
            if !indoc && !checked {
                Err(if name == "raw_sql" {
                    "put raw_sql statements in an indoc! multiline block"
                } else {
                    "use indoc! with a multiline raw string when inline SQL exceeds one line or 100 characters"
                })
            } else {
                multiline_sql(sql)
            }
        } else {
            Ok(value)
        };
        match result {
            Ok(sql) => self.queries.found.push(Query {
                location: self.location(span, name),
                sql,
                multiline,
            }),
            Err(message) => self.error(span, name, message),
        }
    }

    fn inspect_expression(&mut self, name: &str, expression: &Expr, checked: bool) {
        if let Some((literal, indoc)) = sql_literal(expression)
            && !(checked && indoc)
        {
            self.inspect(name, &literal, checked, indoc);
        } else if checked {
            self.error(
                expression.span(),
                name,
                "pass the SQL literal directly to the checked query macro",
            );
        }
    }

    fn inspect_step(&mut self, receiver: &Expr, dot: Span, step: &str) {
        if receiver.span().end().line == dot.start().line
            && let Some(name) = multiline_query(receiver)
        {
            self.error(
                dot,
                &name,
                &format!("put .{step} on its own line in the Rust chain after multiline SQL"),
            );
        }
    }

    fn visit_macro_tokens(&mut self, tokens: TokenStream) {
        let arguments = |input: ParseStream<'_>| {
            input.parse_terminated(Expr::parse_without_eager_brace, Token![,])
        };
        if let Ok(arguments) = arguments.parse2(tokens.clone()) {
            for argument in &arguments {
                self.visit_expr(argument);
            }
            return;
        }
        for token in tokens {
            match token {
                TokenTree::Group(group) => self.visit_macro_tokens(group.stream()),
                TokenTree::Literal(literal) => {
                    if let Ok(string) = syn::parse2::<LitStr>(TokenTree::Literal(literal).into()) {
                        self.visit_lit_str(&string);
                    }
                }
                _ => {}
            }
        }
    }
}

impl<'ast> Visit<'ast> for Scanner<'_> {
    fn visit_attribute(&mut self, _attribute: &'ast syn::Attribute) {
        // Documentation and attributes may quote SQL for explanation.
    }

    fn visit_lit_str(&mut self, literal: &'ast LitStr) {
        if looks_like_sql(&literal.value()) {
            self.inspect("SQL fragment", literal, false, false);
        }
    }

    fn visit_expr_call(&mut self, call: &'ast ExprCall) {
        if let Some((name, first)) = runtime_sql(call) {
            self.inspect_expression(&name, first, false);
        }
        visit::visit_expr_call(self, call);
    }

    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        let name = call.method.to_string();
        if CHAIN_STEPS.contains(&name.as_str()) {
            self.inspect_step(&call.receiver, call.dot_token.span(), &name);
        }
        visit::visit_expr_method_call(self, call);
    }

    fn visit_expr_await(&mut self, expr: &'ast syn::ExprAwait) {
        self.inspect_step(&expr.base, expr.dot_token.span(), "await");
        visit::visit_expr_await(self, expr);
    }

    fn visit_macro(&mut self, mac: &'ast Macro) {
        if let Some(name) = checked_name(mac) {
            match checked_arguments(mac, &name) {
                Ok(arguments) => {
                    if let Some(first) = arguments.first() {
                        self.inspect_expression(&name, first, true);
                    } else {
                        self.error(mac.span(), &name, "missing SQL argument");
                    }
                    for argument in arguments.iter().skip(1) {
                        self.visit_expr(argument);
                    }
                }
                Err(_) => self.error(mac.span(), &name, "cannot read SQL argument"),
            }
        } else if is_indoc(mac)
            && let Ok(literal) = mac.parse_body::<LitStr>()
        {
            if looks_like_sql(&literal.value()) {
                self.inspect("SQL fragment", &literal, false, true);
            }
        } else {
            self.visit_macro_tokens(mac.tokens.clone());
        }
    }
}

fn runtime_sql(call: &ExprCall) -> Option<(String, &Expr)> {
    let Expr::Path(function) = call.func.as_ref() else {
        return None;
    };
    let name = sqlx_name(&function.path)?;
    (QUERIES.contains(&name.as_str()) || RUNTIME.contains(&name.as_str()))
        .then_some((name, call.args.first()?))
}

fn checked_name(mac: &Macro) -> Option<String> {
    let name = sqlx_name(&mac.path)?;
    let version = name.strip_suffix("_unchecked").unwrap_or(&name);
    QUERIES.contains(&version).then_some(name)
}

fn checked_arguments(
    mac: &Macro,
    name: &str,
) -> syn::Result<syn::punctuated::Punctuated<Expr, Token![,]>> {
    let parse = |input: ParseStream<'_>| {
        if matches!(name, "query_as" | "query_as_unchecked") {
            input.parse::<Type>()?;
            input.parse::<Token![,]>()?;
        }
        input.parse_terminated(Expr::parse_without_eager_brace, Token![,])
    };
    parse.parse2(mac.tokens.clone())
}

fn is_indoc(mac: &Macro) -> bool {
    mac.path.is_ident("indoc") || path_name(&mac.path, "indoc").as_deref() == Some("indoc")
}

fn multiline_query(expression: &Expr) -> Option<String> {
    let (name, first) = match expression {
        Expr::MethodCall(call) => return multiline_query(&call.receiver),
        Expr::Await(expr) => return multiline_query(&expr.base),
        Expr::Try(expr) => return multiline_query(&expr.expr),
        Expr::Paren(expr) => return multiline_query(&expr.expr),
        Expr::Call(call) => {
            let (name, first) = runtime_sql(call)?;
            (name, sql_literal(first)?)
        }
        Expr::Macro(mac) => {
            let name = checked_name(&mac.mac)?;
            let arguments = checked_arguments(&mac.mac, &name).ok()?;
            (name, sql_literal(arguments.first()?)?)
        }
        _ => return None,
    };
    (first.1 || first.0.value().contains('\n')).then_some(name)
}

fn sql_literal(expression: &Expr) -> Option<(LitStr, bool)> {
    match expression {
        Expr::Lit(expression) if let Lit::Str(literal) = &expression.lit => {
            Some((literal.clone(), false))
        }
        Expr::Macro(mac) if is_indoc(&mac.mac) => {
            mac.mac.parse_body::<LitStr>().ok().map(|lit| (lit, true))
        }
        _ => None,
    }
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

fn sqlx_name(path: &syn::Path) -> Option<String> {
    path_name(path, "sqlx")
}

fn path_name(path: &syn::Path, namespace: &str) -> Option<String> {
    let mut segments = path.segments.iter();
    let first = segments.next()?;
    let name = segments.next()?;
    (first.ident == namespace && segments.next().is_none()).then(|| name.ident.to_string())
}

pub(super) fn requires_block(sql: &str) -> bool {
    let mut selects = 0;
    let mut lines = sql.lines().map(str::trim_start).peekable();
    while let Some(line) = lines.next() {
        let first = line.split_ascii_whitespace().next();
        let complex = matches!(
            first,
            Some("WITH" | "DO" | "JOIN" | "RETURNING" | "UNION" | "INTERSECT" | "EXCEPT")
        ) || [
            "LEFT JOIN ",
            "RIGHT JOIN ",
            "INNER JOIN ",
            "FULL JOIN ",
            "CROSS JOIN ",
            "ON CONFLICT ",
        ]
        .iter()
        .any(|prefix| line.starts_with(prefix))
            || (line.ends_with(';') && lines.peek().is_some());
        if complex {
            return true;
        }
        if first == Some("SELECT") {
            selects += 1;
        }
    }
    selects > 1
}

fn looks_like_sql(value: &str) -> bool {
    let value = value.trim_start();
    let value = value
        .lines()
        .skip_while(|line| line.trim_start().starts_with("--"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut words = value.split_ascii_whitespace();
    let Some(verb) = words.next().map(str::to_ascii_uppercase) else {
        return false;
    };
    let Some(next) = words.next() else {
        return false;
    };
    let next_keyword = next.to_ascii_uppercase();
    match verb.as_str() {
        "SELECT" => {
            next.chars()
                .next()
                .is_some_and(|c| matches!(c, '*' | '(' | '\'' | '"' | '$' | '0'..='9'))
                || next.contains('(')
                || matches!(
                    next_keyword.as_str(),
                    "EXISTS" | "DISTINCT" | "CASE" | "NULL" | "TRUE" | "FALSE"
                )
                || words.any(|word| word.eq_ignore_ascii_case("FROM"))
        }
        "INSERT" => next_keyword == "INTO",
        "DELETE" => next_keyword == "FROM",
        "UPDATE" => words.take(2).any(|word| word.eq_ignore_ascii_case("SET")),
        "WITH" => {
            next.contains('(')
                || words.any(|word| word.eq_ignore_ascii_case("AS") || word.starts_with("AS("))
        }
        "CREATE" if next_keyword == "UNIQUE" => words
            .next()
            .is_some_and(|word| word.eq_ignore_ascii_case("INDEX")),
        "CREATE" if next_keyword == "OR" => words
            .next()
            .is_some_and(|word| word.eq_ignore_ascii_case("REPLACE")),
        "CREATE" | "ALTER" | "DROP" => matches!(
            next_keyword.as_str(),
            "TABLE"
                | "INDEX"
                | "VIEW"
                | "ROLE"
                | "OWNED"
                | "FUNCTION"
                | "TRIGGER"
                | "EXTENSION"
                | "SCHEMA"
                | "TYPE"
                | "POLICY"
                | "DEFAULT"
        ),
        "GRANT" | "REVOKE" => {
            words.any(|word| word.eq_ignore_ascii_case("ON") || word.eq_ignore_ascii_case("TO"))
        }
        "SET" => matches!(
            next_keyword.as_str(),
            "LOCAL" | "ROLE" | "CONSTRAINTS" | "SEARCH_PATH"
        ),
        "RESET" => matches!(next_keyword.as_str(), "ROLE" | "ALL"),
        "EXPLAIN" => next.starts_with('(') || next_keyword == "SELECT",
        "DO" => next.starts_with('$'),
        "TRUNCATE" => next_keyword == "TABLE",
        "ORDER" | "GROUP" => next_keyword == "BY",
        "ON" => next_keyword == "CONFLICT",
        "JOIN" => {
            words.any(|word| word.eq_ignore_ascii_case("ON") || word.eq_ignore_ascii_case("USING"))
        }
        "WHERE" | "HAVING" | "AND" | "OR" => {
            value.contains(['=', '<', '>']) || words.any(|word| word.eq_ignore_ascii_case("IS"))
        }
        _ => false,
    }
}
