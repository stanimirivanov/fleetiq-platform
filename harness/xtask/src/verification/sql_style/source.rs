//! SQL literals and their surrounding Rust syntax.

use std::collections::{BTreeMap, BTreeSet};

use proc_macro2::{Group, Ident, Span, TokenStream, TokenTree};
use syn::{
    Expr, ExprCall, Item, Lit, LitStr, Macro, Pat, Stmt, Token, Type, UseTree,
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
            scopes: Vec::new(),
            fragments: Vec::new(),
        };
        scanner.visit_file(&rust);
        for (literal, indoc) in std::mem::take(&mut scanner.fragments) {
            scanner.inspect("SQL fragment", &literal, false, indoc);
        }
        Ok(scanner.queries)
    }
}

struct Scanner<'a> {
    path: &'a str,
    lines: Vec<&'a str>,
    queries: Queries,
    handled: BTreeSet<usize>,
    scopes: Vec<Scope>,
    fragments: Vec<(LitStr, bool)>,
}

#[derive(Default)]
struct Scope {
    imports: BTreeMap<String, Import>,
    values: BTreeMap<String, SqlValue>,
}

#[derive(Clone, Default)]
enum SqlValue {
    Literal(LitStr, bool),
    Array(Vec<Self>),
    Tuple(Vec<Self>),
    Alternatives(Vec<Self>),
    #[default]
    Unknown,
}

impl SqlValue {
    fn from_expression(expression: &Expr, lookup: &impl Fn(&str) -> Option<Self>) -> Self {
        let value = |expr| Self::from_expression(expr, lookup);
        match expression {
            Expr::Path(path) if path.qself.is_none() => path
                .path
                .get_ident()
                .and_then(|name| lookup(&name.to_string()))
                .unwrap_or_default(),
            Expr::Paren(expr) => value(&expr.expr),
            Expr::Group(expr) => value(&expr.expr),
            Expr::Reference(expr) => value(&expr.expr),
            Expr::Array(expr) => Self::Array(expr.elems.iter().map(value).collect()),
            Expr::Tuple(expr) => Self::Tuple(expr.elems.iter().map(value).collect()),
            Expr::Block(expr) => Self::block_value(&expr.block, lookup),
            Expr::If(expr) => {
                let other = expr.else_branch.as_ref().map(|(_, branch)| value(branch));
                Self::Alternatives(vec![
                    Self::block_value(&expr.then_branch, lookup),
                    other.unwrap_or_default(),
                ])
            }
            Expr::Match(expr) => {
                Self::Alternatives(expr.arms.iter().map(|arm| value(&arm.body)).collect())
            }
            _ => sql_literal(expression)
                .map_or_default(|(literal, indoc)| Self::Literal(literal, indoc)),
        }
    }

    fn block_value(block: &syn::Block, lookup: &impl Fn(&str) -> Option<Self>) -> Self {
        match block.stmts.last() {
            Some(Stmt::Expr(expr, None)) => Self::from_expression(expr, lookup),
            _ => Self::Unknown,
        }
    }

    fn elements(self) -> Self {
        match self {
            Self::Array(elements) => Self::Alternatives(elements),
            Self::Alternatives(options) => {
                Self::Alternatives(options.into_iter().map(Self::elements).collect())
            }
            _ => Self::Unknown,
        }
    }

    fn tuple_field(&self, index: usize) -> Self {
        match self {
            Self::Tuple(fields) => fields.get(index).cloned().unwrap_or_default(),
            Self::Alternatives(options) => Self::Alternatives(
                options
                    .iter()
                    .map(|value| value.tuple_field(index))
                    .collect(),
            ),
            _ => Self::Unknown,
        }
    }

    fn literals(&self, visit: &mut impl FnMut(&LitStr, bool)) {
        match self {
            Self::Literal(literal, indoc) => visit(literal, *indoc),
            Self::Alternatives(options) => {
                for option in options {
                    option.literals(visit);
                }
            }
            _ => {}
        }
    }

    fn multiline(&self) -> bool {
        match self {
            Self::Literal(literal, indoc) => *indoc || literal.value().contains(['\n', '\r']),
            Self::Alternatives(options) => options.iter().any(Self::multiline),
            _ => false,
        }
    }
}

