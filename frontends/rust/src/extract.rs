//! Translate rustc_public MIR of one type's methods into IR protocol v2.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use potoca_ir::{
    BinOp, Block, Constant, Diagnostic, ErrorDecl, Expr, Field, FieldKind, Instr, InstrKind, Local,
    Module, PROTOCOL_VERSION, Param, Place as IrPlace, Procedure, Register, Severity, Span,
    StateType, Target, Terminator, Type, UnOp, Value,
};
use rustc_middle::ty::TyCtxt;
use rustc_public::mir::alloc::GlobalAlloc;
use rustc_public::mir::mono::Instance;
use rustc_public::mir::{
    AggregateKind, AssertMessage, BinOp as MirBinOp, Body, ConstOperand, Local as MirLocal,
    Operand, Place as MirPlace, ProjectionElem, Rvalue, StatementKind, TerminatorKind,
    UnOp as MirUnOp,
};
use rustc_public::target::MachineInfo;
use rustc_public::ty::GenericArgs;
use rustc_public::ty::{
    AdtDef, AdtKind, Allocation, ConstantKind, FnDef, ImplDef, IntTy, MirConst, RigidTy,
    Span as MirSpan, Ty, TyConstKind, UintTy, VariantIdx,
};
use rustc_public::{CrateDef, CrateDefType, external_crates, local_crate};

mod shapes;
use shapes::{part_id, shape_of};

thread_local! {
    static SYSROOT_CRATES: RefCell<HashSet<u32>> = RefCell::new(HashSet::new());
}

pub struct ExtractRequest {
    pub dir: PathBuf,
    pub module: String,
    pub type_name: String,
    pub methods: Vec<String>,
    pub profile: String,
    pub crate_name: String,
    pub edition: String,
    pub crate_root: String,
    pub features: Vec<String>,
    pub rustflags: Vec<String>,
    pub overflow_checks: bool,
    pub debug_assertions: bool,
}

pub fn extract_module(
    req: &ExtractRequest,
    tcx: TyCtxt<'_>,
    rustc_args: &[String],
    sources: &[PathBuf],
) -> Result<Module, String> {
    extract_module_inner(req, tcx, rustc_args, sources)
}

