//! Locals that hold more than one value: `Option`, `Result` with a payload,
//! what `?` makes of them, and integer ranges. Each part is an IR local of its
//! own. The standard library calls that make or take them are modelled here;
//! any other use of such a local is refused.

use super::*;

/// `ty` as the parts Potoca stores for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Shape {
    /// `Option<T>`: tag 0 is `None`.
    Option(Ty),
    /// `Result<T, E>` where `T` is not `()`: tag 0 is `Ok`.
    Result(Ty, Ty),
    /// `ControlFlow<Result<Infallible, E>, T>`: tag 0 is `Continue`.
    Flow(Ty, Ty),
    /// `Result<Infallible, E>`: always `Err`.
    Residual(Ty),
    /// `start..end`.
    Range(Ty),
    /// `start..=end`, with the flag that the last value was given out.
    RangeInclusive(Ty),
}

fn std_adt(ty: Ty, name: &str, module: &str) -> Option<Vec<Ty>> {
    let kind = ty.kind();
    let RigidTy::Adt(def, args) = kind.rigid()? else {
        return None;
    };
    (is_std_crate(*def) && path_last(&def.name()) == name && path_has(*def, module))
        .then(|| args.0.iter().filter_map(|a| a.ty().copied()).collect())
}

/// Integers, booleans and fieldless enums. An array in an `Option` is not
/// modelled.
fn scalar(ty: Ty) -> Option<Type> {
    map_value_ty(ty).filter(|t| matches!(t, Type::Int { .. } | Type::Bool))
}

fn integer(ty: Ty) -> Option<Type> {
    matches!(ty.kind().rigid(), Some(RigidTy::Int(_) | RigidTy::Uint(_)))
        .then(|| map_value_ty(ty))?
}

fn residual_error(ty: Ty) -> Option<Ty> {
    let args = std_adt(ty, "Result", "result")?;
    // `Infallible` is another name for `!` in recent compilers.
    let never = *args.first()?;
    if !matches!(never.kind().rigid(), Some(RigidTy::Never)) {
        std_adt(never, "Infallible", "convert")?;
    }
    let error = *args.get(1)?;
    result_error_enum(ty).ok().map(|_| error)
}

pub(super) fn shape_of(ty: Ty) -> Option<Shape> {
    if let Some(args) = std_adt(ty, "Option", "option") {
        let value = *args.first()?;
        return scalar(value).map(|_| Shape::Option(value));
    }
    if let Some(error) = residual_error(ty) {
        return Some(Shape::Residual(error));
    }
    if let Some(args) = std_adt(ty, "Result", "result") {
        let (value, error) = (*args.first()?, *args.get(1)?);
        result_error_enum(ty).ok()?;
        return scalar(value).map(|_| Shape::Result(value, error));
    }
    if let Some(args) = std_adt(ty, "ControlFlow", "ops") {
        let (error, value) = (residual_error(*args.first()?)?, *args.get(1)?);
        return (value.kind().is_unit() || scalar(value).is_some())
            .then_some(Shape::Flow(value, error));
    }
    if let Some(args) = std_adt(ty, "Range", "ops") {
        let value = *args.first()?;
        return integer(value).map(|_| Shape::Range(value));
    }
    if let Some(args) = std_adt(ty, "RangeInclusive", "ops") {
        let value = *args.first()?;
        return integer(value).map(|_| Shape::RangeInclusive(value));
    }
    None
}

/// The compiler writes a value that takes no space as a constant. For an error
/// enum that means it has one variant.
fn only_variant(error: Ty) -> Result<Expr, String> {
    let def = adt_of(error).ok_or("the error is not an enum")?;
    let ty = map_value_ty(error).ok_or("the error is not a fieldless enum")?;
    match def.variants().as_slice() {
        [v] => Ok(const_int(&ty, discr_of(def, v.idx())?)),
        _ => Err("a constant error of `?` is not modelled".into()),
    }
}

fn tag_ty() -> Type {
    Type::Int {
        bits: 64,
        signed: true,
        name: None,
    }
}

fn zero(ty: &Type) -> Expr {
    match ty {
        Type::Bool => boolean(false),
        _ => const_int(ty, 0),
    }
}

fn boolean(v: bool) -> Expr {
    Expr::Const {
        value: Value::Bool(v),
        ty: Type::Bool,
    }
}

fn binary(op: BinOp, ty: &Type, l: Expr, r: Expr) -> Expr {
    Expr::Binary {
        op,
        ty: ty.clone(),
        lhs: Box::new(l),
        rhs: Box::new(r),
    }
}

fn and(l: Expr, r: Expr) -> Expr {
    binary(BinOp::And, &Type::Bool, l, r)
}

