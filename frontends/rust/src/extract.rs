//! Translate rustc_public MIR of one type's methods into IR protocol v2.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use potoca_ir::{
    BinOp, Block, Constant, Diagnostic, ErrorDecl, Expr, Field, FieldKind, Instr, InstrKind, Local,
    Module, PROTOCOL_VERSION, Param, Place as IrPlace, Procedure, Register, Severity, Span,
    StateType, Target, Terminator, Type, UnOp, Value,
};
use rustc_public::mir::{
    AggregateKind, AssertMessage, BinOp as MirBinOp, Body, ConstOperand, Local as MirLocal,
    Operand, Place as MirPlace, ProjectionElem, Rvalue, StatementKind, TerminatorKind,
    UnOp as MirUnOp,
};
use rustc_public::ty::{
    AdtDef, AdtKind, ConstantKind, FnDef, IntTy, RigidTy, Span as MirSpan, Ty, TyConstKind, UintTy,
};
use rustc_public::{CrateDef, CrateDefType, local_crate};

pub struct ExtractRequest {
    pub dir: PathBuf,
    pub module: String,
    pub type_name: String,
    pub methods: Vec<String>,
    pub profile: String,
    pub crate_name: String,
    pub edition: String,
}

pub fn extract_module(req: &ExtractRequest) -> Result<Module, String> {
    let krate = local_crate();
    let mut diags = Vec::new();
    let type_def = find_type(&req.module, &req.type_name).ok_or_else(|| {
        format!(
            "type {}::{} was not found in crate {}",
            req.module, req.type_name, krate.name
        )
    })?;
    if type_def.kind() != AdtKind::Struct {
        return Err(format!("{} is not a struct", req.type_name));
    }

    let mut constants = Vec::new();
    let mut errors = Vec::new();
    let (fields, flatten) = state_fields(type_def, &req.dir, &mut diags)?;
    let field_enums: Vec<String> = fields
        .iter()
        .filter_map(|f| match &f.kind {
            FieldKind::Data {
                ty: Type::Int { name: Some(n), .. },
            } => Some(n.clone()),
            _ => None,
        })
        .collect();
    collect_enums_and_errors_in(
        &req.dir,
        Some(&req.module),
        &field_enums,
        &mut constants,
        &mut errors,
    );
    diags.push(Diagnostic {
        code: "rust.assumption.profile".into(),
        severity: Severity::Note,
        message: req.profile.clone(),
        span: span_of(type_def.span(), &req.dir),
        procedure: None,
    });
    let mut procedures = Vec::new();
    let wanted: Vec<String> = if req.methods.is_empty() {
        method_names(&req.module, &req.type_name)
    } else {
        req.methods.clone()
    };
    for name in &wanted {
        match find_method(&req.module, &req.type_name, name) {
            Some(item) => {
                let proc =
                    translate_method(req, name, item, type_def, &flatten, &mut diags, &mut errors);
                procedures.push(proc);
            }
            None => {
                diags.push(diag(
                    "rust.unsupported.method",
                    format!("method {name} was not found on {}", req.type_name),
                    span_of(type_def.span(), &req.dir),
                    Some(name.clone()),
                ));
            }
        }
    }

    Ok(Module {
        protocol_version: PROTOCOL_VERSION,
        language: "rust".into(),
        package: req.module.clone(),
        package_name: req.crate_name.clone(),
        package_dir: ".".into(),
        source_hash: source_hash(&req.dir)?,
        state: StateType {
            name: req.type_name.clone(),
            fields,
            span: span_of(type_def.span(), &req.dir),
        },
        procedures,
        constants,
        errors,
        diagnostics: diags,
    })
}

#[derive(Clone, Debug)]
struct Flatten {
    /// Mutex field on the target type, if the state lives behind `Mutex<Inner>`.
    mutex: Option<String>,
    /// Map from inner (or direct) field index to IR field name.
    data: BTreeMap<usize, String>,
    inner_name: Option<String>,
}

fn state_fields(
    def: AdtDef,
    dir: &Path,
    diags: &mut Vec<Diagnostic>,
) -> Result<(Vec<Field>, Flatten), String> {
    let variant = def
        .variants()
        .into_iter()
        .next()
        .ok_or("struct has no variant")?;
    let mut fields = Vec::new();
    let mut flatten = Flatten {
        mutex: None,
        data: BTreeMap::new(),
        inner_name: None,
    };
    let raw = variant.fields();
    let mut mutex_inner: Option<(usize, AdtDef, String)> = None;
    for (i, f) in raw.iter().enumerate() {
        if let Some(inner) = mutex_inner_ty(f.ty()) {
            if mutex_inner.is_some() {
                diags.push(diag(
                    "rust.unmodelled.field",
                    format!(
                        "field {} : more than one Mutex field is not modelled",
                        f.name
                    ),
                    span_of(f.span(), dir),
                    None,
                ));
                continue;
            }
            mutex_inner = Some((i, inner, f.name.clone()));
        }
    }
    if let Some((_, inner, mutex_name)) = mutex_inner {
        flatten.mutex = Some(mutex_name.clone());
        flatten.inner_name = Some(inner.name());
        fields.push(Field {
            name: mutex_name,
            kind: FieldKind::Mutex,
            atomic: false,
            span: span_of(def.span(), dir),
        });
        let inner_fields = inner
            .variants()
            .into_iter()
            .next()
            .ok_or("Mutex inner type has no fields")?
            .fields();
        for (i, f) in inner_fields.iter().enumerate() {
            match map_data_ty(f.ty()) {
                Some(ty) => {
                    flatten.data.insert(i, f.name.clone());
                    fields.push(Field {
                        name: f.name.clone(),
                        kind: FieldKind::Data { ty },
                        atomic: false,
                        span: span_of(f.span(), dir),
                    });
                }
                None => diags.push(diag(
                    "rust.unmodelled.field",
                    format!("field {} has a type outside the supported subset", f.name),
                    span_of(f.span(), dir),
                    None,
                )),
            }
        }
        return Ok((fields, flatten));
    }
    for (i, f) in raw.iter().enumerate() {
        match map_data_ty(f.ty()) {
            Some(ty) => {
                flatten.data.insert(i, f.name.clone());
                fields.push(Field {
                    name: f.name.clone(),
                    kind: FieldKind::Data { ty },
                    atomic: false,
                    span: span_of(f.span(), dir),
                });
            }
            None => diags.push(diag(
                "rust.unmodelled.field",
                format!("field {} has a type outside the supported subset", f.name),
                span_of(f.span(), dir),
                None,
            )),
        }
    }
    Ok((fields, flatten))
}

fn translate_method(
    req: &ExtractRequest,
    name: &str,
    item: FnDef,
    type_def: AdtDef,
    flatten: &Flatten,
    diags: &mut Vec<Diagnostic>,
    errors: &mut Vec<ErrorDecl>,
) -> Procedure {
    let span = span_of(item.span(), &req.dir);
    let unsupported = |msg: String, _diags: &mut Vec<Diagnostic>| Procedure {
        name: name.into(),
        params: vec![],
        results: vec![],
        locals: vec![],
        registers: vec![],
        blocks: vec![Block {
            id: 0,
            instrs: vec![],
            term: Terminator::Panic {
                message: msg.clone(),
                span: span.clone(),
            },
        }],
        span: span.clone(),
        supported: false,
        calls: vec![],
        defers_effects: false,
        unordered_reads: vec![],
    };
    let Some(body) = item.body() else {
        diags.push(diag(
            "rust.unsupported.method",
            format!("method {name} has no MIR body"),
            span.clone(),
            Some(name.into()),
        ));
        return unsupported(format!("method {name} has no MIR body"), diags);
    };
    match Translator::new(req, name, &body, type_def, flatten, errors).run() {
        Ok(proc) => proc,
        Err(e) => {
            diags.push(diag(
                "rust.unsupported.construct",
                e.clone(),
                span.clone(),
                Some(name.into()),
            ));
            unsupported(e, diags)
        }
    }
}

struct Translator<'a> {
    req: &'a ExtractRequest,
    name: &'a str,
    body: &'a Body,
    type_def: AdtDef,
    flatten: &'a Flatten,
    errors: &'a mut Vec<ErrorDecl>,
    locals: Vec<Local>,
    registers: Vec<Register>,
    blocks: Vec<Block>,
    aliases: HashMap<MirLocal, Alias>,
    const_refs: HashMap<MirLocal, Expr>,
    next_reg: u32,
}

#[derive(Clone, Debug)]
enum Alias {
    SelfRef,
    MutexRef(String),
    Guard(String),
    InnerRef,
    Field(String),
    #[allow(dead_code)]
    RefLocal(MirLocal),
}

impl<'a> Translator<'a> {
    fn new(
        req: &'a ExtractRequest,
        name: &'a str,
        body: &'a Body,
        type_def: AdtDef,
        flatten: &'a Flatten,
        errors: &'a mut Vec<ErrorDecl>,
    ) -> Self {
        Translator {
            req,
            name,
            body,
            type_def,
            flatten,
            errors,
            locals: Vec::new(),
            registers: Vec::new(),
            blocks: Vec::new(),
            aliases: HashMap::new(),
            const_refs: HashMap::new(),
            next_reg: 0,
        }
    }

