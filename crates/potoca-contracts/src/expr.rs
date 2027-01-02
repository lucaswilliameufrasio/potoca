//! The Potoca property expression language.
//!
//! A small, total, side-effect-free language over the state fields of the
//! target type. It cannot call functions, read files or run code. Integers are
//! mathematical (unbounded) integers: a contract states what *should* hold, so
//! it must not inherit the implementation's overflow behaviour.
//!
//! ```text
//! expr    := implies
//! implies := or ('=>' implies)?
//! or      := and ('||' and)*
//! and     := not ('&&' not)*
//! not     := '!' not | cmp
//! cmp     := add (('=='|'!='|'<'|'<='|'>'|'>='|'in') add)?
//! add     := mul (('+'|'-') mul)*
//! mul     := unary (('*'|'/'|'%') unary)*
//! unary   := '-' unary | postfix
//! postfix := primary ('[' expr ']' | '.' IDENT)*
//! primary := INT | STRING | ('len'|'old') '(' expr ')' | 'true' | 'false' | 'nil' | IDENT | '(' expr ')'
//!          | ('forall'|'exists') IDENT 'in' add ('..' add)? ':' expr
//! ```
//!
//! `/` and `%` require a non-zero integer literal divisor and truncate toward
//! zero. Comparisons do not chain. `old`, parameters and results only exist in
//! the expressions of an action (ADR 0014).

use std::collections::BTreeMap;

use potoca_ir::{Module, Param, Type, Value};

#[derive(Debug, Clone, PartialEq)]
pub struct Expr {
    pub kind: ExprKind,
    pub ty: Ty,
    /// Byte range in the source text.
    pub span: (usize, usize),
}

#[derive(Debug, Clone, PartialEq)]
pub enum ExprKind {
    Int(i128),
    Bool(bool),
    Str(String),
    Nil,
    /// A state field.
    Field(String),
    /// A named constant of the target package, already resolved to its value.
    Constant(String, Value),
    /// A quantifier-bound variable.
    Var(String),
    /// A parameter of the action.
    Param(String),
    /// A result of the action: its name in contracts, and its position.
    Result(String, usize),
    /// The value of a scalar expression when the call started.
    Old(Box<Expr>),
    Index(Box<Expr>, Box<Expr>),
    /// A field of a struct value.
    Member(Box<Expr>, String),
    /// Length of a slice, or number of entries of a map.
    Len(Box<Expr>),
    /// `key in map`.
    In(Box<Expr>, Box<Expr>),
    /// `x == nil` for a slice or map.
    IsNil(Box<Expr>),
    Unary(UnaryOp, Box<Expr>),
    Binary(BinaryOp, Box<Expr>, Box<Expr>),
    Quant {
        forall: bool,
        var: String,
        lo: Box<Expr>,
        hi: Box<Expr>,
        body: Box<Expr>,
    },
    /// Quantifier over the keys of a map.
    QuantKeys {
        forall: bool,
        var: String,
        map: Box<Expr>,
        body: Box<Expr>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    Neg,
    Not,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
    Implies,
}

impl BinaryOp {
    pub fn symbol(self) -> &'static str {
        match self {
            BinaryOp::Add => "+",
            BinaryOp::Sub => "-",
            BinaryOp::Mul => "*",
            BinaryOp::Div => "/",
            BinaryOp::Rem => "%",
            BinaryOp::Eq => "==",
            BinaryOp::Ne => "!=",
            BinaryOp::Lt => "<",
            BinaryOp::Le => "<=",
            BinaryOp::Gt => ">",
            BinaryOp::Ge => ">=",
            BinaryOp::And => "&&",
            BinaryOp::Or => "||",
            BinaryOp::Implies => "=>",
        }
    }
}

/// Types of the expression language.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ty {
    Int,
    Bool,
    Error,
    Array(Box<Ty>, u32),
    Str,
    Time,
    Duration,
    Struct(String, Vec<(String, Ty)>),
    Slice(Box<Ty>),
    /// Key, element, and what a missing key gives.
    Map(Box<Ty>, Box<Ty>, Value),
    /// Never the type of a state field.
    Internal,
}

impl Ty {
    pub fn from_ir(t: &Type) -> Ty {
        match t {
            Type::Int { .. } => Ty::Int,
            Type::Bool => Ty::Bool,
            Type::Error => Ty::Error,
            Type::Time => Ty::Time,
            Type::Duration => Ty::Duration,
            Type::Array { len, elem } => Ty::Array(Box::new(Ty::from_ir(elem)), *len),
            Type::String { .. } => Ty::Str,
            Type::Slice { elem } => Ty::Slice(Box::new(Ty::from_ir(elem))),
            Type::Map { key, elem } => Ty::Map(
                Box::new(Ty::from_ir(key)),
                Box::new(Ty::from_ir(elem)),
                Value::zero(elem),
            ),
            Type::Keys { .. } => Ty::Internal,
            Type::Struct { name, fields } => Ty::Struct(
                name.clone(),
                fields
                    .iter()
                    .map(|f| (f.name.clone(), Ty::from_ir(&f.ty)))
                    .collect(),
            ),
        }
    }

    fn name(&self) -> String {
        match self {
            Ty::Int => "int".into(),
            Ty::Bool => "bool".into(),
            Ty::Error => "error".into(),
            Ty::Array(e, n) => format!("[{n}]{}", e.name()),
            Ty::Str => "string".into(),
            Ty::Time => "time.Time".into(),
            Ty::Duration => "time.Duration".into(),
            Ty::Slice(e) => format!("[]{}", e.name()),
            Ty::Map(k, e, _) => format!("map[{}]{}", k.name(), e.name()),
            Ty::Internal => "internal".into(),
            Ty::Struct(n, _) if n.is_empty() => "struct".into(),
            Ty::Struct(n, _) => n.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("{message}")]
pub struct ExprError {
    pub message: String,
    pub span: (usize, usize),
}

fn err<T>(message: impl Into<String>, span: (usize, usize)) -> Result<T, ExprError> {
    Err(ExprError {
        message: message.into(),
        span,
    })
}

// ---------------------------------------------------------------- lexer

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Int(i128),
    Str(String),
    Ident(String),
    Sym(&'static str),
    Eof,
}

const SYMBOLS: &[&str] = &[
    "=>", "==", "!=", "<=", ">=", "&&", "||", "..", "<", ">", "+", "-", "*", "/", "%", "!", "(",
    ")", "[", "]", ":", ".",
];

fn lex(src: &str) -> Result<Vec<(Tok, (usize, usize))>, ExprError> {
    let bytes = src.as_bytes();
    let mut i = 0;
    let mut out = Vec::new();
    while i < bytes.len() {
        let c = bytes[i];
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if c.is_ascii_digit() {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                i += 1;
            }
            let text: String = src[start..i].chars().filter(|c| *c != '_').collect();
            let v = text.parse::<i128>().map_err(|_| ExprError {
                message: format!("integer literal {text} is too large"),
                span: (start, i),
            })?;
            out.push((Tok::Int(v), (start, i)));
            continue;
        }
        if c.is_ascii_alphabetic() || c == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            out.push((Tok::Ident(src[start..i].to_string()), (start, i)));
            continue;
        }
        if c == b'"' {
            let start = i;
            i += 1;
            let mut text = String::new();
            loop {
                let Some(ch) = src[i..].chars().next() else {
                    return err("unterminated string", (start, i));
                };
                i += ch.len_utf8();
                match ch {
                    '"' => break,
                    '\\' => {
                        let esc = src[i..].chars().next();
                        let Some(esc @ ('"' | '\\')) = esc else {
                            return err(
                                "only \\\" and \\\\ can be escaped in a string",
                                (i - 1, i),
                            );
                        };
                        i += 1;
                        text.push(esc);
                    }
                    ch => text.push(ch),
                }
            }
            out.push((Tok::Str(text), (start, i)));
            continue;
        }
        if let Some(sym) = SYMBOLS.iter().find(|s| src[i..].starts_with(**s)) {
            out.push((Tok::Sym(sym), (i, i + sym.len())));
            i += sym.len();
            continue;
        }
        let ch = src[i..].chars().next().unwrap_or('?');
        return err(
            format!("unexpected character {ch:?}"),
            (i, i + ch.len_utf8()),
        );
    }
    out.push((Tok::Eof, (src.len(), src.len())));
    Ok(out)
}

