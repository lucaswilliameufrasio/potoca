//! Potoca intermediate representation (IR).
//!
//! The IR is the language-independent, backend-independent description of the
//! code under verification. Frontends (Go today, Rust later) produce it; backends
//! (TLA+/TLC today) consume it. It is exchanged as JSON between processes, so
//! every change to its shape must bump [`PROTOCOL_VERSION`].
//!
//! Design rules (see `docs/ir.md`):
//!
//! * Every instruction keeps the source location it came from.
//! * Shared-memory effects (field loads/stores, locks) are explicit instructions;
//!   pure computations are expressions over thread-local registers. Backends use
//!   this split to decide atomicity: the IR never merges two shared effects.
//! * Anything the frontend cannot translate faithfully becomes an
//!   `unsupported` diagnostic. Nothing is dropped silently.
//! * Integer types carry their width and signedness; arithmetic follows the
//!   source language's rules for that type (Go: two's-complement wrapping).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub mod interp;
pub mod text;
pub mod time;

/// Version of the JSON protocol between frontends and the core. The history
/// is in `docs/ir.md`.
pub const PROTOCOL_VERSION: u32 = 3;

/// Oldest version the core still accepts. Versions 2 and 3 only
/// added to the format, so an older module means the same thing.
pub const MIN_PROTOCOL_VERSION: u32 = 1;

/// A position in an original source file. Lines and columns are 1-based.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub struct Span {
    pub file: String,
    pub line: u32,
    pub column: u32,
    /// The inlined call this location belongs to: an id in
    /// [`Procedure::calls`]. 0 is the procedure itself.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub call: u32,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

impl std::fmt::Display for Span {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}:{}", self.file, self.line, self.column)
    }
}