/// `l * r` does not fit in `ty`, of 32 or 64 bits: dividing the wrapped
/// product by `l` does not give `r` back. `MIN / -1` wraps to `MIN`, so that
/// case is apart.
pub(super) fn mul_overflow(ty: &Type, l: Expr, r: Expr) -> Expr {
    let wrapped = wrapping_expr(BinOp::Mul, ty.clone(), l.clone(), r.clone());
    let back = binary(BinOp::Div, ty, wrapped, l.clone());
    let lost = and(
        binary(BinOp::Ne, ty, l.clone(), zero(ty)),
        binary(BinOp::Ne, ty, back, r.clone()),
    );
    let (Type::Int { signed: true, .. }, Some((min, _))) = (ty, ty.int_range()) else {
        return lost;
    };
    let negated_min = and(
        binary(BinOp::Eq, ty, l, const_int(ty, -1)),
        binary(BinOp::Eq, ty, r, const_int(ty, min)),
    );
    binary(BinOp::Or, &Type::Bool, lost, negated_min)
}

/// The largest or smallest value of `ty`. One that TLC cannot hold is written
/// as a sum that stops TLC when it is computed: as a constant it would be
/// refused also where it is never used.
fn limit(ty: &Type, high: bool) -> Result<Expr, String> {
    let (lo, hi) = ty.int_range().ok_or("integer type has no range")?;
    let Type::Int { bits, signed, .. } = *ty else {
        return Err("integer type has no range".into());
    };
    let unsigned_max = |ty: &Type| Expr::Convert {
        to: ty.clone(),
        operand: Box::new(const_int(&tag_ty(), -1)),
    };
    let signed_max = || {
        if bits < 64 {
            return const_int(ty, hi);
        }
        let u64_ty = Type::Int {
            bits: 64,
            signed: false,
            name: None,
        };
        Expr::Convert {
            to: ty.clone(),
            operand: Box::new(binary(
                BinOp::Div,
                &u64_ty,
                unsigned_max(&u64_ty),
                const_int(&u64_ty, 2),
            )),
        }
    };
    Ok(match (signed, high) {
        _ if bits < 32 => const_int(ty, if high { hi } else { lo }),
        (false, true) => unsigned_max(ty),
        (false, false) => zero(ty),
        (true, true) => signed_max(),
        // -1 - MAX
        (true, false) => binary(BinOp::Sub, ty, const_int(ty, -1), signed_max()),
    })
}

fn to_block(block: u32) -> Target {
    Target {
        block,
        moves: vec![],
    }
}

impl Shape {
    /// The parts, in a fixed order.
    pub(super) fn parts(self) -> Result<Vec<(&'static str, Type)>, String> {
        let ty = |t: Ty| map_value_ty(t).ok_or_else(|| "a value type is not modelled".to_string());
        let mut parts = Vec::new();
        if matches!(self, Shape::Option(_) | Shape::Result(..) | Shape::Flow(..)) {
            parts.push(("tag", tag_ty()));
        }
        match self {
            Shape::Option(v) => parts.push(("val", ty(v)?)),
            Shape::Result(v, e) => parts.extend([("val", ty(v)?), ("err", ty(e)?)]),
            Shape::Flow(v, e) => {
                if !v.kind().is_unit() {
                    parts.push(("val", ty(v)?));
                }
                parts.push(("err", ty(e)?));
            }
            Shape::Residual(e) => parts.push(("err", ty(e)?)),
            Shape::Range(v) => parts.extend([("start", ty(v)?), ("end", ty(v)?)]),
            Shape::RangeInclusive(v) => {
                parts.extend([("start", ty(v)?), ("end", ty(v)?), ("done", Type::Bool)]);
            }
        }
        Ok(parts)
    }
}

pub(super) fn part_id(local: MirLocal, part: &str) -> String {
    format!("l{local}_{part}")
}

/// When the exact result of `l op r` does not fit in the type, and the exact
/// result itself. It is computed in 64 bits, so asking is not an overflow.
struct Exact {
    value: Expr,
    below: Option<Expr>,
    above: Option<Expr>,
}

impl Translator<'_, '_> {
    /// The variant in `(local as Variant).0`.
    fn variant_field(&self, place: &MirPlace) -> Option<usize> {
        let [ProjectionElem::Downcast(v), ProjectionElem::Field(0, _)] =
            place.projection.as_slice()
        else {
            return None;
        };
        let def = adt_of(self.body.locals()[place.local].ty)?;
        variant_index(&def, *v).ok()
    }

    pub(super) fn local_shape(&self, local: MirLocal) -> Option<Shape> {
        shape_of(self.body.locals()[local].ty)
    }