enum Import {
    Sqlx,
    SqlxMember(String),
    Other,
}

impl Scope {
    fn from_items<'a>(items: impl IntoIterator<Item = &'a Item>) -> Self {
        let mut scope = Self::default();
        for item in items {
            match item {
                Item::Use(item) => scope.collect(&mut Vec::new(), &item.tree),
                Item::Const(item) => scope.fixed_value(&item.ident, &item.expr),
                Item::Static(item) if matches!(item.mutability, syn::StaticMutability::None) => {
                    scope.fixed_value(&item.ident, &item.expr);
                }
                _ => {}
            }
        }
        scope
    }

    fn fixed_value(&mut self, name: &syn::Ident, expression: &Expr) {
        let value = SqlValue::from_expression(expression, &|_| None);
        self.values.insert(name.to_string(), value);
    }

    fn bind_pattern(&mut self, pattern: &Pat, value: SqlValue) {
        match pattern {
            Pat::Ident(pattern) => {
                let value = if pattern.mutability.is_none() && pattern.subpat.is_none() {
                    value
                } else {
                    SqlValue::Unknown
                };
                self.values.insert(pattern.ident.to_string(), value);
            }
            Pat::Type(pattern) => self.bind_pattern(&pattern.pat, value),
            Pat::Tuple(pattern)
                if !pattern
                    .elems
                    .iter()
                    .any(|field| matches!(field, Pat::Rest(_))) =>
            {
                for (index, field) in pattern.elems.iter().enumerate() {
                    self.bind_pattern(field, value.tuple_field(index));
                }
            }
            _ => {}
        }
    }

    fn collect(&mut self, prefix: &mut Vec<String>, tree: &UseTree) {
        match tree {
            UseTree::Path(path) => {
                prefix.push(path.ident.to_string());
                self.collect(prefix, &path.tree);
                prefix.pop();
            }
            UseTree::Group(group) => {
                for tree in &group.items {
                    self.collect(prefix, tree);
                }
            }
            UseTree::Name(name) => {
                let binding = name.ident.to_string();
                let binding = if binding == "self" {
                    prefix.last().map_or(binding.as_str(), String::as_str)
                } else {
                    &binding
                };
                self.bind(prefix, &name.ident.to_string(), binding);
            }
            UseTree::Rename(rename) => {
                self.bind(
                    prefix,
                    &rename.ident.to_string(),
                    &rename.rename.to_string(),
                );
            }
            UseTree::Glob(_) => {}
        }
    }

    fn bind(&mut self, prefix: &[String], name: &str, binding: &str) {
        let import = match prefix {
            [] if name == "sqlx" => Import::Sqlx,
            [root] if root == "sqlx" && name == "self" => Import::Sqlx,
            [root] if root == "sqlx" => Import::SqlxMember(name.to_owned()),
            _ => Import::Other,
        };
        self.imports.insert(binding.to_owned(), import);
    }
}