/// Whether two expressions differ at most in white space.
pub fn same_text(a: &str, b: &str) -> bool {
    let tokens = |s| lex(s).map(|t| t.into_iter().map(|(t, _)| t).collect::<Vec<_>>());
    match (tokens(a), tokens(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
}

// ---------------------------------------------------------------- parser

/// Untyped syntax tree produced by the parser.
#[derive(Debug, Clone, PartialEq)]
enum Syn {
    Int(i128),
    Bool(bool),
    Str(String),
    Nil,
    Ident(String),
    Index(Box<Node>, Box<Node>),
    Member(Box<Node>, String),
    Len(Box<Node>),
    Old(Box<Node>),
    In(Box<Node>, Box<Node>),
    Unary(UnaryOp, Box<Node>),
    Binary(BinaryOp, Box<Node>, Box<Node>),
    Quant {
        forall: bool,
        var: String,
        lo: Box<Node>,
        /// Absent when `lo` is a map to take the keys of.
        hi: Option<Box<Node>>,
        body: Box<Node>,
    },
}

#[derive(Debug, Clone, PartialEq)]
struct Node {
    syn: Syn,
    span: (usize, usize),
}

struct Parser {
    toks: Vec<(Tok, (usize, usize))>,
    pos: usize,
    depth: usize,
}

const MAX_DEPTH: usize = 64;

impl Parser {
    fn peek(&self) -> &Tok {
        &self.toks[self.pos].0
    }

    fn span(&self) -> (usize, usize) {
        self.toks[self.pos].1
    }

    fn bump(&mut self) -> (Tok, (usize, usize)) {
        let t = self.toks[self.pos].clone();
        if self.pos + 1 < self.toks.len() {
            self.pos += 1;
        }
        t
    }

    fn eat(&mut self, sym: &str) -> bool {
        if matches!(self.peek(), Tok::Sym(s) if *s == sym) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, sym: &str) -> Result<(), ExprError> {
        if self.eat(sym) {
            Ok(())
        } else {
            err(format!("expected `{sym}`"), self.span())
        }
    }

    fn enter(&mut self) -> Result<(), ExprError> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return err("expression is nested too deeply", self.span());
        }
        Ok(())
    }

    fn join(a: (usize, usize), b: (usize, usize)) -> (usize, usize) {
        (a.0.min(b.0), a.1.max(b.1))
    }

    fn bin(op: BinaryOp, l: Node, r: Node) -> Node {
        let span = Self::join(l.span, r.span);
        Node {
            syn: Syn::Binary(op, Box::new(l), Box::new(r)),
            span,
        }
    }

    fn implies(&mut self) -> Result<Node, ExprError> {
        self.enter()?;
        let l = self.or()?;
        let out = if self.eat("=>") {
            let r = self.implies()?;
            Self::bin(BinaryOp::Implies, l, r)
        } else {
            l
        };
        self.depth -= 1;
        Ok(out)
    }

    fn or(&mut self) -> Result<Node, ExprError> {
        let mut l = self.and()?;
        while self.eat("||") {
            let r = self.and()?;
            l = Self::bin(BinaryOp::Or, l, r);
        }
        Ok(l)
    }

    fn and(&mut self) -> Result<Node, ExprError> {
        let mut l = self.not()?;
        while self.eat("&&") {
            let r = self.not()?;
            l = Self::bin(BinaryOp::And, l, r);
        }
        Ok(l)
    }

    fn not(&mut self) -> Result<Node, ExprError> {
        let start = self.span();
        if self.eat("!") {
            self.enter()?;
            let e = self.not()?;
            self.depth -= 1;
            let span = Self::join(start, e.span);
            return Ok(Node {
                syn: Syn::Unary(UnaryOp::Not, Box::new(e)),
                span,
            });
        }
        self.cmp()
    }

    fn cmp(&mut self) -> Result<Node, ExprError> {
        let l = self.add()?;
        let op = match self.peek() {
            Tok::Sym("==") => BinaryOp::Eq,
            Tok::Sym("!=") => BinaryOp::Ne,
            Tok::Sym("<") => BinaryOp::Lt,
            Tok::Sym("<=") => BinaryOp::Le,
            Tok::Sym(">") => BinaryOp::Gt,
            Tok::Sym(">=") => BinaryOp::Ge,
            Tok::Ident(k) if k == "in" => {
                self.bump();
                let r = self.add()?;
                let span = Self::join(l.span, r.span);
                return Ok(Node {
                    syn: Syn::In(Box::new(l), Box::new(r)),
                    span,
                });
            }
            _ => return Ok(l),
        };
        self.bump();
        let r = self.add()?;
        if matches!(self.peek(), Tok::Sym("==" | "!=" | "<" | "<=" | ">" | ">=")) {
            return err(
                "comparisons do not chain; use `a <= b && b <= c`",
                self.span(),
            );
        }
        Ok(Self::bin(op, l, r))
    }

    fn add(&mut self) -> Result<Node, ExprError> {
        let mut l = self.mul()?;
        loop {
            let op = match self.peek() {
                Tok::Sym("+") => BinaryOp::Add,
                Tok::Sym("-") => BinaryOp::Sub,
                _ => return Ok(l),
            };
            self.bump();
            let r = self.mul()?;
            l = Self::bin(op, l, r);
        }
    }

    fn mul(&mut self) -> Result<Node, ExprError> {
        let mut l = self.unary()?;
        loop {
            let op = match self.peek() {
                Tok::Sym("*") => BinaryOp::Mul,
                Tok::Sym("/") => BinaryOp::Div,
                Tok::Sym("%") => BinaryOp::Rem,
                _ => return Ok(l),
            };
            self.bump();
            let r = self.unary()?;
            l = Self::bin(op, l, r);
        }
    }

    fn unary(&mut self) -> Result<Node, ExprError> {
        let start = self.span();
        if self.eat("-") {
            self.enter()?;
            let e = self.unary()?;
            self.depth -= 1;
            let span = Self::join(start, e.span);
            return Ok(Node {
                syn: Syn::Unary(UnaryOp::Neg, Box::new(e)),
                span,
            });
        }
        self.postfix()
    }

    fn postfix(&mut self) -> Result<Node, ExprError> {
        let mut e = self.primary()?;
        loop {
            if self.eat(".") {
                let (tok, end) = self.bump();
                let Tok::Ident(name) = tok else {
                    return err("expected a field name after `.`", end);
                };
                let span = Self::join(e.span, end);
                e = Node {
                    syn: Syn::Member(Box::new(e), name),
                    span,
                };
                continue;
            }
            if !self.eat("[") {
                return Ok(e);
            }
            let idx = self.implies()?;
            let end = self.span();
            self.expect("]")?;
            let span = Self::join(e.span, end);
            e = Node {
                syn: Syn::Index(Box::new(e), Box::new(idx)),
                span,
            };
        }
    }

    fn primary(&mut self) -> Result<Node, ExprError> {
        let (tok, span) = self.bump();
        match tok {
            Tok::Int(v) => Ok(Node {
                syn: Syn::Int(v),
                span,
            }),
            Tok::Str(s) => Ok(Node {
                syn: Syn::Str(s),
                span,
            }),
            Tok::Ident(name) if (name == "len" || name == "old") && self.eat("(") => {
                let e = Box::new(self.implies()?);
                let end = self.span();
                self.expect(")")?;
                Ok(Node {
                    syn: if name == "len" {
                        Syn::Len(e)
                    } else {
                        Syn::Old(e)
                    },
                    span: Self::join(span, end),
                })
            }
            Tok::Ident(name) => match name.as_str() {
                "true" => Ok(Node {
                    syn: Syn::Bool(true),
                    span,
                }),
                "false" => Ok(Node {
                    syn: Syn::Bool(false),
                    span,
                }),
                "nil" => Ok(Node {
                    syn: Syn::Nil,
                    span,
                }),
                "forall" | "exists" => {
                    let forall = name == "forall";
                    let (var, vspan) = match self.bump() {
                        (Tok::Ident(v), s) => (v, s),
                        (_, s) => return err("expected a variable name after the quantifier", s),
                    };
                    if is_keyword(&var) {
                        return err(format!("`{var}` is a keyword"), vspan);
                    }
                    match self.bump() {
                        (Tok::Ident(k), _) if k == "in" => {}
                        (_, s) => return err("expected `in`", s),
                    }
                    let lo = self.add()?;
                    let hi = if self.eat("..") {
                        Some(Box::new(self.add()?))
                    } else {
                        None
                    };
                    self.expect(":")?;
                    self.enter()?;
                    let body = self.implies()?;
                    self.depth -= 1;
                    let full = Self::join(span, body.span);
                    Ok(Node {
                        syn: Syn::Quant {
                            forall,
                            var,
                            lo: Box::new(lo),
                            hi,
                            body: Box::new(body),
                        },
                        span: full,
                    })
                }
                "in" => err("unexpected keyword `in`", span),
                _ => Ok(Node {
                    syn: Syn::Ident(name),
                    span,
                }),
            },
            Tok::Sym("(") => {
                self.enter()?;
                let e = self.implies()?;
                self.depth -= 1;
                self.expect(")")?;
                Ok(e)
            }
            Tok::Eof => err("unexpected end of expression", span),
            Tok::Sym(s) => err(format!("unexpected `{s}`"), span),
        }
    }
}

fn is_keyword(s: &str) -> bool {
    matches!(s, "true" | "false" | "nil" | "forall" | "exists" | "in")
}

fn parse(src: &str) -> Result<Node, ExprError> {
    if src.len() > 4096 {
        return err("expression is longer than 4096 bytes", (0, src.len()));
    }
    let toks = lex(src)?;
    let mut p = Parser {
        toks,
        pos: 0,
        depth: 0,
    };
    let e = p.implies()?;
    if !matches!(p.peek(), Tok::Eof) {
        return err("unexpected trailing input", p.span());
    }
    Ok(e)
}

// ---------------------------------------------------------------- typing

/// Parse and type-check `src` against the fields and constants of `module`.
pub fn compile(src: &str, module: &Module) -> Result<Expr, ExprError> {
    compile_in(src, &Names::state(module))
}

/// Like [`compile`], for an expression about a call (ADR 0014).
pub fn compile_in(src: &str, names: &Names) -> Result<Expr, ExprError> {
    check(&parse(src)?, names, &mut Vec::new())
}

/// What the names in an expression can refer to.
#[derive(Clone, Copy)]
pub struct Names<'a> {
    module: &'a Module,
    /// Parameters of the action, in `requires` and `ensures`.
    params: Option<&'a [Param]>,
    /// Results of the action, in `ensures`.
    results: Option<&'a [Type]>,
}

impl<'a> Names<'a> {
    pub fn state(module: &'a Module) -> Self {
        Names {
            module,
            params: None,
            results: None,
        }
    }

    pub fn requires(module: &'a Module, params: &'a [Param]) -> Self {
        Names {
            params: Some(params),
            ..Names::state(module)
        }
    }

    pub fn ensures(module: &'a Module, params: &'a [Param], results: &'a [Type]) -> Self {
        Names {
            results: Some(results),
            ..Names::requires(module, params)
        }
    }