    fn run(mut self) -> Result<Procedure, String> {
        self.check_receiver()?;
        self.declare_locals()?;
        self.aliases.insert(1, Alias::SelfRef);
        for (i, bb) in self.body.blocks.iter().enumerate() {
            let mut instrs = Vec::new();
            for st in &bb.statements {
                self.stmt(st, &mut instrs)?;
            }
            let term = self.term(&bb.terminator, &mut instrs)?;
            self.blocks.push(Block {
                id: i as u32,
                instrs,
                term,
            });
        }
        let params = self.params()?;
        let results = self.results()?;
        self.remap_synthetic_blocks();
        Ok(Procedure {
            name: self.name.into(),
            params,
            results,
            locals: self.locals,
            registers: self.registers,
            blocks: self.blocks,
            span: span_of(self.body.span, &self.req.dir),
            supported: true,
            calls: vec![],
            defers_effects: false,
            unordered_reads: vec![],
        })
    }

    fn remap_synthetic_blocks(&mut self) {
        let mut map = HashMap::new();
        let mut next = self.body.blocks.len() as u32;
        for b in &self.blocks {
            if b.id >= 10_000 {
                map.insert(b.id, next);
                next += 1;
            }
        }
        if map.is_empty() {
            return;
        }
        for b in &mut self.blocks {
            if let Some(&id) = map.get(&b.id) {
                b.id = id;
            }
            rewrite_term(&mut b.term, &map);
        }
        self.blocks.sort_by_key(|b| b.id);
    }

    fn check_receiver(&self) -> Result<(), String> {
        let args = self.body.arg_locals();
        if args.is_empty() {
            return Err(format!("{} has no receiver", self.name));
        }
        let ty = args[0].ty;
        match ty.kind().rigid() {
            Some(RigidTy::Ref(_, inner, _))
                if adt_of(*inner).map(|d| d == self.type_def).unwrap_or(false) =>
            {
                Ok(())
            }
            _ => Err(format!(
                "{} must take &self or &mut self; value receivers are not supported",
                self.name
            )),
        }
    }

    fn declare_locals(&mut self) -> Result<(), String> {
        for (i, decl) in self.body.locals().iter().enumerate() {
            if i == 0 {
                continue;
            }
            if i <= self.body.arg_locals().len() {
                continue;
            }
            if is_ref_ty(decl.ty) || is_mutexish(decl.ty) {
                continue;
            }
            if decl.ty.kind().is_unit() {
                continue;
            }
            if is_result_unit(decl.ty) {
                self.locals.push(Local {
                    id: local_id(i),
                    name: local_id(i),
                    ty: Type::Error,
                });
                continue;
            }
            if let Some(ty) = map_value_ty(decl.ty) {
                self.locals.push(Local {
                    id: local_id(i),
                    name: local_id(i),
                    ty,
                });
            } else if is_tuple_ty(decl.ty) {
                for (k, fty) in tuple_fields(decl.ty).into_iter().enumerate() {
                    let ty = map_value_ty(fty)
                        .ok_or_else(|| format!("tuple local {i} has an unsupported field type"))?;
                    self.locals.push(Local {
                        id: tuple_id(i, k),
                        name: tuple_id(i, k),
                        ty,
                    });
                }
            }
        }
        Ok(())
    }

    fn params(&self) -> Result<Vec<Param>, String> {
        let mut names = HashMap::new();
        for info in &self.body.var_debug_info {
            if let (Some(_idx), Some(local)) = (info.argument_index, info.local()) {
                names.insert(local, info.name.clone());
            }
        }
        let mut params = Vec::new();
        for (i, decl) in self.body.arg_locals().iter().enumerate() {
            if i == 0 {
                continue;
            }
            let local = i + 1;
            let ty = map_param_ty(decl.ty).ok_or_else(|| {
                format!(
                    "parameter {} of {} has a type outside the supported subset",
                    i, self.name
                )
            })?;
            let name = names
                .get(&local)
                .cloned()
                .unwrap_or_else(|| format!("arg{i}"));
            params.push(Param { name, ty });
        }
        Ok(params)
    }

    fn results(&mut self) -> Result<Vec<Type>, String> {
        let ty = self.body.locals()[0].ty;
        if ty.kind().is_unit() {
            return Ok(vec![]);
        }
        if is_result_unit(ty) {
            self.record_result_errors(ty);
            if !self.locals.iter().any(|l| l.id == local_id(0)) {
                self.locals.push(Local {
                    id: local_id(0),
                    name: local_id(0),
                    ty: Type::Error,
                });
            }
            return Ok(vec![Type::Error]);
        }
        if let Some(t) = map_value_ty(ty) {
            if !self.locals.iter().any(|l| l.id == local_id(0)) {
                self.locals.push(Local {
                    id: local_id(0),
                    name: local_id(0),
                    ty: t.clone(),
                });
            }
            return Ok(vec![t]);
        }
        Err(format!(
            "return type of {} is outside the supported subset",
            self.name
        ))
    }

    fn record_result_errors(&mut self, ty: Ty) {
        let Some(RigidTy::Adt(_, args)) = ty.kind().rigid().cloned() else {
            return;
        };
        let Some(err_ty) = args.0.get(1).and_then(|a| a.ty()) else {
            return;
        };
        let Some(def) = adt_of(*err_ty) else {
            return;
        };
        for v in def.variants() {
            let id = v.name();
            if self.errors.iter().any(|e| e.id == id) {
                continue;
            }
            self.errors.push(ErrorDecl {
                id: id.clone(),
                message: Some(id),
                span: span_of(def.span(), &self.req.dir),
            });
        }
    }

    fn stmt(
        &mut self,
        st: &rustc_public::mir::Statement,
        instrs: &mut Vec<Instr>,
    ) -> Result<(), String> {
        let span = span_or(
            st.source_info.span,
            &self.req.dir,
            &span_of(self.body.span, &self.req.dir),
        );
        match &st.kind {
            StatementKind::Assign(place, rv) => self.assign(place, rv, span, instrs),
            StatementKind::PlaceMention(place) => {
                // An unused `arr[i]` still panics when `i` is out of range.
                if self.shared_index(place, instrs, &span)?.is_some() {
                    let _ = self.read_place(place, instrs, &span)?;
                }
                Ok(())
            }
            StatementKind::StorageLive(_)
            | StatementKind::StorageDead(_)
            | StatementKind::Nop
            | StatementKind::FakeRead(_, _)
            | StatementKind::ConstEvalCounter
            | StatementKind::AscribeUserType { .. } => Ok(()),
            StatementKind::SetDiscriminant { .. } => Err("SetDiscriminant is not supported".into()),
            StatementKind::Intrinsic(_) | StatementKind::Coverage(_) => {
                Err(format!("unsupported statement {:?}", st.kind))
            }
        }
    }