    fn store_part(
        &self,
        local: MirLocal,
        part: &str,
        value: Expr,
        span: &Span,
        instrs: &mut Vec<Instr>,
    ) {
        instrs.push(Instr {
            kind: InstrKind::StoreLocal {
                local: part_id(local, part),
                path: vec![],
                value,
            },
            span: span.clone(),
        });
    }

    fn load_id(&mut self, id: String, ty: Type, span: &Span, instrs: &mut Vec<Instr>) -> Expr {
        let dst = self.fresh_reg(ty);
        instrs.push(Instr {
            kind: InstrKind::LoadLocal {
                dst: dst.clone(),
                local: id,
                path: vec![],
            },
            span: span.clone(),
        });
        Expr::Reg { id: dst }
    }

    fn load_part(
        &mut self,
        local: MirLocal,
        part: &str,
        span: &Span,
        instrs: &mut Vec<Instr>,
    ) -> Result<Expr, String> {
        let shape = self
            .local_shape(local)
            .ok_or("a value of an unmodelled type")?;
        let ty = shape
            .parts()?
            .into_iter()
            .find(|(name, _)| *name == part)
            .map(|(_, ty)| ty)
            .ok_or_else(|| format!("local {local} has no {part}"))?;
        Ok(self.load_id(part_id(local, part), ty, span, instrs))
    }

    /// Store every part. Those not in `values` are zero, so that equal values
    /// are equal states.
    fn store_shape(
        &self,
        place: &MirPlace,
        values: Vec<(&str, Expr)>,
        span: &Span,
        instrs: &mut Vec<Instr>,
    ) -> Result<(), String> {
        let shape = self
            .local_shape(place.local)
            .filter(|_| place.projection.is_empty())
            .ok_or("the result of this call is stored in a place that is not modelled")?;
        for (part, ty) in shape.parts()? {
            let value = values
                .iter()
                .find(|(name, _)| *name == part)
                .map(|(_, v)| v.clone())
                .unwrap_or_else(|| zero(&ty));
            self.store_part(place.local, part, value, span, instrs);
        }
        Ok(())
    }

    fn copy_shape(
        &mut self,
        dest: &MirPlace,
        src: MirLocal,
        span: &Span,
        instrs: &mut Vec<Instr>,
    ) -> Result<(), String> {
        let shape = self
            .local_shape(src)
            .ok_or("a value of an unmodelled type")?;
        if self.local_shape(dest.local) != Some(shape) {
            return Err("a copy between values of different types".into());
        }
        let mut values = Vec::new();
        for (part, _) in shape.parts()? {
            values.push((part, self.load_part(src, part, span, instrs)?));
        }
        self.store_shape(dest, values, span, instrs)
    }

    /// `place = rv` when `place` holds one of these values. False means that
    /// the assignment is an ordinary one.
    pub(super) fn assign_shape(
        &mut self,
        place: &MirPlace,
        rv: &Rvalue,
        span: &Span,
        instrs: &mut Vec<Instr>,
    ) -> Result<bool, String> {
        if !place.projection.is_empty() {
            return Ok(false);
        }
        let Some(shape) = self.local_shape(place.local) else {
            return Ok(false);
        };
        match rv {
            Rvalue::Use(Operand::Constant(_), _) if let Shape::Residual(error) = shape => {
                self.store_shape(place, vec![("err", only_variant(error)?)], span, instrs)?;
                return Ok(true);
            }
            Rvalue::Use(Operand::Copy(src) | Operand::Move(src), _) => {
                if src.projection.is_empty() {
                    self.copy_shape(place, src.local, span, instrs)?;
                    return Ok(true);
                }
                // `?` takes the error out of `ControlFlow::Break`.
                if let (Shape::Residual(to), Some(Shape::Flow(_, from))) =
                    (shape, self.local_shape(src.local))
                    && to == from
                    && self.variant_field(src) == Some(1)
                {
                    let error = self.load_part(src.local, "err", span, instrs)?;
                    self.store_shape(place, vec![("err", error)], span, instrs)?;
                    return Ok(true);
                }
            }
            Rvalue::Aggregate(AggregateKind::Adt(def, variant, _, _, _), ops) => {
                let mut values = Vec::new();
                for op in ops {
                    values.push(self.operand_expr(op, instrs, span)?);
                }
                let tag = |v| ("tag", const_int(&tag_ty(), v));
                let parts = match (shape, variant_index(def, *variant)?, values.as_slice()) {
                    (Shape::Option(_), 0, []) => vec![tag(0)],
                    (Shape::Option(_), 1, [v]) => vec![tag(1), ("val", v.clone())],
                    (Shape::Result(..), 0, [v]) => vec![tag(0), ("val", v.clone())],
                    (Shape::Result(..), 1, [e]) => vec![tag(1), ("err", e.clone())],
                    (Shape::Range(_), 0, [a, b]) => {
                        vec![("start", a.clone()), ("end", b.clone())]
                    }
                    _ => return Err(format!("aggregate {} is not supported", def.name())),
                };
                self.store_shape(place, parts, span, instrs)?;
                return Ok(true);
            }
            _ => {}
        }
        Err(format!(
            "this way to make a value of type {} is not supported",
            ty_text(self.body.locals()[place.local].ty)
        ))
    }