    /// Names of the call: they hide fields, like in the source language.
    fn of_call(&self, name: &str) -> Option<(ExprKind, Ty)> {
        if let Some(p) = self
            .params
            .unwrap_or_default()
            .iter()
            .find(|p| p.name == name)
        {
            return Some((ExprKind::Param(name.into()), Ty::from_ir(&p.ty)));
        }
        self.result(name)
    }

    fn result(&self, name: &str) -> Option<(ExprKind, Ty)> {
        let results = self.results.unwrap_or_default();
        let i = match (name.strip_prefix("result")?, results.len()) {
            ("", 1) => 0,
            (n, len) if len > 1 => (0..len).find(|i| i.to_string() == n)?,
            _ => return None,
        };
        Some((ExprKind::Result(name.into(), i), Ty::from_ir(&results[i])))
    }

    /// Why a name of the call could be read in two ways.
    fn ambiguous(&self, name: &str) -> Option<String> {
        let mut params = self.params.unwrap_or_default().iter();
        let param = params.any(|p| p.name == name);
        (param && self.result(name).is_some()).then(|| {
            format!("`{name}` is both a parameter and what the call returns; rename the parameter")
        })
    }

    fn known(&self) -> String {
        let fields = self.state.fields.iter();
        let fields: Vec<&str> = fields
            .filter(|f| matches!(f.kind, potoca_ir::FieldKind::Data { .. }))
            .map(|f| f.name.as_str())
            .collect();
        let mut out = format!("fields: {}", fields.join(", "));
        if let Some(params) = self.params.filter(|p| !p.is_empty()) {
            let params: Vec<&str> = params.iter().map(|p| p.name.as_str()).collect();
            out.push_str(&format!("; parameters: {}", params.join(", ")));
        }
        match self.results.map(<[Type]>::len) {
            None | Some(0) => {}
            Some(1) => out.push_str("; result"),
            Some(n) => out.push_str(&format!("; result0 to result{}", n - 1)),
        }
        out
    }
}

impl std::ops::Deref for Names<'_> {
    type Target = Module;
    fn deref(&self) -> &Module {
        self.module
    }
}

fn check(n: &Node, m: &Names, scope: &mut Vec<(String, Ty)>) -> Result<Expr, ExprError> {
    let mk = |kind, ty| Expr {
        kind,
        ty,
        span: n.span,
    };
    match &n.syn {
        Syn::Int(v) => Ok(mk(ExprKind::Int(*v), Ty::Int)),
        Syn::Bool(b) => Ok(mk(ExprKind::Bool(*b), Ty::Bool)),
        Syn::Str(s) => Ok(mk(ExprKind::Str(s.clone()), Ty::Str)),
        Syn::Nil => Ok(mk(ExprKind::Nil, Ty::Error)),
        Syn::Member(base, _)
            if base.syn == Syn::Ident("self".into())
                && m.of_call("self").is_some()
                && !scope.iter().any(|(v, _)| v == "self") =>
        {
            err(
                "`self` is both a parameter and the value the method is called on; rename the parameter",
                n.span,
            )
        }
        Syn::Member(base, name)
            if m.params.is_some()
                && base.syn == Syn::Ident("self".into())
                && m.of_call("self").is_none()
                && !scope.iter().any(|(v, _)| v == "self") =>
        {
            let field = Node {
                syn: Syn::Ident(name.clone()),
                span: n.span,
            };
            let e = check(&field, &Names::state(m.module), &mut Vec::new())?;
            match e.kind {
                ExprKind::Field(_) => Ok(e),
                _ => err(
                    format!("`{name}` is not a field of {}", m.state.name),
                    n.span,
                ),
            }
        }
        Syn::Old(x) => {
            let Some(params) = m.params.filter(|_| m.results.is_some()) else {
                return err("`old` can only be used in `ensures`", n.span);
            };
            let before = Names::requires(m.module, params);
            let e = check(x, &before, &mut Vec::new()).map_err(|mut e| {
                if scope
                    .iter()
                    .any(|(v, _)| e.message.contains(&format!("`{v}`")))
                {
                    e.message =
                        "variables of a quantifier outside `old` cannot be used in it".into();
                }
                e
            })?;
            if !matches!(
                e.ty,
                Ty::Int | Ty::Bool | Ty::Str | Ty::Error | Ty::Time | Ty::Duration
            ) {
                return err(
                    format!(
                        "`old` needs an integer, boolean, string, error, instant or duration, found {}; take `old` of its parts",
                        e.ty.name()
                    ),
                    x.span,
                );
            }
            let mut used = Vec::new();
            fields(&e, &mut used);
            if used.is_empty() {
                return err(
                    "`old` needs a field: nothing else changes during a call",
                    x.span,
                );
            }
            let ty = e.ty.clone();
            Ok(mk(ExprKind::Old(Box::new(e)), ty))
        }
        Syn::Member(base, name) => {
            let b = check(base, m, scope)?;
            let Ty::Struct(_, fields) = &b.ty else {
                return err(
                    format!("a value of type {} has no fields", b.ty.name()),
                    base.span,
                );
            };
            let Some((_, ty)) = fields.iter().find(|(n, _)| n == name) else {
                let known: Vec<&str> = fields.iter().map(|(n, _)| n.as_str()).collect();
                return err(
                    format!(
                        "{} has no modelled field `{name}` (fields: {})",
                        b.ty.name(),
                        known.join(", ")
                    ),
                    n.span,
                );
            };
            let ty = ty.clone();
            Ok(mk(ExprKind::Member(Box::new(b), name.clone()), ty))
        }
        Syn::Len(x) => {
            let e = check(x, m, scope)?;
            match e.ty {
                Ty::Slice(_) | Ty::Map(..) => Ok(mk(ExprKind::Len(Box::new(e)), Ty::Int)),
                Ty::Array(_, n) => Ok(mk(ExprKind::Int(i128::from(n)), Ty::Int)),
                _ => err(
                    format!("a value of type {} has no length", e.ty.name()),
                    x.span,
                ),
            }
        }
        Syn::In(key, map) => {
            let k = check(key, m, scope)?;
            let map_expr = check(map, m, scope)?;
            let Ty::Map(key_ty, ..) = &map_expr.ty else {
                return err(
                    format!("`in` needs a map, found {}", map_expr.ty.name()),
                    map.span,
                );
            };
            expect_ty(&k, key_ty)?;
            Ok(mk(ExprKind::In(Box::new(k), Box::new(map_expr)), Ty::Bool))
        }
        Syn::Ident(name) => {
            if let Some((_, ty)) = scope.iter().find(|(v, _)| v == name) {
                return Ok(mk(ExprKind::Var(name.clone()), ty.clone()));
            }
            if let Some(why) = m.ambiguous(name) {
                return err(why, n.span);
            }
            if let Some((kind, ty)) = m.of_call(name) {
                return Ok(mk(kind, ty));
            }
            let field = m.field(name);
            let constant = m.constant(name);
            match (field, constant) {
                (Some(_), Some(_)) => err(
                    format!(
                        "`{name}` is both a field and a constant of the package; rename one of them"
                    ),
                    n.span,
                ),
                (Some(_), None) if m.errors.iter().any(|e| &e.id == name) => err(
                    format!(
                        "`{name}` is both a field and an error of the package; rename one of them"
                    ),
                    n.span,
                ),
                (Some(f), None) => match &f.kind {
                    potoca_ir::FieldKind::Data { ty } => {
                        Ok(mk(ExprKind::Field(name.clone()), Ty::from_ir(ty)))
                    }
                    potoca_ir::FieldKind::WaitGroup => err(
                        format!("`{name}` is a wait group; contracts cannot read its counter"),
                        n.span,
                    ),
                    potoca_ir::FieldKind::Mutex | potoca_ir::FieldKind::RwMutex => err(
                        format!("`{name}` is a mutex; contracts cannot read locks"),
                        n.span,
                    ),
                },
                (None, Some(c)) => Ok(mk(
                    ExprKind::Constant(name.clone(), c.value.clone()),
                    Ty::from_ir(&c.ty),
                )),
                (None, None) if m.errors.iter().any(|e| &e.id == name) => Ok(mk(
                    ExprKind::Constant(name.clone(), Value::Error(Some(name.clone()))),
                    Ty::Error,
                )),
                (None, None) => err(
                    format!(
                        "unknown name `{name}`: not a field of {} nor a constant of its package ({})",
                        m.state.name,
                        m.known()
                    ),
                    n.span,
                ),
            }
        }
        Syn::Index(base, idx) => {
            let b = check(base, m, scope)?;
            let i = check(idx, m, scope)?;
            if let Ty::Map(key, elem, _) = b.ty.clone() {
                expect_ty(&i, &key)?;
                return Ok(mk(ExprKind::Index(Box::new(b), Box::new(i)), *elem));
            }
            let (Ty::Array(elem, _) | Ty::Slice(elem)) = b.ty.clone() else {
                return err(
                    format!("cannot index a value of type {}", b.ty.name()),
                    base.span,
                );
            };
            expect_ty(&i, &Ty::Int)?;
            Ok(mk(ExprKind::Index(Box::new(b), Box::new(i)), *elem))
        }
        Syn::Unary(op, e) => {
            let x = check(e, m, scope)?;
            // Fold `-literal` so a negative divisor counts as a literal.
            if let (UnaryOp::Neg, ExprKind::Int(v)) = (op, &x.kind)
                && let Some(n) = v.checked_neg()
            {
                return Ok(mk(ExprKind::Int(n), Ty::Int));
            }
            let ty = match op {
                UnaryOp::Neg => Ty::Int,
                UnaryOp::Not => Ty::Bool,
            };
            expect_ty(&x, &ty)?;
            Ok(mk(ExprKind::Unary(*op, Box::new(x)), ty))
        }
        Syn::Binary(op, l, r) => {
            let a = check(l, m, scope)?;
            let a_ty = a.ty.clone();
            let b = check(r, m, scope)?;
            let (a, b) = (moment(a, &b.ty)?, moment(b, &a_ty)?);
            use BinaryOp::*;
            let ty = match op {
                Add | Sub | Mul | Div | Rem => {
                    expect_ty(&a, &Ty::Int)?;
                    expect_ty(&b, &Ty::Int)?;
                    if matches!(op, Div | Rem) && !matches!(b.kind, ExprKind::Int(v) if v != 0) {
                        return err("the divisor must be a non-zero integer literal", b.span);
                    }
                    Ty::Int
                }
                Lt | Le | Gt | Ge => {
                    if !matches!(a.ty, Ty::Time | Ty::Duration) {
                        expect_ty(&a, &Ty::Int)?;
                    }
                    expect_ty(&b, &a.ty)?;
                    Ty::Bool
                }
                Eq | Ne => {
                    if matches!(a.ty, Ty::Slice(_) | Ty::Map(..)) {
                        if !matches!(b.kind, ExprKind::Nil) {
                            return err(
                                "slices and maps can only be compared with nil; compare elements with forall",
                                a.span,
                            );
                        }
                        let is_nil = mk(ExprKind::IsNil(Box::new(a)), Ty::Bool);
                        return Ok(if *op == Eq {
                            is_nil
                        } else {
                            mk(ExprKind::Unary(UnaryOp::Not, Box::new(is_nil)), Ty::Bool)
                        });
                    }
                    if matches!(a.ty, Ty::Array(..)) {
                        return err(
                            "arrays cannot be compared; compare elements with forall",
                            a.span,
                        );
                    }
                    if matches!(a.ty, Ty::Struct(..)) {
                        return err("structs cannot be compared; compare their fields", a.span);
                    }
                    expect_ty(&b, &a.ty)?;
                    let known = |e: &Expr| matches!(e.kind, ExprKind::Nil | ExprKind::Constant(..));
                    if a.ty == Ty::Error && !known(&a) && !known(&b) {
                        return err(
                            "an error can only be compared with nil or a package-level error: two errors made by the same statement are different in Go but equal in the model",
                            n.span,
                        );
                    }
                    Ty::Bool
                }
                And | Or | Implies => {
                    expect_ty(&a, &Ty::Bool)?;
                    expect_ty(&b, &Ty::Bool)?;
                    Ty::Bool
                }
            };
            Ok(mk(ExprKind::Binary(*op, Box::new(a), Box::new(b)), ty))
        }
        Syn::Quant {
            forall,
            var,
            lo,
            hi,
            body,
        } => {
            if m.field(var).is_some()
                || m.of_call(var).is_some()
                || m.constant(var).is_some()
                || scope.iter().any(|(v, _)| v == var)
            {
                return err(
                    format!("quantifier variable `{var}` shadows an existing name"),
                    n.span,
                );
            }
            let lo = check(lo, m, scope)?;
            let Some(hi) = hi else {
                let Ty::Map(key, ..) = &lo.ty else {
                    return err(
                        format!(
                            "a quantifier ranges over `lo..hi` or the keys of a map, found {}",
                            lo.ty.name()
                        ),
                        lo.span,
                    );
                };
                scope.push((var.clone(), (**key).clone()));
                let body = check(body, m, scope);
                scope.pop();
                let body = body?;
                expect_ty(&body, &Ty::Bool)?;
                return Ok(mk(
                    ExprKind::QuantKeys {
                        forall: *forall,
                        var: var.clone(),
                        map: Box::new(lo),
                        body: Box::new(body),
                    },
                    Ty::Bool,
                ));
            };
            let hi = check(hi, m, scope)?;
            expect_ty(&lo, &Ty::Int)?;
            expect_ty(&hi, &Ty::Int)?;
            scope.push((var.clone(), Ty::Int));
            let body = check(body, m, scope);
            scope.pop();
            let body = body?;
            expect_ty(&body, &Ty::Bool)?;
            Ok(mk(
                ExprKind::Quant {
                    forall: *forall,
                    var: var.clone(),
                    lo: Box::new(lo),
                    hi: Box::new(hi),
                    body: Box::new(body),
                },
                Ty::Bool,
            ))
        }
    }
}