    fn assign(
        &mut self,
        place: &MirPlace,
        rv: &Rvalue,
        span: Span,
        instrs: &mut Vec<Instr>,
    ) -> Result<(), String> {
        if place.projection.is_empty() {
            if let Rvalue::Ref(_, _, src) = rv
                && let Some(alias) = self.alias_of_place(src)?
            {
                self.aliases.insert(place.local, alias);
                return Ok(());
            }
            let dest_ty = self.body.locals()[place.local].ty;
            let dest_holds_ref = is_ref_ty(dest_ty) || is_mutexish(dest_ty);
            if dest_holds_ref {
                let src_place = match rv {
                    Rvalue::Use(Operand::Copy(p) | Operand::Move(p), _) => Some(p),
                    Rvalue::CopyForDeref(p) => Some(p),
                    _ => None,
                };
                if let Some(p) = src_place
                    && let Some(alias) = self.alias_of_place(p)?
                {
                    self.aliases.insert(place.local, alias);
                    return Ok(());
                }
            }
        }
        match rv {
            Rvalue::Ref(_, _, src) => {
                if place.projection.is_empty()
                    && let Some(alias) = self.alias_of_place(src)?
                {
                    self.aliases.insert(place.local, alias);
                    return Ok(());
                }
                Err("reference to an unmodelled place".into())
            }
            Rvalue::Use(op, _) => {
                let value = self.operand_expr(op, instrs, &span)?;
                self.write_place(place, value, span, instrs)
            }
            Rvalue::CopyForDeref(p) => {
                let value = self.read_place(p, instrs, &span)?;
                self.write_place(place, value, span, instrs)
            }
            Rvalue::BinaryOp(op, lhs, rhs) => {
                let l = self.operand_expr(lhs, instrs, &span)?;
                let r = self.operand_expr(rhs, instrs, &span)?;
                let value = self.binop(*op, l, r, lhs, rhs)?;
                self.write_place(place, value, span, instrs)
            }
            Rvalue::CheckedBinaryOp(op, lhs, rhs) => {
                let l = self.operand_expr(lhs, instrs, &span)?;
                let r = self.operand_expr(rhs, instrs, &span)?;
                let ty = self.operand_ir_ty(lhs)?;
                let arith = map_arith(*op)?;
                let wrapped = Expr::Binary {
                    op: arith,
                    ty: ty.clone(),
                    lhs: Box::new(l.clone()),
                    rhs: Box::new(r.clone()),
                };
                let overflow = overflow_cond(*op, &ty, l, r)?;
                self.write_tuple(place, wrapped, overflow, span, instrs)
            }
            Rvalue::UnaryOp(op, arg) => {
                let v = self.operand_expr(arg, instrs, &span)?;
                let ty = self.operand_ir_ty(arg)?;
                let value = match op {
                    MirUnOp::Not => Expr::Unary {
                        op: UnOp::Not,
                        ty,
                        operand: Box::new(v),
                    },
                    MirUnOp::Neg => Expr::Unary {
                        op: UnOp::Neg,
                        ty,
                        operand: Box::new(v),
                    },
                    MirUnOp::PtrMetadata => {
                        return Err("pointer metadata is not supported".into());
                    }
                };
                self.write_place(place, value, span, instrs)
            }
            Rvalue::Discriminant(p) => {
                let v = self.read_place(p, instrs, &span)?;
                self.write_place(place, v, span, instrs)
            }
            Rvalue::Aggregate(kind, ops) => {
                let value = self.aggregate(kind, ops, instrs, &span)?;
                self.write_place(place, value, span, instrs)
            }
            Rvalue::Len(p) => {
                let value = self.array_len(p)?;
                self.write_place(place, value, span, instrs)
            }
            Rvalue::Cast(_, op, dest_ty) => {
                let v = self.operand_expr(op, instrs, &span)?;
                let to = map_value_ty(*dest_ty)
                    .ok_or_else(|| "cast to an unsupported type".to_string())?;
                self.write_place(
                    place,
                    Expr::Convert {
                        to,
                        operand: Box::new(v),
                    },
                    span,
                    instrs,
                )
            }
            other => Err(format!("unsupported rvalue {other:?}")),
        }
    }

    fn term(
        &mut self,
        term: &rustc_public::mir::Terminator,
        instrs: &mut Vec<Instr>,
    ) -> Result<Terminator, String> {
        let span = span_or(
            term.source_info.span,
            &self.req.dir,
            &span_of(self.body.span, &self.req.dir),
        );
        match &term.kind {
            TerminatorKind::Goto { target } => Ok(Terminator::Jump {
                target: jump(*target),
                span,
            }),
            TerminatorKind::SwitchInt { discr, targets } => {
                self.switch(discr, targets, span, instrs)
            }
            TerminatorKind::Return => {
                let values = self.return_values(instrs, &span)?;
                Ok(Terminator::Return { values, span })
            }
            TerminatorKind::Unreachable => Ok(Terminator::Panic {
                message: "unreachable".into(),
                span,
            }),
            TerminatorKind::Resume | TerminatorKind::Abort => Ok(Terminator::Panic {
                message: "panic unwind".into(),
                span,
            }),
            TerminatorKind::Drop { place, target, .. } => {
                if let Some(Alias::Guard(mutex)) = self.aliases.get(&place.local).cloned() {
                    instrs.push(Instr {
                        kind: InstrKind::Unlock { mutex },
                        span: span.clone(),
                    });
                } else if !place.projection.is_empty() {
                    return Err("drop of a projected place is not supported".into());
                } else if is_mutex_guard(self.body.locals()[place.local].ty) {
                    return Err("drop of a mutex guard without a modelled lock".into());
                }
                Ok(Terminator::Jump {
                    target: jump(*target),
                    span,
                })
            }
            TerminatorKind::Assert {
                cond,
                expected,
                msg,
                target,
                ..
            } => {
                let c = self.operand_expr(cond, instrs, &span)?;
                let fail = if *expected {
                    Expr::Unary {
                        op: UnOp::Not,
                        ty: Type::Bool,
                        operand: Box::new(c),
                    }
                } else {
                    c
                };
                let message = assert_message(msg);
                instrs.push(Instr {
                    kind: InstrKind::PanicIf {
                        cond: fail,
                        message,
                    },
                    span: span.clone(),
                });
                Ok(Terminator::Jump {
                    target: jump(*target),
                    span,
                })
            }
            TerminatorKind::Call {
                func,
                args,
                destination,
                target,
                ..
            } => {
                self.call(func, args, destination, span.clone(), instrs)?;
                let Some(t) = target else {
                    return Ok(Terminator::Panic {
                        message: "diverging call".into(),
                        span,
                    });
                };
                Ok(Terminator::Jump {
                    target: jump(*t),
                    span,
                })
            }
            TerminatorKind::InlineAsm { .. } => Err("inline assembly is not supported".into()),
        }
    }

    fn call(
        &mut self,
        func: &Operand,
        args: &[Operand],
        dest: &MirPlace,
        span: Span,
        instrs: &mut Vec<Instr>,
    ) -> Result<(), String> {
        let name = callee_name(func)?;
        if name.ends_with("Mutex::<T>::lock") || name.ends_with("Mutex::lock") {
            let mutex = self.mutex_from_arg(args)?;
            instrs.push(Instr {
                kind: InstrKind::Lock {
                    mutex: mutex.clone(),
                },
                span: span.clone(),
            });
            if dest.projection.is_empty() {
                // lock returns Result<MutexGuard, PoisonError>. Keep the guard
                // identity on the destination local; unwrap is handled next.
                self.aliases.insert(dest.local, Alias::Guard(mutex));
            }
            return Ok(());
        }
        if name.ends_with("Result::<T, E>::unwrap") || name.ends_with("Result::unwrap") {
            if let Some(arg) = args.first()
                && let Some(p) = operand_place(arg)
                && let Some(Alias::Guard(m)) = self.aliases.get(&p.local).cloned()
                && dest.projection.is_empty()
            {
                self.aliases.insert(dest.local, Alias::Guard(m));
                return Ok(());
            }
            return Err("Result::unwrap is only modelled on Mutex::lock".into());
        }
        if name.ends_with("Deref::deref") || name.ends_with("DerefMut::deref_mut") {
            if let Some(arg) = args.first()
                && let Some(p) = operand_place(arg)
            {
                let alias = self.alias_of_place(p)?;
                match alias {
                    Some(Alias::Guard(_)) | Some(Alias::InnerRef) | Some(Alias::SelfRef)
                        if dest.projection.is_empty() =>
                    {
                        self.aliases.insert(dest.local, Alias::InnerRef);
                        return Ok(());
                    }
                    _ => {}
                }
            }
            return Err("Deref is only modelled on a mutex guard or the receiver".into());
        }
        if name.ends_with("PartialEq::eq") || name.ends_with("PartialEq::ne") {
            if args.len() != 2 {
                return Err("PartialEq call with unexpected arity".into());
            }
            let l = self.deref_operand(&args[0], instrs, &span)?;
            let r = self.deref_operand(&args[1], instrs, &span)?;
            let ty = self.deref_operand_ty(&args[0])?;
            let op = if name.ends_with("ne") {
                BinOp::Ne
            } else {
                BinOp::Eq
            };
            let value = Expr::Binary {
                op,
                ty,
                lhs: Box::new(l),
                rhs: Box::new(r),
            };
            return self.write_place(dest, value, span, instrs);
        }
        if let Some(kind) = wrapping_kind(&name) {
            return self.int_method(kind, args, dest, span, instrs);
        }
        Err(format!("call to {name} is outside the supported subset"))
    }

    fn int_method(
        &mut self,
        kind: IntMethod,
        args: &[Operand],
        dest: &MirPlace,
        span: Span,
        instrs: &mut Vec<Instr>,
    ) -> Result<(), String> {
        if args.len() != 2 {
            return Err("integer method with unexpected arity".into());
        }
        let l = self.operand_expr(&args[0], instrs, &span)?;
        let r = self.operand_expr(&args[1], instrs, &span)?;
        let ty = self.operand_ir_ty(&args[0])?;
        match kind {
            IntMethod::Wrapping(op) => {
                let value = Expr::Binary {
                    op,
                    ty,
                    lhs: Box::new(l),
                    rhs: Box::new(r),
                };
                self.write_place(dest, value, span, instrs)
            }
            IntMethod::Saturating(op) => {
                let value = saturating_expr(op, ty, l, r)?;
                self.write_place(dest, value, span, instrs)
            }
            IntMethod::Checked => Err(
                "checked_* returns Option, which is only modelled when the case study needs it"
                    .into(),
            ),
        }
    }

    fn mutex_from_arg(&self, args: &[Operand]) -> Result<String, String> {
        let arg = args.first().ok_or("Mutex::lock with no argument")?;
        let place = operand_place(arg).ok_or("Mutex::lock argument is not a place")?;
        match self.alias_of_place(place)? {
            Some(Alias::MutexRef(name)) => Ok(name),
            _ => Err("Mutex::lock was not applied to a mutex field of the receiver".into()),
        }
    }