/// Value types supported by the IR.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Type {
    /// Fixed-width integer. `name` is the source-level named type, if any
    /// (for example `Status` for `type Status int`).
    Int {
        bits: u8,
        signed: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    Bool,
    /// An opaque error value: `nil` or a named error.
    Error,
    /// Fixed-length array.
    Array {
        len: u32,
        elem: Box<Type>,
    },
    /// An opaque string: only equality is defined on it.
    String {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    /// An instant (Go `time.Time`).
    Time,
    /// A length of time (Go `time.Duration`), which wraps like an `int64` of
    /// nanoseconds.
    Duration,
    /// A record. `name` is empty for anonymous structs and `pkg.T` for types
    /// declared outside the target package.
    Struct {
        name: String,
        fields: Vec<StructField>,
    },
    /// A reference to a run of elements of an array in the heap (ADR 0012).
    Slice {
        elem: Box<Type>,
    },
    /// A reference to a map in the heap. Keys are scalars.
    Map {
        key: Box<Type>,
        elem: Box<Type>,
    },
    /// A thread-local set of map keys, used by `map_range` and `map_next`.
    Keys {
        key: Box<Type>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct StructField {
    pub name: String,
    pub ty: Type,
}

/// Separates the errors of a wrapping chain inside an error value, outermost
/// first: `fmt.Errorf@a.go:3:9 <- ErrFull`.
pub const ERROR_CHAIN: &str = " <- ";

/// Whether `target` is in the chain of the error value `e` (Go `errors.Is`
/// with a sentinel or `nil` as target). Only the last error of a chain can
/// be a sentinel, because every wrapper is identified by its own location.
pub fn error_is(e: Option<&str>, target: Option<&str>) -> bool {
    match (e, target) {
        (None, None) => true,
        (Some(e), Some(t)) => {
            e == t
                || e.strip_suffix(t)
                    .is_some_and(|rest| rest.ends_with(ERROR_CHAIN))
        }
        _ => false,
    }
}

impl Type {
    /// Inclusive range of an integer type, as i128.
    pub fn int_range(&self) -> Option<(i128, i128)> {
        match self {
            Type::Int { bits, signed, .. } => {
                let bits = u32::from(*bits);
                if *signed {
                    Some((-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1))
                } else {
                    Some((0, (1i128 << bits) - 1))
                }
            }
            Type::Duration => Some((i64::MIN.into(), i64::MAX.into())),
            _ => None,
        }
    }

    /// Whether a value of this type is or holds an instant or a duration.
    pub fn has_time(&self) -> bool {
        match self {
            Type::Time | Type::Duration => true,
            Type::Array { elem, .. } | Type::Slice { elem } => elem.has_time(),
            Type::Map { key, elem } => key.has_time() || elem.has_time(),
            Type::Keys { key } => key.has_time(),
            Type::Struct { fields, .. } => fields.iter().any(|f| f.ty.has_time()),
            Type::Int { .. } | Type::Bool | Type::Error | Type::String { .. } => false,
        }
    }

    pub fn describe(&self) -> String {
        match self {
            Type::Int { bits, signed, name } => {
                let base = format!("{}{}", if *signed { "int" } else { "uint" }, bits);
                match name {
                    Some(n) => format!("{n} ({base})"),
                    None => base,
                }
            }
            Type::Bool => "bool".into(),
            Type::Error => "error".into(),
            Type::Time => "time.Time".into(),
            Type::Duration => "time.Duration".into(),
            Type::Array { len, elem } => format!("[{len}]{}", elem.describe()),
            Type::String { name: Some(n) } => format!("{n} (string)"),
            Type::String { name: None } => "string".into(),
            Type::Struct { name, .. } if name.is_empty() => "struct".into(),
            Type::Struct { name, .. } => name.clone(),
            Type::Slice { elem } => format!("[]{}", elem.describe()),
            Type::Map { key, elem } => format!("map[{}]{}", key.describe(), elem.describe()),
            Type::Keys { key } => format!("set of {}", key.describe()),
        }
    }
}

/// A concrete value. Integers are stored as decimal strings in JSON so that
/// 64-bit unsigned values survive every JSON implementation.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum Value {
    Int(#[serde(with = "int_as_string")] i128),
    Bool(bool),
    /// Nanoseconds from the start of the clock: see [`time`].
    Time(#[serde(with = "int_as_string")] i128),
    /// Nanoseconds.
    Duration(#[serde(with = "int_as_string")] i128),
    /// `None` is `nil`; `Some(id)` names an error (see [`ErrorDecl`]).
    Error(Option<String>),
    Array(Vec<Value>),
    String(String),
    Struct(BTreeMap<String, Value>),
    /// The contents of a slice; `None` is a nil slice.
    List(Option<Vec<Value>>),
    /// A slice inside a running program: a view of a heap array.
    Slice(SliceRef),
    /// The entries of a map, in the order of [`Value::dict`]; `None` is nil.
    Dict(Option<Vec<(Value, Value)>>),
    /// A map inside a running program, by number. 0 is nil.
    Map(u32),
    /// A set of map keys.
    Keys(Vec<Value>),
}

/// What a slice holds at run time. Array 0 is the nil slice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SliceRef {
    pub array: u32,
    pub offset: u32,
    pub len: u32,
    pub cap: u32,
}

impl SliceRef {
    pub const NIL: SliceRef = SliceRef {
        array: 0,
        offset: 0,
        len: 0,
        cap: 0,
    };
    /// Not nil, but without room for any element, so its array is irrelevant.
    pub const EMPTY: SliceRef = SliceRef {
        array: u32::MAX,
        offset: 0,
        len: 0,
        cap: 0,
    };
}

impl Value {
    /// The contents of a map, in an order that depends on the keys only.
    pub fn dict(mut entries: Vec<(Value, Value)>) -> Value {
        entries.sort_by_key(|(k, _)| format!("{k}: "));
        Value::Dict(Some(entries))
    }

    pub fn zero(ty: &Type) -> Value {
        match ty {
            Type::Int { .. } => Value::Int(0),
            Type::Bool => Value::Bool(false),
            Type::Time => Value::Time(time::ZERO_TIME),
            Type::Duration => Value::Duration(0),
            Type::Error => Value::Error(None),
            Type::Array { len, elem } => Value::Array(vec![Value::zero(elem); *len as usize]),
            Type::String { .. } => Value::String(String::new()),
            Type::Struct { fields, .. } => Value::Struct(
                fields
                    .iter()
                    .map(|f| (f.name.clone(), Value::zero(&f.ty)))
                    .collect(),
            ),
            Type::Slice { .. } => Value::List(None),
            Type::Map { .. } => Value::Dict(None),
            Type::Keys { .. } => Value::Keys(Vec::new()),
        }
    }
}

impl std::fmt::Display for Value {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Value::Int(i) => write!(f, "{i}"),
            Value::Bool(b) => write!(f, "{b}"),
            Value::Time(t) => write!(f, "{}", time::show_time(*t)),
            Value::Duration(d) => write!(f, "{}", time::show_duration(*d)),
            Value::Error(None) => write!(f, "nil"),
            Value::Error(Some(e)) => write!(f, "error({e})"),
            Value::Array(items) => {
                write!(f, "[")?;
                for (i, v) in items.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{v}")?;
                }
                write!(f, "]")
            }
            Value::String(s) => write!(f, "{}", text::quote(s)),
            Value::List(None) | Value::Dict(None) => write!(f, "nil"),
            Value::Dict(Some(items)) => {
                write!(f, "{{")?;
                for (i, (k, v)) in items.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{k}: {v}")?;
                }
                write!(f, "}}")
            }
            Value::Map(id) => write!(f, "map({id})"),
            Value::Keys(keys) => {
                let parts: Vec<String> = keys.iter().map(ToString::to_string).collect();
                write!(f, "keys({})", parts.join(", "))
            }
            Value::List(Some(items)) => {
                write!(f, "[")?;
                for (i, v) in items.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{v}")?;
                }
                write!(f, "]")
            }
            Value::Slice(s) => write!(
                f,
                "slice(array {}, {}..{}, cap {})",
                s.array,
                s.offset,
                s.offset + s.len,
                s.cap
            ),
            Value::Struct(fields) => {
                write!(f, "{{")?;
                for (i, (k, v)) in fields.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{k}: {v}")?;
                }
                write!(f, "}}")
            }
        }
    }
}

mod int_as_string {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(v: &i128, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&v.to_string())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<i128, D::Error> {
        let raw = String::deserialize(d)?;
        raw.parse().map_err(serde::de::Error::custom)
    }
}