/// Text compared with an instant or a duration is one: `ttl <= "5m"`.
fn moment(e: Expr, other: &Ty) -> Result<Expr, ExprError> {
    let ExprKind::Str(s) = &e.kind else {
        return Ok(e);
    };
    let (value, example) = match other {
        Ty::Time => (
            potoca_ir::time::parse_time(s).map(Value::Time),
            "an instant: write \"start\", \"start+5m\" or \"zero\"",
        ),
        Ty::Duration => (
            potoca_ir::time::parse_duration(s).map(Value::Duration),
            "a duration such as \"30s\" or \"5m\"",
        ),
        _ => return Ok(e),
    };
    match value {
        Some(v) => Ok(Expr {
            kind: ExprKind::Constant(render(&e), v),
            ty: other.clone(),
            span: e.span,
        }),
        None => err(format!("`{s}` is not {example}"), e.span),
    }
}

fn expect_ty(e: &Expr, ty: &Ty) -> Result<(), ExprError> {
    if &e.ty == ty {
        Ok(())
    } else {
        err(
            format!("expected {}, found {}", ty.name(), e.ty.name()),
            e.span,
        )
    }
}

// ---------------------------------------------------------------- evaluation

/// Values of the expression language.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Val {
    Int(i128),
    Bool(bool),
    Time(i128),
    Duration(i128),
    Error(Option<String>),
    Array(Vec<Val>),
    Str(String),
    Struct(BTreeMap<String, Val>),
    List(Option<Vec<Val>>),
    Map(Option<Vec<(Val, Val)>>),
}

impl Val {
    pub fn from_ir(v: &Value) -> Val {
        match v {
            Value::Int(i) => Val::Int(*i),
            Value::Bool(b) => Val::Bool(*b),
            Value::Time(t) => Val::Time(*t),
            Value::Duration(d) => Val::Duration(*d),
            Value::Error(e) => Val::Error(e.clone()),
            Value::Array(items) => Val::Array(items.iter().map(Val::from_ir).collect()),
            Value::String(s) => Val::Str(s.clone()),
            Value::List(items) => {
                Val::List(items.as_ref().map(|v| v.iter().map(Val::from_ir).collect()))
            }
            Value::Dict(items) => Val::Map(items.as_ref().map(|v| {
                v.iter()
                    .map(|(k, v)| (Val::from_ir(k), Val::from_ir(v)))
                    .collect()
            })),
            Value::Slice(_) | Value::Map(_) | Value::Keys(_) => {
                unreachable!("contracts see the contents of slices and maps")
            }
            Value::Struct(fields) => Val::Struct(
                fields
                    .iter()
                    .map(|(k, v)| (k.clone(), Val::from_ir(v)))
                    .collect(),
            ),
        }
    }
}