    fn switch(
        &mut self,
        discr: &Operand,
        targets: &rustc_public::mir::SwitchTargets,
        span: Span,
        instrs: &mut Vec<Instr>,
    ) -> Result<Terminator, String> {
        let value = self.operand_expr(discr, instrs, &span)?;
        let ty = self.operand_ir_ty(discr)?;
        let branches: Vec<(u128, usize)> = targets.branches().collect();
        if matches!(ty, Type::Bool) && branches.len() == 1 && branches[0].0 == 0 {
            return Ok(Terminator::Branch {
                cond: value,
                then_target: jump(targets.otherwise()),
                else_target: jump(branches[0].1),
                span,
            });
        }
        // Chain equality tests. Each extra test occupies the current block's
        // terminator; remaining tests are emitted as Panic-free jumps by
        // rewriting: we only support a single extra block split when needed.
        if branches.is_empty() {
            return Ok(Terminator::Jump {
                target: jump(targets.otherwise()),
                span,
            });
        }
        if branches.len() == 1 {
            let (val, dest) = branches[0];
            let cond = Expr::Binary {
                op: BinOp::Eq,
                ty: ty.clone(),
                lhs: Box::new(value),
                rhs: Box::new(const_int(&ty, val as i128)),
            };
            return Ok(Terminator::Branch {
                cond,
                then_target: jump(dest),
                else_target: jump(targets.otherwise()),
                span,
            });
        }
        // Multi-way switch: encode as nested comparisons using the current
        // block only for the first test; later tests need extra IR blocks.
        // We append synthetic blocks after the MIR blocks.
        self.multi_switch(value, ty, &branches, targets.otherwise(), span, instrs)
    }

    fn multi_switch(
        &mut self,
        value: Expr,
        ty: Type,
        branches: &[(u128, usize)],
        otherwise: usize,
        span: Span,
        instrs: &mut Vec<Instr>,
    ) -> Result<Terminator, String> {
        // Materialize the discriminant in a register so later synthetic blocks
        // can read it.
        let reg = self.fresh_reg(ty.clone());
        instrs.push(Instr {
            kind: InstrKind::Let {
                dst: reg.clone(),
                value,
            },
            span: span.clone(),
        });
        let first = self.blocks.len() + 1; // current block not yet pushed; synthetic start after all MIR blocks
        let _ = first;
        // We cannot know the final MIR block count here easily after we already
        // started filling self.blocks. Use a high base that cannot collide:
        // synthetic ids start at 10_000 and are remapped at the end.
        let mut next_synth = 10_000 + self.blocks.len() as u32;
        let mut current_term = None;
        let mut prev_synth: Option<u32> = None;
        for (i, (val, dest)) in branches.iter().enumerate() {
            let cond = Expr::Binary {
                op: BinOp::Eq,
                ty: ty.clone(),
                lhs: Box::new(Expr::Reg { id: reg.clone() }),
                rhs: Box::new(const_int(&ty, *val as i128)),
            };
            let else_target = if i + 1 == branches.len() {
                jump(otherwise)
            } else {
                let id = next_synth;
                next_synth += 1;
                Target {
                    block: id,
                    moves: vec![],
                }
            };
            let term = Terminator::Branch {
                cond,
                then_target: jump(*dest),
                else_target,
                span: span.clone(),
            };
            if i == 0 {
                current_term = Some(term);
            } else if let Some(prev) = prev_synth {
                self.blocks.push(Block {
                    id: prev,
                    instrs: vec![],
                    term,
                });
            }
            if i + 1 != branches.len() {
                prev_synth = Some(next_synth - 1);
            }
        }
        current_term.ok_or_else(|| "empty switch".into())
    }

    fn return_values(&mut self, instrs: &mut Vec<Instr>, span: &Span) -> Result<Vec<Expr>, String> {
        let ty = self.body.locals()[0].ty;
        if ty.kind().is_unit() {
            return Ok(vec![]);
        }
        if is_result_unit(ty) {
            let v = self.result_as_error(instrs, span)?;
            return Ok(vec![v]);
        }
        let place = MirPlace {
            local: 0,
            projection: vec![],
        };
        Ok(vec![self.read_place(&place, instrs, span)?])
    }

    fn result_as_error(&mut self, instrs: &mut Vec<Instr>, span: &Span) -> Result<Expr, String> {
        // The return local holds Result<(), E>. Discriminant 0 is Ok (nil
        // error), otherwise the error variant.
        let place = MirPlace {
            local: 0,
            projection: vec![],
        };
        // If the last assignment stored a constant aggregate we already wrote
        // an error value into local 0 when the local is modelled as Error.
        if self.locals.iter().any(|l| l.id == local_id(0)) {
            return self.read_place(&place, instrs, span);
        }
        // Model the return local as an error local on demand.
        self.locals.push(Local {
            id: local_id(0),
            name: local_id(0),
            ty: Type::Error,
        });
        self.read_place(&place, instrs, span)
    }

    fn aggregate(
        &mut self,
        kind: &AggregateKind,
        ops: &[Operand],
        instrs: &mut Vec<Instr>,
        span: &Span,
    ) -> Result<Expr, String> {
        match kind {
            AggregateKind::Adt(def, variant, _, _, _) => {
                if def.kind() == AdtKind::Enum && ops.is_empty() {
                    let fieldless = def.variants().iter().all(|v| v.fields().is_empty());
                    if !fieldless {
                        return Err(format!("aggregate {} is not supported", def.name()));
                    }
                    let vname = def
                        .variants()
                        .iter()
                        .find(|v| v.idx() == *variant)
                        .map(|v| v.name())
                        .ok_or_else(|| "unknown variant".to_string())?;
                    if matches!(map_value_ty(def.ty()), Some(Type::Error)) {
                        return Ok(Expr::Const {
                            value: Value::Error(Some(vname)),
                            ty: Type::Error,
                        });
                    }
                    let discr = def.discriminant_for_variant(*variant).val as i128;
                    let name = short_name(&def.name());
                    return Ok(Expr::Const {
                        value: Value::Int(discr),
                        ty: Type::Int {
                            bits: 64,
                            signed: true,
                            name: Some(name),
                        },
                    });
                }
                if is_result_name(&def.name()) {
                    let idx = variant_index(def, *variant)?;
                    if idx == 0 {
                        return Ok(Expr::Const {
                            value: Value::Error(None),
                            ty: Type::Error,
                        });
                    }
                    if ops.len() == 1 {
                        return self.operand_expr(&ops[0], instrs, span);
                    }
                }
                Err(format!("aggregate {} is not supported", def.name()))
            }
            AggregateKind::Tuple => Err("tuple aggregates are not supported as values".into()),
            _ => Err("unsupported aggregate".into()),
        }
    }

    fn write_tuple(
        &mut self,
        place: &MirPlace,
        value: Expr,
        overflow: Expr,
        span: Span,
        instrs: &mut Vec<Instr>,
    ) -> Result<(), String> {
        if !place.projection.is_empty() {
            return Err("cannot write a checked operation into a projection".into());
        }
        instrs.push(Instr {
            kind: InstrKind::StoreLocal {
                local: tuple_id(place.local, 0),
                path: vec![],
                value,
            },
            span: span.clone(),
        });
        instrs.push(Instr {
            kind: InstrKind::StoreLocal {
                local: tuple_id(place.local, 1),
                path: vec![],
                value: overflow,
            },
            span,
        });
        Ok(())
    }

    fn write_place(
        &mut self,
        place: &MirPlace,
        value: Expr,
        span: Span,
        instrs: &mut Vec<Instr>,
    ) -> Result<(), String> {
        if place.projection.is_empty() {
            let lty = self.body.locals()[place.local].ty;
            if lty.kind().is_unit() {
                return Ok(());
            }
            if place.local == 0
                && is_result_unit(lty)
                && !self.locals.iter().any(|l| l.id == local_id(0))
            {
                self.locals.push(Local {
                    id: local_id(0),
                    name: local_id(0),
                    ty: Type::Error,
                });
            }
            if self.aliases.contains_key(&place.local) && is_ref_ty(lty) {
                return Ok(());
            }
            if is_ref_ty(lty) {
                self.const_refs.insert(place.local, value);
                return Ok(());
            }
            if is_mutexish(lty) {
                return Ok(());
            }
            instrs.push(Instr {
                kind: InstrKind::StoreLocal {
                    local: local_id(place.local),
                    path: vec![],
                    value,
                },
                span,
            });
            return Ok(());
        }
        if let Some(field) = self.shared_field(place)? {
            instrs.push(Instr {
                kind: InstrKind::Store {
                    place: IrPlace::Field { field },
                    value,
                },
                span,
            });
            return Ok(());
        }
        if let Some((field, index, len)) = self.shared_index(place, instrs, &span)? {
            self.bounds_check(&index, len, &span, instrs);
            instrs.push(Instr {
                kind: InstrKind::Store {
                    place: IrPlace::Index { field, index },
                    value,
                },
                span,
            });
            return Ok(());
        }
        if let Some((local, idx)) = tuple_proj(place) {
            instrs.push(Instr {
                kind: InstrKind::StoreLocal {
                    local: tuple_id(local, idx),
                    path: vec![],
                    value,
                },
                span,
            });
            return Ok(());
        }
        Err(format!("cannot write place {place:?}"))
    }