    /// The payload in `(local as Variant).0`.
    pub(super) fn read_variant_field(
        &mut self,
        place: &MirPlace,
        span: &Span,
        instrs: &mut Vec<Instr>,
    ) -> Result<Option<Expr>, String> {
        let (Some(variant), Some(shape)) =
            (self.variant_field(place), self.local_shape(place.local))
        else {
            return Ok(None);
        };
        let part = match (shape, variant) {
            (Shape::Option(_), 1) | (Shape::Result(..) | Shape::Flow(..), 0) => "val",
            (Shape::Result(..) | Shape::Residual(_), 1) => "err",
            _ => return Ok(None),
        };
        if part == "val"
            && let Shape::Flow(v, _) = shape
            && v.kind().is_unit()
        {
            return Ok(Some(const_int(&tag_ty(), 0)));
        }
        self.load_part(place.local, part, span, instrs).map(Some)
    }

    pub(super) fn read_tag(
        &mut self,
        place: &MirPlace,
        span: &Span,
        instrs: &mut Vec<Instr>,
    ) -> Result<Option<Expr>, String> {
        match self.local_shape(place.local) {
            Some(Shape::Option(_) | Shape::Result(..) | Shape::Flow(..))
                if place.projection.is_empty() =>
            {
                self.load_part(place.local, "tag", span, instrs).map(Some)
            }
            _ => Ok(None),
        }
    }

    /// `&array as &[T]` is still a reference to the same array.
    pub(super) fn assign_slice_ref(
        &mut self,
        place: &MirPlace,
        op: &Operand,
        to: Ty,
    ) -> Result<bool, String> {
        let slice = |t: Ty| matches!(t.kind().rigid(), Some(RigidTy::Slice(_)));
        if !place.projection.is_empty() || !is_ref_ty(to) || !slice(peel_refs(to)) {
            return Ok(false);
        }
        let Some(alias) = operand_place(op)
            .map(|p| self.alias_of_place(p))
            .transpose()?
            .flatten()
        else {
            return Ok(false);
        };
        self.set_alias(place.local, alias);
        Ok(true)
    }

    /// The length of the array behind a slice reference. It is part of the
    /// type, so reading it is not an access to the array.
    pub(super) fn array_ref_len(&self, arg: &Operand) -> Result<Expr, String> {
        let alias = operand_place(arg)
            .map(|p| self.alias_of_place(p))
            .transpose()?
            .flatten();
        let array = match alias {
            Some(Alias::Field(field)) => Some(self.field_ty(&field)?),
            Some(Alias::RefLocal(l)) => map_value_ty(self.body.locals()[l].ty),
            _ => None,
        };
        let Some(Type::Array { len, .. }) = array else {
            return Err("len() is only modelled on fixed-size arrays".into());
        };
        let usize_ty = Type::Int {
            bits: 64,
            signed: false,
            name: None,
        };
        Ok(const_int(&usize_ty, i128::from(len)))
    }

    /// The local that a `&x` or `&mut x` argument refers to.
    fn referred_local(&self, arg: &Operand) -> Result<Option<MirLocal>, String> {
        let Some(place) = operand_place(arg) else {
            return Ok(None);
        };
        Ok(match self.alias_of_place(place)? {
            Some(Alias::RefLocal(local)) => Some(local),
            _ => None,
        })
    }

    /// A block that stores and goes on at `target`.
    fn arm(&mut self, instrs: Vec<Instr>, target: usize, span: &Span) -> u32 {
        let id = self.fresh_synth();
        self.blocks.push(Block {
            id,
            instrs,
            term: Terminator::Jump {
                target: jump(target),
                span: span.clone(),
            },
        });
        id
    }

    fn exact(
        &mut self,
        op: BinOp,
        ty: &Type,
        l: Expr,
        r: Expr,
        span: &Span,
        instrs: &mut Vec<Instr>,
    ) -> Result<Exact, String> {
        let Type::Int { bits, signed, .. } = *ty else {
            return Err("integer method on a value that is not an integer".into());
        };
        if bits > 64 {
            return Err("checked_* and saturating_* on 128-bit integers are not modelled".into());
        }
        if bits >= 32 {
            return Ok(self.exact_wide(op, ty, signed, l, r, span, instrs));
        }
        let wide = tag_ty();
        let widen = |e: Expr| Expr::Convert {
            to: wide.clone(),
            operand: Box::new(e),
        };
        let value = binary(op, &wide, widen(l), widen(r));
        let value = self.bind(&wide, value, span, instrs);
        let (lo, hi) = ty.int_range().ok_or("integer type has no range")?;
        Ok(Exact {
            below: Some(binary(
                BinOp::Lt,
                &wide,
                value.clone(),
                const_int(&wide, lo),
            )),
            above: Some(binary(
                BinOp::Gt,
                &wide,
                value.clone(),
                const_int(&wide, hi),
            )),
            value: Expr::Convert {
                to: ty.clone(),
                operand: Box::new(value),
            },
        })
    }