impl std::fmt::Display for Val {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Val::Int(i) => write!(f, "{i}"),
            Val::Bool(b) => write!(f, "{b}"),
            Val::Time(t) => write!(f, "{}", potoca_ir::time::show_time(*t)),
            Val::Duration(d) => write!(f, "{}", potoca_ir::time::show_duration(*d)),
            Val::Error(None) => write!(f, "nil"),
            Val::Error(Some(e)) => write!(f, "error({e})"),
            Val::Array(items) => {
                let parts: Vec<String> = items.iter().map(|v| v.to_string()).collect();
                write!(f, "[{}]", parts.join(", "))
            }
            Val::Str(s) => write!(f, "{}", potoca_ir::text::quote(s)),
            Val::List(None) | Val::Map(None) => write!(f, "nil"),
            Val::Map(Some(items)) => {
                let parts: Vec<String> = items.iter().map(|(k, v)| format!("{k}: {v}")).collect();
                write!(f, "{{{}}}", parts.join(", "))
            }
            Val::List(Some(items)) => {
                let parts: Vec<String> = items.iter().map(ToString::to_string).collect();
                write!(f, "[{}]", parts.join(", "))
            }
            Val::Struct(fields) => {
                let parts: Vec<String> = fields.iter().map(|(k, v)| format!("{k}: {v}")).collect();
                write!(f, "{{{}}}", parts.join(", "))
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum EvalError {
    /// The expression has no value in this state: an index is out of range.
    #[error("{0}")]
    NoValue(String),
    /// It could not be evaluated, which says nothing about the state.
    #[error("{0}")]
    Limit(String),
}

fn overflow() -> EvalError {
    EvalError::Limit("integer overflow in contract expression".into())
}

/// Upper bound on quantifier iterations, to keep evaluation total and cheap.
const MAX_QUANT_RANGE: i128 = 100_000;

/// Evaluate a typed expression over a state.
pub fn eval(e: &Expr, state: &BTreeMap<String, Value>) -> Result<Val, EvalError> {
    let mut env = BTreeMap::new();
    eval_in(e, state, &mut env)
}

/// Where [`eval`] finds the value of a name of the call. Field names are
/// identifiers, so nothing collides.
fn slot(e: &Expr) -> Option<String> {
    match &e.kind {
        ExprKind::Param(p) => Some(format!("param {p}")),
        ExprKind::Result(_, i) => Some(format!("result {i}")),
        ExprKind::Old(_) => Some(format!("old {}", e.span.0)),
        _ => None,
    }
}

/// One finished call.
pub struct CallFacts<'a> {
    pub args: Vec<(String, Value)>,
    pub before: &'a BTreeMap<String, Value>,
    pub after: &'a BTreeMap<String, Value>,
    pub results: Vec<Value>,
}

/// The state to evaluate a `requires` expression in.
pub fn before_call(
    state: &BTreeMap<String, Value>,
    args: impl IntoIterator<Item = (String, Value)>,
) -> BTreeMap<String, Value> {
    let mut st = state.clone();
    st.extend(args.into_iter().map(|(p, v)| (format!("param {p}"), v)));
    st
}

/// The state to evaluate the `ensures` expression `e` in. An `old` that is
/// undefined has no value there, which is an error only if it is used.
pub fn after_call(e: &Expr, call: &CallFacts) -> BTreeMap<String, Value> {
    let before = before_call(call.before, call.args.iter().cloned());
    let mut st = before_call(call.after, call.args.iter().cloned());
    for (i, v) in call.results.iter().enumerate() {
        st.insert(format!("result {i}"), v.clone());
    }
    for o in olds(e) {
        let ExprKind::Old(x) = &o.kind else { continue };
        let v = match eval(x, &before) {
            Ok(Val::Int(i)) => Value::Int(i),
            Ok(Val::Bool(b)) => Value::Bool(b),
            Ok(Val::Time(t)) => Value::Time(t),
            Ok(Val::Duration(d)) => Value::Duration(d),
            Ok(Val::Str(s)) => Value::String(s),
            Ok(Val::Error(e)) => Value::Error(e),
            _ => continue,
        };
        st.extend(slot(o).map(|k| (k, v)));
    }
    st
}

pub fn children_mut(e: &mut Expr) -> Vec<&mut Expr> {
    match &mut e.kind {
        ExprKind::Int(_)
        | ExprKind::Bool(_)
        | ExprKind::Str(_)
        | ExprKind::Nil
        | ExprKind::Field(_)
        | ExprKind::Constant(..)
        | ExprKind::Var(_)
        | ExprKind::Param(_)
        | ExprKind::Result(..) => vec![],
        ExprKind::Old(x)
        | ExprKind::Member(x, _)
        | ExprKind::Len(x)
        | ExprKind::IsNil(x)
        | ExprKind::Unary(_, x) => vec![x],
        ExprKind::Index(a, b) | ExprKind::In(a, b) | ExprKind::Binary(_, a, b) => vec![a, b],
        ExprKind::Quant { lo, hi, body, .. } => vec![lo, hi, body],
        ExprKind::QuantKeys { map, body, .. } => vec![map, body],
    }
}

pub fn children(e: &Expr) -> Vec<&Expr> {
    match &e.kind {
        ExprKind::Index(a, b)
        | ExprKind::Binary(_, a, b)
        | ExprKind::In(a, b)
        | ExprKind::QuantKeys {
            map: a, body: b, ..
        } => vec![a, b],
        ExprKind::Unary(_, x)
        | ExprKind::Member(x, _)
        | ExprKind::Len(x)
        | ExprKind::IsNil(x)
        | ExprKind::Old(x) => vec![x],
        ExprKind::Quant { lo, hi, body, .. } => vec![lo, hi, body],
        ExprKind::Int(_)
        | ExprKind::Bool(_)
        | ExprKind::Str(_)
        | ExprKind::Nil
        | ExprKind::Field(_)
        | ExprKind::Constant(..)
        | ExprKind::Var(_)
        | ExprKind::Param(_)
        | ExprKind::Result(..) => vec![],
    }
}

/// The `old` expressions in `e`, in source order. They do not nest.
pub fn olds(e: &Expr) -> Vec<&Expr> {
    if matches!(e.kind, ExprKind::Old(_)) {
        return vec![e];
    }
    children(e).into_iter().flat_map(olds).collect()
}

/// The names `e` depends on, as [`eval`] looks them up, with their types.
/// `old(..)` is one name.
pub fn inputs(e: &Expr) -> Vec<(String, &Ty)> {
    let mut out: Vec<(String, &Ty)> = match &e.kind {
        ExprKind::Field(f) => vec![(f.clone(), &e.ty)],
        _ => match slot(e) {
            Some(k) => vec![(k, &e.ty)],
            None => children(e).into_iter().flat_map(inputs).collect(),
        },
    };
    let mut seen = std::collections::BTreeSet::new();
    out.retain(|(k, _)| seen.insert(k.clone()));
    out
}

fn eval_in(
    e: &Expr,
    st: &BTreeMap<String, Value>,
    env: &mut BTreeMap<String, Val>,
) -> Result<Val, EvalError> {
    let int = |v: Val| match v {
        Val::Int(i) | Val::Time(i) | Val::Duration(i) => Ok(i),
        other => Err(EvalError::Limit(format!("expected int, got {other}"))),
    };
    let boolean = |v: Val| match v {
        Val::Bool(b) => Ok(b),
        other => Err(EvalError::Limit(format!("expected bool, got {other}"))),
    };
    match &e.kind {
        ExprKind::Param(_) | ExprKind::Result(..) | ExprKind::Old(_) => {
            let v = slot(e).and_then(|k| st.get(&k));
            v.map(Val::from_ir)
                .ok_or_else(|| EvalError::NoValue(format!("{} has no value", render(e))))
        }
        ExprKind::Int(i) => Ok(Val::Int(*i)),
        ExprKind::Bool(b) => Ok(Val::Bool(*b)),
        ExprKind::Str(s) => Ok(Val::Str(s.clone())),
        ExprKind::Nil => Ok(Val::Error(None)),
        ExprKind::Len(x) => match eval_in(x, st, env)? {
            Val::List(items) => Ok(Val::Int(items.map_or(0, |v| v.len() as i128))),
            Val::Map(items) => Ok(Val::Int(items.map_or(0, |v| v.len() as i128))),
            other => Err(EvalError::Limit(format!("{other} has no length"))),
        },
        ExprKind::IsNil(x) => match eval_in(x, st, env)? {
            Val::List(items) => Ok(Val::Bool(items.is_none())),
            Val::Map(items) => Ok(Val::Bool(items.is_none())),
            other => Err(EvalError::Limit(format!("{other} is not a slice or map"))),
        },
        ExprKind::In(k, m) => {
            let k = eval_in(k, st, env)?;
            let keys = map_keys(eval_in(m, st, env)?)?;
            Ok(Val::Bool(keys.contains(&k)))
        }
        ExprKind::QuantKeys {
            forall,
            var,
            map,
            body,
        } => {
            // Keys have no order, so the body needs a value for all of them.
            let keys = map_keys(eval_in(map, st, env)?)?;
            let mut result = *forall;
            for k in keys {
                env.insert(var.clone(), k);
                let b = eval_in(body, st, env).and_then(boolean);
                env.remove(var);
                if b? != *forall {
                    result = !*forall;
                }
            }
            Ok(Val::Bool(result))
        }
        ExprKind::Member(b, name) => match eval_in(b, st, env)? {
            Val::Struct(mut fields) => fields
                .remove(name)
                .ok_or_else(|| EvalError::Limit(format!("no field {name}"))),
            other => Err(EvalError::Limit(format!("{other} has no fields"))),
        },
        ExprKind::Field(f) => st
            .get(f)
            .map(Val::from_ir)
            .ok_or_else(|| EvalError::Limit(format!("state has no field {f}"))),
        ExprKind::Constant(_, v) => Ok(Val::from_ir(v)),
        ExprKind::Var(v) => env
            .get(v)
            .cloned()
            .ok_or_else(|| EvalError::Limit(format!("unbound variable {v}"))),
        ExprKind::Index(b, i) => {
            let base = eval_in(b, st, env)?;
            if let (Val::Map(items), Ty::Map(_, _, zero)) = (&base, &b.ty) {
                let k = eval_in(i, st, env)?;
                let hit = items.iter().flatten().find(|(x, _)| *x == k);
                return Ok(hit.map_or_else(|| Val::from_ir(zero), |(_, v)| v.clone()));
            }
            let idx = int(eval_in(i, st, env)?)?;
            match base {
                Val::Array(items) | Val::List(Some(items)) => usize::try_from(idx)
                    .ok()
                    .and_then(|k| items.get(k).cloned())
                    .ok_or_else(|| {
                        EvalError::NoValue(format!(
                            "index {idx} is out of bounds (length {})",
                            items.len()
                        ))
                    }),
                other => Err(EvalError::Limit(format!("cannot index {other}"))),
            }
        }
        ExprKind::Unary(UnaryOp::Neg, x) => {
            let v = int(eval_in(x, st, env)?)?;
            let negated = v.checked_neg().ok_or_else(overflow)?;
            Ok(Val::Int(negated))
        }
        ExprKind::Unary(UnaryOp::Not, x) => Ok(Val::Bool(!boolean(eval_in(x, st, env)?)?)),
        ExprKind::Binary(op, l, r) => {
            use BinaryOp::*;
            match op {
                And => {
                    let a = boolean(eval_in(l, st, env)?)?;
                    Ok(Val::Bool(a && boolean(eval_in(r, st, env)?)?))
                }
                Or => {
                    let a = boolean(eval_in(l, st, env)?)?;
                    Ok(Val::Bool(a || boolean(eval_in(r, st, env)?)?))
                }
                Implies => {
                    let a = boolean(eval_in(l, st, env)?)?;
                    Ok(Val::Bool(!a || boolean(eval_in(r, st, env)?)?))
                }
                Eq => Ok(Val::Bool(eval_in(l, st, env)? == eval_in(r, st, env)?)),
                Ne => Ok(Val::Bool(eval_in(l, st, env)? != eval_in(r, st, env)?)),
                _ => {
                    let a = int(eval_in(l, st, env)?)?;
                    let b = int(eval_in(r, st, env)?)?;
                    let ovf = overflow;
                    Ok(match op {
                        Add => Val::Int(a.checked_add(b).ok_or_else(ovf)?),
                        Sub => Val::Int(a.checked_sub(b).ok_or_else(ovf)?),
                        Mul => Val::Int(a.checked_mul(b).ok_or_else(ovf)?),
                        Div => Val::Int(a.checked_div(b).ok_or_else(ovf)?),
                        Rem => Val::Int(a.checked_rem(b).ok_or_else(ovf)?),
                        Lt => Val::Bool(a < b),
                        Le => Val::Bool(a <= b),
                        Gt => Val::Bool(a > b),
                        Ge => Val::Bool(a >= b),
                        And | Or | Implies | Eq | Ne => unreachable!(),
                    })
                }
            }
        }
        ExprKind::Quant {
            forall,
            var,
            lo,
            hi,
            body,
        } => {
            let lo = int(eval_in(lo, st, env)?)?;
            let hi = int(eval_in(hi, st, env)?)?;
            if hi.checked_sub(lo).is_none_or(|n| n > MAX_QUANT_RANGE) {
                return Err(EvalError::Limit(format!(
                    "quantifier range {lo}..{hi} is too large"
                )));
            }
            let saved = env.get(var).cloned();
            let mut result = *forall;
            for i in lo..=hi {
                env.insert(var.clone(), Val::Int(i));
                let b = boolean(eval_in(body, st, env)?)?;
                if *forall && !b {
                    result = false;
                    break;
                }
                if !*forall && b {
                    result = true;
                    break;
                }
            }
            match saved {
                Some(v) => env.insert(var.clone(), v),
                None => env.remove(var),
            };
            Ok(Val::Bool(result))
        }
    }
}

fn map_keys(v: Val) -> Result<Vec<Val>, EvalError> {
    match v {
        Val::Map(items) => Ok(items.into_iter().flatten().map(|(k, _)| k).collect()),
        other => Err(EvalError::Limit(format!("{other} is not a map"))),
    }
}

/// Render a typed expression back to contract syntax (fully parenthesised
/// where precedence could be ambiguous).
pub fn render(e: &Expr) -> String {
    match &e.kind {
        ExprKind::Int(i) => i.to_string(),
        ExprKind::Bool(b) => b.to_string(),
        ExprKind::Str(s) => format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"")),
        ExprKind::Nil => "nil".into(),
        ExprKind::Member(b, name) => format!("{}.{name}", render(b)),
        ExprKind::Len(x) => format!("len({})", render(x)),
        ExprKind::IsNil(x) => format!("({} == nil)", render(x)),
        ExprKind::In(k, m) => format!("({} in {})", render(k), render(m)),
        ExprKind::QuantKeys {
            forall,
            var,
            map,
            body,
        } => format!(
            "({} {var} in {}: {})",
            if *forall { "forall" } else { "exists" },
            render(map),
            render(body)
        ),
        ExprKind::Field(f)
        | ExprKind::Constant(f, _)
        | ExprKind::Var(f)
        | ExprKind::Param(f)
        | ExprKind::Result(f, _) => f.clone(),
        ExprKind::Old(x) => format!("old({})", pretty(x)),
        ExprKind::Index(b, i) => format!("{}[{}]", render(b), render(i)),
        ExprKind::Unary(UnaryOp::Neg, x) => format!("-{}", render(x)),
        ExprKind::Unary(UnaryOp::Not, x) => format!("!{}", render(x)),
        ExprKind::Binary(op, l, r) => format!("({} {} {})", render(l), op.symbol(), render(r)),
        ExprKind::Quant {
            forall,
            var,
            lo,
            hi,
            body,
        } => format!(
            "({} {var} in {}..{}: {})",
            if *forall { "forall" } else { "exists" },
            render(lo),
            render(hi),
            render(body)
        ),
    }
}