    fn read_place(
        &mut self,
        place: &MirPlace,
        instrs: &mut Vec<Instr>,
        span: &Span,
    ) -> Result<Expr, String> {
        if let Some((local, idx)) = tuple_proj(place) {
            let dst = self.fresh_reg(self.local_ty_tuple(local, idx)?);
            instrs.push(Instr {
                kind: InstrKind::LoadLocal {
                    dst: dst.clone(),
                    local: tuple_id(local, idx),
                    path: vec![],
                },
                span: span.clone(),
            });
            return Ok(Expr::Reg { id: dst });
        }
        if let Some(field) = self.shared_field(place)? {
            let ty = self.field_ty(&field)?;
            let dst = self.fresh_reg(ty);
            instrs.push(Instr {
                kind: InstrKind::Load {
                    dst: dst.clone(),
                    place: IrPlace::Field { field },
                },
                span: span.clone(),
            });
            return Ok(Expr::Reg { id: dst });
        }
        if let Some((field, index, len)) = self.shared_index(place, instrs, span)? {
            self.bounds_check(&index, len, span, instrs);
            let ty = match self.field_ty(&field)? {
                Type::Array { elem, .. } => *elem,
                other => {
                    return Err(format!("index of a non-array field {field}: {other:?}"));
                }
            };
            let dst = self.fresh_reg(ty);
            instrs.push(Instr {
                kind: InstrKind::Load {
                    dst: dst.clone(),
                    place: IrPlace::Index { field, index },
                },
                span: span.clone(),
            });
            return Ok(Expr::Reg { id: dst });
        }
        if place.projection.is_empty() {
            if let Some(arg) = self.param_expr(place.local) {
                return Ok(arg);
            }
            let lty = self.body.locals()[place.local].ty;
            let ty = if is_result_unit(lty) {
                Type::Error
            } else {
                map_value_ty(lty).ok_or_else(|| {
                    format!("cannot read local {} of unmodelled type", place.local)
                })?
            };
            let dst = self.fresh_reg(ty);
            instrs.push(Instr {
                kind: InstrKind::LoadLocal {
                    dst: dst.clone(),
                    local: local_id(place.local),
                    path: vec![],
                },
                span: span.clone(),
            });
            return Ok(Expr::Reg { id: dst });
        }
        Err(format!("cannot read place {place:?}"))
    }

    fn operand_expr(
        &mut self,
        op: &Operand,
        instrs: &mut Vec<Instr>,
        span: &Span,
    ) -> Result<Expr, String> {
        match op {
            Operand::Copy(p) | Operand::Move(p) => self.read_place(p, instrs, span),
            Operand::Constant(c) => self.const_expr(c),
            Operand::RuntimeChecks(_) => Ok(Expr::Const {
                value: Value::Bool(true),
                ty: Type::Bool,
            }),
        }
    }

    fn deref_operand(
        &mut self,
        op: &Operand,
        instrs: &mut Vec<Instr>,
        span: &Span,
    ) -> Result<Expr, String> {
        match op {
            Operand::Copy(p) | Operand::Move(p) => {
                if let Some(alias) = self.alias_of_place(p)? {
                    match alias {
                        Alias::RefLocal(local) => {
                            let place = MirPlace {
                                local,
                                projection: vec![],
                            };
                            return self.read_place(&place, instrs, span);
                        }
                        Alias::Field(field) => {
                            let ty = self.field_ty(&field)?;
                            let dst = self.fresh_reg(ty);
                            instrs.push(Instr {
                                kind: InstrKind::Load {
                                    dst: dst.clone(),
                                    place: IrPlace::Field { field },
                                },
                                span: span.clone(),
                            });
                            return Ok(Expr::Reg { id: dst });
                        }
                        Alias::InnerRef | Alias::SelfRef => {
                            return Err("cannot compare a whole struct".into());
                        }
                        _ => {}
                    }
                }
                if p.projection.is_empty()
                    && let Some(c) = self.const_refs.get(&p.local).cloned()
                {
                    return Ok(c);
                }
                self.read_place(p, instrs, span)
            }
            Operand::Constant(c) => self.const_expr(c),
            Operand::RuntimeChecks(_) => self.operand_expr(op, instrs, span),
        }
    }

    fn deref_operand_ty(&self, op: &Operand) -> Result<Type, String> {
        let ty = op
            .ty(self.body.locals())
            .map_err(|e| format!("operand type: {e:?}"))?;
        let peeled = peel_refs(ty);
        map_value_ty(peeled).ok_or_else(|| "comparison of an unsupported type".into())
    }

    fn const_expr(&self, c: &ConstOperand) -> Result<Expr, String> {
        let ty = c.ty();
        if ty.kind().is_unit() {
            return Ok(Expr::Const {
                value: Value::Int(0),
                ty: Type::Int {
                    bits: 8,
                    signed: false,
                    name: None,
                },
            });
        }
        if let Some(ir) = map_value_ty(ty) {
            match c.const_.kind() {
                ConstantKind::Allocated(alloc) => {
                    let value = match &ir {
                        Type::Bool => Value::Bool(alloc.read_bool().map_err(|e| format!("{e:?}"))?),
                        Type::Int { signed: true, .. } => {
                            Value::Int(alloc.read_int().map_err(|e| format!("{e:?}"))?)
                        }
                        Type::Int { signed: false, .. } => {
                            Value::Int(alloc.read_uint().map_err(|e| format!("{e:?}"))? as i128)
                        }
                        Type::Error => {
                            return Err("allocated error constants are not modelled".into());
                        }
                        Type::Array { .. } => {
                            return Err("array constants are not modelled".into());
                        }
                        Type::String { .. }
                        | Type::Struct { .. }
                        | Type::Slice { .. }
                        | Type::Map { .. }
                        | Type::Keys { .. } => {
                            return Err("constant of an unmodelled type".into());
                        }
                    };
                    return Ok(Expr::Const { value, ty: ir });
                }
                ConstantKind::ZeroSized => {
                    if let Some(def) = adt_of(ty)
                        && def.kind() == AdtKind::Enum
                    {
                        let discr =
                            def.discriminant_for_variant(def.variants()[0].idx()).val as i128;
                        return Ok(Expr::Const {
                            value: Value::Int(discr),
                            ty: ir,
                        });
                    }
                }
                ConstantKind::Unevaluated(_) => {
                    if let Some(v) = self.const_from_source(c.span, ty) {
                        return Ok(v);
                    }
                }
                ConstantKind::Ty(_) | ConstantKind::Param(_) => {
                    if let Some(v) = int_const_from_mir(c, &ir) {
                        return Ok(v);
                    }
                }
            }
            if let Some(v) = int_const_from_mir(c, &ir) {
                return Ok(v);
            }
        }
        if is_ref_ty(ty)
            && let Some(v) = self.const_from_source(c.span, peel_refs(ty))
        {
            return Ok(v);
        }
        Err(format!("unsupported constant of type {ty:?}"))
    }

    fn const_from_source(&self, span: MirSpan, ty: Ty) -> Option<Expr> {
        let file = span.get_filename();
        let lines = span.get_lines();
        let path = PathBuf::from(&file);
        let text = std::fs::read_to_string(&path).ok()?;
        let line = text.lines().nth(lines.start_line.saturating_sub(1))?;
        let start = lines.start_col.saturating_sub(1);
        let end = if lines.start_line == lines.end_line {
            lines.end_col.saturating_sub(1).min(line.len())
        } else {
            line.len()
        };
        let snippet = line.get(start..end)?.trim();
        if let Some(def) = adt_of(ty)
            && def.kind() == AdtKind::Enum
        {
            let variant = snippet.rsplit("::").next()?.trim();
            for v in def.variants() {
                if v.name() == variant {
                    let discr = def.discriminant_for_variant(v.idx()).val as i128;
                    return Some(Expr::Const {
                        value: Value::Int(discr),
                        ty: map_value_ty(ty)?,
                    });
                }
            }
        }
        None
    }