    /// For 32 and 64 bits the limits of the type are numbers that TLC cannot
    /// hold, so the conditions look at the wrapped result instead. They always
    /// use it where an overflow is possible: a result that TLC cannot hold
    /// then stops the run, and is not taken for one that fits.
    #[allow(clippy::too_many_arguments)]
    fn exact_wide(
        &mut self,
        op: BinOp,
        ty: &Type,
        signed: bool,
        l: Expr,
        r: Expr,
        span: &Span,
        instrs: &mut Vec<Instr>,
    ) -> Exact {
        let wrapped = wrapping_expr(op, ty.clone(), l.clone(), r.clone());
        if op == BinOp::Sub && !signed {
            // Below zero there is no value to compute, so it is not bound
            // here but used where it is known to fit.
            return Exact {
                value: wrapped,
                below: Some(binary(BinOp::Lt, ty, l, r)),
                above: None,
            };
        }
        let value = self.bind(ty, wrapped, span, instrs);
        let negative = |e: &Expr| binary(BinOp::Lt, ty, e.clone(), zero(ty));
        let positive = |e: &Expr| binary(BinOp::Ge, ty, e.clone(), zero(ty));
        let (below, above) = match (op, signed) {
            (BinOp::Add, false) => (None, Some(binary(BinOp::Lt, ty, value.clone(), l))),
            (BinOp::Mul, false) => (None, Some(mul_overflow(ty, l, r))),
            (BinOp::Mul, true) => {
                let same = |op| binary(op, &Type::Bool, negative(&l), negative(&r));
                let overflow = mul_overflow(ty, l.clone(), r.clone());
                (
                    Some(and(same(BinOp::Ne), overflow.clone())),
                    Some(and(same(BinOp::Eq), overflow)),
                )
            }
            // A sum overflows when both sides have a sign and the result has
            // the other one. `l - r` is `l + (-r)`.
            _ => {
                let (r_low, r_high) = if op == BinOp::Sub {
                    (positive(&r), negative(&r))
                } else {
                    (negative(&r), positive(&r))
                };
                (
                    Some(and(and(negative(&l), r_low), positive(&value))),
                    Some(and(and(positive(&l), r_high), negative(&value))),
                )
            }
        };
        Exact {
            value,
            below,
            above,
        }
    }

    fn bind(&mut self, ty: &Type, value: Expr, span: &Span, instrs: &mut Vec<Instr>) -> Expr {
        let dst = self.fresh_reg(ty.clone());
        instrs.push(Instr {
            kind: InstrKind::Let {
                dst: dst.clone(),
                value,
            },
            span: span.clone(),
        });
        Expr::Reg { id: dst }
    }

    /// `checked_*` and `saturating_*`.
    #[allow(clippy::too_many_arguments)]
    fn bounded_method(
        &mut self,
        op: BinOp,
        saturating: bool,
        args: &[Operand],
        dest: &MirPlace,
        target: usize,
        span: &Span,
        instrs: &mut Vec<Instr>,
    ) -> Result<Terminator, String> {
        let [l, r] = args else {
            return Err("integer method with unexpected arity".into());
        };
        let ty = self.operand_ir_ty(l)?;
        let (l, r) = (
            self.operand_expr(l, instrs, span)?,
            self.operand_expr(r, instrs, span)?,
        );
        let exact = self.exact(op, &ty, l, r, span, instrs)?;
        let store = |this: &mut Self, value: Option<Expr>| -> Result<u32, String> {
            let mut out = Vec::new();
            match value {
                Some(v) if saturating => this.write_place(dest, v, span.clone(), &mut out)?,
                Some(v) => {
                    let parts = vec![("tag", const_int(&tag_ty(), 1)), ("val", v)];
                    this.store_shape(dest, parts, span, &mut out)?;
                }
                None => this.store_shape(dest, vec![], span, &mut out)?,
            }
            Ok(this.arm(out, target, span))
        };
        let bound = |high| saturating.then(|| limit(&ty, high)).transpose();
        let mut next = store(self, Some(exact.value))?;
        let mut term = Terminator::Jump {
            target: to_block(next),
            span: span.clone(),
        };
        for (cond, value) in [(exact.above, bound(true)?), (exact.below, bound(false)?)] {
            let Some(cond) = cond else { continue };
            if let Terminator::Branch { .. } = term {
                next = self.fresh_synth();
                self.blocks.push(Block {
                    id: next,
                    instrs: vec![],
                    term,
                });
            }
            let out = store(self, value)?;
            term = Terminator::Branch {
                cond,
                then_target: to_block(out),
                else_target: to_block(next),
                span: span.clone(),
            };
        }
        Ok(term)
    }

