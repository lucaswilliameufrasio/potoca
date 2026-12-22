//! Reference interpreter for the IR.
//!
//! Executes one procedure call atomically on a state, with exact source-language
//! integer semantics (two's-complement wrapping for every width, truncating
//! division). It is the oracle for differential tests: the real implementation
//! and the IR must agree on every sampled call sequence. It is *not* a verifier.

use std::collections::BTreeMap;

use crate::{
    BinOp, ERROR_CHAIN, Expr, FieldKind, InstrKind, Module, Place, Procedure, SliceRef, Step,
    Terminator, Type, UnOp, Value, error_is,
};

/// Largest array the interpreter allocates.
const MAX_ARRAY: usize = 1 << 16;

/// Shared state: data fields plus the holder of each mutex.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct State {
    pub fields: BTreeMap<String, Value>,
    pub mutexes: BTreeMap<String, bool>,
    /// Backing arrays of slices, by number. Never collected.
    pub heap: BTreeMap<u32, Vec<Value>>,
}

impl State {
    /// Zero-valued state for a module (Go zero values).
    pub fn zero(module: &Module) -> State {
        let mut s = State::default();
        for f in &module.state.fields {
            match &f.kind {
                FieldKind::Data { ty } => {
                    s.fields.insert(f.name.clone(), Value::zero(ty));
                }
                FieldKind::Mutex => {
                    s.mutexes.insert(f.name.clone(), false);
                }
            }
        }
        s
    }

    /// Set a field to a value from a contract, allocating its slices.
    pub fn set(&mut self, field: &str, v: &Value) {
        let v = self.install(v);
        self.fields.insert(field.into(), v);
    }

    fn install(&mut self, v: &Value) -> Value {
        match v {
            Value::List(Some(items)) => Value::Slice(self.alloc(items.clone(), items.len())),
            Value::Struct(fields) => Value::Struct(
                fields
                    .iter()
                    .map(|(k, v)| (k.clone(), self.install(v)))
                    .collect(),
            ),
            other => other.clone(),
        }
    }

    fn alloc(&mut self, items: Vec<Value>, len: usize) -> SliceRef {
        if items.is_empty() {
            return SliceRef::EMPTY;
        }
        let array = self.heap.keys().last().map_or(1, |k| k + 1);
        let cap = items.len() as u32;
        self.heap.insert(array, items);
        SliceRef {
            array,
            offset: 0,
            len: len as u32,
            cap,
        }
    }

    /// The value with every slice replaced by its contents.
    pub fn deep(&self, v: &Value) -> Value {
        match v {
            Value::Slice(s) if s.array == 0 => Value::List(None),
            Value::Slice(s) => Value::List(Some(
                self.heap
                    .get(&s.array)
                    .map(|a| a[s.offset as usize..(s.offset + s.len) as usize].to_vec())
                    .unwrap_or_default(),
            )),
            Value::Struct(fields) => Value::Struct(
                fields
                    .iter()
                    .map(|(k, v)| (k.clone(), self.deep(v)))
                    .collect(),
            ),
            other => other.clone(),
        }
    }
}