    fn alias_of_place(&self, place: &MirPlace) -> Result<Option<Alias>, String> {
        if place.projection.is_empty() {
            return Ok(self.aliases.get(&place.local).cloned());
        }
        // (*_1).field
        if place.projection.len() == 2
            && matches!(place.projection[0], ProjectionElem::Deref)
            && let ProjectionElem::Field(idx, _) = place.projection[1]
        {
            match self.aliases.get(&place.local) {
                Some(Alias::SelfRef) => {
                    if self.flatten.mutex.as_ref().is_some()
                        && self.mutex_field_index() == Some(idx)
                    {
                        return Ok(Some(Alias::MutexRef(self.flatten.mutex.clone().unwrap())));
                    }
                    if self.flatten.mutex.is_none() {
                        return Ok(self.flatten.data.get(&idx).cloned().map(Alias::Field));
                    }
                }
                Some(Alias::InnerRef) => {
                    return Ok(self.flatten.data.get(&idx).cloned().map(Alias::Field));
                }
                _ => {}
            }
        }
        if place.projection.len() == 1 && matches!(place.projection[0], ProjectionElem::Deref) {
            if let Some(Alias::RefLocal(l)) = self.aliases.get(&place.local) {
                return Ok(self.aliases.get(l).cloned());
            }
            if let Some(Alias::Field(f)) = self.aliases.get(&place.local) {
                return Ok(Some(Alias::Field(f.clone())));
            }
        }
        Ok(None)
    }

    fn shared_field(&self, place: &MirPlace) -> Result<Option<String>, String> {
        // (*inner_ref).N
        if place.projection.len() == 2
            && matches!(place.projection[0], ProjectionElem::Deref)
            && let ProjectionElem::Field(idx, _) = place.projection[1]
        {
            match self.aliases.get(&place.local) {
                Some(Alias::InnerRef) => {
                    return Ok(self.flatten.data.get(&idx).cloned());
                }
                Some(Alias::SelfRef) if self.flatten.mutex.is_none() => {
                    return Ok(self.flatten.data.get(&idx).cloned());
                }
                _ => {}
            }
        }
        Ok(None)
    }

    fn shared_array_field(&self, place: &MirPlace) -> Result<Option<(String, u32)>, String> {
        if place.projection.len() == 2
            && matches!(place.projection[0], ProjectionElem::Deref)
            && let ProjectionElem::Field(idx, _) = place.projection[1]
        {
            let name = match self.aliases.get(&place.local) {
                Some(Alias::InnerRef) => self.flatten.data.get(&idx).cloned(),
                Some(Alias::SelfRef) if self.flatten.mutex.is_none() => {
                    self.flatten.data.get(&idx).cloned()
                }
                _ => None,
            };
            if let Some(name) = name
                && let Type::Array { len, .. } = self.field_ty(&name)?
            {
                return Ok(Some((name, len)));
            }
        }
        Ok(None)
    }

    fn shared_index(
        &mut self,
        place: &MirPlace,
        instrs: &mut Vec<Instr>,
        span: &Span,
    ) -> Result<Option<(String, Expr, u32)>, String> {
        if place.projection.len() != 3 || !matches!(place.projection[0], ProjectionElem::Deref) {
            return Ok(None);
        }
        let ProjectionElem::Field(idx, _) = place.projection[1] else {
            return Ok(None);
        };
        let name = match self.aliases.get(&place.local) {
            Some(Alias::InnerRef) => self.flatten.data.get(&idx).cloned(),
            Some(Alias::SelfRef) if self.flatten.mutex.is_none() => {
                self.flatten.data.get(&idx).cloned()
            }
            _ => None,
        };
        let Some(field) = name else {
            return Ok(None);
        };
        let Type::Array { len, .. } = self.field_ty(&field)? else {
            return Ok(None);
        };
        let index = match place.projection[2] {
            ProjectionElem::Index(local) => {
                let p = MirPlace {
                    local,
                    projection: vec![],
                };
                self.read_place(&p, instrs, span)?
            }
            ProjectionElem::ConstantIndex {
                offset, from_end, ..
            } => {
                let i = if from_end {
                    i128::from(len) - i128::from(offset)
                } else {
                    i128::from(offset)
                };
                Expr::Const {
                    value: Value::Int(i),
                    ty: Type::Int {
                        bits: 64,
                        signed: false,
                        name: None,
                    },
                }
            }
            _ => return Ok(None),
        };
        Ok(Some((field, index, len)))
    }

    fn array_len(&self, place: &MirPlace) -> Result<Expr, String> {
        let Some((_, len)) = self.shared_array_field(place)? else {
            return Err("Len of a place that is not a modelled array field".into());
        };
        Ok(Expr::Const {
            value: Value::Int(i128::from(len)),
            ty: Type::Int {
                bits: 64,
                signed: false,
                name: None,
            },
        })
    }

    fn bounds_check(&mut self, index: &Expr, len: u32, span: &Span, instrs: &mut Vec<Instr>) {
        let idx_ty = Type::Int {
            bits: 64,
            signed: false,
            name: None,
        };
        instrs.push(Instr {
            kind: InstrKind::PanicIf {
                cond: Expr::Binary {
                    op: BinOp::Ge,
                    ty: idx_ty.clone(),
                    lhs: Box::new(index.clone()),
                    rhs: Box::new(Expr::Const {
                        value: Value::Int(i128::from(len)),
                        ty: idx_ty,
                    }),
                },
                message: "index out of bounds".into(),
            },
            span: span.clone(),
        });
    }

    fn mutex_field_index(&self) -> Option<usize> {
        let mutex = self.flatten.mutex.as_ref()?;
        let fields = self.type_def.variants().into_iter().next()?.fields();
        fields.iter().position(|f| &f.name == mutex)
    }

    fn param_expr(&self, local: MirLocal) -> Option<Expr> {
        if local == 0 || local > self.body.arg_locals().len() {
            return None;
        }
        if local == 1 {
            return None;
        }
        let mut names = HashMap::new();
        for info in &self.body.var_debug_info {
            if let Some(l) = info.local() {
                names.insert(l, info.name.clone());
            }
        }
        let name = names
            .get(&local)
            .cloned()
            .unwrap_or_else(|| format!("arg{}", local - 1));
        Some(Expr::Param { name })
    }

    fn operand_ir_ty(&self, op: &Operand) -> Result<Type, String> {
        let ty = op
            .ty(self.body.locals())
            .map_err(|e| format!("operand type: {e:?}"))?;
        map_value_ty(ty).ok_or_else(|| format!("operand type {ty:?} is not modelled"))
    }

    fn field_ty(&self, name: &str) -> Result<Type, String> {
        // Recompute from flatten is not stored; look at inner/direct fields.
        let def = if let Some(inner) = &self.flatten.inner_name {
            find_type_by_name(inner).ok_or_else(|| format!("inner type {inner} not found"))?
        } else {
            self.type_def
        };
        let fields = def
            .variants()
            .into_iter()
            .next()
            .ok_or("type has no fields")?
            .fields();
        for f in fields {
            if f.name == name {
                return map_data_ty(f.ty()).ok_or_else(|| format!("field {name} is unmodelled"));
            }
        }
        Err(format!("unknown field {name}"))
    }

    fn local_ty_tuple(&self, local: MirLocal, idx: usize) -> Result<Type, String> {
        let fields = tuple_fields(self.body.locals()[local].ty);
        let ty = fields
            .get(idx)
            .copied()
            .ok_or_else(|| format!("tuple local {local} has no field {idx}"))?;
        map_value_ty(ty).ok_or_else(|| "tuple field type is unmodelled".into())
    }

    fn binop(
        &self,
        op: MirBinOp,
        l: Expr,
        r: Expr,
        lhs: &Operand,
        _rhs: &Operand,
    ) -> Result<Expr, String> {
        let ty = self.operand_ir_ty(lhs)?;
        let ir = match op {
            MirBinOp::Add | MirBinOp::AddUnchecked => BinOp::Add,
            MirBinOp::Sub | MirBinOp::SubUnchecked => BinOp::Sub,
            MirBinOp::Mul | MirBinOp::MulUnchecked => BinOp::Mul,
            MirBinOp::Div => BinOp::Div,
            MirBinOp::Rem => BinOp::Rem,
            MirBinOp::Eq => BinOp::Eq,
            MirBinOp::Ne => BinOp::Ne,
            MirBinOp::Lt => BinOp::Lt,
            MirBinOp::Le => BinOp::Le,
            MirBinOp::Gt => BinOp::Gt,
            MirBinOp::Ge => BinOp::Ge,
            MirBinOp::BitAnd if matches!(ty, Type::Bool) => BinOp::And,
            MirBinOp::BitOr if matches!(ty, Type::Bool) => BinOp::Or,
            other => return Err(format!("binary operator {other:?} is not supported")),
        };
        let result_ty = match ir {
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => Type::Bool,
            _ => ty.clone(),
        };
        let _ = result_ty;
        Ok(Expr::Binary {
            op: ir,
            ty,
            lhs: Box::new(l),
            rhs: Box::new(r),
        })
    }

    fn fresh_reg(&mut self, ty: Type) -> String {
        let id = format!("r{}", self.next_reg);
        self.next_reg += 1;
        self.registers.push(Register { id: id.clone(), ty });
        id
    }
}

fn jump(block: usize) -> Target {
    Target {
        block: block as u32,
        moves: vec![],
    }
}