    /// `Iterator::next` on a range.
    fn range_next(
        &mut self,
        range: MirLocal,
        dest: &MirPlace,
        target: usize,
        span: &Span,
        instrs: &mut Vec<Instr>,
    ) -> Result<Terminator, String> {
        let (value, inclusive) = match self.local_shape(range) {
            Some(Shape::Range(v)) => (v, false),
            Some(Shape::RangeInclusive(v)) => (v, true),
            _ => return Err("Iterator::next is only modelled on integer ranges".into()),
        };
        let ty = integer(value).ok_or("a range of values that are not integers")?;
        let start = self.load_part(range, "start", span, instrs)?;
        let end = self.load_part(range, "end", span, instrs)?;
        let more = binary(BinOp::Lt, &ty, start.clone(), end.clone());
        let some = |v: &Expr| vec![("tag", const_int(&tag_ty(), 1)), ("val", v.clone())];

        let mut out = Vec::new();
        self.store_shape(dest, vec![], span, &mut out)?;
        let none = self.arm(out, target, span);

        let mut out = Vec::new();
        let next = wrapping_expr(BinOp::Add, ty.clone(), start.clone(), const_int(&ty, 1));
        self.store_part(range, "start", next, span, &mut out);
        self.store_shape(dest, some(&start), span, &mut out)?;
        let step = self.arm(out, target, span);

        let branch = |cond: Expr, yes: u32, no: u32| Terminator::Branch {
            cond,
            then_target: to_block(yes),
            else_target: to_block(no),
            span: span.clone(),
        };
        if !inclusive {
            return Ok(branch(more, step, none));
        }
        let done = self.load_part(range, "done", span, instrs)?;
        let mut out = Vec::new();
        self.store_part(range, "done", boolean(true), span, &mut out);
        self.store_shape(dest, some(&start), span, &mut out)?;
        let last = self.arm(out, target, span);
        let is_last = self.fresh_synth();
        self.blocks.push(Block {
            id: is_last,
            instrs: vec![],
            term: branch(binary(BinOp::Eq, &ty, start, end), last, none),
        });
        let running = self.fresh_synth();
        self.blocks.push(Block {
            id: running,
            instrs: vec![],
            term: branch(more, step, is_last),
        });
        Ok(branch(done, none, running))
    }

    /// `dest = Err(error)` for `Result<(), E>`, whose variant has to be known:
    /// one branch for each.
    fn store_error(
        &mut self,
        dest: &MirPlace,
        error: Expr,
        target: usize,
        span: &Span,
    ) -> Result<Terminator, String> {
        let dest_ty = self.body.locals()[dest.local].ty;
        let def = result_error_enum(dest_ty)?;
        let ty = result_error_ir(dest_ty)?;
        let mut next = self.fresh_synth();
        self.blocks.push(Block {
            id: next,
            instrs: vec![],
            term: Terminator::Panic {
                message: "error discriminant is not a variant".into(),
                span: span.clone(),
            },
        });
        let mut term = None;
        for v in def.variants() {
            if let Some(term) = term.take() {
                next = self.fresh_synth();
                self.blocks.push(Block {
                    id: next,
                    instrs: vec![],
                    term,
                });
            }
            let mut out = Vec::new();
            let name = Expr::Const {
                value: Value::Error(Some(v.name())),
                ty: Type::Error,
            };
            self.write_place(dest, name, span.clone(), &mut out)?;
            let arm = self.arm(out, target, span);
            let discr = const_int(&ty, discr_of(def, v.idx())?);
            term = Some(Terminator::Branch {
                cond: binary(BinOp::Eq, &ty, error.clone(), discr),
                then_target: to_block(arm),
                else_target: to_block(next),
                span: span.clone(),
            });
        }
        term.ok_or_else(|| "error enum has no variants".into())
    }