/// The whole output of a frontend for one target type.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Module {
    pub protocol_version: u32,
    /// Source language, e.g. `go`.
    pub language: String,
    /// Language-level package identifier (Go import path).
    pub package: String,
    /// Package name as declared in the source (`package reservation`).
    #[serde(default)]
    pub package_name: String,
    /// Package directory relative to the analysed module root.
    #[serde(default)]
    pub package_dir: String,
    /// Fingerprint of the analysed sources, computed by the frontend.
    pub source_hash: String,
    /// The state type whose methods are verified.
    pub state: StateType,
    pub procedures: Vec<Procedure>,
    /// Named constants of supported types declared in the package
    /// (enum-like values contracts may reference).
    #[serde(default)]
    pub constants: Vec<Constant>,
    /// Error values the code can produce.
    #[serde(default)]
    pub errors: Vec<ErrorDecl>,
    /// Diagnostics. Any `unsupported` diagnostic attached to a procedure that a
    /// contract uses makes verification of that contract UNSUPPORTED.
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}

impl Module {
    pub fn procedure(&self, name: &str) -> Option<&Procedure> {
        self.procedures.iter().find(|p| p.name == name)
    }

    /// Whether one of the procedures reads the clock.
    pub fn reads_clock<'a>(&self, mut names: impl Iterator<Item = &'a str>) -> bool {
        names.any(|a| {
            self.procedure(a)
                .is_some_and(|p| p.instrs().any(|i| matches!(i, InstrKind::Now { .. })))
        })
    }

    pub fn field(&self, name: &str) -> Option<&Field> {
        self.state.fields.iter().find(|f| f.name == name)
    }

    pub fn constant(&self, name: &str) -> Option<&Constant> {
        self.constants.iter().find(|c| c.name == name)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StateType {
    pub name: String,
    pub fields: Vec<Field>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Field {
    pub name: String,
    #[serde(flatten)]
    pub kind: FieldKind,
    /// The source declares the field with an atomic wrapper type (Go
    /// `atomic.Int64`); `kind` is the type of the value inside.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub atomic: bool,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "field_kind", rename_all = "snake_case")]
pub enum FieldKind {
    /// Plain data visible to contracts.
    Data { ty: Type },
    /// A mutual-exclusion lock (Go `sync.Mutex`).
    Mutex,
    /// A reader/writer lock with writer preference (Go `sync.RWMutex`).
    RwMutex,
    /// A counter that calls can wait on until it is zero (Go
    /// `sync.WaitGroup`). It starts at zero.
    WaitGroup,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Constant {
    pub name: String,
    pub ty: Type,
    pub value: Value,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ErrorDecl {
    /// Stable identifier used in [`Value::Error`].
    pub id: String,
    /// Human-readable message, when known statically. For an error that
    /// wraps another one, `%w` stands for the wrapped error's message.
    pub message: Option<String>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Procedure {
    pub name: String,
    pub params: Vec<Param>,
    pub results: Vec<Type>,
    /// Thread-local mutable variables (Go non-escaping `Alloc`s).
    #[serde(default)]
    pub locals: Vec<Local>,
    /// Typed registers (SSA values). Each register is assigned once per path.
    #[serde(default)]
    pub registers: Vec<Register>,
    /// Basic blocks; block 0 is the entry.
    pub blocks: Vec<Block>,
    pub span: Span,
    /// True when the procedure was translated completely.
    pub supported: bool,
    /// Calls the frontend inlined; `calls[i].id == i + 1`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub calls: Vec<CallSite>,
    /// Deferred calls do more than unlock a mutex. The source language runs
    /// them during a panic but the IR stops at the panic, so the state a
    /// panic leaves behind is not modelled for this procedure.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub defers_effects: bool,
    /// Reads the source language does not order relative to a call in the same
    /// statement. The IR has one order; the difference is observable only when
    /// calls of several clients overlap, so such a model must be refused.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unordered_reads: Vec<UnorderedRead>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnorderedRead {
    pub message: String,
    pub span: Span,
}

impl Procedure {
    pub fn instrs(&self) -> impl Iterator<Item = &InstrKind> {
        self.blocks.iter().flat_map(|b| &b.instrs).map(|i| &i.kind)
    }

    /// The iterations over maps in this procedure.
    pub fn map_iterations(&self) -> Vec<MapIter<'_>> {
        self.instrs()
            .filter_map(|i| match i {
                InstrKind::MapNext {
                    map, todo, seen, ..
                } => Some(MapIter { map, todo, seen }),
                _ => None,
            })
            .collect()
    }

    /// The stack of inlined calls a location is in, innermost first.
    pub fn call_stack(&self, span: &Span) -> Vec<&CallSite> {
        let mut out = Vec::new();
        let mut id = span.call;
        // `validate` guarantees ids decrease towards the root.
        while id != 0 {
            let Some(c) = self.calls.get(id as usize - 1) else {
                break;
            };
            out.push(c);
            id = c.site.call;
        }
        out
    }
}

/// One call whose body the frontend copied into the procedure.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CallSite {
    pub id: u32,
    /// Source-level name of the callee, for example `(*Inventory).take`.
    pub function: String,
    /// Where the call (or `defer` statement) is. `site.call` is the inlined
    /// call that contains it.
    pub site: Span,
    /// The call was deferred: it runs when the function containing it returns.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deferred: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Param {
    pub name: String,
    pub ty: Type,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Local {
    pub id: String,
    pub name: String,
    pub ty: Type,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Register {
    pub id: String,
    pub ty: Type,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Block {
    pub id: u32,
    pub instrs: Vec<Instr>,
    pub term: Terminator,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Instr {
    #[serde(flatten)]
    pub kind: InstrKind,
    pub span: Span,
}

/// A location in shared state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "place", rename_all = "snake_case")]
pub enum Place {
    Field {
        field: String,
    },
    /// `field[index]` on an array field. The frontend emits a bounds check
    /// (`panic_if`) before every indexed access.
    Index {
        field: String,
        index: Expr,
    },
    /// `field.a[i].b`: a scalar inside nested structs and arrays.
    Path {
        field: String,
        path: Vec<Step>,
    },
    /// `slice[index].path`: part of an element of a heap array.
    Elem {
        slice: Expr,
        index: Expr,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        path: Vec<Step>,
    },
}

pub fn step_indexes(path: &[Step]) -> Vec<&Expr> {
    path.iter()
        .filter_map(|s| match s {
            Step::Index { index } => Some(index),
            Step::Field { .. } => None,
        })
        .collect()
}

fn step_exprs_mut(path: &mut [Step]) -> Vec<&mut Expr> {
    path.iter_mut()
        .filter_map(|s| match s {
            Step::Index { index } => Some(index),
            Step::Field { .. } => None,
        })
        .collect()
}

/// One step into a struct or array.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "step", rename_all = "snake_case")]
pub enum Step {
    Field { name: String },
    Index { index: Expr },
}

impl Place {
    /// The state field accessed; `None` for heap elements.
    pub fn field(&self) -> Option<&str> {
        match self {
            Place::Field { field } | Place::Index { field, .. } | Place::Path { field, .. } => {
                Some(field)
            }
            Place::Elem { .. } => None,
        }
    }

    fn exprs_mut(&mut self) -> Vec<&mut Expr> {
        match self {
            Place::Field { .. } => vec![],
            Place::Index { index, .. } => vec![index],
            Place::Path { path, .. } => step_exprs_mut(path),
            Place::Elem { slice, index, path } => {
                let mut v = vec![slice, index];
                v.extend(step_exprs_mut(path));
                v
            }
        }
    }

    /// Expressions evaluated to reach the place.
    pub fn indexes(&self) -> Vec<&Expr> {
        match self {
            Place::Field { .. } => vec![],
            Place::Index { index, .. } => vec![index],
            Place::Path { path, .. } => step_indexes(path),
            Place::Elem { slice, index, path } => {
                let mut v = vec![slice, index];
                v.extend(step_indexes(path));
                v
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum InstrKind {
    /// Pure computation into a register.
    Let { dst: String, value: Expr },
    /// Read the clock (Go `time.Now`), which never goes back. It is a visible
    /// effect: time can pass between two reads.
    Now { dst: String },
    /// Read shared state into a register (a visible effect).
    Load { dst: String, place: Place },
    /// Write shared state (a visible effect).
    Store { place: Place, value: Expr },
    /// Read a thread-local variable.
    LoadLocal {
        dst: String,
        local: String,
        /// Part of the variable to read; empty reads all of it.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        path: Vec<Step>,
    },
    /// Write a thread-local variable.
    StoreLocal {
        local: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        path: Vec<Step>,
        value: Expr,
    },
    /// Acquire a mutex field; blocks while it is held (a visible effect). For
    /// a reader/writer lock, `announce_lock` comes first and this waits for
    /// the readers to leave.
    Lock { mutex: String },
    /// Reserve a reader/writer lock for writing. Blocks while another writer
    /// has it; from here on, new readers block.
    AnnounceLock { mutex: String },
    /// Acquire a reader/writer lock for reading. Blocks while a writer holds
    /// it or waits for it.
    LockShared { mutex: String },
    /// Release a read lock; without readers it is a fatal error.
    UnlockShared { mutex: String },
    /// Add to a wait group. A negative counter is a panic.
    GroupAdd { group: String, delta: Expr },
    /// Blocks until the counter of a wait group is zero.
    GroupWait { group: String },
    /// One indivisible read, and maybe write, of a scalar in shared state.
    /// `old` receives what was there. Then `value`, which may use `old`, is
    /// written, if there is no `expect` or it equals `old`; `swapped` receives
    /// whether that was so.
    Atomic {
        place: Place,
        old: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<Expr>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expect: Option<Expr>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        swapped: Option<String>,
    },
    /// Release a mutex field; releasing an unlocked mutex is a fatal error.
    Unlock { mutex: String },
    /// Register a deferred unlock (Go `defer mu.Unlock()`).
    DeferUnlock { mutex: String },
    /// Run deferred calls in LIFO order (Go `rundefers`).
    RunDefers,
    /// Panic when `cond` holds (division by zero, index out of range, ...).
    PanicIf { cond: Expr, message: String },
    /// Allocate a zeroed array of `cap` elements and point `dst` at its first
    /// `len` (`0 <= len <= cap` is guaranteed by the frontend).
    MakeSlice {
        dst: String,
        elem: Type,
        len: Expr,
        cap: Expr,
    },
    /// A collection is about to hold `len` elements. Bounded backends stop
    /// exploring here when that exceeds their bound, and must say so.
    Bound { len: Expr },
    /// Allocate an empty map (a visible effect, like every `map_*` below).
    MakeMap { dst: String },
    /// Read one entry. A missing key, or a nil map, gives the zero value of
    /// `elem`; `ok` receives whether the key was there.
    MapGet {
        dst: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ok: Option<String>,
        map: Expr,
        key: Expr,
        elem: Type,
    },
    /// Write one entry. The frontend checks for a nil map first. A bounded
    /// backend stops exploring when the map outgrows its bound.
    MapSet { map: Expr, key: Expr, value: Expr },
    /// Remove an entry, if it is there. If the same procedure is iterating
    /// over the map, the key counts as never visited.
    MapDelete { map: Expr, key: Expr },
    /// Number of entries.
    MapLen { dst: String, map: Expr },
    /// Start an iteration: `todo` becomes the present keys, `seen` empty.
    MapRange {
        map: Expr,
        todo: String,
        seen: String,
    },
    /// Continue an iteration. Any present key outside `seen` may come next
    /// (`ok` is true, and the key joins `seen`). Once every key of `todo` that
    /// is still present was seen, the iteration may also end (`ok` is false,
    /// and the other registers go back to their zero values).
    MapNext {
        map: Expr,
        todo: String,
        seen: String,
        ok: String,
        key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<String>,
    },
}

/// The registers of an iteration over a map.
pub struct MapIter<'a> {
    pub map: &'a Expr,
    pub todo: &'a str,
    pub seen: &'a str,
}

impl InstrKind {
    /// Whether this instruction touches state another thread can observe.
    pub fn is_visible(&self) -> bool {
        matches!(
            self,
            InstrKind::Now { .. }
                | InstrKind::Load { .. }
                | InstrKind::Store { .. }
                | InstrKind::Lock { .. }
                | InstrKind::Unlock { .. }
                | InstrKind::AnnounceLock { .. }
                | InstrKind::LockShared { .. }
                | InstrKind::UnlockShared { .. }
                | InstrKind::Atomic { .. }
                | InstrKind::GroupAdd { .. }
                | InstrKind::GroupWait { .. }
                | InstrKind::RunDefers
                | InstrKind::MakeSlice { .. }
        ) || self.map_operands().is_some()
    }

    /// For the `map_*` instructions, the expressions they evaluate.
    pub fn map_operands(&self) -> Option<Vec<&Expr>> {
        Some(match self {
            InstrKind::MakeMap { .. } => vec![],
            InstrKind::MapGet { map, key, .. } | InstrKind::MapDelete { map, key } => {
                vec![map, key]
            }
            InstrKind::MapSet { map, key, value } => vec![map, key, value],
            InstrKind::MapLen { map, .. }
            | InstrKind::MapRange { map, .. }
            | InstrKind::MapNext { map, .. } => vec![map],
            _ => return None,
        })
    }

    /// For the `map_*` instructions, the registers they write.
    fn map_registers(&self) -> Vec<&String> {
        match self {
            InstrKind::MakeMap { dst } | InstrKind::MapLen { dst, .. } => vec![dst],
            InstrKind::MapGet { dst, ok, .. } => std::iter::once(dst).chain(ok).collect(),
            InstrKind::MapRange { todo, seen, .. } => vec![todo, seen],
            InstrKind::MapNext {
                todo,
                seen,
                ok,
                key,
                value,
                ..
            } => [todo, seen, ok, key].into_iter().chain(value).collect(),
            _ => vec![],
        }
    }

    /// The expressions this evaluates.
    pub fn exprs_mut(&mut self) -> Vec<&mut Expr> {
        match self {
            InstrKind::Let { value, .. } => vec![value],
            InstrKind::Load { place, .. } => place.exprs_mut(),
            InstrKind::Store { place, value } => {
                let mut v = place.exprs_mut();
                v.push(value);
                v
            }
            InstrKind::LoadLocal { path, .. } => step_exprs_mut(path),
            InstrKind::StoreLocal { path, value, .. } => {
                let mut v = step_exprs_mut(path);
                v.push(value);
                v
            }
            InstrKind::GroupAdd { delta, .. } => vec![delta],
            InstrKind::Atomic {
                place,
                value,
                expect,
                ..
            } => {
                let mut v = place.exprs_mut();
                v.extend(value.iter_mut().chain(expect));
                v
            }
            InstrKind::PanicIf { cond, .. } => vec![cond],
            InstrKind::MakeSlice { len, cap, .. } => vec![len, cap],
            InstrKind::Bound { len } => vec![len],
            InstrKind::MapGet { map, key, .. } | InstrKind::MapDelete { map, key } => {
                vec![map, key]
            }
            InstrKind::MapSet { map, key, value } => vec![map, key, value],
            InstrKind::MapLen { map, .. }
            | InstrKind::MapRange { map, .. }
            | InstrKind::MapNext { map, .. } => vec![map],
            InstrKind::Now { .. }
            | InstrKind::Lock { .. }
            | InstrKind::AnnounceLock { .. }
            | InstrKind::LockShared { .. }
            | InstrKind::UnlockShared { .. }
            | InstrKind::GroupWait { .. }
            | InstrKind::Unlock { .. }
            | InstrKind::DeferUnlock { .. }
            | InstrKind::RunDefers
            | InstrKind::MakeMap { .. } => vec![],
        }
    }

    /// Whether executing this can make a collection longer than a bound.
    pub fn grows(&self) -> bool {
        matches!(self, InstrKind::Bound { .. } | InstrKind::MapSet { .. })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Move {
    pub dst: String,
    pub value: Expr,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Target {
    pub block: u32,
    /// Parallel assignments performed on this edge (SSA phi resolution).
    #[serde(default)]
    pub moves: Vec<Move>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "term", rename_all = "snake_case")]
pub enum Terminator {
    Jump {
        target: Target,
        span: Span,
    },
    Branch {
        cond: Expr,
        then_target: Target,
        else_target: Target,
        span: Span,
    },
    Return {
        values: Vec<Expr>,
        span: Span,
    },
    Panic {
        message: String,
        span: Span,
    },
}

impl Terminator {
    pub fn span(&self) -> &Span {
        match self {
            Terminator::Jump { span, .. }
            | Terminator::Branch { span, .. }
            | Terminator::Return { span, .. }
            | Terminator::Panic { span, .. } => span,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    /// Truncating division (Go semantics). Division by zero must be guarded by
    /// a preceding `panic_if`.
    Div,
    /// Remainder with the sign of the dividend (Go semantics).
    Rem,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
    /// An instant plus a duration (`ty` is `time`).
    TimeAdd,
    /// The duration between two instants, saturating like Go's `Time.Sub`.
    TimeSub,
    /// How many times a duration fits in another, truncated: an integer.
    TimeRatio,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnOp {
    Neg,
    Not,
    /// Of a slice.
    Len,
    Cap,
    IsNil,
    /// Identity of the backing array; only comparisons are meaningful.
    ArrayId,
    Offset,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "expr", rename_all = "snake_case")]
pub enum Expr {
    Const {
        value: Value,
        ty: Type,
    },
    Reg {
        id: String,
    },
    Param {
        name: String,
    },
    /// `ty` is the operand type for arithmetic (result wraps to it) and the
    /// operand type for comparisons (result is bool).
    Binary {
        op: BinOp,
        ty: Type,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    Unary {
        op: UnOp,
        ty: Type,
        operand: Box<Expr>,
    },
    /// Integer conversion; wraps to the target type.
    Convert {
        to: Type,
        operand: Box<Expr>,
    },
    /// Part of a struct or array value. Indexes must be guarded by a
    /// preceding `panic_if`.
    Project {
        operand: Box<Expr>,
        path: Vec<Step>,
    },
    /// Build a struct: one expression per field, in the type's order.
    StructLit {
        ty: Type,
        fields: Vec<Expr>,
    },
    /// Build an array from its elements.
    ArrayLit {
        elems: Vec<Expr>,
    },
    /// `operand[low:high:max]`; the frontend checks the bounds first.
    Reslice {
        operand: Box<Expr>,
        low: Box<Expr>,
        high: Box<Expr>,
        max: Box<Expr>,
    },
    /// Capacity Go's `append` picks when `need` elements do not fit in `cap`.
    /// `sizes[n]` is the capacity the allocator really gives for `n`.
    GrowCap {
        cap: Box<Expr>,
        need: Box<Expr>,
        sizes: Vec<u32>,
    },
    /// A new error made at `id` that wraps `inner` (Go `%w`). Wrapping `nil`
    /// wraps nothing.
    ErrorWrap {
        id: String,
        inner: Box<Expr>,
    },
    /// Whether the chain of `operand` contains `target` (see [`error_is`]).
    ErrorIs {
        operand: Box<Expr>,
        target: Option<String>,
    },
}

impl Expr {
    /// The expressions directly inside this one.
    pub fn children_mut(&mut self) -> Vec<&mut Expr> {
        match self {
            Expr::Const { .. } | Expr::Reg { .. } | Expr::Param { .. } => vec![],
            Expr::Binary { lhs, rhs, .. } => vec![lhs, rhs],
            Expr::Unary { operand, .. }
            | Expr::Convert { operand, .. }
            | Expr::ErrorWrap { inner: operand, .. }
            | Expr::ErrorIs { operand, .. } => vec![operand],
            Expr::Project { operand, path } => {
                let mut v: Vec<&mut Expr> = vec![operand];
                v.extend(step_exprs_mut(path));
                v
            }
            Expr::StructLit { fields: es, .. } | Expr::ArrayLit { elems: es } => {
                es.iter_mut().collect()
            }
            Expr::Reslice {
                operand,
                low,
                high,
                max,
            } => vec![operand, low, high, max],
            Expr::GrowCap { cap, need, .. } => vec![cap, need],
        }
    }
}

/// Severity of a diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Error,
    Warning,
    Note,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Diagnostic {
    /// Stable code, e.g. `go.unsupported.call`.
    pub code: String,
    pub severity: Severity,
    pub message: String,
    pub span: Span,
    /// Procedure the diagnostic belongs to, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub procedure: Option<String>,
}

/// Errors detected while checking a module for internal consistency.
#[derive(Debug, thiserror::Error, PartialEq)]
pub enum ValidationError {
    #[error("unsupported protocol version {found} (expected {expected})")]
    Protocol { found: u32, expected: u32 },
    #[error("procedure {proc}: block {block} jumps to missing block {target}")]
    MissingBlock {
        proc: String,
        block: u32,
        target: u32,
    },
    #[error("procedure {proc}: unknown register {reg}")]
    UnknownRegister { proc: String, reg: String },
    #[error("procedure {proc}: unknown local {local}")]
    UnknownLocal { proc: String, local: String },
    #[error("procedure {proc}: unknown parameter {name}")]
    UnknownParam { proc: String, name: String },
    #[error("procedure {proc}: unknown field {field}")]
    UnknownField { proc: String, field: String },
    #[error("procedure {proc}: atomic operations need a state field")]
    AtomicPlace { proc: String },
    #[error("procedure {proc}: {field} is not a mutex or wait group of the right kind")]
    NotAMutex { proc: String, field: String },
    #[error("procedure {proc}: the call table is inconsistent at call {id}")]
    CallTable { proc: String, id: u32 },
    #[error("procedure {proc}: block ids must be 0..n in order")]
    BlockOrder { proc: String },
}

impl Module {
    /// Check internal references. Frontends are separate processes, so the core
    /// never trusts their output blindly.
    pub fn validate(&self) -> Result<(), ValidationError> {
        if !(MIN_PROTOCOL_VERSION..=PROTOCOL_VERSION).contains(&self.protocol_version) {
            return Err(ValidationError::Protocol {
                found: self.protocol_version,
                expected: PROTOCOL_VERSION,
            });
        }
        for p in self.procedures.iter().filter(|p| p.supported) {
            validate_procedure(self, p)?;
        }
        Ok(())
    }
}

fn validate_procedure(m: &Module, p: &Procedure) -> Result<(), ValidationError> {
    let n = p.blocks.len() as u32;
    for (i, c) in p.calls.iter().enumerate() {
        // A call's parent must come before it, so stacks are finite.
        if c.id != i as u32 + 1 || c.site.call >= c.id {
            return Err(ValidationError::CallTable {
                proc: p.name.clone(),
                id: c.id,
            });
        }
    }
    let check_span = |s: &Span| -> Result<(), ValidationError> {
        if s.call as usize > p.calls.len() {
            return Err(ValidationError::CallTable {
                proc: p.name.clone(),
                id: s.call,
            });
        }
        Ok(())
    };
    for (i, b) in p.blocks.iter().enumerate() {
        if b.id != i as u32 {
            return Err(ValidationError::BlockOrder {
                proc: p.name.clone(),
            });
        }
    }
    let check_target = |b: &Block, t: &Target| -> Result<(), ValidationError> {
        if t.block >= n {
            return Err(ValidationError::MissingBlock {
                proc: p.name.clone(),
                block: b.id,
                target: t.block,
            });
        }
        for mv in &t.moves {
            check_reg(p, &mv.dst)?;
            check_expr(m, p, &mv.value)?;
        }
        Ok(())
    };
    for b in &p.blocks {
        check_span(b.term.span())?;
        for ins in &b.instrs {
            check_span(&ins.span)?;
            match &ins.kind {
                InstrKind::Let { dst, value } => {
                    check_reg(p, dst)?;
                    check_expr(m, p, value)?;
                }
                InstrKind::Now { dst } => check_reg(p, dst)?,
                InstrKind::Load { dst, place } => {
                    check_reg(p, dst)?;
                    check_place(m, p, place)?;
                }
                InstrKind::Store { place, value } => {
                    check_place(m, p, place)?;
                    check_expr(m, p, value)?;
                }
                InstrKind::LoadLocal { dst, local, path } => {
                    check_reg(p, dst)?;
                    check_local(p, local)?;
                    for i in step_indexes(path) {
                        check_expr(m, p, i)?;
                    }
                }
                InstrKind::StoreLocal { local, path, value } => {
                    check_local(p, local)?;
                    for i in step_indexes(path) {
                        check_expr(m, p, i)?;
                    }
                    check_expr(m, p, value)?;
                }
                InstrKind::Lock { mutex } | InstrKind::Unlock { mutex } => {
                    check_mutex(m, p, mutex, &[FieldKind::Mutex, FieldKind::RwMutex])?;
                }
                InstrKind::GroupAdd { group, delta } => {
                    check_mutex(m, p, group, &[FieldKind::WaitGroup])?;
                    check_expr(m, p, delta)?;
                }
                InstrKind::GroupWait { group } => {
                    check_mutex(m, p, group, &[FieldKind::WaitGroup])?;
                }
                InstrKind::DeferUnlock { mutex } => {
                    check_mutex(m, p, mutex, &[FieldKind::Mutex])?;
                }
                InstrKind::AnnounceLock { mutex }
                | InstrKind::LockShared { mutex }
                | InstrKind::UnlockShared { mutex } => {
                    check_mutex(m, p, mutex, &[FieldKind::RwMutex])?;
                }
                InstrKind::Atomic {
                    place,
                    old,
                    value,
                    expect,
                    swapped,
                } => {
                    check_place(m, p, place)?;
                    if place.field().is_none() {
                        return Err(ValidationError::AtomicPlace {
                            proc: p.name.clone(),
                        });
                    }
                    for r in std::iter::once(old).chain(swapped) {
                        check_reg(p, r)?;
                    }
                    for e in value.iter().chain(expect) {
                        check_expr(m, p, e)?;
                    }
                }
                InstrKind::RunDefers => {}
                InstrKind::PanicIf { cond, .. } => check_expr(m, p, cond)?,
                InstrKind::MakeSlice { dst, len, cap, .. } => {
                    check_reg(p, dst)?;
                    check_expr(m, p, len)?;
                    check_expr(m, p, cap)?;
                }
                InstrKind::Bound { len } => check_expr(m, p, len)?,
                map => {
                    for r in map.map_registers() {
                        check_reg(p, r)?;
                    }
                    for e in map.map_operands().unwrap_or_default() {
                        check_expr(m, p, e)?;
                    }
                }
            }
        }
        match &b.term {
            Terminator::Jump { target, .. } => check_target(b, target)?,
            Terminator::Branch {
                cond,
                then_target,
                else_target,
                ..
            } => {
                check_expr(m, p, cond)?;
                check_target(b, then_target)?;
                check_target(b, else_target)?;
            }
            Terminator::Return { values, .. } => {
                for v in values {
                    check_expr(m, p, v)?;
                }
            }
            Terminator::Panic { .. } => {}
        }
    }
    Ok(())
}

fn check_reg(p: &Procedure, id: &str) -> Result<(), ValidationError> {
    if p.registers.iter().any(|r| r.id == id) {
        Ok(())
    } else {
        Err(ValidationError::UnknownRegister {
            proc: p.name.clone(),
            reg: id.into(),
        })
    }
}

fn check_local(p: &Procedure, id: &str) -> Result<(), ValidationError> {
    if p.locals.iter().any(|l| l.id == id) {
        Ok(())
    } else {
        Err(ValidationError::UnknownLocal {
            proc: p.name.clone(),
            local: id.into(),
        })
    }
}

fn check_place(m: &Module, p: &Procedure, place: &Place) -> Result<(), ValidationError> {
    if let Some(name) = place.field()
        && !m
            .field(name)
            .is_some_and(|f| matches!(f.kind, FieldKind::Data { .. }))
    {
        return Err(ValidationError::UnknownField {
            proc: p.name.clone(),
            field: name.into(),
        });
    }
    for i in place.indexes() {
        check_expr(m, p, i)?;
    }
    Ok(())
}

fn check_mutex(
    m: &Module,
    p: &Procedure,
    name: &str,
    kinds: &[FieldKind],
) -> Result<(), ValidationError> {
    match m.field(name) {
        Some(f) if kinds.contains(&f.kind) => Ok(()),
        Some(_) => Err(ValidationError::NotAMutex {
            proc: p.name.clone(),
            field: name.into(),
        }),
        None => Err(ValidationError::UnknownField {
            proc: p.name.clone(),
            field: name.into(),
        }),
    }
}

#[allow(clippy::only_used_in_recursion)]
fn check_expr(m: &Module, p: &Procedure, e: &Expr) -> Result<(), ValidationError> {
    match e {
        Expr::Const { .. } => Ok(()),
        Expr::Reg { id } => check_reg(p, id),
        Expr::Param { name } => {
            if p.params.iter().any(|x| &x.name == name) {
                Ok(())
            } else {
                Err(ValidationError::UnknownParam {
                    proc: p.name.clone(),
                    name: name.clone(),
                })
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            check_expr(m, p, lhs)?;
            check_expr(m, p, rhs)
        }
        Expr::Unary { operand, .. }
        | Expr::Convert { operand, .. }
        | Expr::ErrorWrap { inner: operand, .. }
        | Expr::ErrorIs { operand, .. } => check_expr(m, p, operand),
        Expr::Reslice {
            operand,
            low,
            high,
            max,
        } => [operand, low, high, max]
            .into_iter()
            .try_for_each(|e| check_expr(m, p, e)),
        Expr::GrowCap { cap, need, .. } => {
            check_expr(m, p, cap)?;
            check_expr(m, p, need)
        }
        Expr::Project { operand, path } => {
            check_expr(m, p, operand)?;
            step_indexes(path)
                .into_iter()
                .try_for_each(|i| check_expr(m, p, i))
        }
        Expr::StructLit { fields: es, .. } | Expr::ArrayLit { elems: es } => {
            es.iter().try_for_each(|e| check_expr(m, p, e))
        }
    }
}