fn as_slice(v: &Value) -> Result<SliceRef, InterpError> {
    match v {
        Value::Slice(s) => Ok(*s),
        Value::List(None) => Ok(SliceRef::NIL),
        other => Err(InterpError::Type(format!("expected a slice, got {other}"))),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Returned(Vec<Value>),
    Panicked {
        message: String,
        span: crate::Span,
    },
    /// A single thread blocked on a mutex it can never acquire.
    Deadlock {
        mutex: String,
    },
    /// The step budget ran out (unbounded loop).
    OutOfFuel,
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum InterpError {
    #[error("unknown procedure {0}")]
    UnknownProcedure(String),
    #[error("procedure {0} is not supported by the frontend")]
    Unsupported(String),
    #[error("wrong number of arguments for {proc}: expected {expected}, got {got}")]
    Arity {
        proc: String,
        expected: usize,
        got: usize,
    },
    #[error("type error: {0}")]
    Type(String),
}

/// Wrap an integer into the range of `ty` (Go conversion/arithmetic semantics).
pub fn wrap(x: i128, ty: &Type) -> Result<i128, InterpError> {
    match ty {
        Type::Int { bits, signed, .. } => {
            let bits = u32::from(*bits);
            let modulus = 1i128 << bits;
            let mut v = x.rem_euclid(modulus);
            if *signed && v >= (1i128 << (bits - 1)) {
                v -= modulus;
            }
            Ok(v)
        }
        other => Err(InterpError::Type(format!(
            "cannot wrap into {}",
            other.describe()
        ))),
    }
}

struct Frame<'a> {
    proc: &'a Procedure,
    args: BTreeMap<&'a str, Value>,
    regs: BTreeMap<String, Value>,
    locals: BTreeMap<String, Value>,
    defers: Vec<String>,
}

/// Call `name` with `args` on `state`, mutating it. Returns the outcome.
pub fn call(
    module: &Module,
    state: &mut State,
    name: &str,
    args: &[Value],
    fuel: usize,
) -> Result<Outcome, InterpError> {
    let proc = module
        .procedure(name)
        .ok_or_else(|| InterpError::UnknownProcedure(name.into()))?;
    if !proc.supported {
        return Err(InterpError::Unsupported(name.into()));
    }
    if proc.params.len() != args.len() {
        return Err(InterpError::Arity {
            proc: name.into(),
            expected: proc.params.len(),
            got: args.len(),
        });
    }
    let mut frame = Frame {
        proc,
        args: proc
            .params
            .iter()
            .map(|p| p.name.as_str())
            .zip(args.iter().cloned())
            .collect(),
        regs: proc
            .registers
            .iter()
            .map(|r| (r.id.clone(), Value::zero(&r.ty)))
            .collect(),
        locals: proc
            .locals
            .iter()
            .map(|l| (l.id.clone(), Value::zero(&l.ty)))
            .collect(),
        defers: Vec::new(),
    };
    let mut block = 0u32;
    let mut budget = fuel;
    loop {
        let b = &frame.proc.blocks[block as usize];
        for ins in &b.instrs {
            if budget == 0 {
                return Ok(Outcome::OutOfFuel);
            }
            budget -= 1;
            match &ins.kind {
                InstrKind::Let { dst, value } => {
                    let v = eval(&frame, value)?;
                    frame.regs.insert(dst.clone(), v);
                }
                InstrKind::Load { dst, place } => {
                    let v = read_place(&frame, state, place)?;
                    frame.regs.insert(dst.clone(), v);
                }
                InstrKind::Store { place, value } => {
                    let v = eval(&frame, value)?;
                    write_place(&frame, state, place, v)?;
                }
                InstrKind::LoadLocal { dst, local, path } => {
                    let path = steps(&frame, path)?;
                    let v = select(&frame.locals[local], &path)?.clone();
                    frame.regs.insert(dst.clone(), v);
                }
                InstrKind::StoreLocal { local, path, value } => {
                    let v = eval(&frame, value)?;
                    let path = steps(&frame, path)?;
                    let slot = frame
                        .locals
                        .get_mut(local)
                        .ok_or_else(|| InterpError::Type(format!("unknown local {local}")))?;
                    *select_mut(slot, &path)? = v;
                }
                InstrKind::Lock { mutex } => {
                    let held = state.mutexes.entry(mutex.clone()).or_insert(false);
                    if *held {
                        return Ok(Outcome::Deadlock {
                            mutex: mutex.clone(),
                        });
                    }
                    *held = true;
                }
                InstrKind::Unlock { mutex } => {
                    if let Some(o) = unlock(state, mutex, &ins.span) {
                        return Ok(o);
                    }
                }
                InstrKind::DeferUnlock { mutex } => frame.defers.push(mutex.clone()),
                InstrKind::RunDefers => {
                    while let Some(m) = frame.defers.pop() {
                        if let Some(o) = unlock(state, &m, &ins.span) {
                            return Ok(o);
                        }
                    }
                }
                InstrKind::MakeSlice {
                    dst,
                    elem,
                    len,
                    cap,
                } => {
                    let size = |e| -> Result<usize, InterpError> {
                        let n = as_int(&eval(&frame, e)?)?;
                        usize::try_from(n)
                            .ok()
                            .filter(|n| *n <= MAX_ARRAY)
                            .ok_or_else(|| InterpError::Type(format!("array of {n} elements")))
                    };
                    let (len, cap) = (size(len)?, size(cap)?);
                    let s = state.alloc(vec![Value::zero(elem); cap], len);
                    frame.regs.insert(dst.clone(), Value::Slice(s));
                }
                // Only bounded backends stop here.
                InstrKind::Bound { .. } => {}
                InstrKind::PanicIf { cond, message } => {
                    if as_bool(&eval(&frame, cond)?)? {
                        return Ok(Outcome::Panicked {
                            message: message.clone(),
                            span: ins.span.clone(),
                        });
                    }
                }
            }
        }
        match &b.term {
            Terminator::Jump { target, .. } => {
                apply_moves(&mut frame, &target.moves)?;
                block = target.block;
            }
            Terminator::Branch {
                cond,
                then_target,
                else_target,
                ..
            } => {
                let t = if as_bool(&eval(&frame, cond)?)? {
                    then_target
                } else {
                    else_target
                };
                apply_moves(&mut frame, &t.moves)?;
                block = t.block;
            }
            Terminator::Return { values, .. } => {
                let vals = values
                    .iter()
                    .map(|v| Ok(state.deep(&eval(&frame, v)?)))
                    .collect::<Result<Vec<_>, _>>()?;
                return Ok(Outcome::Returned(vals));
            }
            Terminator::Panic { message, span } => {
                return Ok(Outcome::Panicked {
                    message: message.clone(),
                    span: span.clone(),
                });
            }
        }
        if budget == 0 {
            return Ok(Outcome::OutOfFuel);
        }
        budget -= 1;
    }
}

fn unlock(state: &mut State, mutex: &str, span: &crate::Span) -> Option<Outcome> {
    let held = state.mutexes.entry(mutex.to_string()).or_insert(false);
    if !*held {
        return Some(Outcome::Panicked {
            message: "sync: unlock of unlocked mutex".into(),
            span: span.clone(),
        });
    }
    *held = false;
    None
}

fn apply_moves(frame: &mut Frame<'_>, moves: &[crate::Move]) -> Result<(), InterpError> {
    // Parallel assignment: evaluate all sources first.
    let vals = moves
        .iter()
        .map(|m| eval(frame, &m.value))
        .collect::<Result<Vec<_>, _>>()?;
    for (m, v) in moves.iter().zip(vals) {
        frame.regs.insert(m.dst.clone(), v);
    }
    Ok(())
}

/// An evaluated [`Step`].
enum At<'a> {
    Field(&'a str),
    Index(i128),
}

fn steps<'a>(frame: &Frame<'_>, path: &'a [Step]) -> Result<Vec<At<'a>>, InterpError> {
    path.iter()
        .map(|s| {
            Ok(match s {
                Step::Field { name } => At::Field(name),
                Step::Index { index } => At::Index(as_int(&eval(frame, index)?)?),
            })
        })
        .collect()
}

fn place_steps<'a>(frame: &Frame<'_>, place: &'a Place) -> Result<Vec<At<'a>>, InterpError> {
    match place {
        Place::Field { .. } => Ok(vec![]),
        Place::Index { index, .. } => Ok(vec![At::Index(as_int(&eval(frame, index)?)?)]),
        Place::Path { path, .. } | Place::Elem { path, .. } => steps(frame, path),
    }
}

/// The array and position an element place denotes.
fn elem_at(frame: &Frame<'_>, slice: &Expr, index: &Expr) -> Result<(u32, usize), InterpError> {
    let s = as_slice(&eval(frame, slice)?)?;
    let i = as_int(&eval(frame, index)?)?;
    // `append` writes past the length but never past the capacity.
    if i < 0 || i >= i128::from(s.cap) {
        return Err(bad_step(&At::Index(i)));
    }
    Ok((s.array, s.offset as usize + i as usize))
}

fn select<'v>(mut v: &'v Value, path: &[At<'_>]) -> Result<&'v Value, InterpError> {
    for at in path {
        let next = match (at, v) {
            (At::Field(f), Value::Struct(fields)) => fields.get(*f),
            (At::Index(i), Value::Array(items)) => {
                usize::try_from(*i).ok().and_then(|i| items.get(i))
            }
            _ => None,
        };
        v = next.ok_or_else(|| bad_step(at))?;
    }
    Ok(v)
}

fn select_mut<'v>(mut v: &'v mut Value, path: &[At<'_>]) -> Result<&'v mut Value, InterpError> {
    for at in path {
        let next = match (at, v) {
            (At::Field(f), Value::Struct(fields)) => fields.get_mut(*f),
            (At::Index(i), Value::Array(items)) => {
                usize::try_from(*i).ok().and_then(|i| items.get_mut(i))
            }
            _ => None,
        };
        v = next.ok_or_else(|| bad_step(at))?;
    }
    Ok(v)
}

fn bad_step(at: &At<'_>) -> InterpError {
    InterpError::Type(match at {
        At::Field(f) => format!("no field {f}"),
        At::Index(i) => format!("index {i} out of range (missing bounds check)"),
    })
}

fn read_place(frame: &Frame<'_>, state: &State, place: &Place) -> Result<Value, InterpError> {
    let base = match place {
        Place::Elem { slice, index, .. } => {
            let (array, i) = elem_at(frame, slice, index)?;
            state.heap.get(&array).and_then(|a| a.get(i))
        }
        _ => state.fields.get(place.field().unwrap_or_default()),
    }
    .ok_or_else(|| InterpError::Type("unknown place".into()))?;
    Ok(select(base, &place_steps(frame, place)?)?.clone())
}

fn write_place(
    frame: &Frame<'_>,
    state: &mut State,
    place: &Place,
    v: Value,
) -> Result<(), InterpError> {
    let path = place_steps(frame, place)?;
    let base = match place {
        Place::Elem { slice, index, .. } => {
            let (array, i) = elem_at(frame, slice, index)?;
            state.heap.get_mut(&array).and_then(|a| a.get_mut(i))
        }
        _ => state.fields.get_mut(place.field().unwrap_or_default()),
    }
    .ok_or_else(|| InterpError::Type("unknown place".into()))?;
    *select_mut(base, &path)? = v;
    Ok(())
}

fn as_int(v: &Value) -> Result<i128, InterpError> {
    match v {
        Value::Int(i) => Ok(*i),
        other => Err(InterpError::Type(format!("expected int, got {other}"))),
    }
}

fn as_bool(v: &Value) -> Result<bool, InterpError> {
    match v {
        Value::Bool(b) => Ok(*b),
        other => Err(InterpError::Type(format!("expected bool, got {other}"))),
    }
}

fn eval(frame: &Frame<'_>, e: &Expr) -> Result<Value, InterpError> {
    match e {
        Expr::Const { value, .. } => Ok(value.clone()),
        Expr::Reg { id } => frame
            .regs
            .get(id)
            .cloned()
            .ok_or_else(|| InterpError::Type(format!("unknown register {id}"))),
        Expr::Param { name } => frame
            .args
            .get(name.as_str())
            .cloned()
            .ok_or_else(|| InterpError::Type(format!("unknown parameter {name}"))),
        Expr::Unary { op, ty, operand } => {
            let v = eval(frame, operand)?;
            match op {
                UnOp::Neg => Ok(Value::Int(wrap(-as_int(&v)?, ty)?)),
                UnOp::Not => Ok(Value::Bool(!as_bool(&v)?)),
                UnOp::Len => Ok(Value::Int(as_slice(&v)?.len.into())),
                UnOp::Cap => Ok(Value::Int(as_slice(&v)?.cap.into())),
                UnOp::IsNil => Ok(Value::Bool(as_slice(&v)?.array == 0)),
                UnOp::ArrayId => Ok(Value::Int(as_slice(&v)?.array.into())),
                UnOp::Offset => Ok(Value::Int(as_slice(&v)?.offset.into())),
            }
        }
        Expr::Reslice {
            operand,
            low,
            high,
            max,
        } => {
            let s = as_slice(&eval(frame, operand)?)?;
            let int = |e| as_int(&eval(frame, e)?);
            let (lo, hi, max) = (int(low)?, int(high)?, int(max)?);
            if !(0 <= lo && lo <= hi && hi <= max && max <= i128::from(s.cap)) {
                return Err(InterpError::Type(format!(
                    "slice bounds {lo}:{hi}:{max} out of range (missing check)"
                )));
            }
            Ok(Value::Slice(if s.array == 0 {
                s
            } else if lo == max {
                SliceRef::EMPTY
            } else {
                SliceRef {
                    array: s.array,
                    offset: s.offset + lo as u32,
                    len: (hi - lo) as u32,
                    cap: (max - lo) as u32,
                }
            }))
        }
        Expr::GrowCap { cap, need, sizes } => {
            let cap = as_int(&eval(frame, cap)?)?;
            let need = as_int(&eval(frame, need)?)?;
            let want = need.max(2 * cap);
            let i = usize::try_from(want).ok();
            Ok(Value::Int(
                i.and_then(|i| sizes.get(i))
                    .map_or(want, |n| i128::from(*n)),
            ))
        }
        Expr::Project { operand, path } => {
            let v = eval(frame, operand)?;
            Ok(select(&v, &steps(frame, path)?)?.clone())
        }
        Expr::StructLit { ty, fields } => {
            let Type::Struct { fields: decl, .. } = ty else {
                return Err(InterpError::Type("struct literal of a non-struct".into()));
            };
            if decl.len() != fields.len() {
                return Err(InterpError::Type("wrong number of struct fields".into()));
            }
            decl.iter()
                .zip(fields)
                .map(|(d, e)| Ok((d.name.clone(), eval(frame, e)?)))
                .collect::<Result<_, _>>()
                .map(Value::Struct)
        }
        Expr::ArrayLit { elems } => elems
            .iter()
            .map(|e| eval(frame, e))
            .collect::<Result<_, _>>()
            .map(Value::Array),
        Expr::ErrorWrap { id, inner } => Ok(Value::Error(Some(match eval(frame, inner)? {
            Value::Error(None) => id.clone(),
            Value::Error(Some(e)) => format!("{id}{ERROR_CHAIN}{e}"),
            other => return Err(InterpError::Type(format!("cannot wrap {other}"))),
        }))),
        Expr::ErrorIs { operand, target } => match eval(frame, operand)? {
            Value::Error(e) => Ok(Value::Bool(error_is(e.as_deref(), target.as_deref()))),
            other => Err(InterpError::Type(format!("expected an error, got {other}"))),
        },
        Expr::Convert { to, operand } => {
            let v = as_int(&eval(frame, operand)?)?;
            Ok(Value::Int(wrap(v, to)?))
        }
        Expr::Binary { op, ty, lhs, rhs } => {
            let a = eval(frame, lhs)?;
            match op {
                BinOp::And => {
                    // Not short-circuiting at IR level: SSA already lowered
                    // short-circuit control flow into branches.
                    let b = eval(frame, rhs)?;
                    return Ok(Value::Bool(as_bool(&a)? && as_bool(&b)?));
                }
                BinOp::Or => {
                    let b = eval(frame, rhs)?;
                    return Ok(Value::Bool(as_bool(&a)? || as_bool(&b)?));
                }
                _ => {}
            }
            let b = eval(frame, rhs)?;
            match op {
                BinOp::Eq => return Ok(Value::Bool(a == b)),
                BinOp::Ne => return Ok(Value::Bool(a != b)),
                _ => {}
            }
            let (x, y) = (as_int(&a)?, as_int(&b)?);
            let v = match op {
                BinOp::Add => Value::Int(wrap(x + y, ty)?),
                BinOp::Sub => Value::Int(wrap(x - y, ty)?),
                BinOp::Mul => Value::Int(wrap(x * y, ty)?),
                BinOp::Div => {
                    if y == 0 {
                        return Err(InterpError::Type(
                            "division by zero without panic_if guard".into(),
                        ));
                    }
                    Value::Int(wrap(x / y, ty)?)
                }
                BinOp::Rem => {
                    if y == 0 {
                        return Err(InterpError::Type(
                            "division by zero without panic_if guard".into(),
                        ));
                    }
                    Value::Int(wrap(x % y, ty)?)
                }
                BinOp::Lt => Value::Bool(x < y),
                BinOp::Le => Value::Bool(x <= y),
                BinOp::Gt => Value::Bool(x > y),
                BinOp::Ge => Value::Bool(x >= y),
                BinOp::Eq | BinOp::Ne | BinOp::And | BinOp::Or => unreachable!(),
            };
            Ok(v)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn int(bits: u8, signed: bool) -> Type {
        Type::Int {
            bits,
            signed,
            name: None,
        }
    }

    #[test]
    fn wraps_like_go() {
        assert_eq!(wrap(128, &int(8, true)).unwrap(), -128);
        assert_eq!(wrap(-1, &int(8, false)).unwrap(), 255);
        assert_eq!(wrap(-1, &int(64, false)).unwrap(), (1i128 << 64) - 1);
        assert_eq!(
            wrap(i64::MAX as i128 + 1, &int(64, true)).unwrap(),
            i64::MIN as i128
        );
        assert_eq!(wrap(5, &int(32, true)).unwrap(), 5);
    }

    #[test]
    fn truncating_division() {
        assert_eq!(-7i128 / 2, -3);
        assert_eq!(-7i128 % 2, -1);
    }
}

#[cfg(test)]
mod props {
    use super::*;
    use proptest::prelude::*;

    fn ty(bits: u8, signed: bool) -> Type {
        Type::Int {
            bits,
            signed,
            name: None,
        }
    }

    proptest! {
        /// `wrap` agrees with two's-complement truncation (Rust `as` casts
        /// have exactly Go's conversion semantics).
        #[test]
        fn wrap_matches_twos_complement(x in any::<i64>()) {
            let x128 = x as i128;
            prop_assert_eq!(wrap(x128, &ty(8, true)).unwrap(), (x as i8) as i128);
            prop_assert_eq!(wrap(x128, &ty(8, false)).unwrap(), (x as u8) as i128);
            prop_assert_eq!(wrap(x128, &ty(16, true)).unwrap(), (x as i16) as i128);
            prop_assert_eq!(wrap(x128, &ty(16, false)).unwrap(), (x as u16) as i128);
            prop_assert_eq!(wrap(x128, &ty(32, true)).unwrap(), (x as i32) as i128);
            prop_assert_eq!(wrap(x128, &ty(32, false)).unwrap(), (x as u32) as i128);
            prop_assert_eq!(wrap(x128, &ty(64, true)).unwrap(), x as i128);
            prop_assert_eq!(wrap(x128, &ty(64, false)).unwrap(), (x as u64) as i128);
        }

        /// Wrapping is idempotent and lands in the type's range.
        #[test]
        fn wrap_is_idempotent(x in any::<i64>(), bits in prop::sample::select(vec![8u8, 16, 32, 64]), signed in any::<bool>()) {
            let t = ty(bits, signed);
            let w = wrap(x as i128, &t).unwrap();
            prop_assert_eq!(wrap(w, &t).unwrap(), w);
            let (lo, hi) = if signed { (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1) } else { (0, (1i128 << bits) - 1) };
            prop_assert!(lo <= w && w <= hi);
        }
    }
}