    /// Calls that take or make these values. `None` means that the call is
    /// not one of them.
    pub(super) fn shape_call(
        &mut self,
        func: &Operand,
        args: &[Operand],
        dest: &MirPlace,
        target: Option<usize>,
        span: &Span,
        instrs: &mut Vec<Instr>,
    ) -> Result<Option<Terminator>, String> {
        let def = callee_def(func)?;
        let (Some(target), true) = (target, is_std_crate(def)) else {
            return Ok(None);
        };
        let method = path_last(&def.name());
        let parent = parent_last(def).unwrap_or_default();
        let first = args
            .first()
            .map(|a| a.ty(self.body.locals()))
            .transpose()
            .map_err(|e| format!("operand type: {e}"))?;
        let go_on = Some(Terminator::Jump {
            target: jump(target),
            span: span.clone(),
        });

        if let Some((op, saturating)) = first.and_then(|t| bounded_kind(t, &method)) {
            return self
                .bounded_method(op, saturating, args, dest, target, span, instrs)
                .map(Some);
        }
        if method == "len"
            && args.len() == 1
            && first.is_some_and(|t| matches!(peel_refs(t).kind().rigid(), Some(RigidTy::Slice(_))))
        {
            let len = self.array_ref_len(&args[0])?;
            self.write_place(dest, len, span.clone(), instrs)?;
            return Ok(go_on);
        }

        // By value, or behind a reference for `is_some` and `next`.
        let by_value = args
            .first()
            .and_then(operand_place)
            .filter(|p| p.projection.is_empty())
            .map(|p| p.local);
        let by_ref = match args.first() {
            Some(arg) if first.is_some_and(is_ref_ty) => self.referred_local(arg)?,
            _ => None,
        };
        let shape = by_value.and_then(|l| self.local_shape(l));
        let tag = |v| ("tag", const_int(&tag_ty(), v));
        let is_tag = |t: Expr, v| binary(BinOp::Eq, &tag_ty(), t, const_int(&tag_ty(), v));

        match (parent.as_str(), method.as_str()) {
            ("RangeInclusive", "new") if args.len() == 2 => {
                let start = self.operand_expr(&args[0], instrs, span)?;
                let end = self.operand_expr(&args[1], instrs, span)?;
                self.store_shape(dest, vec![("start", start), ("end", end)], span, instrs)?;
                Ok(go_on)
            }
            ("IntoIterator", "into_iter") => {
                let (Some(from), Some(Shape::Range(_) | Shape::RangeInclusive(_))) =
                    (by_value, shape)
                else {
                    return Err("`for` is only modelled over integer ranges".into());
                };
                self.require_std(func)?;
                self.copy_shape(dest, from, span, instrs)?;
                Ok(go_on)
            }
            ("Iterator", "next") => {
                let Some(range) = by_ref else {
                    return Err("Iterator::next is only modelled on integer ranges".into());
                };
                self.require_std(func)?;
                self.range_next(range, dest, target, span, instrs).map(Some)
            }
            ("Option", "is_some" | "is_none") | ("Result", "is_ok" | "is_err") => {
                let Some(local) = by_ref.filter(|l| {
                    matches!(
                        self.local_shape(*l),
                        Some(Shape::Option(_) | Shape::Result(..))
                    )
                }) else {
                    return Ok(None);
                };
                let value = self.load_part(local, "tag", span, instrs)?;
                let wanted = i128::from(matches!(method.as_str(), "is_some" | "is_err"));
                self.write_place(dest, is_tag(value, wanted), span.clone(), instrs)?;
                Ok(go_on)
            }
            ("Option" | "Result", "unwrap" | "expect" | "unwrap_or") => {
                let (Some(from), Some(shape @ (Shape::Option(_) | Shape::Result(..)))) =
                    (by_value, shape)
                else {
                    return Ok(None); // a mutex guard
                };
                let present = i128::from(matches!(shape, Shape::Option(_)));
                let found = is_tag(self.load_part(from, "tag", span, instrs)?, present);
                let value = self.load_part(from, "val", span, instrs)?;
                if method == "unwrap_or" {
                    let other = self.operand_expr(&args[1], instrs, span)?;
                    let mut out = Vec::new();
                    self.write_place(dest, value, span.clone(), &mut out)?;
                    let yes = self.arm(out, target, span);
                    let mut out = Vec::new();
                    self.write_place(dest, other, span.clone(), &mut out)?;
                    let no = self.arm(out, target, span);
                    return Ok(Some(Terminator::Branch {
                        cond: found,
                        then_target: to_block(yes),
                        else_target: to_block(no),
                        span: span.clone(),
                    }));
                }
                let message = match (method.as_str(), shape) {
                    ("expect", _) => args
                        .get(1)
                        .and_then(|m| self.constant_text(m))
                        .ok_or("the message of expect() is not a constant string")?,
                    (_, Shape::Option(_)) => "called `Option::unwrap()` on a `None` value".into(),
                    _ => "called `Result::unwrap()` on an `Err` value".into(),
                };
                instrs.push(Instr {
                    kind: InstrKind::PanicIf {
                        cond: Expr::Unary {
                            op: UnOp::Not,
                            ty: Type::Bool,
                            operand: Box::new(found),
                        },
                        message,
                    },
                    span: span.clone(),
                });
                self.write_place(dest, value, span.clone(), instrs)?;
                Ok(go_on)
            }
            ("Option", "ok_or") => {
                let (Some(from), Some(Shape::Option(_))) = (by_value, shape) else {
                    return Ok(None);
                };
                let error = self.operand_expr(&args[1], instrs, span)?;
                let found = is_tag(self.load_part(from, "tag", span, instrs)?, 1);
                let value = self.load_part(from, "val", span, instrs)?;
                let mut out = Vec::new();
                self.store_shape(dest, vec![tag(0), ("val", value)], span, &mut out)?;
                let ok = self.arm(out, target, span);
                let mut out = Vec::new();
                self.store_shape(dest, vec![tag(1), ("err", error)], span, &mut out)?;
                let err = self.arm(out, target, span);
                Ok(Some(Terminator::Branch {
                    cond: found,
                    then_target: to_block(ok),
                    else_target: to_block(err),
                    span: span.clone(),
                }))
            }
            ("Try", "branch") => {
                let Some(from) = by_value else {
                    return Ok(None);
                };
                let from_ty = self.body.locals()[from].ty;
                let mut values = Vec::new();
                if is_result_unit(from_ty) {
                    let error = result_error_ir(from_ty)?;
                    values.push((
                        "tag",
                        self.load_id(result_tag_id(from), tag_ty(), span, instrs),
                    ));
                    values.push((
                        "err",
                        self.load_id(result_payload_id(from), error, span, instrs),
                    ));
                } else if let Some(Shape::Result(..)) = shape {
                    for part in ["tag", "val", "err"] {
                        values.push((part, self.load_part(from, part, span, instrs)?));
                    }
                } else {
                    return Err(
                        "`?` is only modelled on a Result with a fieldless error enum".into(),
                    );
                }
                self.require_std(func)?;
                self.store_shape(dest, values, span, instrs)?;
                Ok(go_on)
            }
            ("FromResidual", "from_residual") => {
                let Some(Shape::Residual(error)) = first.and_then(shape_of) else {
                    return Err("`?` is only modelled in a function that returns a Result".into());
                };
                self.require_std(func)?;
                let dest_ty = self.body.locals()[dest.local].ty;
                let to = std_adt(dest_ty, "Result", "result").and_then(|a| a.get(1).copied());
                // The same type converts with the identity of the standard
                // library. Any other `From` is code of the crate.
                if !dest.projection.is_empty() || to != Some(error) {
                    return Err("`?` that converts the error with From is not modelled".into());
                }
                let value = match by_value {
                    Some(from) => self.load_part(from, "err", span, instrs)?,
                    None => only_variant(error)?,
                };
                if is_result_unit(dest_ty) {
                    return self.store_error(dest, value, target, span).map(Some);
                }
                self.store_shape(dest, vec![tag(1), ("err", value)], span, instrs)?;
                Ok(go_on)
            }
            _ => Ok(None),
        }
    }