fn extract_module_inner(
    req: &ExtractRequest,
    tcx: TyCtxt<'_>,
    rustc_args: &[String],
    sources: &[PathBuf],
) -> Result<Module, String> {
    record_sysroot_crates(tcx)?;
    let mut diags = Vec::new();
    let type_def = find_type(&req.module, &req.type_name)?;
    if type_def.kind() != AdtKind::Struct {
        return Err(format!("{} is not a struct", req.type_name));
    }

    let mut constants = Vec::new();
    let mut errors = Vec::new();
    let (fields, flatten) = state_fields(tcx, type_def, &req.dir, &mut diags)?;
    let field_enums = field_enum_defs(type_def);
    for def in &field_enums {
        note_hand_written_default(tcx, *def, &req.dir, &mut diags);
    }
    collect_enums_and_errors_in(
        tcx,
        &req.dir,
        &field_enums,
        &mut constants,
        &mut errors,
        &mut diags,
    );
    if let Some(mutex) = &flatten.mutex {
        let inner: Vec<&str> = flatten.data.values().map(String::as_str).collect();
        let outer: Vec<&str> = flatten.outer.values().map(String::as_str).collect();
        diags.push(Diagnostic {
            code: "rust.layout".into(),
            severity: Severity::Note,
            message: format!(
                "mutex={mutex};inner={};outer={}",
                inner.join(","),
                outer.join(",")
            ),
            span: span_of(type_def.span(), &req.dir),
            procedure: None,
        });
    }
    diags.push(Diagnostic {
        code: "rust.assumption.profile".into(),
        severity: Severity::Note,
        message: format!(
            "{}; overflow-checks={}; debug-assertions={}",
            req.profile,
            if req.overflow_checks { "on" } else { "off" },
            if req.debug_assertions { "on" } else { "off" }
        ),
        span: span_of(type_def.span(), &req.dir),
        procedure: None,
    });
    refuse_shared_enum_names(&field_enums, &req.dir, &mut diags);
    let mut procedures = Vec::new();
    let mut error_owners = BTreeMap::new();
    {
        let mut error_table = ErrorTable {
            errors: &mut errors,
            owners: &mut error_owners,
        };
        let wanted: Vec<String> = if req.methods.is_empty() {
            method_names(&req.module, &req.type_name)
        } else {
            req.methods.clone()
        };
        for name in &wanted {
            match find_method(&req.module, &req.type_name, name)? {
                Some(item) => {
                    let proc = translate_method(
                        req,
                        tcx,
                        name,
                        item,
                        type_def,
                        &flatten,
                        &mut diags,
                        &mut error_table,
                    );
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
    }
    collect_param_enums(&req.dir, &procedures, &mut constants);
    diags.push(Diagnostic {
        code: "rust.types".into(),
        severity: Severity::Note,
        message: declared_types(type_def, &flatten, &procedures, &req.module, &req.type_name)?,
        span: span_of(type_def.span(), &req.dir),
        procedure: None,
    });

    Ok(Module {
        protocol_version: PROTOCOL_VERSION,
        language: "rust".into(),
        package: req.module.clone(),
        package_name: req.crate_name.clone(),
        package_dir: ".".into(),
        source_hash: source_hash(rustc_args, sources, &req.dir)?,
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
    /// Outer fields that sit beside a mutex field.
    outer: BTreeMap<usize, String>,
    inner_name: Option<String>,
    /// The state type or the mutex payload implements `Drop`.
    custom_drop: bool,
}

fn state_fields(
    tcx: TyCtxt<'_>,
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
        outer: BTreeMap::new(),
        inner_name: None,
        custom_drop: has_drop_impl(tcx, def),
    };
    note_hand_written_default(tcx, def, dir, diags);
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
            if inner.kind() != AdtKind::Struct {
                diags.push(diag(
                    "rust.unmodelled.field",
                    format!(
                        "field {} : Mutex payload {} is not a struct",
                        f.name,
                        short_name(&inner.name())
                    ),
                    span_of(f.span(), dir),
                    None,
                ));
                continue;
            }
            if has_drop_impl(tcx, inner) {
                flatten.custom_drop = true;
            }
            note_hand_written_default(tcx, inner, dir, diags);
            mutex_inner = Some((i, inner, f.name.clone()));
        }
    }
    if let Some((mutex_idx, inner, mutex_name)) = mutex_inner {
        flatten.mutex = Some(mutex_name.clone());
        flatten.inner_name = Some(inner.name());
        fields.push(Field {
            name: mutex_name.clone(),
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
            if f.name == mutex_name || fields.iter().any(|e| e.name == f.name) {
                diags.push(diag(
                    "rust.unmodelled.field",
                    format!(
                        "flattened field {} collides with another state field",
                        f.name
                    ),
                    span_of(f.span(), dir),
                    None,
                ));
                continue;
            }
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
        for (i, f) in raw.iter().enumerate() {
            if i == mutex_idx {
                continue;
            }
            if fields.iter().any(|e| e.name == f.name) {
                diags.push(diag(
                    "rust.unmodelled.field",
                    format!("field {} collides with a flattened mutex field", f.name),
                    span_of(f.span(), dir),
                    None,
                ));
                continue;
            }
            match map_data_ty(f.ty()) {
                Some(ty) => {
                    flatten.outer.insert(i, f.name.clone());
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

struct ErrorTable<'a> {
    errors: &'a mut Vec<ErrorDecl>,
    owners: &'a mut BTreeMap<String, String>,
}

#[allow(clippy::too_many_arguments)]
fn translate_method<'tcx>(
    req: &ExtractRequest,
    tcx: TyCtxt<'tcx>,
    name: &str,
    item: FnDef,
    type_def: AdtDef,
    flatten: &Flatten,
    diags: &mut Vec<Diagnostic>,
    error_table: &mut ErrorTable<'_>,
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
    if flatten.custom_drop {
        let msg = "Drop on the state type or the mutex payload is not modelled".to_string();
        diags.push(diag(
            "rust.unsupported.construct",
            msg.clone(),
            span.clone(),
            Some(name.into()),
        ));
        return unsupported(msg, diags);
    }
    if let Some(body) = item.body() {
        let ret = body.locals()[0].ty;
        if is_result_unit(ret)
            && let Ok(err) = result_error_enum(ret)
        {
            let variants = err
                .variants()
                .iter()
                .map(|v| v.name())
                .collect::<Vec<_>>()
                .join(",");
            diags.push(Diagnostic {
                code: "rust.error".into(),
                severity: Severity::Note,
                message: format!("{name}={}={variants}", short_name(&err.name())),
                span: span.clone(),
                procedure: Some(name.into()),
            });
        }
    }
    let Some(body) = item.body() else {
        diags.push(diag(
            "rust.unsupported.method",
            format!("method {name} has no MIR body"),
            span.clone(),
            Some(name.into()),
        ));
        return unsupported(format!("method {name} has no MIR body"), diags);
    };
    match Translator::new(
        req,
        tcx,
        name,
        &body,
        type_def,
        flatten,
        &mut *error_table.errors,
        &mut *error_table.owners,
    )
    .run()
    {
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

struct Translator<'a, 'tcx> {
    req: &'a ExtractRequest,
    tcx: TyCtxt<'tcx>,
    name: &'a str,
    body: &'a Body,
    type_def: AdtDef,
    flatten: &'a Flatten,
    errors: &'a mut Vec<ErrorDecl>,
    error_owners: &'a mut BTreeMap<String, String>,
    locals: Vec<Local>,
    registers: Vec<Register>,
    blocks: Vec<Block>,
    aliases: HashMap<MirLocal, Alias>,
    alias_writes: HashMap<MirLocal, u32>,
    ambiguous_aliases: HashSet<MirLocal>,
    const_refs: HashMap<MirLocal, Expr>,
    ambiguous_const_refs: HashSet<MirLocal>,
    /// References that were resolved to what they pointed to at that moment.
    used_refs: RefCell<HashSet<MirLocal>>,
    panic_msgs: HashMap<MirLocal, String>,
    next_reg: u32,
    synth: u32,
}

#[derive(Clone, Debug)]
enum Alias {
    SelfRef,
    MutexRef(String),
    Guard(String),
    /// A reference to a mutex guard. Dropping it does not unlock.
    GuardRef,
    InnerRef,
    Field(String),
    #[allow(dead_code)]
    RefLocal(MirLocal),
}

impl<'a, 'tcx> Translator<'a, 'tcx> {
    #[allow(clippy::too_many_arguments)]
    fn new(
        req: &'a ExtractRequest,
        tcx: TyCtxt<'tcx>,
        name: &'a str,
        body: &'a Body,
        type_def: AdtDef,
        flatten: &'a Flatten,
        errors: &'a mut Vec<ErrorDecl>,
        error_owners: &'a mut BTreeMap<String, String>,
    ) -> Self {
        Translator {
            req,
            tcx,
            name,
            body,
            type_def,
            flatten,
            errors,
            error_owners,
            locals: Vec::new(),
            registers: Vec::new(),
            blocks: Vec::new(),
            aliases: HashMap::new(),
            alias_writes: HashMap::new(),
            ambiguous_aliases: HashSet::new(),
            const_refs: HashMap::new(),
            ambiguous_const_refs: HashSet::new(),
            used_refs: RefCell::new(HashSet::new()),
            panic_msgs: HashMap::new(),
            next_reg: 0,
            synth: 1_000_000,
        }
    }

    fn run(mut self) -> Result<Procedure, String> {
        self.check_receiver()?;
        self.declare_locals()?;
        self.aliases.insert(1, Alias::SelfRef);
        for (i, bb) in self.body.blocks.iter().enumerate() {
            let mut instrs = Vec::new();
            let mut current_id = i as u32;
            for st in &bb.statements {
                if let Some(next) = self.try_split_bool_cast(st, current_id, &mut instrs)? {
                    current_id = next;
                    continue;
                }
                if let Some(next) = self.try_split_result_store(st, current_id, &mut instrs)? {
                    current_id = next;
                    continue;
                }
                self.stmt(st, &mut instrs)?;
            }
            let term = self.term(&bb.terminator, &mut instrs)?;
            self.blocks.push(Block {
                id: current_id,
                instrs,
                term,
            });
        }
        self.reject_reassigned_after_use()?;
        let params = self.params()?;
        let results = self.results()?;
        self.prepend_param_locals(&params)?;
        self.propagate_copies();
        self.drop_unused();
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
            if b.id >= 1_000_000 {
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
                if is_result_unit(decl.ty) {
                    let err_ty = result_error_ir(decl.ty)?;
                    self.record_result_errors(decl.ty)?;
                    self.locals.push(Local {
                        id: local_id(0),
                        name: local_id(0),
                        ty: Type::Error,
                    });
                    self.locals.push(Local {
                        id: result_tag_id(0),
                        name: result_tag_id(0),
                        ty: Type::Int {
                            bits: 64,
                            signed: true,
                            name: None,
                        },
                    });
                    self.locals.push(Local {
                        id: result_payload_id(0),
                        name: result_payload_id(0),
                        ty: err_ty,
                    });
                }
                continue;
            }
            if i <= self.body.arg_locals().len() {
                if let Some(ty) = map_param_ty(decl.ty) {
                    self.locals.push(Local {
                        id: local_id(i),
                        name: local_id(i),
                        ty,
                    });
                }
                continue;
            }
            if is_ref_ty(decl.ty) || is_mutexish(decl.ty) {
                continue;
            }
            if decl.ty.kind().is_unit() {
                continue;
            }
            if is_result_unit(decl.ty) {
                let err_ty = result_error_ir(decl.ty)?;
                self.record_result_errors(decl.ty)?;
                self.locals.push(Local {
                    id: local_id(i),
                    name: local_id(i),
                    ty: Type::Error,
                });
                self.locals.push(Local {
                    id: result_tag_id(i),
                    name: result_tag_id(i),
                    ty: Type::Int {
                        bits: 64,
                        signed: true,
                        name: None,
                    },
                });
                self.locals.push(Local {
                    id: result_payload_id(i),
                    name: result_payload_id(i),
                    ty: err_ty,
                });
                continue;
            }
            if let Some(shape) = shape_of(decl.ty) {
                for (part, ty) in shape.parts()? {
                    self.locals.push(Local {
                        id: part_id(i, part),
                        name: part_id(i, part),
                        ty,
                    });
                }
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
            self.record_result_errors(ty)?;
            let err_ty = result_error_ir(ty)?;
            if !self.locals.iter().any(|l| l.id == local_id(0)) {
                self.locals.push(Local {
                    id: local_id(0),
                    name: local_id(0),
                    ty: Type::Error,
                });
            }
            if !self.locals.iter().any(|l| l.id == result_tag_id(0)) {
                self.locals.push(Local {
                    id: result_tag_id(0),
                    name: result_tag_id(0),
                    ty: Type::Int {
                        bits: 64,
                        signed: true,
                        name: None,
                    },
                });
                self.locals.push(Local {
                    id: result_payload_id(0),
                    name: result_payload_id(0),
                    ty: err_ty,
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

    fn record_result_errors(&mut self, ty: Ty) -> Result<(), String> {
        let def = result_error_enum(ty)?;
        for v in def.variants() {
            let id = v.name();
            let owner = def.name();
            if let Some(previous) = self.error_owners.get(&id) {
                if previous != &owner {
                    return Err(format!(
                        "error variant {id} is declared by more than one enum; the name is ambiguous"
                    ));
                }
                continue;
            }
            self.error_owners.insert(id.clone(), owner);
            self.errors.push(ErrorDecl {
                id: id.clone(),
                message: Some(id),
                span: span_of(def.span(), &self.req.dir),
            });
        }
        Ok(())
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
                Err("unsupported statement".into())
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
        if self.assign_shape(place, rv, &span, instrs)? || self.assign_text(place, rv)? {
            return Ok(());
        }
        if place.projection.is_empty()
            && let Rvalue::Aggregate(AggregateKind::Tuple, ops) = rv
            && is_tuple_ty(self.body.locals()[place.local].ty)
        {
            for (idx, op) in ops.iter().enumerate() {
                let value = self.operand_expr(op, instrs, &span)?;
                instrs.push(Instr {
                    kind: InstrKind::StoreLocal {
                        local: tuple_id(place.local, idx),
                        path: vec![],
                        value,
                    },
                    span: span.clone(),
                });
            }
            return Ok(());
        }
        if place.projection.is_empty() {
            if let Rvalue::Ref(_, _, src) = rv
                && let Some(alias) = self.alias_of_place(src)?
            {
                self.set_alias(place.local, alias);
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
                    self.set_alias(place.local, alias);
                    return Ok(());
                }
            }
        }
        if place.projection.is_empty()
            && is_result_unit(self.body.locals()[place.local].ty)
            && let Rvalue::Use(Operand::Copy(src) | Operand::Move(src), _) = rv
            && src.projection.is_empty()
            && is_result_unit(self.body.locals()[src.local].ty)
        {
            for (dst, from) in [
                (local_id(place.local), local_id(src.local)),
                (result_tag_id(place.local), result_tag_id(src.local)),
                (result_payload_id(place.local), result_payload_id(src.local)),
            ] {
                let loaded = self.fresh_reg(
                    self.locals
                        .iter()
                        .find(|l| l.id == from)
                        .map(|l| l.ty.clone())
                        .unwrap_or(Type::Error),
                );
                instrs.push(Instr {
                    kind: InstrKind::LoadLocal {
                        dst: loaded.clone(),
                        local: from,
                        path: vec![],
                    },
                    span: span.clone(),
                });
                instrs.push(Instr {
                    kind: InstrKind::StoreLocal {
                        local: dst,
                        path: vec![],
                        value: Expr::Reg { id: loaded },
                    },
                    span: span.clone(),
                });
            }
            return Ok(());
        }
        match rv {
            Rvalue::Ref(_, _, src) => {
                if place.projection.is_empty()
                    && let Some(alias) = self.alias_of_place(src)?
                {
                    self.set_alias(place.local, alias);
                    return Ok(());
                }
                if place.projection.is_empty() && src.projection.is_empty() {
                    self.set_alias(place.local, Alias::RefLocal(src.local));
                    return Ok(());
                }
                // `&mut *r` refers to what `r` refers to.
                if place.projection.is_empty()
                    && matches!(src.projection.as_slice(), [ProjectionElem::Deref])
                    && let Some(Alias::RefLocal(l)) = self.aliases.get(&src.local).cloned()
                {
                    self.set_alias(place.local, Alias::RefLocal(l));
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
                // Panic before the wrapped value is stored. An unsigned
                // subtraction that overflows is negative, and the TLA+
                // backend treats that temporary as unrepresentable, which
                // would hide the debug panic.
                instrs.push(Instr {
                    kind: InstrKind::PanicIf {
                        cond: overflow.clone(),
                        message: overflow_panic(*op),
                    },
                    span: span.clone(),
                });
                self.write_tuple(place, wrapped, overflow, span, instrs)
            }
            Rvalue::UnaryOp(op, arg) => {
                if matches!(op, MirUnOp::PtrMetadata) {
                    let len = self.array_ref_len(arg)?;
                    return self.write_place(place, len, span, instrs);
                }
                let v = self.operand_expr(arg, instrs, &span)?;
                let ty = self.operand_ir_ty(arg)?;
                let value = match op {
                    MirUnOp::Not => integer_not(ty, v)?,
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
                let v = self.read_discriminant(p, instrs, &span)?;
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
                if self.assign_slice_ref(place, op, *dest_ty)? {
                    return Ok(());
                }
                let from = op
                    .ty(self.body.locals())
                    .map_err(|e| format!("operand type: {e}"))?;
                let v = self.operand_expr(op, instrs, &span)?;
                let to = map_value_ty(*dest_ty)
                    .ok_or_else(|| format!("cast to {} is not supported", ty_text(*dest_ty)))?;
                if matches!(from.kind().rigid(), Some(RigidTy::Bool)) {
                    return Err("bool-to-integer cast must be split into a branch".into());
                }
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
            Rvalue::Repeat(op, count) => {
                let elem = self.operand_expr(op, instrs, &span)?;
                let n = count
                    .eval_target_usize()
                    .map_err(|_| "array repeat length is not a constant".to_string())?;
                if n > 1024 {
                    return Err(format!(
                        "array repeat length {n} is larger than the modelled bound of 1024"
                    ));
                }
                let elems = vec![elem; n as usize];
                self.write_place(place, Expr::ArrayLit { elems }, span, instrs)
            }
            other => Err(format!("unsupported rvalue {}", rvalue_text(other))),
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
                self.reject_ambiguous(place.local)?;
                if let Some(Alias::Guard(mutex)) = self.aliases.get(&place.local).cloned() {
                    instrs.push(Instr {
                        kind: InstrKind::Unlock { mutex },
                        span: span.clone(),
                    });
                } else if matches!(self.aliases.get(&place.local), Some(Alias::GuardRef)) {
                    // Dropping a reference to a guard does not unlock.
                } else if !place.projection.is_empty() {
                    return Err("drop of a projected place is not supported".into());
                } else if is_mutex_guard(self.body.locals()[place.local].ty) {
                    return Err("drop of a mutex guard without a modelled lock".into());
                } else if needs_user_drop(self.tcx, self.body.locals()[place.local].ty) {
                    return Err(
                        "a user Drop implementation is not modelled on a local or mem::drop".into(),
                    );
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
                if let Some(term) =
                    self.shape_call(func, args, destination, *target, &span, instrs)?
                {
                    return Ok(term);
                }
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
        let def = callee_def(func)?;
        let name = def.name();
        if is_std_mutex_lock(def) {
            if !selected_impl_is_std(self.tcx, func)? {
                return Err(
                    "Mutex::lock is modelled only for the standard library implementation".into(),
                );
            }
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
                self.set_alias(dest.local, Alias::Guard(mutex));
            }
            return Ok(());
        }
        if is_std_result_unwrap(def) {
            if let Some(arg) = args.first()
                && let Some(p) = operand_place(arg)
                && let Some(Alias::Guard(m)) = self.aliases.get(&p.local).cloned()
                && dest.projection.is_empty()
            {
                self.set_alias(dest.local, Alias::Guard(m));
                return Ok(());
            }
            return Err("Result::unwrap is only modelled on Mutex::lock".into());
        }
        if is_std_deref(def) {
            if !selected_impl_is_modelled(self.tcx, func)? {
                return Err(
                    "Deref is modelled only for the standard library implementation or a derive of that trait"
                        .into(),
                );
            }
            if let Some(arg) = args.first()
                && let Some(p) = operand_place(arg)
            {
                let alias = self.alias_of_place(p)?;
                match alias {
                    Some(Alias::Guard(_)) | Some(Alias::GuardRef) | Some(Alias::InnerRef)
                        if dest.projection.is_empty() =>
                    {
                        self.set_alias(dest.local, Alias::InnerRef);
                        return Ok(());
                    }
                    Some(Alias::SelfRef) if dest.projection.is_empty() => {
                        // Deref::deref(&self) returns &Self. The payload is the
                        // receiver, not the mutex contents.
                        self.set_alias(dest.local, Alias::SelfRef);
                        return Ok(());
                    }
                    _ => {}
                }
            }
            return Err("Deref is only modelled on a mutex guard or the receiver".into());
        }
        if is_std_partial_eq(def) {
            if args.len() != 2 {
                return Err("PartialEq call with unexpected arity".into());
            }
            if !selected_impl_is_modelled(self.tcx, func)? {
                let compared = operand_peeled_ty(self.body.locals(), &args[0])?;
                return Err(format!(
                    "PartialEq for {} is not the derived implementation; == and != are modelled only for derived PartialEq",
                    ty_text(compared)
                ));
            }
            let l = self.deref_operand(&args[0], instrs, &span)?;
            let r = self.deref_operand(&args[1], instrs, &span)?;
            let ty = self.deref_operand_ty(&args[0])?;
            let op = if is_std_partial_ne(def) {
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
        if let Some(kind) = wrapping_kind(def) {
            return self.int_method(kind, args, dest, span, instrs);
        }
        if is_std_arguments_from_str(def) {
            let msg = args
                .first()
                .and_then(const_str)
                .ok_or_else(|| "panic message is not a constant string".to_string())?;
            if dest.projection.is_empty() {
                self.panic_msgs.insert(dest.local, msg);
            }
            return Ok(());
        }
        if is_std_unreachable(def) {
            instrs.push(Instr {
                kind: InstrKind::PanicIf {
                    cond: Expr::Const {
                        value: Value::Bool(true),
                        ty: Type::Bool,
                    },
                    message: "unreachable".into(),
                },
                span,
            });
            return Ok(());
        }
        if is_panic_call(def) {
            let msg = self.panic_message(args);
            instrs.push(Instr {
                kind: InstrKind::PanicIf {
                    cond: Expr::Const {
                        value: Value::Bool(true),
                        ty: Type::Bool,
                    },
                    message: msg,
                },
                span,
            });
            return Ok(());
        }
        if is_std_drop(def) {
            if !selected_item_is_std(func)? {
                return Err("drop is modelled only for the standard library function".into());
            }
            if let Some(arg) = args.first()
                && let Some(p) = operand_place(arg)
            {
                self.reject_ambiguous(p.local)?;
                if !p.projection.is_empty() {
                    let ty = arg
                        .ty(self.body.locals())
                        .map_err(|e| format!("operand type: {e}"))?;
                    if needs_user_drop(self.tcx, ty) {
                        return Err(
                            "a user Drop implementation is not modelled on a local or mem::drop"
                                .into(),
                        );
                    }
                    return Ok(());
                }
                if let Some(Alias::Guard(mutex)) = self.aliases.get(&p.local).cloned() {
                    instrs.push(Instr {
                        kind: InstrKind::Unlock { mutex },
                        span,
                    });
                    self.aliases.remove(&p.local);
                    return Ok(());
                }
                if matches!(self.aliases.get(&p.local), Some(Alias::GuardRef)) {
                    return Ok(());
                }
                let ty = arg
                    .ty(self.body.locals())
                    .map_err(|e| format!("operand type: {e}"))?;
                if needs_user_drop(self.tcx, ty) {
                    return Err(
                        "a user Drop implementation is not modelled on a local or mem::drop".into(),
                    );
                }
            }
            return Ok(());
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
                let value = wrapping_expr(op, ty, l, r);
                self.write_place(dest, value, span, instrs)
            }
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
                rhs: Box::new(const_int(&ty, switch_value(&ty, val)?)),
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
        let mut next_synth = self.synth;
        let _ = &mut next_synth;
        let mut current_term = None;
        let mut prev_synth: Option<u32> = None;
        for (i, (val, dest)) in branches.iter().enumerate() {
            let cond = Expr::Binary {
                op: BinOp::Eq,
                ty: ty.clone(),
                lhs: Box::new(Expr::Reg { id: reg.clone() }),
                rhs: Box::new(const_int(&ty, switch_value(&ty, *val)?)),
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
        self.synth = next_synth;
        current_term.ok_or_else(|| "empty switch".into())
    }

    fn fresh_synth(&mut self) -> u32 {
        let id = self.synth;
        self.synth += 1;
        id
    }

    fn try_split_bool_cast(
        &mut self,
        st: &rustc_public::mir::Statement,
        current_id: u32,
        instrs: &mut Vec<Instr>,
    ) -> Result<Option<u32>, String> {
        let StatementKind::Assign(place, Rvalue::Cast(_, op, dest_ty)) = &st.kind else {
            return Ok(None);
        };
        let from = op
            .ty(self.body.locals())
            .map_err(|e| format!("operand type: {e}"))?;
        if !matches!(from.kind().rigid(), Some(RigidTy::Bool)) {
            return Ok(None);
        }
        let to = map_value_ty(*dest_ty)
            .ok_or_else(|| format!("cast to {} is not supported", ty_text(*dest_ty)))?;
        let Type::Int { .. } = to else {
            return Err("cast from bool is only modelled for integers".into());
        };
        let span = span_or(
            st.source_info.span,
            &self.req.dir,
            &span_of(self.body.span, &self.req.dir),
        );
        let cond = self.operand_expr(op, instrs, &span)?;
        let then_id = self.fresh_synth();
        let else_id = self.fresh_synth();
        let cont_id = self.fresh_synth();
        self.blocks.push(Block {
            id: current_id,
            instrs: std::mem::take(instrs),
            term: Terminator::Branch {
                cond,
                then_target: Target {
                    block: then_id,
                    moves: vec![],
                },
                else_target: Target {
                    block: else_id,
                    moves: vec![],
                },
                span: span.clone(),
            },
        });
        let mut then_instrs = Vec::new();
        self.write_place(place, const_int(&to, 1), span.clone(), &mut then_instrs)?;
        self.blocks.push(Block {
            id: then_id,
            instrs: then_instrs,
            term: Terminator::Jump {
                target: Target {
                    block: cont_id,
                    moves: vec![],
                },
                span: span.clone(),
            },
        });
        let mut else_instrs = Vec::new();
        self.write_place(place, const_int(&to, 0), span.clone(), &mut else_instrs)?;
        self.blocks.push(Block {
            id: else_id,
            instrs: else_instrs,
            term: Terminator::Jump {
                target: Target {
                    block: cont_id,
                    moves: vec![],
                },
                span,
            },
        });
        Ok(Some(cont_id))
    }

    /// `Err(payload)` whose variant is not a constant is stored by branching
    /// on the error discriminant. An unknown payload is never an empty error.
    fn try_split_result_store(
        &mut self,
        st: &rustc_public::mir::Statement,
        current_id: u32,
        instrs: &mut Vec<Instr>,
    ) -> Result<Option<u32>, String> {
        let StatementKind::Assign(
            place,
            Rvalue::Aggregate(AggregateKind::Adt(def, variant, _, _, _), ops),
        ) = &st.kind
        else {
            return Ok(None);
        };
        if !is_std_result(*def) || !place.projection.is_empty() {
            return Ok(None);
        }
        let dest_ty = self.body.locals()[place.local].ty;
        if !is_result_unit(dest_ty) {
            return Ok(None);
        }
        if variant_index(def, *variant)? == 0 {
            return Ok(None);
        }
        if ops.len() != 1 {
            return Err("Err payload is not a single value".into());
        }
        if matches!(ops[0], Operand::Constant(_)) {
            return Ok(None);
        }
        let span = span_or(
            st.source_info.span,
            &self.req.dir,
            &span_of(self.body.span, &self.req.dir),
        );
        let err = result_error_enum(dest_ty)?;
        let err_ty = result_error_ir(dest_ty)?;
        let discr = self.operand_expr(&ops[0], instrs, &span)?;
        let cont_id = self.fresh_synth();
        let mut arms = Vec::new();
        for v in err.variants() {
            arms.push((discr_of(err, v.idx())?, v.name()));
        }
        if arms.is_empty() {
            return Err("error enum has no variants".into());
        }
        let mut next_test = current_id;
        for (i, (value, name)) in arms.iter().enumerate() {
            let arm_id = self.fresh_synth();
            let fail_id = self.fresh_synth();
            let cond = Expr::Binary {
                op: BinOp::Eq,
                ty: err_ty.clone(),
                lhs: Box::new(discr.clone()),
                rhs: Box::new(const_int(&err_ty, *value)),
            };
            let term = Terminator::Branch {
                cond,
                then_target: Target {
                    block: arm_id,
                    moves: vec![],
                },
                else_target: Target {
                    block: fail_id,
                    moves: vec![],
                },
                span: span.clone(),
            };
            if i == 0 {
                self.blocks.push(Block {
                    id: next_test,
                    instrs: std::mem::take(instrs),
                    term,
                });
            } else {
                self.blocks.push(Block {
                    id: next_test,
                    instrs: vec![],
                    term,
                });
            }
            let mut arm_instrs = Vec::new();
            self.write_place(
                place,
                Expr::Const {
                    value: Value::Error(Some(name.clone())),
                    ty: Type::Error,
                },
                span.clone(),
                &mut arm_instrs,
            )?;
            self.blocks.push(Block {
                id: arm_id,
                instrs: arm_instrs,
                term: Terminator::Jump {
                    target: Target {
                        block: cont_id,
                        moves: vec![],
                    },
                    span: span.clone(),
                },
            });
            if i + 1 == arms.len() {
                self.blocks.push(Block {
                    id: fail_id,
                    instrs: vec![],
                    term: Terminator::Panic {
                        message: "error discriminant is not a variant".into(),
                        span: span.clone(),
                    },
                });
            }
            next_test = fail_id;
        }
        Ok(Some(cont_id))
    }

    fn set_alias(&mut self, local: MirLocal, alias: Alias) {
        let dest_ty = self.body.locals()[local].ty;
        let alias = match alias {
            Alias::Guard(_) if is_ref_ty(dest_ty) => Alias::GuardRef,
            other => other,
        };
        if self.const_refs.contains_key(&local) {
            self.ambiguous_aliases.insert(local);
            self.ambiguous_const_refs.insert(local);
        }
        let writes = self.alias_writes.entry(local).or_insert(0);
        *writes += 1;
        if *writes > 1 {
            self.ambiguous_aliases.insert(local);
        }
        self.aliases.insert(local, alias);
    }

    /// A loop can assign a reference after the code that uses it, in the order
    /// of the blocks, so each use is checked again when all are translated.
    fn reject_reassigned_after_use(&self) -> Result<(), String> {
        for &local in self.used_refs.borrow().iter() {
            self.check_unambiguous(local)?;
        }
        Ok(())
    }

    fn reject_ambiguous(&self, local: MirLocal) -> Result<(), String> {
        self.used_refs.borrow_mut().insert(local);
        self.check_unambiguous(local)
    }

    fn check_unambiguous(&self, local: MirLocal) -> Result<(), String> {
        if self.ambiguous_aliases.contains(&local) || self.ambiguous_const_refs.contains(&local) {
            return Err("a reference assigned on more than one path is not modelled".into());
        }
        Ok(())
    }

    fn panic_message(&self, args: &[Operand]) -> String {
        for arg in args {
            if let Some(p) = operand_place(arg)
                && let Some(msg) = self.panic_msgs.get(&p.local)
            {
                return msg.clone();
            }
            if let Some(msg) = const_str(arg) {
                return msg;
            }
        }
        "panic".into()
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
        if self.locals.iter().any(|l| l.id == result_tag_id(0)) {
            return self.read_place(&place, instrs, span);
        }
        // Model the return local as an error local on demand.
        if !self.locals.iter().any(|l| l.id == local_id(0)) {
            self.locals.push(Local {
                id: local_id(0),
                name: local_id(0),
                ty: Type::Error,
            });
        }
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
                    let discr = discr_of(*def, *variant)?;
                    let name = enum_ir_name(*def);
                    return Ok(Expr::Const {
                        value: Value::Int(discr),
                        ty: Type::Int {
                            bits: 64,
                            signed: true,
                            name: Some(name),
                        },
                    });
                }
                if is_std_result(*def) {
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
            AggregateKind::Array(_) => {
                let mut elems = Vec::new();
                for op in ops {
                    elems.push(self.operand_expr(op, instrs, span)?);
                }
                Ok(Expr::ArrayLit { elems })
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
            // Assigning the reference itself is not a use of it.
            self.check_unambiguous(place.local)?;
        } else {
            self.reject_ambiguous(place.local)?;
        }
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
            if is_ref_ty(lty) {
                if self.aliases.contains_key(&place.local) {
                    self.ambiguous_aliases.insert(place.local);
                    self.ambiguous_const_refs.insert(place.local);
                    return Ok(());
                }
                if self
                    .const_refs
                    .get(&place.local)
                    .is_some_and(|prev| prev != &value)
                {
                    self.ambiguous_const_refs.insert(place.local);
                }
                self.const_refs.insert(place.local, value);
                return Ok(());
            }
            if is_mutexish(lty) {
                return Ok(());
            }
            if shape_of(lty).is_some() {
                return Err(format!(
                    "this way to make a value of type {} is not supported",
                    ty_text(lty)
                ));
            }
            if is_result_unit(lty) {
                let (tag, payload, stored) = result_parts(lty, &value)?;
                instrs.push(Instr {
                    kind: InstrKind::StoreLocal {
                        local: result_tag_id(place.local),
                        path: vec![],
                        value: tag,
                    },
                    span: span.clone(),
                });
                instrs.push(Instr {
                    kind: InstrKind::StoreLocal {
                        local: result_payload_id(place.local),
                        path: vec![],
                        value: payload,
                    },
                    span: span.clone(),
                });
                instrs.push(Instr {
                    kind: InstrKind::StoreLocal {
                        local: local_id(place.local),
                        path: vec![],
                        value: stored,
                    },
                    span,
                });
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
        if let Some((local, idx)) = tuple_proj(place)
            && is_tuple_ty(self.body.locals()[local].ty)
        {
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
        Err("cannot write this place".into())
    }

    fn read_place(
        &mut self,
        place: &MirPlace,
        instrs: &mut Vec<Instr>,
        span: &Span,
    ) -> Result<Expr, String> {
        self.reject_ambiguous(place.local)?;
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
                    return Err(format!(
                        "index of a non-array field {field}: {}",
                        other.describe()
                    ));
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
        if place.projection.len() == 2
            && matches!(place.projection[0], ProjectionElem::Downcast(_))
            && matches!(place.projection[1], ProjectionElem::Field(0, _))
            && is_result_unit(self.body.locals()[place.local].ty)
        {
            let ty = result_error_ir(self.body.locals()[place.local].ty)?;
            let dst = self.fresh_reg(ty);
            instrs.push(Instr {
                kind: InstrKind::LoadLocal {
                    dst: dst.clone(),
                    local: result_payload_id(place.local),
                    path: vec![],
                },
                span: span.clone(),
            });
            return Ok(Expr::Reg { id: dst });
        }
        if let Some(value) = self.read_variant_field(place, span, instrs)? {
            return Ok(value);
        }
        if place.projection.is_empty() {
            if self.ambiguous_const_refs.contains(&place.local) {
                return Err("a reference assigned on more than one path is not modelled".into());
            }
            if let Some(c) = self.const_refs.get(&place.local).cloned() {
                return Ok(c);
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
        Err("cannot read this place".into())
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
            Operand::RuntimeChecks(kind) => Ok(Expr::Const {
                value: Value::Bool(self.runtime_check(kind.clone())),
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
                if p.projection.is_empty() && self.ambiguous_const_refs.contains(&p.local) {
                    return Err("a reference assigned on more than one path is not modelled".into());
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
            .map_err(|e| format!("operand type: {e}"))?;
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
                        Type::Bool => Value::Bool(alloc.read_bool().map_err(|e| format!("{e}"))?),
                        Type::Int { bits, signed, name } => {
                            if name.is_some()
                                && let Some(def) = adt_of(ty)
                            {
                                Value::Int(decode_enum_alloc(def, alloc).ok_or_else(|| {
                                    "enum constant could not be decoded from the compiler"
                                        .to_string()
                                })?)
                            } else {
                                Value::Int(decode_alloc(alloc, *bits, *signed)?)
                            }
                        }
                        Type::Error => {
                            return Err("allocated error constants are not modelled".into());
                        }
                        Type::Array { len, elem } => decode_array(alloc, *len, elem)?,
                        Type::String { .. }
                        | Type::Struct { .. }
                        | Type::Slice { .. }
                        | Type::Map { .. }
                        | Type::Keys { .. }
                        | Type::Time
                        | Type::Duration => {
                            return Err("constant of an unmodelled type".into());
                        }
                    };
                    return Ok(Expr::Const { value, ty: ir });
                }
                ConstantKind::ZeroSized => {
                    if let Some(def) = adt_of(ty)
                        && def.kind() == AdtKind::Enum
                    {
                        let discr = discr_of(def, def.variants()[0].idx())?;
                        return Ok(Expr::Const {
                            value: Value::Int(discr),
                            ty: ir,
                        });
                    }
                }
                ConstantKind::Unevaluated(_) => {
                    if let Ok(alloc) = eval_mir_const(self.tcx, &c.const_) {
                        let value = match &ir {
                            Type::Bool => {
                                Value::Bool(alloc.read_bool().map_err(|e| format!("{e}"))?)
                            }
                            Type::Int { bits, signed, name } => {
                                if name.is_some()
                                    && let Some(def) = adt_of(ty)
                                {
                                    Value::Int(decode_enum_alloc(def, &alloc).ok_or_else(|| {
                                        "enum constant could not be decoded from the compiler"
                                            .to_string()
                                    })?)
                                } else {
                                    Value::Int(decode_alloc(&alloc, *bits, *signed)?)
                                }
                            }
                            Type::Array { len, elem } => decode_array(&alloc, *len, elem)?,
                            _ => {
                                return Err(format!(
                                    "unsupported constant of type {}",
                                    ty_text(ty)
                                ));
                            }
                        };
                        return Ok(Expr::Const { value, ty: ir });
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
        if is_ref_ty(ty) {
            return ref_const_expr(self.tcx, c);
        }
        Err(format!("unsupported constant of type {}", ty_text(ty)))
    }

    fn alias_of_place(&self, place: &MirPlace) -> Result<Option<Alias>, String> {
        self.reject_ambiguous(place.local)?;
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
                    return Ok(self.flatten.outer.get(&idx).cloned().map(Alias::Field));
                }
                Some(Alias::InnerRef) | Some(Alias::GuardRef) => {
                    return Ok(self.flatten.data.get(&idx).cloned().map(Alias::Field));
                }
                _ => {}
            }
        }
        if place.projection.len() == 1 && matches!(place.projection[0], ProjectionElem::Deref) {
            if let Some(Alias::RefLocal(l)) = self.aliases.get(&place.local) {
                self.reject_ambiguous(*l)?;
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
                Some(Alias::SelfRef) => {
                    return Ok(self.flatten.outer.get(&idx).cloned());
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
                Some(Alias::SelfRef) => self.flatten.outer.get(&idx).cloned(),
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
            Some(Alias::SelfRef) => self.flatten.outer.get(&idx).cloned(),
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

    fn prepend_param_locals(&mut self, params: &[Param]) -> Result<(), String> {
        let span = span_of(self.body.span, &self.req.dir);
        let mut instrs = Vec::new();
        for (i, param) in params.iter().enumerate() {
            let local = i + 2;
            if !self.locals.iter().any(|l| l.id == local_id(local)) {
                continue;
            }
            instrs.push(Instr {
                kind: InstrKind::StoreLocal {
                    local: local_id(local),
                    path: vec![],
                    value: Expr::Param {
                        name: param.name.clone(),
                    },
                },
                span: span.clone(),
            });
        }
        if let Some(block) = self.blocks.iter_mut().find(|b| b.id == 0) {
            instrs.append(&mut block.instrs);
            block.instrs = instrs;
        }
        Ok(())
    }

    fn propagate_copies(&mut self) {
        for block in &mut self.blocks {
            let mut env: HashMap<String, Expr> = HashMap::new();
            let mut kept = Vec::new();
            for instr in block.instrs.drain(..) {
                match &instr.kind {
                    InstrKind::StoreLocal { local, path, value } if path.is_empty() => {
                        let value = subst_expr(value, &env);
                        if atomic_expr(&value) {
                            env.insert(local.clone(), value.clone());
                        } else {
                            env.remove(local);
                        }
                        kept.push(Instr {
                            kind: InstrKind::StoreLocal {
                                local: local.clone(),
                                path: vec![],
                                value,
                            },
                            span: instr.span,
                        });
                    }
                    InstrKind::LoadLocal { dst, local, path } if path.is_empty() => {
                        if let Some(value) = env.get(local).cloned() {
                            env.insert(dst.clone(), value.clone());
                            kept.push(Instr {
                                kind: InstrKind::Let {
                                    dst: dst.clone(),
                                    value,
                                },
                                span: instr.span,
                            });
                        } else {
                            env.remove(dst);
                            kept.push(instr);
                        }
                    }
                    InstrKind::Let { dst, value } => {
                        let value = subst_expr(value, &env);
                        if atomic_expr(&value) {
                            env.insert(dst.clone(), value.clone());
                        } else {
                            env.remove(dst);
                        }
                        kept.push(Instr {
                            kind: InstrKind::Let {
                                dst: dst.clone(),
                                value,
                            },
                            span: instr.span,
                        });
                    }
                    _ => {
                        env.clear();
                        kept.push(instr);
                    }
                }
            }
            block.instrs = kept;
            block.term = subst_term(&block.term, &env);
        }
    }

    fn drop_unused(&mut self) {
        loop {
            let mut used = HashMap::<String, usize>::new();
            for block in &self.blocks {
                for instr in &block.instrs {
                    for name in instr_uses(&instr.kind) {
                        *used.entry(name).or_insert(0) += 1;
                    }
                }
                for name in term_uses(&block.term) {
                    *used.entry(name).or_insert(0) += 1;
                }
            }
            let mut changed = false;
            for block in &mut self.blocks {
                let before = block.instrs.len();
                block.instrs.retain(|instr| match &instr.kind {
                    InstrKind::Let { dst, .. } | InstrKind::LoadLocal { dst, .. } => {
                        used.get(dst).copied().unwrap_or(0) > 0
                    }
                    InstrKind::StoreLocal { local, path, .. } if path.is_empty() => {
                        used.get(local).copied().unwrap_or(0) > 0
                    }
                    _ => true,
                });
                if block.instrs.len() != before {
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
    }

    fn runtime_check(&self, kind: rustc_public::mir::RuntimeChecks) -> bool {
        match kind {
            rustc_public::mir::RuntimeChecks::OverflowChecks => self.req.overflow_checks,
            rustc_public::mir::RuntimeChecks::UbChecks
            | rustc_public::mir::RuntimeChecks::ContractChecks => self.req.debug_assertions,
        }
    }

    fn read_discriminant(
        &mut self,
        place: &MirPlace,
        instrs: &mut Vec<Instr>,
        span: &Span,
    ) -> Result<Expr, String> {
        let ty = self.body.locals()[place.local].ty;
        if place.projection.is_empty() && is_result_unit(ty) {
            let dst = self.fresh_reg(Type::Int {
                bits: 64,
                signed: true,
                name: None,
            });
            instrs.push(Instr {
                kind: InstrKind::LoadLocal {
                    dst: dst.clone(),
                    local: result_tag_id(place.local),
                    path: vec![],
                },
                span: span.clone(),
            });
            return Ok(Expr::Reg { id: dst });
        }
        if let Some(tag) = self.read_tag(place, span, instrs)? {
            return Ok(tag);
        }
        self.read_place(place, instrs, span)
    }

    fn operand_ir_ty(&self, op: &Operand) -> Result<Type, String> {
        let ty = op
            .ty(self.body.locals())
            .map_err(|e| format!("operand type: {e}"))?;
        map_value_ty(ty).ok_or_else(|| format!("operand type {} is not modelled", ty_text(ty)))
    }

    fn field_ty(&self, name: &str) -> Result<Type, String> {
        // Recompute from flatten is not stored; look at inner/direct fields.
        if self.flatten.outer.values().any(|n| n == name) {
            let fields = self
                .type_def
                .variants()
                .into_iter()
                .next()
                .ok_or("type has no fields")?
                .fields();
            for f in fields {
                if f.name == name {
                    return map_data_ty(f.ty())
                        .ok_or_else(|| format!("field {name} is unmodelled"));
                }
            }
        }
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

fn find_type(module: &str, name: &str) -> Result<AdtDef, String> {
    let mut hits = Vec::new();
    for def in local_crate().adts() {
        if def.kind() != AdtKind::Struct {
            continue;
        }
        let n = def.name();
        if short_name(&n) == name && module_matches(&n, module, false) {
            hits.push(def);
        }
    }
    match hits.len() {
        1 => Ok(hits.remove(0)),
        0 => Err(format!(
            "type {module}::{name} was not found as a whole path from the crate root"
        )),
        n => Err(format!(
            "type {module}::{name} matches {n} items; the module path is ambiguous"
        )),
    }
}

fn find_type_by_name(full: &str) -> Option<AdtDef> {
    local_crate()
        .adts()
        .into_iter()
        .find(|def| def.name() == full)
}

fn find_method(module: &str, ty: &str, method: &str) -> Result<Option<FnDef>, String> {
    let mut hits = Vec::new();
    for item in local_crate().fn_defs() {
        let n = item.name();
        if path_last(&n) == method
            && method_type_name(&n).as_deref() == Some(ty)
            && module_matches(&n, module, true)
            && item.body().is_some()
        {
            hits.push(item);
        }
    }
    match hits.len() {
        0 => Ok(None),
        1 => Ok(Some(hits.remove(0))),
        n => Err(format!(
            "method {ty}::{method} matches {n} items; the module path is ambiguous"
        )),
    }
}

fn method_names(module: &str, ty: &str) -> Vec<String> {
    let mut out = Vec::new();
    for item in local_crate().fn_defs() {
        let n = item.name();
        if method_type_name(&n).as_deref() == Some(ty) && module_matches(&n, module, true) {
            out.push(path_last(&n));
        }
    }
    out.sort();
    out.dedup();
    out
}

fn normalize_module(module: &str) -> String {
    let module = module.trim().trim_start_matches("./").replace('/', "::");
    if module == "." { String::new() } else { module }
}

fn path_segments(name: &str) -> Vec<String> {
    let mut segs = Vec::new();
    let mut cur = String::new();
    let mut depth = 0i32;
    let chars: Vec<char> = name.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '<' {
            depth += 1;
            cur.push(c);
        } else if c == '>' {
            depth = depth.saturating_sub(1);
            cur.push(c);
        } else if c == ':' && depth == 0 && chars.get(i + 1) == Some(&':') {
            if !cur.is_empty() {
                segs.push(cur.trim().to_string());
                cur.clear();
            }
            i += 1;
        } else {
            cur.push(c);
        }
        i += 1;
    }
    if !cur.is_empty() {
        segs.push(cur.trim().to_string());
    }
    segs
}

fn path_last(name: &str) -> String {
    path_segments(name)
        .last()
        .cloned()
        .unwrap_or_else(|| name.to_string())
}

fn crate_relative_segments(name: &str) -> Vec<String> {
    let mut segs = path_segments(name);
    let krate = local_crate().name;
    if segs.first().map(String::as_str) == Some(krate.as_str()) {
        segs.remove(0);
    }
    segs
}

fn item_module_path(name: &str, method: bool) -> String {
    let mut segs = crate_relative_segments(name);
    if segs.is_empty() {
        return String::new();
    }
    if method {
        segs.pop();
    }
    if segs
        .last()
        .is_some_and(|s| s.starts_with("<impl") || s.starts_with("impl"))
    {
        segs.pop();
    } else if method && !segs.is_empty() {
        // `module::Type::method` — drop the type.
        segs.pop();
    } else if !segs.is_empty() {
        // `module::Type` — drop the type.
        segs.pop();
    }
    segs.join("::")
}

fn module_matches(item: &str, module: &str, method: bool) -> bool {
    item_module_path(item, method) == normalize_module(module)
}

fn method_type_name(name: &str) -> Option<String> {
    let segs = path_segments(name);
    if segs.len() < 2 {
        return None;
    }
    let prev = &segs[segs.len() - 2];
    if let Some(inner) = prev
        .strip_prefix("<impl ")
        .or_else(|| prev.strip_prefix("impl "))
        .and_then(|s| s.strip_suffix('>').or(Some(s)))
    {
        let inner = inner.split(" as ").next().unwrap_or(inner).trim();
        return Some(short_name(inner));
    }
    Some(prev.clone())
}

fn field_enum_defs(type_def: AdtDef) -> Vec<AdtDef> {
    let mut out = Vec::new();
    let mut push = |ty: Ty| {
        if let Some(def) = adt_of(ty)
            && def.kind() == AdtKind::Enum
            && def.variants().iter().all(|v| v.fields().is_empty())
            && !out.contains(&def)
        {
            out.push(def);
        }
        if let Some(inner) = mutex_inner_ty(ty)
            && inner.kind() == AdtKind::Struct
        {
            for variant in inner.variants() {
                for field in variant.fields() {
                    if let Some(def) = adt_of(field.ty())
                        && def.kind() == AdtKind::Enum
                        && def.variants().iter().all(|v| v.fields().is_empty())
                        && !out.contains(&def)
                    {
                        out.push(def);
                    }
                }
            }
        }
    };
    for variant in type_def.variants() {
        for field in variant.fields() {
            push(field.ty());
        }
    }
    out
}

fn collect_enums_and_errors_in(
    tcx: TyCtxt<'_>,
    dir: &Path,
    field_enums: &[AdtDef],
    constants: &mut Vec<Constant>,
    errors: &mut Vec<ErrorDecl>,
    diags: &mut Vec<Diagnostic>,
) {
    let _ = errors;
    let mut owners: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for def in field_enums {
        let def = *def;
        let name = enum_ir_name(def);
        for v in def.variants() {
            let Ok(discr) = discr_of(def, v.idx()) else {
                diags.push(diag(
                    "rust.unsupported.construct",
                    format!("discriminant of {}::{} is not known", name, v.name()),
                    span_of(def.span(), dir),
                    None,
                ));
                continue;
            };
            constants.push(Constant {
                name: format!("{name}::{}", v.name()),
                ty: Type::Int {
                    bits: 64,
                    signed: true,
                    name: Some(name.clone()),
                },
                value: Value::Int(discr),
                span: span_of(def.span(), dir),
            });
            owners.entry(v.name()).or_default().push(name.clone());
        }
        if let Some(discr) = default_discriminant(tcx, def, dir) {
            let key = format!("default::{name}");
            if !constants.iter().any(|c| c.name == key) {
                constants.push(Constant {
                    name: key,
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
    for (variant, enums) in owners {
        let mut unique = enums;
        unique.sort();
        unique.dedup();
        if unique.len() != 1 {
            diags.push(diag(
                "rust.ambiguous.constant",
                format!(
                    "variant {variant} is declared by {}; a contract must not use the bare name",
                    unique.join(" and ")
                ),
                Span {
                    file: String::new(),
                    line: 0,
                    column: 0,
                    call: 0,
                },
                None,
            ));
            continue;
        }
        let enum_name = unique.remove(0);
        let Some(qualified) = constants
            .iter()
            .find(|c| c.name == format!("{enum_name}::{variant}"))
            .cloned()
        else {
            continue;
        };
        constants.push(Constant {
            name: variant,
            ty: qualified.ty,
            value: qualified.value,
            span: qualified.span,
        });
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
    if !is_std_mutex(def) {
        return None;
    }
    let args = match ty.kind().rigid() {
        Some(RigidTy::Adt(_, args)) => args.clone(),
        _ => return None,
    };
    let inner = args.0.first()?.ty()?;
    adt_of(*inner)
}

/// Compiler spellings of modelled fields, parameters and results.
/// The IR stores integer width, so `usize` and `u64` look the same there.
/// Replay needs the declared Rust type, which only the compiler knows.
fn declared_types(
    def: AdtDef,
    flatten: &Flatten,
    procedures: &[Procedure],
    module: &str,
    type_name: &str,
) -> Result<String, String> {
    let mut parts = Vec::new();
    let variant = def
        .variants()
        .into_iter()
        .next()
        .ok_or("struct has no variant")?;
    if let Some(inner_name) = &flatten.inner_name {
        let inner = mutex_inner_ty(
            variant
                .fields()
                .iter()
                .find(|f| f.name == flatten.mutex.clone().unwrap_or_default())
                .ok_or("mutex field missing")?
                .ty(),
        )
        .ok_or("mutex payload missing")?;
        let _ = inner_name;
        let inner_variant = inner
            .variants()
            .into_iter()
            .next()
            .ok_or("mutex payload has no variant")?;
        for f in inner_variant.fields() {
            if flatten.data.values().any(|name| name == &f.name) {
                parts.push(format!("field.{}={}", f.name, declared_ty_text(f.ty())));
            }
        }
    }
    for f in variant.fields() {
        if flatten.mutex.as_deref() == Some(f.name.as_str()) {
            continue;
        }
        if flatten.outer.values().any(|name| name == &f.name)
            || flatten.data.values().any(|name| name == &f.name)
        {
            parts.push(format!("field.{}={}", f.name, declared_ty_text(f.ty())));
        }
    }
    for proc in procedures {
        if !proc.supported {
            continue;
        }
        let Some(item) = find_method(module, type_name, &proc.name)? else {
            continue;
        };
        let sig = item.fn_sig().skip_binder();
        for (i, ty) in sig.inputs().iter().enumerate().skip(1) {
            parts.push(format!(
                "param.{}.{}={}",
                proc.name,
                i - 1,
                declared_ty_text(*ty)
            ));
        }
        let out = sig.output();
        if !out.kind().is_unit() {
            parts.push(format!("result.{}={}", proc.name, declared_ty_text(out)));
        }
    }
    // Array spellings contain `;`, so records are separated by newlines.
    Ok(parts.join("\n"))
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
            let name = enum_ir_name(*def);
            Some(Type::Int {
                bits: 64,
                signed: true,
                name: Some(name),
            })
        }
        RigidTy::Array(elem, len) => {
            let n = len.eval_target_usize().ok()?;
            // The subset models arrays of integers or booleans. An array of
            // enums would start at 0, which is not a discriminant when the
            // enum has no zero variant.
            if !matches!(
                elem.kind().rigid(),
                Some(RigidTy::Bool | RigidTy::Int(_) | RigidTy::Uint(_))
            ) {
                return None;
            }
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
            let Type::Int { bits, signed, .. } = ir else {
                return None;
            };
            let value = Value::Int(decode_alloc(alloc, *bits, *signed).ok()?);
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
        if is_std_mutex_guard(def) || is_std_poison_error(def) {
            return true;
        }
        // Only the Result of Mutex::lock is an unmodelled lock value.
        // Result<(), E> is the method's return and must be stored.
        if is_std_result(def) {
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
    adt_of(ty).map(is_std_mutex_guard).unwrap_or(false)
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
    if !is_std_result(def) {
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

fn is_std_crate(def: impl CrateDef) -> bool {
    let krate = def.krate();
    if krate.is_local {
        return false;
    }
    let num = rustc_public::rustc_internal::crate_num(&krate);
    SYSROOT_CRATES.with(|ids| ids.borrow().contains(&num.as_u32()))
}

/// A crate is the standard library only when the compiler loaded it from the
/// sysroot. The analysed crate is never that library, even if it is named
/// `core`, `alloc` or `std`.
fn record_sysroot_crates(tcx: TyCtxt<'_>) -> Result<(), String> {
    let Some(sysroot) = std::env::var_os("POTOCA_RUST_SYSROOT").map(PathBuf::from) else {
        return Err("POTOCA_RUST_SYSROOT is not set".into());
    };
    let sysroot = sysroot
        .canonicalize()
        .map_err(|e| format!("sysroot: {e}"))?;
    let mut ids = HashSet::new();
    for krate in external_crates() {
        if krate.is_local {
            continue;
        }
        let num = rustc_public::rustc_internal::crate_num(&krate);
        let source = tcx.used_crate_source(num);
        let mut from_sysroot = false;
        for path in source.paths() {
            let Ok(canon) = path.canonicalize() else {
                continue;
            };
            if canon.starts_with(&sysroot) {
                from_sysroot = true;
                break;
            }
        }
        if from_sysroot {
            ids.insert(num.as_u32());
        }
    }
    SYSROOT_CRATES.with(|slot| {
        *slot.borrow_mut() = ids;
    });
    Ok(())
}

fn path_has(def: impl CrateDef, segment: &str) -> bool {
    path_segments(&def.name()).iter().any(|s| s == segment)
}

fn is_std_result(def: AdtDef) -> bool {
    is_std_crate(def) && path_last(&def.name()) == "Result" && path_has(def, "result")
}

fn is_std_mutex(def: AdtDef) -> bool {
    is_std_crate(def) && path_last(&def.name()) == "Mutex" && path_has(def, "sync")
}

fn is_std_mutex_guard(def: AdtDef) -> bool {
    is_std_crate(def) && path_last(&def.name()) == "MutexGuard" && path_has(def, "sync")
}

fn is_std_poison_error(def: AdtDef) -> bool {
    is_std_crate(def) && path_last(&def.name()) == "PoisonError" && path_has(def, "sync")
}

fn peel_refs(mut ty: Ty) -> Ty {
    loop {
        match ty.kind().rigid() {
            Some(RigidTy::Ref(_, inner, _)) => ty = *inner,
            _ => return ty,
        }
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

/// IR name of a fieldless enum. The short name is kept when it is unique in
/// the crate. A shared short name becomes an identifier built from the full
/// path, so two enums named `Pick` stay distinct.
fn enum_ir_name(def: AdtDef) -> String {
    let short = short_name(&def.name());
    let shared = local_crate().adts().iter().any(|other| {
        other.kind() == AdtKind::Enum
            && other.def_id() != def.def_id()
            && short_name(&other.name()) == short
    });
    if !shared {
        return short;
    }
    let mut out = String::new();
    for c in def.name().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() || out.starts_with(|c: char| c.is_ascii_digit()) {
        out.insert(0, 'e');
    }
    out
}

/// Rust path of an enum, valid from any module of the analysed crate.
fn enum_crate_path(def: AdtDef) -> String {
    let segs = crate_relative_segments(&def.name());
    if segs.is_empty() {
        format!("crate::{}", short_name(&def.name()))
    } else {
        format!("crate::{}", segs.join("::"))
    }
}

fn declared_ty_text(ty: Ty) -> String {
    if let Some(RigidTy::Adt(def, _)) = ty.kind().rigid()
        && def.kind() == AdtKind::Enum
        && def.variants().iter().all(|v| v.fields().is_empty())
    {
        return enum_crate_path(*def);
    }
    ty_text(ty)
}

fn span_of(span: MirSpan, dir: &Path) -> Span {
    let file = span.get_filename();
    let lines = span.get_lines();
    let rel = crate_relative(&file, dir);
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

fn hash_chunk(hasher: &mut sha2::Sha256, bytes: &[u8]) {
    use sha2::Digest;
    hasher.update((bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

fn source_hash(rustc_args: &[String], sources: &[PathBuf], dir: &Path) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    let root = dir
        .canonicalize()
        .map_err(|e| format!("crate directory: {e}"))?;
    let mut prefixes = vec![
        dir.to_string_lossy().into_owned(),
        root.to_string_lossy().into_owned(),
    ];
    prefixes.sort_by_key(|prefix| std::cmp::Reverse(prefix.len()));
    prefixes.dedup();
    let mut hasher = Sha256::new();
    for arg in rustc_args {
        let mut stable = arg.clone();
        for prefix in &prefixes {
            if !prefix.is_empty() {
                stable = stable.replace(prefix, "<crate>");
            }
        }
        hash_chunk(&mut hasher, stable.as_bytes());
    }
    let mut files = sources.to_vec();
    files.sort();
    files.dedup();
    for file in files {
        let rel = file
            .strip_prefix(&root)
            .map_err(|_| format!("{} is outside the copied crate", file.display()))?;
        hash_chunk(&mut hasher, rel.to_string_lossy().as_bytes());
        hash_chunk(
            &mut hasher,
            &std::fs::read(&file).map_err(|e| format!("{}: {e}", file.display()))?,
        );
    }
    Ok(format!("sha256:{}", hex::encode(hasher.finalize())))
}

/// Files the compiler read. A real file outside the copied crate is refused,
/// and so is a non-Rust file inside it, which is how `include_str!` shows up.
pub fn compiler_inputs(tcx: TyCtxt<'_>, dir: &Path) -> Result<Vec<PathBuf>, String> {
    if !tcx.sess.env_depinfo.borrow().is_empty() {
        return Err(
            "the crate reads an environment variable at compile time; env! and option_env! are refused"
                .into(),
        );
    }
    let root = dir
        .canonicalize()
        .map_err(|e| format!("crate directory: {e}"))?;
    let sysroot = std::env::var_os("POTOCA_RUST_SYSROOT").map(PathBuf::from);
    let sysroot = sysroot.and_then(|p| p.canonicalize().ok());
    let mut sources = Vec::new();
    for file in tcx.sess.source_map().files().iter() {
        let Some(path) = file.name.clone().into_local_path() else {
            continue;
        };
        let Ok(canon) = path.canonicalize() else {
            continue;
        };
        if canon.starts_with(&root) {
            if canon.extension().and_then(|e| e.to_str()) != Some("rs") {
                return Err(format!(
                    "compile-time read of {} is refused; include!, include_str! and include_bytes! are not hashed as crate modules",
                    canon.display()
                ));
            }
            sources.push(canon);
            continue;
        }
        if let Some(sysroot) = &sysroot
            && canon.starts_with(sysroot)
        {
            continue;
        }
        return Err(format!(
            "source file {} is outside the copied crate",
            canon.display()
        ));
    }
    if sources.is_empty() {
        return Err("the compiler reported no crate source files".into());
    }
    Ok(sources)
}

fn overflow_panic(op: MirBinOp) -> String {
    match op {
        MirBinOp::Add => "attempt to add with overflow".into(),
        MirBinOp::Sub => "attempt to subtract with overflow".into(),
        MirBinOp::Mul => "attempt to multiply with overflow".into(),
        _ => "attempt to compute with overflow".into(),
    }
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
        (MirBinOp::Mul, Type::Int { bits, signed, .. }) if *bits < 32 => {
            let wide = Type::Int {
                bits: 64,
                signed: true,
                name: None,
            };
            let prod = Expr::Binary {
                op: BinOp::Mul,
                ty: wide.clone(),
                lhs: Box::new(Expr::Convert {
                    to: wide.clone(),
                    operand: Box::new(l),
                }),
                rhs: Box::new(Expr::Convert {
                    to: wide.clone(),
                    operand: Box::new(r),
                }),
            };
            let (lo, hi) = ty.int_range().ok_or("integer type has no range")?;
            let below = Expr::Binary {
                op: BinOp::Lt,
                ty: wide.clone(),
                lhs: Box::new(prod.clone()),
                rhs: Box::new(const_int(&wide, lo)),
            };
            let above = Expr::Binary {
                op: BinOp::Gt,
                ty: wide,
                lhs: Box::new(prod),
                rhs: Box::new(const_int(
                    &Type::Int {
                        bits: 64,
                        signed: true,
                        name: None,
                    },
                    hi,
                )),
            };
            let _ = signed;
            Ok(Expr::Binary {
                op: BinOp::Or,
                ty: Type::Bool,
                lhs: Box::new(below),
                rhs: Box::new(above),
            })
        }
        (MirBinOp::Mul, Type::Int { bits: 32 | 64, .. }) => Ok(shapes::mul_overflow(ty, l, r)),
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
        .unwrap_or_else(|_| "assertion failed".into())
}

enum IntMethod {
    Wrapping(BinOp),
}

fn wrapping_kind(def: FnDef) -> Option<IntMethod> {
    if !is_std_crate(def) {
        return None;
    }
    let sig = def.fn_sig().skip_binder();
    let recv = sig.inputs().first()?;
    if !matches!(
        recv.kind().rigid(),
        Some(RigidTy::Int(_) | RigidTy::Uint(_))
    ) {
        return None;
    }
    let method = path_last(&def.name());
    let op = match method.as_str() {
        "wrapping_add" => BinOp::Add,
        "wrapping_sub" => BinOp::Sub,
        "wrapping_mul" => BinOp::Mul,
        _ => return None,
    };
    Some(IntMethod::Wrapping(op))
}

fn wrapping_expr(op: BinOp, ty: Type, l: Expr, r: Expr) -> Expr {
    let Type::Int { bits, .. } = ty.clone() else {
        return Expr::Binary {
            op,
            ty,
            lhs: Box::new(l),
            rhs: Box::new(r),
        };
    };
    // Widen to a signed 64-bit integer so the mathematical result is not an
    // unsigned overflow. Convert then wraps to the original type, and that
    // wrap is not a NoOverflow violation.
    let _ = bits;
    let wide = Type::Int {
        bits: 64,
        signed: true,
        name: None,
    };
    let widen = |e: Expr| Expr::Convert {
        to: wide.clone(),
        operand: Box::new(e),
    };
    Expr::Convert {
        to: ty,
        operand: Box::new(Expr::Binary {
            op,
            ty: wide.clone(),
            lhs: Box::new(widen(l)),
            rhs: Box::new(widen(r)),
        }),
    }
}

fn integer_not(ty: Type, v: Expr) -> Result<Expr, String> {
    match &ty {
        Type::Bool => Ok(Expr::Unary {
            op: UnOp::Not,
            ty,
            operand: Box::new(v),
        }),
        Type::Int { signed: true, .. } => Ok(Expr::Binary {
            op: BinOp::Sub,
            ty: ty.clone(),
            lhs: Box::new(const_int(&ty, -1)),
            rhs: Box::new(v),
        }),
        Type::Int {
            signed: false,
            bits: 128,
            ..
        } => Err("bitwise not on u128 is outside the integers TLC can represent".into()),
        Type::Int { signed: false, .. } => {
            let (_, hi) = ty.int_range().ok_or("integer type has no range")?;
            Ok(Expr::Binary {
                op: BinOp::Sub,
                ty: ty.clone(),
                lhs: Box::new(const_int(&ty, hi)),
                rhs: Box::new(v),
            })
        }
        _ => Err("bitwise not is only modelled for integers and bool".into()),
    }
}

fn decode_alloc(alloc: &Allocation, bits: u8, signed: bool) -> Result<i128, String> {
    let raw = alloc.read_uint().map_err(|e| format!("{e}"))?;
    decode_bits(raw, bits, signed)
}

fn decode_bits(raw: u128, bits: u8, signed: bool) -> Result<i128, String> {
    if bits == 0 || bits > 128 {
        return Err(format!("integer width {bits} is not modelled"));
    }
    let mask = if bits == 128 {
        u128::MAX
    } else {
        (1u128 << bits) - 1
    };
    let bits_val = raw & mask;
    if signed {
        if bits == 128 {
            return Ok(bits_val as i128);
        }
        let sign = 1u128 << (bits - 1);
        if bits_val & sign != 0 {
            Ok((bits_val | !mask) as i128)
        } else {
            Ok(bits_val as i128)
        }
    } else if bits_val > i128::MAX as u128 {
        Err("unsigned constant does not fit in the modelled integer".into())
    } else {
        Ok(bits_val as i128)
    }
}

fn decode_array(alloc: &Allocation, len: u32, elem: &Type) -> Result<Value, String> {
    let Type::Int { bits, signed, .. } = elem else {
        if matches!(elem, Type::Bool) {
            let raw = alloc.raw_bytes().map_err(|e| format!("{e}"))?;
            if raw.len() < len as usize {
                return Err("array constant is shorter than its type".into());
            }
            let mut items = Vec::new();
            for byte in raw.iter().take(len as usize) {
                items.push(Value::Bool(*byte != 0));
            }
            return Ok(Value::Array(items));
        }
        return Err("array constant element type is not modelled".into());
    };
    let width = usize::from(*bits / 8);
    if width == 0 {
        return Err("array element width is not modelled".into());
    }
    let raw = alloc.raw_bytes().map_err(|e| format!("{e}"))?;
    let need = width * len as usize;
    if raw.len() < need {
        return Err("array constant is shorter than its type".into());
    }
    let mut items = Vec::new();
    for chunk in raw[..need].chunks_exact(width) {
        let mut buf = [0u8; 16];
        buf[..width].copy_from_slice(chunk);
        let bits_val = u128::from_le_bytes(buf);
        items.push(Value::Int(decode_bits(bits_val, *bits, *signed)?));
    }
    Ok(Value::Array(items))
}

fn switch_value(ty: &Type, val: u128) -> Result<i128, String> {
    match ty {
        Type::Bool => decode_bits(val, 8, false),
        Type::Int { bits, signed, .. } => decode_bits(val, *bits, *signed),
        _ => Err("switch value is not an integer".into()),
    }
}

fn discr_of(def: AdtDef, idx: VariantIdx) -> Result<i128, String> {
    let d = def.discriminant_for_variant(idx);
    match d.ty.kind().rigid() {
        Some(RigidTy::Int(i)) => decode_bits(d.val, int_bits(*i), true),
        Some(RigidTy::Uint(u)) => decode_bits(d.val, uint_bits(*u), false),
        _ => Err(format!(
            "discriminant type {} is not an integer",
            ty_text(d.ty)
        )),
    }
}

/// A reference constant is decoded from the allocation the compiler stored,
/// never from the source text of the span.
fn ref_const_expr(tcx: TyCtxt<'_>, c: &ConstOperand) -> Result<Expr, String> {
    let ty = c.ty();
    let pointee = peel_refs(ty);
    let Some(ir) = map_value_ty(pointee) else {
        return Err(format!("unsupported constant of type {}", ty_text(ty)));
    };
    let alloc = match c.const_.kind() {
        ConstantKind::Allocated(alloc) => alloc.clone(),
        ConstantKind::Unevaluated(_) => eval_mir_const(tcx, &c.const_)?,
        ConstantKind::ZeroSized | ConstantKind::Ty(_) | ConstantKind::Param(_) => {
            return Err(format!("unsupported constant of type {}", ty_text(ty)));
        }
    };
    let mut target = alloc;
    let mut layers = 0;
    let mut current = ty;
    while let Some(RigidTy::Ref(_, inner, _)) = current.kind().rigid() {
        target = ref_target_alloc(&target)?;
        current = *inner;
        layers += 1;
    }
    if layers == 0 {
        return Err(format!("unsupported constant of type {}", ty_text(ty)));
    }
    let value = decode_modelled_alloc(&ir, pointee, &target)?;
    Ok(Expr::Const { value, ty: ir })
}

fn ref_target_alloc(alloc: &Allocation) -> Result<Allocation, String> {
    let ptr_len = MachineInfo::target_pointer_width().bytes();
    if alloc.bytes.len() < ptr_len {
        return Err("reference constant is not a pointer".into());
    }
    let Some((prov_at, prov)) = alloc.provenance.ptrs.first() else {
        return Err("reference constant has no provenance".into());
    };
    if *prov_at != 0 {
        return Err("reference constant provenance is not at the start of the pointer".into());
    }
    let offset = alloc
        .read_partial_uint(0..ptr_len)
        .map_err(|e| format!("{e}"))? as usize;
    if offset != 0 {
        return Err("reference constant with a non-zero offset is not modelled".into());
    }
    match GlobalAlloc::from(prov.0) {
        GlobalAlloc::Memory(mem) => Ok(mem),
        _ => Err("reference constant does not point at a memory allocation".into()),
    }
}

fn decode_modelled_alloc(ir: &Type, ty: Ty, alloc: &Allocation) -> Result<Value, String> {
    match ir {
        Type::Bool => Ok(Value::Bool(alloc.read_bool().map_err(|e| format!("{e}"))?)),
        Type::Int { bits, signed, name } => {
            if name.is_some()
                && let Some(def) = adt_of(ty)
            {
                Ok(Value::Int(decode_enum_alloc(def, alloc).ok_or_else(
                    || "enum constant could not be decoded from the compiler".to_string(),
                )?))
            } else {
                Ok(Value::Int(decode_alloc(alloc, *bits, *signed)?))
            }
        }
        Type::Array { len, elem } => decode_array(alloc, *len, elem),
        Type::Error
        | Type::String { .. }
        | Type::Struct { .. }
        | Type::Slice { .. }
        | Type::Map { .. }
        | Type::Keys { .. }
        | Type::Time
        | Type::Duration => Err("constant of an unmodelled type".into()),
    }
}

/// Evaluate a named const, an associated const, or a promoted constant with
/// the compiler, then read the resulting allocation. Source text is not used.
fn eval_mir_const(tcx: TyCtxt<'_>, c: &MirConst) -> Result<Allocation, String> {
    let internal = rustc_public::rustc_internal::internal(tcx, c.clone());
    let evaluated = match internal {
        rustc_middle::mir::Const::Val(value, ty) => rustc_middle::mir::Const::Val(value, ty),
        rustc_middle::mir::Const::Unevaluated(uneval, ty) => {
            let typing_env = rustc_middle::ty::TypingEnv::fully_monomorphized();
            let value = tcx
                .const_eval_resolve(typing_env, uneval, rustc_span::DUMMY_SP)
                .map_err(|_| "constant could not be evaluated by the compiler".to_string())?;
            rustc_middle::mir::Const::Val(value, ty)
        }
        rustc_middle::mir::Const::Ty(_, _) => {
            return Err("type-level constant is not modelled".into());
        }
    };
    let stable = rustc_public::rustc_internal::stable(evaluated);
    match stable.kind() {
        ConstantKind::Allocated(alloc) => Ok(alloc.clone()),
        ConstantKind::ZeroSized => Err("zero-sized constant is not modelled here".into()),
        ConstantKind::Unevaluated(_) | ConstantKind::Ty(_) | ConstantKind::Param(_) => {
            Err("constant could not be evaluated by the compiler".into())
        }
    }
}

fn const_str(op: &Operand) -> Option<String> {
    let Operand::Constant(c) = op else {
        return None;
    };
    match c.const_.kind() {
        ConstantKind::Allocated(alloc) => string_from_alloc(alloc, c.const_.ty()),
        _ => None,
    }
}

/// A `&str` constant is a fat pointer: provenance, offset and length.
/// The allocation bytes of that pointer are not the string.
fn string_from_alloc(alloc: &Allocation, ty: Ty) -> Option<String> {
    let pointee = match ty.kind().rigid() {
        Some(RigidTy::Ref(_, inner, _)) => *inner,
        _ => ty,
    };
    if !matches!(pointee.kind().rigid(), Some(RigidTy::Str)) {
        return None;
    }
    if alloc.provenance.ptrs.is_empty() {
        let bytes = alloc.raw_bytes().ok()?;
        return std::str::from_utf8(&bytes).ok().map(str::to_string);
    }
    let ptr_len = MachineInfo::target_pointer_width().bytes();
    if alloc.bytes.len() != ptr_len * 2 {
        return None;
    }
    let (prov_at, prov) = alloc.provenance.ptrs.first()?;
    if *prov_at != 0 {
        return None;
    }
    let offset = alloc.read_partial_uint(0..ptr_len).ok()? as usize;
    let len = alloc.read_partial_uint(ptr_len..ptr_len * 2).ok()? as usize;
    let GlobalAlloc::Memory(mem) = GlobalAlloc::from(prov.0) else {
        return None;
    };
    let bytes = mem.raw_bytes().ok()?;
    let end = offset.checked_add(len)?;
    let slice = bytes.get(offset..end)?;
    std::str::from_utf8(slice).ok().map(str::to_string)
}

fn is_panic_call(def: FnDef) -> bool {
    if def.is_intrinsic() {
        let n = def.as_intrinsic().map(|i| i.fn_name()).unwrap_or_default();
        return n == "unreachable" || n == "abort";
    }
    if !is_std_crate(def) {
        return false;
    }
    matches!(
        parent_last(def).as_deref(),
        Some("panicking" | "rt" | "panic")
    ) && matches!(
        path_last(&def.name()).as_str(),
        "panic" | "panic_fmt" | "panic_display" | "begin_panic" | "panic_nounwind"
    )
}

fn ty_text(ty: Ty) -> String {
    format!("{ty}")
}

fn crate_relative(file: &str, dir: &Path) -> String {
    let path = Path::new(file);
    if let Ok(rel) = path.strip_prefix(dir) {
        return rel.display().to_string();
    }
    if let (Ok(canon_file), Ok(canon_dir)) = (path.canonicalize(), dir.canonicalize())
        && let Ok(rel) = canon_file.strip_prefix(&canon_dir)
    {
        return rel.display().to_string();
    }
    if let Some(idx) = file.find("/library/") {
        return file[idx + 1..].to_string();
    }
    if let Some(idx) = file.rfind("/src/") {
        return file[idx + 1..].to_string();
    }
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| file.to_string())
}

fn rvalue_text(rv: &Rvalue) -> String {
    match rv {
        Rvalue::Use(_, _) => "use".into(),
        Rvalue::Repeat(_, _) => "repeat".into(),
        Rvalue::Ref(_, _, _) => "reference".into(),
        Rvalue::ThreadLocalRef(_) => "thread-local reference".into(),
        Rvalue::AddressOf(_, _) => "address-of".into(),
        Rvalue::Len(_) => "len".into(),
        Rvalue::Cast(_, _, ty) => format!("cast to {}", ty_text(*ty)),
        Rvalue::BinaryOp(_, _, _) => "binary operation".into(),
        Rvalue::CheckedBinaryOp(_, _, _) => "checked binary operation".into(),
        Rvalue::UnaryOp(_, _) => "unary operation".into(),
        Rvalue::Discriminant(_) => "discriminant".into(),
        Rvalue::Aggregate(_, _) => "aggregate".into(),
        Rvalue::CopyForDeref(_) => "copy for deref".into(),
        Rvalue::Reborrow(_, _, _) => "reborrow".into(),
    }
}

fn default_discriminant(tcx: TyCtxt<'_>, def: AdtDef, dir: &Path) -> Option<i128> {
    let imp = selected_default_impl(tcx, def)?;
    // Only a Default body that is a single constant is applied. A body
    // with control flow is not evaluated and not read as its first value.
    let _ = dir;
    for item in imp.associated_items() {
        let fname = item.def_id.name();
        if path_last(&fname) != "default" {
            continue;
        }
        let func = FnDef(item.def_id.def_id());
        if let Some(discr) = default_from_body(def, func) {
            return Some(discr);
        }
    }
    None
}

fn default_from_body(def: AdtDef, func: FnDef) -> Option<i128> {
    let body = func.body()?;
    let mut found = None;
    for block in &body.blocks {
        match &block.terminator.kind {
            TerminatorKind::Goto { .. } | TerminatorKind::Return => {}
            _ => return None,
        }
        for stmt in &block.statements {
            match &stmt.kind {
                StatementKind::StorageLive(_)
                | StatementKind::StorageDead(_)
                | StatementKind::Nop
                | StatementKind::FakeRead(_, _)
                | StatementKind::ConstEvalCounter
                | StatementKind::AscribeUserType { .. } => {}
                StatementKind::Assign(
                    _,
                    Rvalue::Aggregate(AggregateKind::Adt(adt, variant, _, _, _), ops),
                ) if *adt == def && ops.is_empty() => {
                    if found.is_some() {
                        return None;
                    }
                    found = discr_of(def, *variant).ok();
                }
                StatementKind::Assign(_, Rvalue::Use(Operand::Copy(p) | Operand::Move(p), _))
                    if p.projection.is_empty() => {}
                _ => return None,
            }
        }
    }
    found
}

/// Struct fields omitted from `initial` start at zero. A Default that is not
/// that zero value must be reported, including a single constant such as 5.
fn struct_default_is_not_model_zero(tcx: TyCtxt<'_>, def: AdtDef) -> bool {
    let Some(imp) = selected_default_impl(tcx, def) else {
        return false;
    };
    for item in imp.associated_items() {
        if path_last(&item.def_id.name()) != "default" {
            continue;
        }
        let func = FnDef(item.def_id.def_id());
        if !struct_default_body_is_zero(def, func) {
            return true;
        }
    }
    false
}

fn struct_default_body_is_zero(def: AdtDef, func: FnDef) -> bool {
    let Some(body) = func.body() else {
        return false;
    };
    let mut seen = false;
    for block in &body.blocks {
        match &block.terminator.kind {
            TerminatorKind::Goto { .. } | TerminatorKind::Return => {}
            _ => return false,
        }
        for stmt in &block.statements {
            match &stmt.kind {
                StatementKind::StorageLive(_)
                | StatementKind::StorageDead(_)
                | StatementKind::Nop
                | StatementKind::FakeRead(_, _)
                | StatementKind::ConstEvalCounter
                | StatementKind::AscribeUserType { .. } => {}
                StatementKind::Assign(
                    _,
                    Rvalue::Aggregate(AggregateKind::Adt(adt, _, _, _, _), ops),
                ) if *adt == def => {
                    if seen {
                        return false;
                    }
                    seen = true;
                    for op in ops {
                        if !operand_is_model_zero(op) {
                            return false;
                        }
                    }
                }
                StatementKind::Assign(_, Rvalue::Use(Operand::Copy(p) | Operand::Move(p), _))
                    if p.projection.is_empty() => {}
                _ => return false,
            }
        }
    }
    seen
}

fn operand_is_model_zero(op: &Operand) -> bool {
    let Operand::Constant(c) = op else {
        return false;
    };
    match c.const_.kind() {
        ConstantKind::ZeroSized => true,
        ConstantKind::Allocated(alloc) => {
            if let Ok(v) = alloc.read_bool() {
                return !v;
            }
            alloc.read_uint().ok() == Some(0)
        }
        _ => false,
    }
}

fn default_requires_initial(tcx: TyCtxt<'_>, def: AdtDef) -> bool {
    if def.kind() != AdtKind::Enum {
        return false;
    }
    let Some(imp) = selected_default_impl(tcx, def) else {
        return false;
    };
    for item in imp.associated_items() {
        if path_last(&item.def_id.name()) != "default" {
            continue;
        }
        let func = FnDef(item.def_id.def_id());
        if default_from_body(def, func).is_none() {
            return true;
        }
    }
    false
}

fn decode_enum_alloc(def: AdtDef, alloc: &Allocation) -> Option<i128> {
    let bytes = alloc.raw_bytes().ok()?;
    if bytes.is_empty() || bytes.len() > 16 {
        return None;
    }
    let bits = (bytes.len() * 8) as u8;
    let raw = alloc.read_uint().ok()?;
    let signed = decode_bits(raw, bits, true).ok()?;
    let unsigned = decode_bits(raw, bits, false).ok()?;
    for v in def.variants() {
        let d = discr_of(def, v.idx()).ok()?;
        if d == signed || d == unsigned {
            return Some(d);
        }
    }
    None
}

fn result_tag_id(local: usize) -> String {
    format!("l{local}_tag")
}

fn result_payload_id(local: usize) -> String {
    format!("l{local}_err")
}

fn result_error_enum(ty: Ty) -> Result<AdtDef, String> {
    let kind = ty.kind();
    let Some(RigidTy::Adt(def, args)) = kind.rigid() else {
        return Err("Result type is not an ADT".into());
    };
    if !is_std_result(*def) {
        return Err("return type is not std Result".into());
    }
    let Some(err_ty) = args.0.get(1).and_then(|a| a.ty()) else {
        return Err("Result has no error type".into());
    };
    let Some(err) = adt_of(*err_ty) else {
        return Err(format!(
            "Result error type {} is not a fieldless enum",
            ty_text(*err_ty)
        ));
    };
    if err.kind() != AdtKind::Enum || err.variants().iter().any(|v| !v.fields().is_empty()) {
        return Err(format!(
            "Result error type {} is not a fieldless enum",
            ty_text(*err_ty)
        ));
    }
    Ok(err)
}

fn result_error_ir(ty: Ty) -> Result<Type, String> {
    let err = result_error_enum(ty)?;
    Ok(Type::Int {
        bits: 64,
        signed: true,
        name: Some(short_name(&err.name())),
    })
}

fn result_parts(ty: Ty, value: &Expr) -> Result<(Expr, Expr, Expr), String> {
    let err = result_error_enum(ty)?;
    let err_ty = result_error_ir(ty)?;
    let tag_ty = Type::Int {
        bits: 64,
        signed: true,
        name: None,
    };
    match value {
        Expr::Const {
            value: Value::Error(None),
            ..
        } => Ok((
            const_int(&tag_ty, 0),
            const_int(&err_ty, 0),
            Expr::Const {
                value: Value::Error(None),
                ty: Type::Error,
            },
        )),
        Expr::Const {
            value: Value::Int(d),
            ..
        } => {
            let variant = err
                .variants()
                .into_iter()
                .find(|v| discr_of(err, v.idx()).ok() == Some(*d))
                .map(|v| v.name())
                .ok_or_else(|| format!("error discriminant {d} is not a variant"))?;
            Ok((
                const_int(&tag_ty, 1),
                const_int(&err_ty, *d),
                Expr::Const {
                    value: Value::Error(Some(variant)),
                    ty: Type::Error,
                },
            ))
        }
        Expr::Const {
            value: Value::Error(Some(variant)),
            ..
        } if !variant.is_empty() => {
            let discr = err
                .variants()
                .into_iter()
                .find(|v| v.name() == *variant)
                .and_then(|v| discr_of(err, v.idx()).ok())
                .ok_or_else(|| format!("error variant {variant} is not declared"))?;
            Ok((
                const_int(&tag_ty, 1),
                const_int(&err_ty, discr),
                Expr::Const {
                    value: Value::Error(Some(variant.clone())),
                    ty: Type::Error,
                },
            ))
        }
        _ => Err("error variant is not known".into()),
    }
}

fn callee_def(func: &Operand) -> Result<FnDef, String> {
    Ok(callee(func)?.0)
}

fn callee(func: &Operand) -> Result<(FnDef, GenericArgs), String> {
    let ty = match func {
        Operand::Constant(c) => c.ty(),
        _ => return Err("indirect call is not supported".into()),
    };
    match ty.kind().rigid() {
        Some(RigidTy::FnDef(def, args)) => Ok((*def, args.clone())),
        _ => Err(format!("call target {} is not a function", ty_text(ty))),
    }
}

fn atomic_expr(expr: &Expr) -> bool {
    matches!(
        expr,
        Expr::Const { .. } | Expr::Reg { .. } | Expr::Param { .. }
    )
}

enum SelectedTraitImpl<'tcx> {
    BuiltinStd,
    Impl {
        impl_id: rustc_span::def_id::DefId,
        impl_args: rustc_middle::ty::GenericArgs<'tcx>,
        trait_ref: rustc_middle::ty::TraitRef<'tcx>,
    },
}

fn crate_is_std_def(_tcx: TyCtxt<'_>, def_id: rustc_span::def_id::DefId) -> bool {
    if def_id.krate == rustc_span::def_id::LOCAL_CRATE {
        return false;
    }
    SYSROOT_CRATES.with(|ids| ids.borrow().contains(&def_id.krate.as_u32()))
}

/// Core impls for references and arrays delegate to the pointee or element.
/// Follow that impl, or refuse when it cannot be resolved.
fn delegated_wrapper_impl<'tcx>(
    tcx: TyCtxt<'tcx>,
    trait_ref: rustc_middle::ty::TraitRef<'tcx>,
) -> Result<Option<SelectedTraitImpl<'tcx>>, String> {
    let partial_eq = tcx.lang_items().partial_eq_trait();
    let eq = tcx.lang_items().eq_trait();
    if Some(trait_ref.def_id) != partial_eq && Some(trait_ref.def_id) != eq {
        return Ok(None);
    }
    let self_ty = trait_ref.self_ty();
    let inner = match self_ty.kind() {
        rustc_middle::ty::TyKind::Ref(_, pointee, _) => *pointee,
        rustc_middle::ty::TyKind::Array(elem, _) => *elem,
        _ => return Ok(None),
    };
    let mut args: Vec<rustc_middle::ty::GenericArg<'tcx>> = vec![inner.into()];
    if trait_ref.args.len() > 1 {
        let rhs = trait_ref.args.type_at(1);
        let peeled = match rhs.kind() {
            rustc_middle::ty::TyKind::Ref(_, pointee, _) => *pointee,
            rustc_middle::ty::TyKind::Array(elem, _) => *elem,
            _ => rhs,
        };
        args.push(peeled.into());
        for arg in trait_ref.args.iter().skip(2) {
            args.push(arg);
        }
    }
    let next = rustc_middle::ty::TraitRef::new(tcx, trait_ref.def_id, args);
    match selected_trait_impl(tcx, next) {
        Some(selected) => Ok(Some(selected)),
        None => Err("delegating standard-library impl could not be followed to the pointee".into()),
    }
}

/// The impl rustc selected for a trait obligation. Builtin impls are the
/// standard library's. A user impl is returned with the trait ref of the call.
fn selected_trait_impl<'tcx>(
    tcx: TyCtxt<'tcx>,
    trait_ref: rustc_middle::ty::TraitRef<'tcx>,
) -> Option<SelectedTraitImpl<'tcx>> {
    if trait_ref.args.is_empty() {
        return None;
    }
    let typing_env = rustc_middle::ty::TypingEnv::fully_monomorphized();
    match tcx.codegen_select_candidate(typing_env.as_query_input(trait_ref)) {
        Ok(rustc_middle::traits::ImplSource::UserDefined(data)) => Some(SelectedTraitImpl::Impl {
            impl_id: data.impl_def_id,
            impl_args: data.args,
            trait_ref,
        }),
        Ok(rustc_middle::traits::ImplSource::Builtin(_, _)) => Some(SelectedTraitImpl::BuiltinStd),
        Ok(rustc_middle::traits::ImplSource::Param(_)) | Err(_) => None,
    }
}

fn selected_trait_impl_of_call<'tcx>(
    tcx: TyCtxt<'tcx>,
    func: &Operand,
) -> Result<Option<SelectedTraitImpl<'tcx>>, String> {
    let (def, args) = callee(func)?;
    let method = rustc_public::rustc_internal::internal(tcx, def.def_id());
    let call_args = rustc_public::rustc_internal::internal(tcx, args);
    let typing_env = rustc_middle::ty::TypingEnv::fully_monomorphized();
    // Confirm the compiler can name the concrete instance. The resolved
    // method's own arguments are the impl's arguments, which are empty for a
    // non-generic impl, so the trait reference is taken from the call.
    if rustc_middle::ty::Instance::try_resolve(tcx, typing_env, method, call_args)
        .map_err(|_| "call could not be resolved".to_string())?
        .is_none()
    {
        return Ok(None);
    }
    if let Some(trait_id) = tcx.trait_of_assoc(method) {
        let trait_ref = rustc_middle::ty::TraitRef::from_assoc(tcx, trait_id, call_args);
        return Ok(selected_trait_impl(tcx, trait_ref));
    }
    if let Some(impl_id) = tcx.impl_of_assoc(method) {
        if !tcx.impl_is_of_trait(impl_id) {
            // Inherent methods such as Mutex::lock are not trait impls.
            return Ok(if crate_is_std_def(tcx, impl_id) {
                Some(SelectedTraitImpl::BuiltinStd)
            } else {
                None
            });
        }
        let trait_ref = tcx
            .impl_trait_ref(impl_id)
            .instantiate(tcx, call_args)
            .skip_normalization();
        return Ok(selected_trait_impl(tcx, trait_ref));
    }
    Ok(None)
}

/// The impl rustc selected for this call. Modelling is allowed only when that
/// impl is loaded from the sysroot, or when it is the derive of exactly the
/// trait and type arguments of the call. A sysroot impl for a reference or an
/// array is followed to the pointee or element impl.
fn selected_impl_is_modelled(tcx: TyCtxt<'_>, func: &Operand) -> Result<bool, String> {
    let Some(mut selected) = selected_trait_impl_of_call(tcx, func)? else {
        return Ok(false);
    };
    let mut hops = 0;
    loop {
        hops += 1;
        if hops > 8 {
            return Ok(false);
        }
        match selected {
            SelectedTraitImpl::BuiltinStd => return Ok(true),
            SelectedTraitImpl::Impl {
                impl_id,
                impl_args,
                trait_ref,
            } => {
                if crate_is_std_def(tcx, impl_id) {
                    if let Some(next) = delegated_wrapper_impl(tcx, trait_ref)? {
                        selected = next;
                        continue;
                    }
                    return Ok(true);
                }
                if !tcx.is_builtin_derived(impl_id) {
                    return Ok(false);
                }
                let implemented = tcx
                    .impl_trait_ref(impl_id)
                    .instantiate(tcx, impl_args)
                    .skip_normalization();
                return Ok(implemented == trait_ref);
            }
        }
    }
}

fn selected_impl_is_std(tcx: TyCtxt<'_>, func: &Operand) -> Result<bool, String> {
    let Some(selected) = selected_trait_impl_of_call(tcx, func)? else {
        return Ok(false);
    };
    match selected {
        SelectedTraitImpl::BuiltinStd => Ok(true),
        SelectedTraitImpl::Impl { impl_id, .. } => Ok(crate_is_std_def(tcx, impl_id)),
    }
}

fn selected_item_is_std(func: &Operand) -> Result<bool, String> {
    let (def, args) = callee(func)?;
    let instance = Instance::resolve(def, &args).map_err(|e| format!("resolve call: {e}"))?;
    Ok(is_std_crate(instance.def))
}

fn parent_last(def: impl CrateDef) -> Option<String> {
    let name = def.def_id().parent()?.name();
    let last = path_last(&name);
    Some(last.split('<').next().unwrap_or(&last).trim().to_string())
}

fn is_std_mutex_lock(def: FnDef) -> bool {
    is_std_crate(def)
        && path_last(&def.name()) == "lock"
        && parent_last(def).as_deref() == Some("Mutex")
}

fn is_std_result_unwrap(def: FnDef) -> bool {
    is_std_crate(def)
        && path_last(&def.name()) == "unwrap"
        && parent_last(def).as_deref() == Some("Result")
}

fn is_std_deref(def: FnDef) -> bool {
    if !is_std_crate(def) {
        return false;
    }
    matches!(
        (path_last(&def.name()).as_str(), parent_last(def).as_deref()),
        ("deref", Some("Deref")) | ("deref_mut", Some("DerefMut"))
    )
}

fn is_std_partial_eq(def: FnDef) -> bool {
    is_std_crate(def)
        && matches!(path_last(&def.name()).as_str(), "eq" | "ne")
        && parent_last(def).as_deref() == Some("PartialEq")
}

fn is_std_partial_ne(def: FnDef) -> bool {
    is_std_partial_eq(def) && path_last(&def.name()) == "ne"
}

fn operand_peeled_ty(locals: &[rustc_public::mir::LocalDecl], op: &Operand) -> Result<Ty, String> {
    let ty = op.ty(locals).map_err(|e| format!("operand type: {e}"))?;
    Ok(peel_refs(ty))
}

fn selected_impl_for_ty<'tcx>(
    tcx: TyCtxt<'tcx>,
    trait_id: rustc_span::def_id::DefId,
    ty: Ty,
) -> Option<SelectedTraitImpl<'tcx>> {
    if tcx.generics_of(trait_id).count() != 1 {
        return None;
    }
    let internal_ty = rustc_public::rustc_internal::internal(tcx, ty);
    let trait_ref = rustc_middle::ty::TraitRef::new(tcx, trait_id, [internal_ty]);
    selected_trait_impl(tcx, trait_ref)
}

fn selected_default_impl(tcx: TyCtxt<'_>, def: AdtDef) -> Option<ImplDef> {
    let trait_id = tcx.get_diagnostic_item(rustc_span::sym::Default)?;
    match selected_impl_for_ty(tcx, trait_id, def.ty())? {
        SelectedTraitImpl::Impl { impl_id, .. } => {
            let stable = rustc_public::rustc_internal::stable(impl_id);
            Some(ImplDef(stable))
        }
        SelectedTraitImpl::BuiltinStd => None,
    }
}

fn has_drop_impl(tcx: TyCtxt<'_>, def: AdtDef) -> bool {
    let Some(drop_trait) = tcx.lang_items().drop_trait() else {
        return false;
    };
    match selected_impl_for_ty(tcx, drop_trait, def.ty()) {
        Some(SelectedTraitImpl::Impl { impl_id, .. }) => !crate_is_std_def(tcx, impl_id),
        Some(SelectedTraitImpl::BuiltinStd) | None => false,
    }
}

fn note_hand_written_default(
    tcx: TyCtxt<'_>,
    def: AdtDef,
    dir: &Path,
    diags: &mut Vec<Diagnostic>,
) {
    if selected_default_impl(tcx, def).is_some() {
        if default_requires_initial(tcx, def) {
            // The pipeline matches this diagnostic to the state field by the
            // IR enum name. The short name is not unique when another enum
            // in the crate shares it.
            let ir_name = enum_ir_name(def);
            diags.push(Diagnostic {
                code: "rust.default.requires_initial".into(),
                severity: Severity::Note,
                message: format!(
                    "{ir_name} has a Default that is not a single constant; initial is required for an omitted field"
                ),
                span: span_of(def.span(), dir),
                procedure: Some(ir_name),
            });
        } else if def.kind() == AdtKind::Struct && struct_default_is_not_model_zero(tcx, def) {
            diags.push(Diagnostic {
                code: "rust.default.handwritten".into(),
                severity: Severity::Note,
                message: format!(
                    "{} has a Default that is not a single constant; omitted initial fields do not start from Default::default()",
                    short_name(&def.name())
                ),
                span: span_of(def.span(), dir),
                procedure: None,
            });
        }
    }
}

fn needs_user_drop(tcx: TyCtxt<'_>, ty: Ty) -> bool {
    needs_user_drop_seen(tcx, ty, &mut HashSet::new())
}

fn needs_user_drop_seen(tcx: TyCtxt<'_>, ty: Ty, seen: &mut HashSet<String>) -> bool {
    if is_ref_ty(ty) || ty.kind().is_unit() {
        return false;
    }
    let key = format!("{ty:?}");
    if !seen.insert(key) {
        return false;
    }
    match ty.kind().rigid() {
        Some(RigidTy::Adt(def, args)) => {
            if has_drop_impl(tcx, *def) {
                return true;
            }
            for variant in def.variants() {
                for field in variant.fields() {
                    if needs_user_drop_seen(tcx, field.ty(), seen) {
                        return true;
                    }
                }
            }
            for arg in &args.0 {
                if let Some(inner) = arg.ty()
                    && needs_user_drop_seen(tcx, *inner, seen)
                {
                    return true;
                }
            }
            false
        }
        Some(RigidTy::Array(elem, _)) => needs_user_drop_seen(tcx, *elem, seen),
        Some(RigidTy::Tuple(fields)) => {
            for field in fields {
                if needs_user_drop_seen(tcx, *field, seen) {
                    return true;
                }
            }
            false
        }
        _ => false,
    }
}

fn refuse_shared_enum_names(field_enums: &[AdtDef], dir: &Path, diags: &mut Vec<Diagnostic>) {
    let mut seen: BTreeMap<String, String> = BTreeMap::new();
    for def in field_enums {
        let short = short_name(&def.name());
        let full = def.name();
        if let Some(previous) = seen.get(&short) {
            if previous != &full {
                diags.push(diag(
                    "rust.ambiguous.enum",
                    format!(
                        "enum {short} is declared by {previous} and {full}; the short name is ambiguous"
                    ),
                    span_of(def.span(), dir),
                    None,
                ));
            }
        } else {
            seen.insert(short, full);
        }
    }
}

fn is_std_arguments_from_str(def: FnDef) -> bool {
    is_std_crate(def)
        && matches!(
            path_last(&def.name()).as_str(),
            "from_str" | "from_str_nonconst"
        )
        && path_segments(&def.name()).iter().any(|s| s == "Arguments")
}

fn is_std_unreachable(def: FnDef) -> bool {
    is_std_crate(def)
        && parent_last(def).as_deref() == Some("panicking")
        && path_last(&def.name()) == "unreachable_default_msg"
}

fn is_std_drop(def: FnDef) -> bool {
    is_std_crate(def)
        && path_last(&def.name()) == "drop"
        && path_segments(&def.name()).iter().any(|s| s == "mem")
}

fn collect_param_enums(dir: &Path, procedures: &[Procedure], constants: &mut Vec<Constant>) {
    let mut wanted = Vec::new();
    for proc in procedures {
        for param in &proc.params {
            if let Type::Int { name: Some(n), .. } = &param.ty
                && !wanted.iter().any(|w| w == n)
            {
                wanted.push(n.clone());
            }
        }
    }
    for def in local_crate().adts() {
        if def.kind() != AdtKind::Enum {
            continue;
        }
        if def.variants().iter().any(|v| !v.fields().is_empty()) {
            continue;
        }
        let name = enum_ir_name(def);
        if !wanted.iter().any(|n| n == &name) {
            continue;
        }
        let key = name.clone();
        for v in def.variants() {
            let qualified = format!("{key}::{}", v.name());
            if constants.iter().any(|c| c.name == qualified) {
                continue;
            }
            let discr = discr_of(def, v.idx()).unwrap_or(0);
            constants.push(Constant {
                name: qualified,
                ty: Type::Int {
                    bits: 64,
                    signed: true,
                    name: Some(key.clone()),
                },
                value: Value::Int(discr),
                span: span_of(def.span(), dir),
            });
        }
    }
}

fn subst_expr(expr: &Expr, env: &HashMap<String, Expr>) -> Expr {
    match expr {
        Expr::Reg { id } => env.get(id).cloned().unwrap_or_else(|| expr.clone()),
        Expr::Binary { op, ty, lhs, rhs } => Expr::Binary {
            op: *op,
            ty: ty.clone(),
            lhs: Box::new(subst_expr(lhs, env)),
            rhs: Box::new(subst_expr(rhs, env)),
        },
        Expr::Unary { op, ty, operand } => Expr::Unary {
            op: *op,
            ty: ty.clone(),
            operand: Box::new(subst_expr(operand, env)),
        },
        Expr::Convert { to, operand } => Expr::Convert {
            to: to.clone(),
            operand: Box::new(subst_expr(operand, env)),
        },
        Expr::Project { operand, path } => Expr::Project {
            operand: Box::new(subst_expr(operand, env)),
            path: subst_path(path, env),
        },
        Expr::StructLit { ty, fields } => Expr::StructLit {
            ty: ty.clone(),
            fields: fields.iter().map(|f| subst_expr(f, env)).collect(),
        },
        Expr::ArrayLit { elems } => Expr::ArrayLit {
            elems: elems.iter().map(|e| subst_expr(e, env)).collect(),
        },
        Expr::Reslice {
            operand,
            low,
            high,
            max,
        } => Expr::Reslice {
            operand: Box::new(subst_expr(operand, env)),
            low: Box::new(subst_expr(low, env)),
            high: Box::new(subst_expr(high, env)),
            max: Box::new(subst_expr(max, env)),
        },
        Expr::GrowCap { cap, need, sizes } => Expr::GrowCap {
            cap: Box::new(subst_expr(cap, env)),
            need: Box::new(subst_expr(need, env)),
            sizes: sizes.clone(),
        },
        Expr::ErrorWrap { id, inner } => Expr::ErrorWrap {
            id: id.clone(),
            inner: Box::new(subst_expr(inner, env)),
        },
        Expr::ErrorIs { operand, target } => Expr::ErrorIs {
            operand: Box::new(subst_expr(operand, env)),
            target: target.clone(),
        },
        Expr::Const { .. } | Expr::Param { .. } => expr.clone(),
    }
}

fn subst_path(path: &[potoca_ir::Step], env: &HashMap<String, Expr>) -> Vec<potoca_ir::Step> {
    path.iter()
        .map(|step| match step {
            potoca_ir::Step::Field { name } => potoca_ir::Step::Field { name: name.clone() },
            potoca_ir::Step::Index { index } => potoca_ir::Step::Index {
                index: subst_expr(index, env),
            },
        })
        .collect()
}

fn subst_term(term: &Terminator, env: &HashMap<String, Expr>) -> Terminator {
    match term {
        Terminator::Branch {
            cond,
            then_target,
            else_target,
            span,
        } => Terminator::Branch {
            cond: subst_expr(cond, env),
            then_target: then_target.clone(),
            else_target: else_target.clone(),
            span: span.clone(),
        },
        Terminator::Return { values, span } => Terminator::Return {
            values: values.iter().map(|v| subst_expr(v, env)).collect(),
            span: span.clone(),
        },
        other => other.clone(),
    }
}

fn expr_uses(expr: &Expr, out: &mut Vec<String>) {
    match expr {
        Expr::Reg { id } => out.push(id.clone()),
        Expr::Binary { lhs, rhs, .. } => {
            expr_uses(lhs, out);
            expr_uses(rhs, out);
        }
        Expr::Unary { operand, .. } | Expr::Convert { operand, .. } => {
            expr_uses(operand, out);
        }
        Expr::Project { operand, path } => {
            expr_uses(operand, out);
            path_uses(path, out);
        }
        Expr::StructLit { fields, .. } => {
            for field in fields {
                expr_uses(field, out);
            }
        }
        Expr::ArrayLit { elems } => {
            for elem in elems {
                expr_uses(elem, out);
            }
        }
        Expr::Reslice {
            operand,
            low,
            high,
            max,
        } => {
            expr_uses(operand, out);
            expr_uses(low, out);
            expr_uses(high, out);
            expr_uses(max, out);
        }
        Expr::GrowCap { cap, need, .. } => {
            expr_uses(cap, out);
            expr_uses(need, out);
        }
        Expr::ErrorWrap { inner, .. } => expr_uses(inner, out),
        Expr::ErrorIs { operand, .. } => expr_uses(operand, out),
        Expr::Const { .. } | Expr::Param { .. } => {}
    }
}

fn path_uses(path: &[potoca_ir::Step], out: &mut Vec<String>) {
    for step in path {
        if let potoca_ir::Step::Index { index } = step {
            expr_uses(index, out);
        }
    }
}

fn place_uses(place: &IrPlace, out: &mut Vec<String>) {
    match place {
        IrPlace::Field { .. } => {}
        IrPlace::Index { index, .. } => expr_uses(index, out),
        IrPlace::Path { path, .. } => path_uses(path, out),
        IrPlace::Elem { slice, index, path } => {
            expr_uses(slice, out);
            expr_uses(index, out);
            path_uses(path, out);
        }
    }
}

fn instr_uses(kind: &InstrKind) -> Vec<String> {
    let mut out = Vec::new();
    match kind {
        InstrKind::Let { value, .. } | InstrKind::StoreLocal { value, .. } => {
            expr_uses(value, &mut out)
        }
        InstrKind::LoadLocal { local, path, .. } => {
            out.push(local.clone());
            path_uses(path, &mut out);
        }
        InstrKind::Load { place, .. } => place_uses(place, &mut out),
        InstrKind::Store { place, value } => {
            place_uses(place, &mut out);
            expr_uses(value, &mut out);
        }
        InstrKind::PanicIf { cond, .. } => expr_uses(cond, &mut out),
        InstrKind::GroupAdd { delta, .. } => expr_uses(delta, &mut out),
        InstrKind::Atomic {
            place,
            value,
            expect,
            ..
        } => {
            place_uses(place, &mut out);
            if let Some(value) = value {
                expr_uses(value, &mut out);
            }
            if let Some(expect) = expect {
                expr_uses(expect, &mut out);
            }
        }
        InstrKind::MakeSlice { len, cap, .. } => {
            expr_uses(len, &mut out);
            expr_uses(cap, &mut out);
        }
        InstrKind::Bound { len } => expr_uses(len, &mut out),
        InstrKind::MapGet { map, key, .. } => {
            expr_uses(map, &mut out);
            expr_uses(key, &mut out);
        }
        InstrKind::MapSet { map, key, value } => {
            expr_uses(map, &mut out);
            expr_uses(key, &mut out);
            expr_uses(value, &mut out);
        }
        InstrKind::MapDelete { map, key } => {
            expr_uses(map, &mut out);
            expr_uses(key, &mut out);
        }
        InstrKind::MapLen { map, .. }
        | InstrKind::MapRange { map, .. }
        | InstrKind::MapNext { map, .. } => {
            expr_uses(map, &mut out);
        }
        InstrKind::Lock { .. }
        | InstrKind::AnnounceLock { .. }
        | InstrKind::LockShared { .. }
        | InstrKind::UnlockShared { .. }
        | InstrKind::GroupWait { .. }
        | InstrKind::Unlock { .. }
        | InstrKind::DeferUnlock { .. }
        | InstrKind::RunDefers
        | InstrKind::MakeMap { .. }
        | InstrKind::Now { .. } => {}
    }
    out
}

fn term_uses(term: &Terminator) -> Vec<String> {
    let mut out = Vec::new();
    match term {
        Terminator::Branch { cond, .. } => expr_uses(cond, &mut out),
        Terminator::Return { values, .. } => {
            for v in values {
                expr_uses(v, &mut out);
            }
        }
        _ => {}
    }
    out
}