fn precedence(op: BinaryOp) -> u8 {
    match op {
        BinaryOp::Implies => 1,
        BinaryOp::Or => 2,
        BinaryOp::And => 3,
        BinaryOp::Eq | BinaryOp::Ne | BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge => {
            4
        }
        BinaryOp::Add | BinaryOp::Sub => 5,
        BinaryOp::Mul | BinaryOp::Div | BinaryOp::Rem => 6,
    }
}

/// Render with the minimum parentheses needed (for messages).
pub fn pretty(e: &Expr) -> String {
    fn go(e: &Expr, parent: u8, right: bool) -> String {
        match &e.kind {
            ExprKind::Binary(op, l, r) => {
                let p = precedence(*op);
                // Left-associative except `=>`; comparisons do not chain.
                let (lp, rp) = match op {
                    BinaryOp::Implies => (p + 1, p),
                    _ if p == 4 => (p + 1, p + 1),
                    _ => (p, p + 1),
                };
                let s = format!("{} {} {}", go(l, lp, false), op.symbol(), go(r, rp, true));
                let needs =
                    p < parent || (p == parent && right && !matches!(op, BinaryOp::Implies));
                if needs { format!("({s})") } else { s }
            }
            ExprKind::Unary(UnaryOp::Neg, x) => format!("-{}", go(x, 7, false)),
            ExprKind::Unary(UnaryOp::Not, x) if matches!(x.kind, ExprKind::IsNil(_)) => {
                let s = go(x, 0, false).replace(" == nil", " != nil");
                if parent > 4 { format!("({s})") } else { s }
            }
            ExprKind::Unary(UnaryOp::Not, x) => format!("!{}", go(x, 7, false)),
            ExprKind::Index(b, i) => format!("{}[{}]", go(b, 8, false), go(i, 0, false)),
            ExprKind::Member(b, name) => format!("{}.{name}", go(b, 8, false)),
            ExprKind::Len(x) => format!("len({})", go(x, 0, false)),
            ExprKind::IsNil(x) => {
                let s = format!("{} == nil", go(x, 4, false));
                if parent > 4 { format!("({s})") } else { s }
            }
            ExprKind::In(k, m) => {
                let s = format!("{} in {}", go(k, 5, false), go(m, 5, false));
                if parent > 4 { format!("({s})") } else { s }
            }
            ExprKind::Quant { .. } | ExprKind::QuantKeys { .. } => render(e),
            _ => render(e),
        }
    }
    go(e, 0, false)
}

/// Atomic sub-expressions worth showing when a property fails: fields,
/// indexed elements and arithmetic terms.
pub fn interesting_terms(e: &Expr, out: &mut Vec<Expr>) {
    match &e.kind {
        ExprKind::Field(_)
        | ExprKind::Index(..)
        | ExprKind::Member(..)
        | ExprKind::Len(_)
        | ExprKind::Param(_)
        | ExprKind::Result(..)
        | ExprKind::Old(_) => {
            if !out.iter().any(|x| same(x, e)) {
                out.push(e.clone());
            }
        }
        ExprKind::Binary(op, l, r) => {
            if matches!(
                op,
                BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Rem
            ) {
                // Show the whole arithmetic term once, then its atoms.
                if !out.iter().any(|x| same(x, e)) {
                    out.push(e.clone());
                }
                atoms(e, out);
                return;
            }
            interesting_terms(l, out);
            interesting_terms(r, out);
        }
        ExprKind::Unary(_, x) | ExprKind::IsNil(x) => interesting_terms(x, out),
        ExprKind::In(k, m) => {
            interesting_terms(k, out);
            interesting_terms(m, out);
        }
        ExprKind::QuantKeys { map, .. } => interesting_terms(map, out),
        _ => {}
    }
}

/// Written the same and, since a parameter can hide a field, the same thing.
fn same(a: &Expr, b: &Expr) -> bool {
    std::mem::discriminant(&a.kind) == std::mem::discriminant(&b.kind) && render(a) == render(b)
}

fn atoms(e: &Expr, out: &mut Vec<Expr>) {
    match &e.kind {
        ExprKind::Field(_)
        | ExprKind::Index(..)
        | ExprKind::Member(..)
        | ExprKind::Len(_)
        | ExprKind::Param(_)
        | ExprKind::Result(..)
        | ExprKind::Old(_) => {
            if !out.iter().any(|x| same(x, e)) {
                out.push(e.clone());
            }
        }
        ExprKind::Binary(_, l, r) => {
            atoms(l, out);
            atoms(r, out);
        }
        ExprKind::Unary(_, x) => atoms(x, out),
        _ => {}
    }
}

/// Whether the expression mentions a quantifier-bound variable (then it
/// cannot be evaluated on its own).
pub fn has_free_vars(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Var(_) => true,
        ExprKind::Index(a, b) | ExprKind::Binary(_, a, b) | ExprKind::In(a, b) => {
            has_free_vars(a) || has_free_vars(b)
        }
        ExprKind::Unary(_, x) | ExprKind::Member(x, _) | ExprKind::Len(x) | ExprKind::IsNil(x) => {
            has_free_vars(x)
        }
        ExprKind::Quant { .. } | ExprKind::QuantKeys { .. } => false,
        _ => false,
    }
}