fn rewrite_term(term: &mut Terminator, map: &HashMap<u32, u32>) {
    let rewrite = |t: &mut Target| {
        if let Some(&id) = map.get(&t.block) {
            t.block = id;
        }
    };
    match term {
        Terminator::Jump { target, .. } => rewrite(target),
        Terminator::Branch {
            then_target,
            else_target,
            ..
        } => {
            rewrite(then_target);
            rewrite(else_target);
        }
        Terminator::Return { .. } | Terminator::Panic { .. } => {}
    }
}

fn local_id(i: usize) -> String {
    format!("l{i}")
}

fn tuple_id(local: usize, idx: usize) -> String {
    format!("l{local}_{idx}")
}

fn tuple_proj(place: &MirPlace) -> Option<(MirLocal, usize)> {
    if place.projection.len() == 1
        && let ProjectionElem::Field(idx, _) = place.projection[0]
    {
        return Some((place.local, idx));
    }
    None
}

fn find_type(module: &str, name: &str) -> Option<AdtDef> {
    for def in local_crate().adts() {
        let n = def.name();
        if n.ends_with(name) && module_matches(&n, module) && short_name(&n) == name {
            return Some(def);
        }
    }
    None
}

fn find_type_by_name(full: &str) -> Option<AdtDef> {
    local_crate()
        .adts()
        .into_iter()
        .find(|def| def.name() == full || def.name().ends_with(full))
}

fn find_method(module: &str, ty: &str, method: &str) -> Option<FnDef> {
    let suffix = format!("{ty}::{method}");
    for item in local_crate().fn_defs() {
        let n = item.name();
        if n.ends_with(&suffix) && module_matches(&n, module) && item.body().is_some() {
            return Some(item);
        }
    }
    None
}

fn method_names(module: &str, ty: &str) -> Vec<String> {
    let mut out = Vec::new();
    let needle = format!("{ty}::");
    for item in local_crate().fn_defs() {
        let n = item.name();
        if let Some((_, rest)) = n.rsplit_once(&needle)
            && module_matches(&n, module)
            && !rest.contains("::")
        {
            out.push(rest.to_string());
        }
    }
    out.sort();
    out.dedup();
    out
}

fn module_matches(item: &str, module: &str) -> bool {
    let module = module.trim_start_matches("./").replace('/', "::");
    if module.is_empty() || module == "." {
        return true;
    }
    item.contains(&module)
}

fn collect_enums_and_errors_in(
    dir: &Path,
    _module: Option<&str>,
    field_enums: &[String],
    constants: &mut Vec<Constant>,
    errors: &mut Vec<ErrorDecl>,
) {
    for def in local_crate().adts() {
        if def.kind() != AdtKind::Enum {
            continue;
        }
        let fieldless = def.variants().iter().all(|v| v.fields().is_empty());
        if !fieldless {
            continue;
        }
        let name = short_name(&def.name());
        if name == "StockError" || name.ends_with("Error") {
            for v in def.variants() {
                errors.push(ErrorDecl {
                    id: v.name(),
                    message: Some(v.name()),
                    span: span_of(def.span(), dir),
                });
            }
            continue;
        }
        // Only enums stored in the target state become contract constants.
        // Parameter-only enums (for example `Event`) often reuse variant
        // names such as `Captured`; emitting both would make `constant()`
        // pick the wrong discriminant.
        if !field_enums.iter().any(|n| n == &name) {
            continue;
        }
        for v in def.variants() {
            let discr = def.discriminant_for_variant(v.idx()).val as i128;
            if constants.iter().any(|c| c.name == v.name()) {
                continue;
            }
            constants.push(Constant {
                name: v.name(),
                ty: Type::Int {
                    bits: 64,
                    signed: true,
                    name: Some(name.clone()),
                },
                value: Value::Int(discr),
                span: span_of(def.span(), dir),
            });
        }
    }
}

fn adt_of(ty: Ty) -> Option<AdtDef> {
    match ty.kind().rigid() {
        Some(RigidTy::Adt(def, _)) => Some(*def),
        _ => None,
    }
}

fn mutex_inner_ty(ty: Ty) -> Option<AdtDef> {
    let def = adt_of(ty)?;
    let name = def.name();
    if !(name.ends_with("sync::Mutex") || name.ends_with("sync::poison::mutex::Mutex")) {
        return None;
    }
    let args = match ty.kind().rigid() {
        Some(RigidTy::Adt(_, args)) => args.clone(),
        _ => return None,
    };
    let inner = args.0.first()?.ty()?;
    adt_of(*inner)
}

fn map_data_ty(ty: Ty) -> Option<Type> {
    map_value_ty(ty)
}

fn map_param_ty(ty: Ty) -> Option<Type> {
    map_value_ty(ty)
}

fn map_value_ty(ty: Ty) -> Option<Type> {
    let kind = ty.kind();
    match kind.rigid()? {
        RigidTy::Bool => Some(Type::Bool),
        RigidTy::Int(i) => Some(Type::Int {
            bits: int_bits(*i),
            signed: true,
            name: None,
        }),
        RigidTy::Uint(u) => Some(Type::Int {
            bits: uint_bits(*u),
            signed: false,
            name: None,
        }),
        RigidTy::Adt(def, _) if def.kind() == AdtKind::Enum => {
            let fieldless = def.variants().iter().all(|v| v.fields().is_empty());
            if !fieldless {
                return None;
            }
            let name = short_name(&def.name());
            if name == "StockError" || name.ends_with("Error") {
                return Some(Type::Error);
            }
            Some(Type::Int {
                bits: 64,
                signed: true,
                name: Some(name),
            })
        }
        RigidTy::Array(elem, len) => {
            let n = len.eval_target_usize().ok()?;
            let elem = map_value_ty(*elem)?;
            Some(Type::Array {
                len: n as u32,
                elem: Box::new(elem),
            })
        }
        _ => None,
    }
}

/// Integer MIR constants that rustc stores as a type-level value (`usize`
/// array lengths and index bounds) rather than as an allocated scalar.
fn int_const_from_mir(c: &ConstOperand, ir: &Type) -> Option<Expr> {
    let Type::Int { signed, .. } = ir else {
        return None;
    };
    if !*signed && let Ok(n) = c.const_.eval_target_usize() {
        return Some(Expr::Const {
            value: Value::Int(i128::from(n)),
            ty: ir.clone(),
        });
    }
    if let ConstantKind::Ty(ty_const) = c.const_.kind() {
        if !*signed && let Ok(n) = ty_const.eval_target_usize() {
            return Some(Expr::Const {
                value: Value::Int(i128::from(n)),
                ty: ir.clone(),
            });
        }
        if let TyConstKind::Value(_, alloc) = ty_const.kind() {
            let value = if *signed {
                Value::Int(alloc.read_int().ok()?)
            } else {
                Value::Int(alloc.read_uint().ok()? as i128)
            };
            return Some(Expr::Const {
                value,
                ty: ir.clone(),
            });
        }
    }
    None
}

fn int_bits(i: IntTy) -> u8 {
    (i.num_bytes() * 8) as u8
}

fn uint_bits(u: UintTy) -> u8 {
    (u.num_bytes() * 8) as u8
}

fn is_ref_ty(ty: Ty) -> bool {
    ty.kind().is_ref()
}

fn is_mutexish(ty: Ty) -> bool {
    if mutex_inner_ty(ty).is_some() {
        return true;
    }
    if let Some(def) = adt_of(ty) {
        let n = def.name();
        if n.contains("MutexGuard") || n.contains("PoisonError") {
            return true;
        }
        // Only the Result of Mutex::lock is an unmodelled lock value.
        // Result<(), E> is the method's return and must be stored.
        if is_result_name(&n) {
            return result_ok_is_guard(ty);
        }
    }
    false
}

fn result_ok_is_guard(ty: Ty) -> bool {
    let kind = ty.kind();
    let Some(RigidTy::Adt(_, args)) = kind.rigid() else {
        return false;
    };
    args.0
        .first()
        .and_then(|a| a.ty())
        .map(|t| is_mutex_guard(*t))
        .unwrap_or(false)
}

fn is_mutex_guard(ty: Ty) -> bool {
    adt_of(ty)
        .map(|d| d.name().contains("MutexGuard"))
        .unwrap_or(false)
}

fn is_tuple_ty(ty: Ty) -> bool {
    matches!(ty.kind().rigid(), Some(RigidTy::Tuple(fs)) if !fs.is_empty())
}

fn tuple_fields(ty: Ty) -> Vec<Ty> {
    match ty.kind().rigid() {
        Some(RigidTy::Tuple(fs)) => fs.clone(),
        _ => vec![],
    }
}

fn is_result_unit(ty: Ty) -> bool {
    let Some(def) = adt_of(ty) else {
        return false;
    };
    if !is_result_name(&def.name()) {
        return false;
    }
    let kind = ty.kind();
    let Some(RigidTy::Adt(_, args)) = kind.rigid() else {
        return false;
    };
    args.0
        .first()
        .and_then(|a| a.ty())
        .map(|t| t.kind().is_unit())
        .unwrap_or(false)
}