    /// Remember `place = "text"`. The text can only be a message, and only if
    /// nothing else is ever assigned to the same place.
    pub(super) fn assign_text(&mut self, place: &MirPlace, rv: &Rvalue) -> Result<bool, String> {
        let Rvalue::Use(op @ Operand::Constant(_), _) = rv else {
            return Ok(false);
        };
        let (true, Some(text)) = (place.projection.is_empty(), const_str(op)) else {
            return Ok(false);
        };
        if self.panic_msgs.insert(place.local, text).is_some() {
            return Err("a string assigned on more than one path is not modelled".into());
        }
        Ok(true)
    }

    fn constant_text(&self, op: &Operand) -> Option<String> {
        const_str(op).or_else(|| {
            let place = operand_place(op).filter(|p| p.projection.is_empty())?;
            self.panic_msgs.get(&place.local).cloned()
        })
    }

    fn require_std(&self, func: &Operand) -> Result<(), String> {
        if selected_impl_is_std(self.tcx, func)? {
            return Ok(());
        }
        Err("this trait is modelled only for the standard library implementation".into())
    }
}

fn bounded_kind(receiver: Ty, method: &str) -> Option<(BinOp, bool)> {
    integer(receiver)?;
    Some(match method {
        "checked_add" => (BinOp::Add, false),
        "checked_sub" => (BinOp::Sub, false),
        "checked_mul" => (BinOp::Mul, false),
        "saturating_add" => (BinOp::Add, true),
        "saturating_sub" => (BinOp::Sub, true),
        "saturating_mul" => (BinOp::Mul, true),
        _ => return None,
    })
}