/// Fields referenced by the expression.
pub fn fields(e: &Expr, out: &mut Vec<String>) {
    if let ExprKind::Field(f) = &e.kind
        && !out.contains(f)
    {
        out.push(f.clone());
    }
    for x in children(e) {
        fields(x, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use potoca_ir::{Constant, Field, FieldKind, Module, Span, StateType};

    fn int() -> Type {
        Type::Int {
            bits: 64,
            signed: true,
            name: None,
        }
    }

    fn module() -> Module {
        let f = |name: &str, ty: Type| Field {
            name: name.into(),
            kind: FieldKind::Data { ty },
            atomic: false,
            span: Span::default(),
        };
        Module {
            protocol_version: potoca_ir::PROTOCOL_VERSION,
            language: "go".into(),
            package: "x".into(),
            package_name: "x".into(),
            package_dir: "x".into(),
            source_hash: String::new(),
            state: StateType {
                name: "Inventory".into(),
                fields: vec![
                    f("Available", int()),
                    f("Sold", int()),
                    f("Open", Type::Bool),
                    f(
                        "Seats",
                        Type::Array {
                            len: 3,
                            elem: Box::new(int()),
                        },
                    ),
                    Field {
                        name: "mu".into(),
                        kind: FieldKind::Mutex,
                        atomic: false,
                        span: Span::default(),
                    },
                ],
                span: Span::default(),
            },
            procedures: vec![],
            constants: vec![Constant {
                name: "Capacity".into(),
                ty: int(),
                value: Value::Int(10),
                span: Span::default(),
            }],
            errors: vec![],
            diagnostics: vec![],
        }
    }

    fn state() -> BTreeMap<String, Value> {
        let mut s = BTreeMap::new();
        s.insert("Available".into(), Value::Int(3));
        s.insert("Sold".into(), Value::Int(7));
        s.insert("Open".into(), Value::Bool(true));
        s.insert(
            "Seats".into(),
            Value::Array(vec![Value::Int(0), Value::Int(1), Value::Int(1)]),
        );
        s
    }

    fn ev(src: &str) -> Val {
        eval(&compile(src, &module()).unwrap(), &state()).unwrap()
    }

    #[test]
    fn instants_and_durations_are_compared_with_text() {
        let mut m = module();
        for (name, ty) in [("At", Type::Time), ("TTL", Type::Duration)] {
            m.state.fields.push(Field {
                name: name.into(),
                kind: FieldKind::Data { ty },
                atomic: false,
                span: Span::default(),
            });
        }
        let minute = 60_000_000_000;
        let mut st = state();
        st.insert("At".into(), Value::Time(5 * minute));
        st.insert("TTL".into(), Value::Duration(-minute));
        for (src, want) in [
            ("At == \"start+5m\"", true),
            ("\"start+300s\" == At", true),
            ("At > \"start\" && At != \"zero\"", true),
            ("\"zero\" < \"zero\" || At < \"zero\"", false),
            ("TTL < \"0s\" && TTL >= \"-1m\"", true),
        ] {
            // Two literals are strings, which have no order.
            if src.starts_with("\"zero\"") {
                assert!(compile(src, &m).is_err(), "{src}");
                continue;
            }
            let v = eval(&compile(src, &m).unwrap(), &st).unwrap();
            assert_eq!(v, Val::Bool(want), "{src}");
        }
        for bad in [
            "At < 5",
            "TTL < 5",
            "TTL < \"5\"",
            "At < TTL",
            "TTL + TTL < \"1m\"",
            "At == Sold",
        ] {
            assert!(compile(bad, &m).is_err(), "{bad}");
        }
    }

    #[test]
    fn slices_have_a_length_and_can_be_nil() {
        let mut m = module();
        m.state.fields.push(Field {
            name: "Jobs".into(),
            kind: FieldKind::Data {
                ty: Type::Slice {
                    elem: Box::new(int()),
                },
            },
            atomic: false,
            span: Span::default(),
        });
        let with = |v: Option<Vec<i128>>| {
            let mut st = state();
            let items = v.map(|v| v.into_iter().map(Value::Int).collect());
            st.insert("Jobs".into(), Value::List(items));
            st
        };
        let ev = |src: &str, st: &BTreeMap<String, Value>| eval(&compile(src, &m).unwrap(), st);
        let (nil, some) = (with(None), with(Some(vec![4, 5])));
        assert_eq!(ev("Jobs == nil", &nil), Ok(Val::Bool(true)));
        assert_eq!(ev("len(Jobs)", &nil), Ok(Val::Int(0)));
        assert_eq!(ev("Jobs == nil", &with(Some(vec![]))), Ok(Val::Bool(false)));
        assert_eq!(
            ev("forall i in 0..len(Jobs) - 1: Jobs[i] > 3", &some),
            Ok(Val::Bool(true))
        );
        assert!(ev("Jobs[2] == 0", &some).is_err());
        assert_eq!(ev("len(Seats)", &some), Ok(Val::Int(3)));
        for src in [
            "Jobs != nil",
            "Open && Jobs == nil",
            "!(Jobs != nil)",
            "len(Jobs) + 1",
        ] {
            let e = compile(src, &m).unwrap();
            assert_eq!(pretty(&compile(&pretty(&e), &m).unwrap()), pretty(&e));
            assert_eq!(
                ev(&pretty(&e), &some),
                ev(src, &some),
                "{src} printed as {}",
                pretty(&e)
            );
        }
        for bad in ["Jobs == Jobs", "len(Sold)", "Jobs", "len Jobs"] {
            let r = compile(bad, &m);
            assert!(r.is_err() || r.unwrap().ty != Ty::Bool, "{bad}");
        }
    }

    #[test]
    fn maps_have_keys() {
        let mut m = module();
        let text = || Box::new(Type::String { name: None });
        for (name, elem) in [("Stock", int()), ("Limits", int())] {
            m.state.fields.push(Field {
                name: name.into(),
                kind: FieldKind::Data {
                    ty: Type::Map {
                        key: text(),
                        elem: Box::new(elem),
                    },
                },
                atomic: false,
                span: Span::default(),
            });
        }
        let entry = |k: &str, v| (Value::String(k.into()), Value::Int(v));
        let mut st = state();
        st.insert(
            "Stock".into(),
            Value::dict(vec![entry("a", 3), entry("b", 4)]),
        );
        st.insert("Limits".into(), Value::Dict(None));
        let ev = |src: &str| eval(&compile(src, &m).unwrap(), &st);
        assert_eq!(ev("len(Stock)"), Ok(Val::Int(2)));
        for holds in [
            "\"a\" in Stock && !(\"c\" in Stock)",
            "Stock[\"c\"] == 0",
            "Limits == nil && Stock != nil && len(Limits) == 0",
            "forall k in Stock: Stock[k] > 2",
            "exists k in Stock: k == \"b\" && Stock[k] == 4",
            "forall k in Limits: false",
            "forall k in Stock: exists j in Stock: j != k",
            "(\"a\" in Stock) == true",
        ] {
            let e = compile(holds, &m).unwrap();
            assert_eq!(eval(&e, &st), Ok(Val::Bool(true)), "{holds}");
            let again = compile(&pretty(&e), &m).unwrap();
            assert_eq!(eval(&again, &st), Ok(Val::Bool(true)), "{}", pretty(&e));
        }
        for bad in [
            "1 in Stock",
            "\"a\" in Seats",
            "Stock[1] == 0",
            "Stock == Limits",
            "forall k in Seats: true",
            "forall k in Stock: k > 0",
            "\"a\" in Stock in Stock",
        ] {
            assert!(compile(bad, &m).is_err(), "{bad}");
        }
        let mut used = Vec::new();
        let e = compile("(\"a\" in Stock) => forall k in Limits: true", &m).unwrap();
        fields(&e, &mut used);
        assert_eq!(used, ["Stock", "Limits"]);
    }

    fn call(src: &str, results: &[Type]) -> Result<Expr, ExprError> {
        let m = module();
        let params = [("Sold", int()), ("on", Type::Bool)].map(|(name, ty)| Param {
            name: name.into(),
            ty,
        });
        compile_in(src, &Names::ensures(&m, &params, results))
    }

    #[test]
    fn postconditions_see_the_call() {
        let before = state();
        let mut after = before.clone();
        after.insert("Sold".into(), Value::Int(9));
        let holds = |src: &str| {
            let e = call(src, &[int(), Type::Error]).unwrap_or_else(|e| panic!("{src}: {e}"));
            let facts = CallFacts {
                args: vec![
                    ("Sold".into(), Value::Int(-4)),
                    ("on".into(), Value::Bool(true)),
                ],
                before: &before,
                after: &after,
                results: vec![Value::Int(7), Value::Error(None)],
            };
            eval(&e, &after_call(&e, &facts))
        };
        let Value::Int(sold) = before["Sold"] else {
            unreachable!()
        };
        for src in [
            "Sold == -4 && on".to_string(),
            "self.Sold == 9".into(),
            format!(
                "old(self.Sold) == {sold} && old(self.Sold + Sold) == {}",
                sold - 4
            ),
            "result0 == 7 && result1 == nil".into(),
            "on || old(Seats[99]) == 0".into(),
        ] {
            assert_eq!(holds(&src), Ok(Val::Bool(true)), "{src}");
        }
        // No value is not a pass.
        assert!(holds("old(Seats[99]) == 0 || on").is_err());
    }

    #[test]
    fn postconditions_reject_what_they_cannot_mean() {
        for (src, why) in [
            ("result == 1", "unknown name"),
            ("result2 == 1", "unknown name"),
            ("old(Sold) == 1", "needs a field"),
            ("old(result0) == 1", "unknown name"),
            ("old(Seats) == 1", "take `old` of its parts"),
            ("old(old(self.Sold)) == 1", "only be used in `ensures`"),
            ("forall i in 0..1: old(Seats[i]) == 0", "quantifier"),
            ("forall on in 0..1: on == 0", "shadows"),
            ("result1 == result1", "only be compared with nil"),
            ("self.Nope == 1", "Nope"),
        ] {
            let e = call(src, &[int(), Type::Error]).unwrap_err();
            assert!(e.message.contains(why), "{src}: {e}");
        }
        assert!(call("result == 1", &[int()]).is_ok());
        let m = module();
        assert!(compile("old(Sold) == 1", &m).is_err());
        assert!(compile_in("old(self.Sold) == 1", &Names::requires(&m, &[])).is_err());
    }

    #[test]
    fn strings_and_struct_fields() {
        let string = Type::String { name: None };
        let mut m = module();
        m.state.fields.push(Field {
            name: "Quota".into(),
            kind: FieldKind::Data {
                ty: Type::Struct {
                    name: "Quota".into(),
                    fields: vec![potoca_ir::StructField {
                        name: "Tier".into(),
                        ty: string,
                    }],
                },
            },
            atomic: false,
            span: Span::default(),
        });
        let mut st = state();
        st.insert(
            "Quota".into(),
            Value::Struct(BTreeMap::from([(
                "Tier".to_string(),
                Value::String("a\"é".into()),
            )])),
        );
        let src = r#"Quota.Tier == "a\"é""#;
        let e = compile(src, &m).unwrap();
        assert_eq!(eval(&e, &st).unwrap(), Val::Bool(true));
        assert_eq!(pretty(&e), src);
        for bad in [
            "Quota.Nope == \"a\"",
            "Quota == Quota",
            "Quota.Tier < \"a\"",
            "Quota.Tier == 1",
            "Quota.Tier == nil",
            "Sold.Tier == \"a\"",
            "Quota.Tier == \"a",
        ] {
            assert!(compile(bad, &m).is_err(), "{bad}");
        }
    }

    #[test]
    fn arithmetic_and_precedence() {
        assert_eq!(ev("Available + Sold == Capacity"), Val::Bool(true));
        assert_eq!(ev("1 + 2 * 3"), Val::Int(7));
        assert_eq!(ev("-7 / 2"), Val::Int(-3));
        assert_eq!(ev("-7 % 2"), Val::Int(-1));
        assert_eq!(ev("Open && Sold > 5 || false"), Val::Bool(true));
        assert_eq!(ev("Sold > 100 => false"), Val::Bool(true));
        assert_eq!(ev("!Open => Available == 0"), Val::Bool(true));
    }

    #[test]
    fn quantifiers_and_indexing() {
        assert_eq!(ev("forall s in 0..2: Seats[s] <= 1"), Val::Bool(true));
        assert_eq!(ev("exists s in 0..2: Seats[s] == 0"), Val::Bool(true));
        assert_eq!(ev("forall s in 0..2: Seats[s] == 1"), Val::Bool(false));
    }

    #[test]
    fn rejects_unknown_names_and_type_errors() {
        let m = module();
        assert!(
            compile("Reserved >= 0", &m)
                .unwrap_err()
                .message
                .contains("unknown name `Reserved`")
        );
        assert!(compile("Open + 1", &m).is_err());
        assert!(
            compile("mu == 0", &m)
                .unwrap_err()
                .message
                .contains("mutex")
        );
        assert!(
            compile("Sold / Available", &m)
                .unwrap_err()
                .message
                .contains("divisor")
        );
        assert!(compile("Sold / 0", &m).is_err());
        assert!(
            compile("0 <= Sold <= 10", &m)
                .unwrap_err()
                .message
                .contains("chain")
        );
        assert!(compile("Seats == Seats", &m).is_err());
        assert!(compile("forall Sold in 0..1: true", &m).is_err());
    }

    #[test]
    fn rejects_garbage_without_panicking() {
        let m = module();
        for src in [
            "",
            "(",
            ")",
            "Sold <=",
            "forall",
            "forall x in",
            "1 ..",
            "Sold[",
            "$",
            "a b",
            "(((((",
        ] {
            assert!(compile(src, &m).is_err(), "{src:?} should fail");
        }
        let deep = "(".repeat(200) + "1" + &")".repeat(200);
        assert!(compile(&deep, &m).is_err());
    }

    #[test]
    fn spans_point_at_the_problem() {
        let e = compile("Sold <= Missing", &module()).unwrap_err();
        assert_eq!(e.span, (8, 15));
    }

    #[test]
    fn pretty_uses_minimal_parentheses() {
        let m = module();
        let p = |s: &str| pretty(&compile(s, &m).unwrap());
        assert_eq!(
            p("Available + Sold + 1 == Capacity"),
            "Available + Sold + 1 == Capacity"
        );
        assert_eq!(p("Available - (Sold - 1)"), "Available - (Sold - 1)");
        assert_eq!(p("(Available + Sold) * 2"), "(Available + Sold) * 2");
        assert_eq!(
            p("Open && (Sold > 1 || Available < 2)"),
            "Open && (Sold > 1 || Available < 2)"
        );
    }

    #[test]
    fn render_round_trips() {
        let m = module();
        let e = compile("forall s in 0..2: Seats[s] <= 1 && Sold - 1 >= -3", &m).unwrap();
        let again = compile(&render(&e), &m).unwrap();
        assert_eq!(render(&e), render(&again));
    }

    mod props {
        use super::*;
        use proptest::prelude::*;

        fn int_expr() -> impl Strategy<Value = String> {
            let leaf = prop_oneof![
                Just("Available".to_string()),
                Just("Sold".to_string()),
                (-5i64..5).prop_map(|v| v.to_string()),
                (0i64..3).prop_map(|i| format!("Seats[{i}]")),
            ];
            leaf.prop_recursive(4, 24, 2, |inner| {
                prop_oneof![
                    (
                        inner.clone(),
                        inner.clone(),
                        prop::sample::select(vec!["+", "-", "*"])
                    )
                        .prop_map(|(a, b, op)| format!("({a} {op} {b})")),
                    (
                        inner.clone(),
                        prop::sample::select(vec![1i64, 2, 3, -2]),
                        prop::sample::select(vec!["/", "%"])
                    )
                        .prop_map(|(a, d, op)| format!("({a} {op} {d})")),
                    inner.prop_map(|a| format!("-({a})")),
                ]
            })
        }

        fn bool_expr() -> impl Strategy<Value = String> {
            let cmp = (
                int_expr(),
                int_expr(),
                prop::sample::select(vec!["<", "<=", ">", ">=", "==", "!="]),
            )
                .prop_map(|(a, b, op)| format!("{a} {op} {b}"));
            let leaf = prop_oneof![cmp, Just("Open".to_string())];
            leaf.prop_recursive(3, 12, 2, |inner| {
                prop_oneof![
                    (
                        inner.clone(),
                        inner.clone(),
                        prop::sample::select(vec!["&&", "||", "=>"])
                    )
                        .prop_map(|(a, b, op)| format!("({a}) {op} ({b})")),
                    inner.prop_map(|a| format!("!({a})")),
                ]
            })
        }

        fn state() -> impl Strategy<Value = BTreeMap<String, Value>> {
            (
                -20i128..20,
                -20i128..20,
                any::<bool>(),
                prop::array::uniform3(-3i128..3),
            )
                .prop_map(|(a, s, o, seats)| {
                    let mut m = BTreeMap::new();
                    m.insert("Available".into(), Value::Int(a));
                    m.insert("Sold".into(), Value::Int(s));
                    m.insert("Open".into(), Value::Bool(o));
                    m.insert(
                        "Seats".into(),
                        Value::Array(seats.iter().map(|v| Value::Int(*v)).collect()),
                    );
                    m.insert("Capacity".into(), Value::Int(10));
                    m
                })
        }

        proptest! {
            /// Rendering (canonical and pretty) and re-parsing preserves meaning.
            #[test]
            fn render_and_pretty_preserve_meaning(src in bool_expr(), st in state()) {
                let m = module();
                let e = compile(&src, &m).unwrap();
                let canon = compile(&render(&e), &m).unwrap();
                let pretty_e = compile(&pretty(&e), &m).unwrap();
                let v = eval(&e, &st).ok();
                prop_assert_eq!(&v, &eval(&canon, &st).ok());
                prop_assert_eq!(&v, &eval(&pretty_e, &st).ok());
            }

            /// Integer division and remainder follow Go: truncation toward
            /// zero, remainder takes the dividend's sign.
            #[test]
            fn division_matches_go(a in -50i128..50, d in prop::sample::select(vec![1i128, 2, 3, -2, -3])) {
                let m = module();
                let mut st = BTreeMap::new();
                st.insert("Sold".to_string(), Value::Int(a));
                let q = eval(&compile(&format!("Sold / {d}"), &m).unwrap(), &st).unwrap();
                let r = eval(&compile(&format!("Sold % {d}"), &m).unwrap(), &st).unwrap();
                // Rust's i128 `/` and `%` have Go's semantics.
                prop_assert_eq!(q, Val::Int(a / d));
                prop_assert_eq!(r, Val::Int(a % d));
            }
        }
    }

    #[test]
    fn names_with_two_meanings_are_errors() {
        let mut m = module();
        let param = |name: &str, ty| Param {
            name: name.into(),
            ty,
        };
        let params = [param("result", int()), param("result1", int())];
        let with = |results: &[Type], src: &str| {
            compile_in(src, &Names::ensures(&m, &params, results)).map(|_| ())
        };
        for (results, src) in [
            (&[int()][..], "result == 1"),
            (&[int(), int()], "result1 == 1"),
        ] {
            let e = with(results, src).unwrap_err();
            assert!(e.message.contains("both a parameter"), "{e:?}");
        }
        assert!(with(&[], "result == Sold").is_ok());
        assert!(with(&[int()], "result1 == Sold").is_ok());

        let params = [param("self", int())];
        let e = compile_in("self.Sold == 1", &Names::ensures(&m, &params, &[])).unwrap_err();
        assert!(e.message.contains("both a parameter"), "{e:?}");

        m.errors.push(potoca_ir::ErrorDecl {
            id: "Sold".into(),
            message: None,
            span: Span::default(),
        });
        assert!(compile("Sold == 1", &m).is_err());
    }

    #[test]
    fn evaluation_is_total() {
        let m = module();
        let mut st = BTreeMap::new();
        let seats = [4, 5, 6].map(Value::Int).to_vec();
        st.insert("Seats".to_string(), Value::Array(seats));
        let run = |src: &str| eval(&compile(src, &m).unwrap(), &st);
        // What comes after the value that decides is not needed.
        assert_eq!(run("exists i in 0..9: Seats[i] == 6"), Ok(Val::Bool(true)));
        assert_eq!(run("forall i in 0..9: Seats[i] == 4"), Ok(Val::Bool(false)));
        let undefined = |r| matches!(r, Err(EvalError::NoValue(_)));
        assert!(undefined(run("exists i in 0..9: Seats[i] == 7")));
        assert!(undefined(run("exists i in -1..2: Seats[i] == 4")));
        let max = i128::MAX;
        for src in [
            format!("forall i in -{max}..{max}: Seats[0] == i"),
            format!("Seats[0] == -(-{max} - 1)"),
        ] {
            assert!(matches!(run(&src), Err(EvalError::Limit(_))), "{src}");
        }
    }
}