impl Scanner<'_> {
    fn import(&self, name: &str) -> Option<&Import> {
        self.scopes
            .iter()
            .rev()
            .find_map(|scope| scope.imports.get(name))
    }

    fn sql_value(&self, expression: &Expr) -> SqlValue {
        SqlValue::from_expression(expression, &|name| {
            self.scopes
                .iter()
                .rev()
                .find_map(|scope| scope.values.get(name))
                .cloned()
        })
    }

    fn sqlx_name(&self, path: &syn::Path) -> Option<String> {
        let mut segments = path.segments.iter();
        let first = segments.next()?.ident.to_string();
        let recognized_import = path
            .leading_colon
            .is_none()
            .then(|| self.import(&first))
            .flatten();
        match segments.next() {
            None => match recognized_import {
                Some(Import::SqlxMember(name)) => Some(name.clone()),
                _ => None,
            },
            Some(second) if segments.next().is_none() => match recognized_import {
                Some(Import::Sqlx) => Some(second.ident.to_string()),
                None if first == "sqlx" => Some(second.ident.to_string()),
                _ => None,
            },
            _ => None,
        }
    }

    fn runtime_sql<'a>(&self, call: &'a ExprCall) -> Option<(String, &'a Expr)> {
        let Expr::Path(function) = call.func.as_ref() else {
            return None;
        };
        let name = self.sqlx_name(&function.path)?;
        (QUERIES.contains(&name.as_str()) || RUNTIME.contains(&name.as_str()))
            .then_some((name, call.args.first()?))
    }

    fn checked_name(&self, mac: &Macro) -> Option<String> {
        let name = self.sqlx_name(&mac.path)?;
        let version = name.strip_suffix("_unchecked").unwrap_or(&name);
        QUERIES.contains(&version).then_some(name)
    }

    fn multiline_query(&self, expression: &Expr) -> Option<String> {
        let (name, first) = match expression {
            Expr::MethodCall(call) => return self.multiline_query(&call.receiver),
            Expr::Await(expr) => return self.multiline_query(&expr.base),
            Expr::Try(expr) => return self.multiline_query(&expr.expr),
            Expr::Paren(expr) => return self.multiline_query(&expr.expr),
            Expr::Call(call) => {
                let (name, first) = self.runtime_sql(call)?;
                (name, self.sql_value(first))
            }
            Expr::Macro(mac) => {
                let name = self.checked_name(&mac.mac)?;
                let arguments = checked_arguments(&mac.mac, &name).ok()?;
                (name, self.sql_value(arguments.first()?))
            }
            _ => return None,
        };
        first.multiline().then_some(name)
    }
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
        } else {
            self.sql_value(expression).literals(&mut |literal, indoc| {
                // A fixed operand can be shared by several runtime calls, including a mixed list.
                self.inspect("SQL fragment", literal, false, indoc);
            });
        }
    }

    fn inspect_step(&mut self, receiver: &Expr, dot: Span, step: &str) {
        if receiver.span().end().line == dot.start().line
            && let Some(name) = self.multiline_query(receiver)
        {
            self.error(
                dot,
                &name,
                &format!("put .{step} on its own line in the Rust chain after multiline SQL"),
            );
        }
    }

    fn visit_macro_rules(&mut self, tokens: TokenStream) {
        let tokens = tokens.into_iter().collect::<Vec<_>>();
        for window in tokens.windows(4) {
            if let [
                TokenTree::Group(_),
                TokenTree::Punct(equal),
                TokenTree::Punct(arrow),
                TokenTree::Group(body),
            ] = window
                && equal.as_char() == '='
                && arrow.as_char() == '>'
            {
                self.visit_macro_tokens(with_metavariable_placeholders(body.stream()));
            }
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
        if let Ok(stmts) = syn::Block::parse_within.parse2(tokens.clone()) {
            self.visit_block(&syn::Block {
                brace_token: syn::token::Brace::default(),
                stmts,
            });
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
    fn visit_file(&mut self, file: &'ast syn::File) {
        self.scopes.push(Scope::from_items(&file.items));
        visit::visit_file(self, file);
        self.scopes.pop();
    }

    fn visit_item_mod(&mut self, module: &'ast syn::ItemMod) {
        if let Some((_, items)) = &module.content {
            let parent = std::mem::replace(&mut self.scopes, vec![Scope::from_items(items)]);
            visit::visit_item_mod(self, module);
            self.scopes = parent;
        }
    }

    fn visit_block(&mut self, block: &'ast syn::Block) {
        let items = block.stmts.iter().filter_map(|statement| match statement {
            Stmt::Item(item) => Some(item),
            _ => None,
        });
        self.scopes.push(Scope::from_items(items));
        visit::visit_block(self, block);
        self.scopes.pop();
    }
    fn visit_local(&mut self, local: &'ast syn::Local) {
        visit::visit_local(self, local);
        let value = local
            .init
            .as_ref()
            .map_or_default(|init| self.sql_value(&init.expr));
        if let Some(scope) = self.scopes.last_mut() {
            scope.bind_pattern(&local.pat, value);
        }
    }

    fn visit_expr_for_loop(&mut self, expr: &'ast syn::ExprForLoop) {
        self.visit_expr(&expr.expr);
        let mut scope = Scope::default();
        scope.bind_pattern(&expr.pat, self.sql_value(&expr.expr).elements());
        self.scopes.push(scope);
        self.visit_block(&expr.body);
        self.scopes.pop();
    }

    fn visit_attribute(&mut self, _attribute: &'ast syn::Attribute) {
        // Documentation and attributes may quote SQL for explanation.
    }

    fn visit_lit_str(&mut self, literal: &'ast LitStr) {
        if looks_like_sql(&literal.value()) {
            self.fragments.push((literal.clone(), false));
        }
    }

    fn visit_expr_call(&mut self, call: &'ast ExprCall) {
        if let Some((name, first)) = self.runtime_sql(call) {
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
        if mac.path.is_ident("macro_rules") {
            self.visit_macro_rules(mac.tokens.clone());
        } else if let Some(name) = self.checked_name(mac) {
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
                self.fragments.push((literal, true));
            }
        } else {
            self.visit_macro_tokens(mac.tokens.clone());
        }
    }
}

// A simple `$name` is an opaque operand. Retain the original token spans so
// diagnostics still identify the chain in the transcriber.
fn with_metavariable_placeholders(tokens: TokenStream) -> TokenStream {
    let mut tokens = tokens.into_iter().peekable();
    let mut result = TokenStream::new();
    while let Some(token) = tokens.next() {
        if matches!(&token, TokenTree::Punct(punct) if punct.as_char() == '$')
            && let Some(TokenTree::Ident(name)) =
                tokens.next_if(|next| matches!(next, TokenTree::Ident(_)))
        {
            let placeholder = Ident::new("__sql_style_metavariable", name.span());
            result.extend([TokenTree::Ident(placeholder)]);
            continue;
        }
        let token = match token {
            TokenTree::Group(group) => {
                let mut placeholder = Group::new(
                    group.delimiter(),
                    with_metavariable_placeholders(group.stream()),
                );
                placeholder.set_span(group.span());
                TokenTree::Group(placeholder)
            }
            token => token,
        };
        result.extend([token]);
    }
    result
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

fn without_leading_comments(mut value: &str) -> &str {
    loop {
        value = value.trim_start();
        if value.starts_with("--") {
            value = value.split_once('\n').map_or("", |(_, suffix)| suffix);
        } else if let Some(comment) = value.strip_prefix("/*") {
            value = after_block_comment(comment).unwrap_or_default();
        } else {
            return value;
        }
    }
}

fn after_block_comment(mut comment: &str) -> Option<&str> {
    let mut depth = 1;
    while let Some(index) = comment.find(['/', '*']) {
        let token = &comment[index..];
        if let Some(suffix) = token.strip_prefix("/*") {
            depth += 1;
            comment = suffix;
        } else if let Some(suffix) = token.strip_prefix("*/") {
            depth -= 1;
            if depth == 0 {
                return Some(suffix);
            }
            comment = suffix;
        } else {
            comment = &token[1..];
        }
    }
    None
}

fn looks_like_sql(value: &str) -> bool {
    let value = without_leading_comments(value);
    let Some(end) = value.find(|c: char| !c.is_ascii_alphabetic()) else {
        return false;
    };
    let (verb, rest) = value.split_at(end);
    let verb = verb.to_ascii_uppercase();
    let mut words = rest.split_ascii_whitespace();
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
        "VALUES" => next.starts_with('('),
        "LIMIT" => {
            let count = next.trim_end_matches(';');
            let count = count
                .strip_prefix('(')
                .and_then(|value| value.strip_suffix(')'))
                .unwrap_or(count);
            let count = count.split("::").next().unwrap_or(count);
            (count.eq_ignore_ascii_case("ALL")
                || count.eq_ignore_ascii_case("NULL")
                || count.parse::<i64>().is_ok()
                || count
                    .strip_prefix('$')
                    .is_some_and(|parameter| parameter.parse::<usize>().is_ok()))
                && words.next().is_none_or(|word| {
                    word.eq_ignore_ascii_case("OFFSET")
                        || word.starts_with("--")
                        || word.starts_with("/*")
                })
        }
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
