//! Reference interpreter for the IR.
//!
//! Executes one procedure call atomically on a state, with exact source-language
//! integer semantics (two's-complement wrapping for every width, truncating
//! division). It is the oracle for differential tests: the real implementation
//! and the IR must agree on every sampled call sequence. It is *not* a verifier.

use std::collections::BTreeMap;

use crate::{
    BinOp, ERROR_CHAIN, Expr, FieldKind, InstrKind, Module, Place, Procedure, Step, Terminator,
    Type, UnOp, Value, error_is,
};

/// Shared state: data fields plus the holder of each mutex.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct State {
    pub fields: BTreeMap<String, Value>,
    pub mutexes: BTreeMap<String, bool>,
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
                    .map(|v| eval(&frame, v))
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
        Place::Path { path, .. } => steps(frame, path),
    }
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
    let base = state
        .fields
        .get(place.field())
        .ok_or_else(|| InterpError::Type(format!("unknown field {}", place.field())))?;
    Ok(select(base, &place_steps(frame, place)?)?.clone())
}

fn write_place(
    frame: &Frame<'_>,
    state: &mut State,
    place: &Place,
    v: Value,
) -> Result<(), InterpError> {
    let path = place_steps(frame, place)?;
    let base = state
        .fields
        .get_mut(place.field())
        .ok_or_else(|| InterpError::Type(format!("unknown field {}", place.field())))?;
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
            }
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