fn is_result_name(name: &str) -> bool {
    name.ends_with("result::Result") || name == "std::result::Result"
}

fn peel_refs(mut ty: Ty) -> Ty {
    loop {
        match ty.kind().rigid() {
            Some(RigidTy::Ref(_, inner, _)) => ty = *inner,
            _ => return ty,
        }
    }
}

fn callee_name(func: &Operand) -> Result<String, String> {
    let ty = match func {
        Operand::Constant(c) => c.ty(),
        _ => return Err("indirect call is not supported".into()),
    };
    match ty.kind().rigid() {
        Some(RigidTy::FnDef(def, _)) => Ok(def.name()),
        _ => Err(format!("call target {ty:?} is not a function")),
    }
}

fn operand_place(op: &Operand) -> Option<&MirPlace> {
    match op {
        Operand::Copy(p) | Operand::Move(p) => Some(p),
        _ => None,
    }
}

fn variant_index(def: &AdtDef, idx: rustc_public::ty::VariantIdx) -> Result<usize, String> {
    for (i, v) in def.variants().iter().enumerate() {
        if v.idx() == idx {
            return Ok(i);
        }
    }
    Err("unknown variant".into())
}

fn short_name(full: &str) -> String {
    full.rsplit("::").next().unwrap_or(full).to_string()
}

fn span_of(span: MirSpan, dir: &Path) -> Span {
    let file = span.get_filename();
    let lines = span.get_lines();
    let rel = Path::new(&file)
        .strip_prefix(dir)
        .map(|p| p.display().to_string())
        .unwrap_or(file);
    let line = lines.start_line as u32;
    let column = lines.start_col as u32;
    Span {
        file: rel,
        line,
        column: if line > 0 && column == 0 { 1 } else { column },
        call: 0,
    }
}

fn span_or(span: MirSpan, dir: &Path, fallback: &Span) -> Span {
    let s = span_of(span, dir);
    if s.line == 0 { fallback.clone() } else { s }
}

fn diag(code: &str, message: String, span: Span, procedure: Option<String>) -> Diagnostic {
    Diagnostic {
        code: code.into(),
        severity: Severity::Error,
        message,
        span,
        procedure,
    }
}

fn source_hash(dir: &Path) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    let mut files = Vec::new();
    collect_files(dir, dir, &mut files)?;
    files.sort();
    let mut h = Sha256::new();
    for f in files {
        h.update(f.as_bytes());
        h.update(std::fs::read(dir.join(&f)).map_err(|e| e.to_string())?);
    }
    Ok(format!("sha256:{}", hex::encode(h.finalize())))
}

fn collect_files(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<(), String> {
    for e in std::fs::read_dir(dir).map_err(|e| e.to_string())? {
        let e = e.map_err(|e| e.to_string())?;
        let p = e.path();
        let name = e.file_name();
        if name == "target" || name == ".potoca" {
            continue;
        }
        if p.is_dir() {
            collect_files(root, &p, out)?;
        } else if p.extension().and_then(|x| x.to_str()) == Some("rs")
            || name == "Cargo.toml"
            || name == "Cargo.lock"
        {
            let rel = p
                .strip_prefix(root)
                .map_err(|e| e.to_string())?
                .display()
                .to_string();
            out.push(rel);
        }
    }
    Ok(())
}

fn map_arith(op: MirBinOp) -> Result<BinOp, String> {
    match op {
        MirBinOp::Add => Ok(BinOp::Add),
        MirBinOp::Sub => Ok(BinOp::Sub),
        MirBinOp::Mul => Ok(BinOp::Mul),
        other => Err(format!("checked operator {other:?} is not supported")),
    }
}

fn overflow_cond(op: MirBinOp, ty: &Type, l: Expr, r: Expr) -> Result<Expr, String> {
    // The checked pair's second field is the overflow flag. We recompute a
    // conservative condition: the wrapped result differs from a widened
    // operation. IR has no widen, so we use the MIR flag local instead when
    // writing the tuple. This function is only used to fill that flag; the
    // actual Assert reads the flag. Store `false` here? No: we must store the
    // real overflow bit.
    //
    // Without a widen operator, detect overflow from the wrapped result:
    //   add overflow if signs of operands equal and result sign differs (signed)
    //   unsigned add overflow if result < lhs
    let wrapped = Expr::Binary {
        op: map_arith(op)?,
        ty: ty.clone(),
        lhs: Box::new(l.clone()),
        rhs: Box::new(r.clone()),
    };
    match (op, ty) {
        (MirBinOp::Add, Type::Int { signed: false, .. }) => Ok(Expr::Binary {
            op: BinOp::Lt,
            ty: ty.clone(),
            lhs: Box::new(wrapped),
            rhs: Box::new(l),
        }),
        (MirBinOp::Sub, Type::Int { signed: false, .. }) => Ok(Expr::Binary {
            op: BinOp::Lt,
            ty: ty.clone(),
            lhs: Box::new(l),
            rhs: Box::new(r),
        }),
        (MirBinOp::Add, Type::Int { signed: true, .. }) => {
            // (lhs < 0) == (rhs < 0) && (result < 0) != (lhs < 0)
            let zero = const_int(ty, 0);
            let ls = Expr::Binary {
                op: BinOp::Lt,
                ty: ty.clone(),
                lhs: Box::new(l.clone()),
                rhs: Box::new(zero.clone()),
            };
            let rs = Expr::Binary {
                op: BinOp::Lt,
                ty: ty.clone(),
                lhs: Box::new(r),
                rhs: Box::new(zero.clone()),
            };
            let vs = Expr::Binary {
                op: BinOp::Lt,
                ty: ty.clone(),
                lhs: Box::new(wrapped),
                rhs: Box::new(zero),
            };
            let same = Expr::Binary {
                op: BinOp::Eq,
                ty: Type::Bool,
                lhs: Box::new(ls.clone()),
                rhs: Box::new(rs),
            };
            let changed = Expr::Binary {
                op: BinOp::Ne,
                ty: Type::Bool,
                lhs: Box::new(vs),
                rhs: Box::new(ls),
            };
            Ok(Expr::Binary {
                op: BinOp::And,
                ty: Type::Bool,
                lhs: Box::new(same),
                rhs: Box::new(changed),
            })
        }
        (MirBinOp::Sub, Type::Int { signed: true, .. }) => {
            let zero = const_int(ty, 0);
            let ls = Expr::Binary {
                op: BinOp::Lt,
                ty: ty.clone(),
                lhs: Box::new(l.clone()),
                rhs: Box::new(zero.clone()),
            };
            let rs = Expr::Binary {
                op: BinOp::Lt,
                ty: ty.clone(),
                lhs: Box::new(r),
                rhs: Box::new(zero.clone()),
            };
            let vs = Expr::Binary {
                op: BinOp::Lt,
                ty: ty.clone(),
                lhs: Box::new(wrapped),
                rhs: Box::new(zero),
            };
            let diff = Expr::Binary {
                op: BinOp::Ne,
                ty: Type::Bool,
                lhs: Box::new(ls.clone()),
                rhs: Box::new(rs),
            };
            let changed = Expr::Binary {
                op: BinOp::Ne,
                ty: Type::Bool,
                lhs: Box::new(vs),
                rhs: Box::new(ls),
            };
            Ok(Expr::Binary {
                op: BinOp::And,
                ty: Type::Bool,
                lhs: Box::new(diff),
                rhs: Box::new(changed),
            })
        }
        _ => Err("overflow condition for this operator is not modelled".into()),
    }
}

fn const_int(ty: &Type, v: i128) -> Expr {
    Expr::Const {
        value: Value::Int(v),
        ty: ty.clone(),
    }
}

fn assert_message(msg: &AssertMessage) -> String {
    msg.description()
        .map(|s| s.to_string())
        .unwrap_or_else(|_| format!("{msg:?}"))
}

enum IntMethod {
    Wrapping(BinOp),
    Saturating(BinOp),
    Checked,
}

fn wrapping_kind(name: &str) -> Option<IntMethod> {
    let op = if name.ends_with("wrapping_add") {
        BinOp::Add
    } else if name.ends_with("wrapping_sub") {
        BinOp::Sub
    } else if name.ends_with("wrapping_mul") {
        BinOp::Mul
    } else if name.ends_with("saturating_add") {
        return Some(IntMethod::Saturating(BinOp::Add));
    } else if name.ends_with("saturating_sub") {
        return Some(IntMethod::Saturating(BinOp::Sub));
    } else if name.ends_with("checked_add") || name.ends_with("checked_sub") {
        return Some(IntMethod::Checked);
    } else {
        return None;
    };
    Some(IntMethod::Wrapping(op))
}

fn saturating_expr(op: BinOp, ty: Type, l: Expr, r: Expr) -> Result<Expr, String> {
    // IR has no select. Saturating arithmetic is outside the tickets case
    // study; reject rather than approximate.
    let _ = (op, ty, l, r);
    Err("saturating_* needs a select operator the IR does not have".into())
}
