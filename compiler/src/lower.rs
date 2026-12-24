//! Builds the AST from an error-free syntax tree.

use std::rc::Rc;

use crate::ast::*;
use crate::syntax::{Element, Kind, NodeId, Token, Tree};

pub fn lower(src: &str, tree: &Tree) -> Module {
    // Children are finished before their parents, so one pass is enough.
    let mut spans: Vec<Span> = Vec::with_capacity(tree.nodes.len());
    for node in &tree.nodes {
        let mut span: Option<Span> = None;
        for child in &node.children {
            let s = match *child {
                Element::Node(n) => spans[n.0 as usize],
                Element::Token(t) => {
                    let t = tree.tokens[t as usize];
                    if t.kind.is_trivia() {
                        continue;
                    }
                    Span { start: t.start, end: t.end }
                }
            };
            span = Some(span.map_or(s, |old| Span { start: old.start, end: s.end }));
        }
        spans.push(span.unwrap_or_default());
    }
    let mut l = Lower { src, tree, spans, next_expr: 0 };
    let mut module = l.module();
    module.expr_count = l.next_expr;
    module
}

struct Lower<'a> {
    src: &'a str,
    tree: &'a Tree,
    spans: Vec<Span>,
    next_expr: u32,
}

fn is_type(k: Kind) -> bool {
    use Kind::*;
    matches!(
        k,
        PathType | OptionalType | SliceType | ArrayType | TupleType | FnType | RegionPtrType | RawPtrType | AnyType
            | SomeType | EscapingType | OverflowType | PlacedType | RangeType
            | FallibleType
    )
}

fn is_pattern(k: Kind) -> bool {
    use Kind::*;
    matches!(k, WildcardPat | LiteralPat | RangePat | BindPat | PathPat | TuplePat | SlicePat | OrPat | AsPat)
}

impl<'a> Lower<'a> {
    // ---- Tree access ------------------------------------------------------

    fn kind(&self, n: NodeId) -> Kind {
        self.tree.node(n).kind
    }

    fn span(&self, n: NodeId) -> Span {
        self.spans[n.0 as usize]
    }

    fn nodes(&self, n: NodeId) -> Vec<NodeId> {
        let children = self.tree.node(n).children.iter();
        children.filter_map(|c| if let Element::Node(n) = c { Some(*n) } else { None }).collect()
    }

    fn tokens(&self, n: NodeId) -> impl Iterator<Item = Token> + 'a {
        let tree = self.tree;
        tree.node(n).children.iter().filter_map(move |c| match c {
            Element::Token(t) => Some(tree.tokens[*t as usize]).filter(|t| !t.kind.is_trivia()),
            _ => None,
        })
    }

    fn has(&self, n: NodeId, k: Kind) -> bool {
        self.tokens(n).any(|t| t.kind == k)
    }

    fn child(&self, n: NodeId, k: Kind) -> Option<NodeId> {
        self.nodes(n).into_iter().find(|c| self.kind(*c) == k)
    }

    fn children(&self, n: NodeId, k: Kind) -> Vec<NodeId> {
        self.nodes(n).into_iter().filter(|c| self.kind(*c) == k).collect()
    }

    fn text(&self, t: Token) -> &'a str {
        &self.src[t.start as usize..t.end as usize]
    }

    fn first_token(&self, n: NodeId) -> Token {
        self.tokens(n).next().unwrap_or(Token { kind: Kind::Eof, start: 0, end: 0 })
    }

    fn token_name(&self, t: Token) -> Name {
        Name { text: self.text(t).into(), span: Span { start: t.start, end: t.end } }
    }

    fn name(&self, n: NodeId) -> Name {
        self.token_name(self.first_token(n))
    }

    fn child_name(&self, n: NodeId) -> Name {
        self.child(n, Kind::Name).map(|c| self.name(c)).unwrap_or(Name { text: "".into(), span: self.span(n) })
    }

    fn path(&self, n: NodeId) -> Vec<Name> {
        self.tokens(n).filter(|t| t.kind != Kind::Dot).map(|t| self.token_name(t)).collect()
    }

    fn convention(&self, n: NodeId) -> Convention {
        for t in self.tokens(n) {
            match t.kind {
                Kind::Edit => return Convention::Edit,
                Kind::Move => return Convention::Move,
                Kind::Out => return Convention::Out,
                _ => {}
            }
        }
        Convention::Read
    }

    // ---- Items ------------------------------------------------------------

    fn module(&mut self) -> Module {
        let mut module = Module::default();
        for n in self.nodes(self.tree.root) {
            match self.kind(n) {
                Kind::ImportDecl => module.imports.push(self.import(n)),
                Kind::FnDecl => module.items.push(Item::Fn(self.fn_decl(n))),
                Kind::TypeDecl => module.items.push(Item::Type(self.type_decl(n))),
                Kind::AbilityDecl => module.items.push(Item::Ability(self.ability(n))),
                Kind::HasBlock => module.items.push(Item::Has(self.impl_block(n))),
                Kind::CanBlock => module.items.push(Item::Can(self.impl_block(n))),
                Kind::ConstDecl | Kind::StaticDecl => module.items.push(Item::Const(self.const_decl(n))),
                Kind::ExternDecl => {
                    let mut fns = self.children(n, Kind::FnDecl);
                    if let Some(list) = self.child(n, Kind::MemberList) {
                        fns.extend(self.children(list, Kind::FnDecl));
                        for t in self.children(list, Kind::TypeDecl) {
                            let mut decl = self.type_decl(t);
                            if let Some(d) = Rc::get_mut(&mut decl) {
                                d.like_c = true;
                            }
                            module.items.push(Item::Type(decl));
                        }
                    }
                    for f in fns {
                        let mut decl = self.fn_decl(f);
                        let mut foreign = self.foreign(n);
                        if let Some(d) = Rc::get_mut(&mut decl) {
                            if self.child(f, Kind::StringExpr).is_some() {
                                foreign.symbol = self.quoted(f);
                                d.body = None;
                            }
                            d.foreign = Some(Rc::new(foreign));
                        }
                        module.items.push(Item::Fn(decl));
                    }
                }
                _ => {}
            }
        }
        module
    }

    fn foreign(&self, n: NodeId) -> Foreign {
        let abi = self.quoted(n);
        Foreign {
            span: abi.as_ref().map_or(self.span(n), |a| a.span),
            abi: abi.map_or(String::new(), |a| a.text.to_string()),
            library: self.child(n, Kind::FromClause).and_then(|c| self.quoted(c)),
            symbol: None,
        }
    }

    /// The text between the quotes of a string in `n`
    fn quoted(&self, n: NodeId) -> Option<Name> {
        let s = self.child(n, Kind::StringExpr)?;
        let text = self.tokens(s).find(|t| t.kind == Kind::StrText).map_or("", |t| self.text(t));
        Some(Name { text: text.into(), span: self.span(s) })
    }

    fn import(&self, n: NodeId) -> Import {
        let list = self
            .child(n, Kind::ImportList)
            .map(|l| self.children(l, Kind::Path).into_iter().map(|p| self.path(p)).collect());
        Import {
            alias: self.child(n, Kind::Name).map(|c| self.name(c)),
            path: self.child(n, Kind::Path).map(|p| self.path(p)).unwrap_or_default(),
            list,
            c_header: self.child(n, Kind::StringExpr).is_some(),
            span: self.span(n),
        }
    }

    fn generics(&mut self, n: NodeId) -> Vec<Generic> {
        let mut out: Vec<Generic> = Vec::new();
        if let Some(list) = self.child(n, Kind::GenericList) {
            for g in self.children(list, Kind::Generic) {
                let comptime = self.has(g, Kind::Comptime).then(|| self.child_type(g)).flatten();
                let bounds = self.bounds(g);
                out.push(Generic { name: self.child_name(g), comptime, bounds });
            }
        }
        // `where T: A + B` is the same as writing the bounds inline.
        if let Some(clause) = self.child(n, Kind::WhereClause) {
            for c in self.children(clause, Kind::Constraint) {
                let bounds = self.bounds(c);
                if let Some(subject) = self.child(c, Kind::NameExpr) {
                    let name = self.name(subject);
                    if let Some(g) = out.iter_mut().find(|g| g.name.text == name.text) {
                        g.bounds.extend(bounds);
                    }
                }
            }
        }
        out
    }

    fn bounds(&mut self, n: NodeId) -> Vec<TypeExpr> {
        self.child(n, Kind::Bounds).map(|b| self.types(b)).unwrap_or_default()
    }

    fn fn_decl(&mut self, n: NodeId) -> Rc<FnDecl> {
        let subscript = self.kind(n) == Kind::Subscript;
        let name = if subscript { self.token_name(self.first_token(n)) } else { self.child_name(n) };
        let generics = self.generics(n);
        let mut params = Vec::new();
        if let Some(list) = self.child(n, Kind::ParamList) {
            for p in self.children(list, Kind::Param) {
                let ty = self.child_type(p);
                let default = self.child_expr(p);
                params.push(Param {
                    convention: self.convention(p),
                    label: self.child(p, Kind::Label).map(|l| self.name(l)),
                    name: self.child_name(p),
                    ty,
                    default,
                });
            }
        }
        let ret = match self.child(n, Kind::ReturnType) {
            Some(r) => self.child_type(r),
            None => self.child_type(n), // subscripts
        };
        let errors = match self.child(n, Kind::ErrorClause) {
            None => ErrorSpec::None,
            Some(e) if self.has(e, Kind::Underscore) => ErrorSpec::Inferred,
            Some(e) => ErrorSpec::Types(self.types(e)),
        };
        let uses_trust = self
            .children(n, Kind::EffectClause)
            .into_iter()
            .any(|e| self.first_token(e).kind == Kind::LIdent && self.text(self.first_token(e)) == "uses" && self.has(e, Kind::Trust));
        let from = self.child(n, Kind::FromClause).map(|c| {
            let paths = self.children(c, Kind::Path);
            paths.into_iter().map(|p| self.path(p)).collect()
        });
        let body = match self.child(n, Kind::Block) {
            Some(b) if !self.has(n, Kind::Eq) => Some(Body::Block(self.block(b))),
            _ => self.child_expr(n).map(Body::Expr),
        };
        Rc::new(FnDecl {
            name,
            exported: self.child(n, Kind::Visibility).is_some(),
            attributes: self.attributes(n),
            generics,
            params,
            ret,
            from,
            errors,
            uses_trust,
            body,
            subscript,
            foreign: None,
        })
    }

    /// All tokens inside a node
    fn words(&self, n: NodeId) -> Vec<&str> {
        let mut out = Vec::new();
        for child in &self.tree.node(n).children {
            match *child {
                Element::Token(t) => {
                    let t = self.tree.tokens[t as usize];
                    if !t.kind.is_trivia() {
                        out.push(self.text(t));
                    }
                }
                Element::Node(i) => out.extend(self.words(i)),
            }
        }
        out
    }

    fn attributes(&self, n: NodeId) -> Vec<Name> {
        let nodes = self.children(n, Kind::Attribute).into_iter();
        nodes.filter_map(|a| self.child(a, Kind::Path)).filter_map(|p| self.path(p).pop()).collect()
    }

    fn type_decl(&mut self, n: NodeId) -> Rc<TypeDecl> {
        let types = self.nodes(n).into_iter().filter(|c| is_type(self.kind(*c))).collect::<Vec<_>>();
        let distinct = self.tokens(n).any(|t| t.kind == Kind::LIdent && self.text(t) == "distinct");
        let tagged = self.has(n, Kind::Colon);
        let tag = if tagged { types.first().map(|t| self.ty(*t)) } else { None };
        let def = if let Some(list) = self.child(n, Kind::FieldList) {
            let mut fields = Vec::new();
            for f in self.children(list, Kind::Field) {
                fields.push(Field {
                    name: self.child_name(f),
                    exported: self.child(f, Kind::Visibility).is_some(),
                    ty: self.child_type(f).unwrap_or_else(|| self.error_type(f)),
                    default: self.child_expr(f),
                });
            }
            TypeDef::Record(fields)
        } else if let Some(list) = self.child(n, Kind::TupleFields) {
            TypeDef::Tuple(self.types(list))
        } else if let Some(list) = self.child(n, Kind::VariantList) {
            let mut variants = Vec::new();
            for v in self.children(list, Kind::Variant) {
                let mut fields = Vec::new();
                for f in self.children(v, Kind::VariantField) {
                    let ty = self.child_type(f).unwrap_or_else(|| self.error_type(f));
                    fields.push((self.child(f, Kind::Name).map(|n| self.name(n)), ty));
                }
                variants.push(Variant { name: self.child_name(v), fields });
            }
            TypeDef::Variants(variants)
        } else {
            match types.get(tagged as usize) {
                Some(t) if distinct => TypeDef::Distinct(self.ty(*t)),
                Some(t) => TypeDef::Alias(self.ty(*t)),
                None => TypeDef::Opaque,
            }
        };
        Rc::new(TypeDecl {
            name: self.child_name(n),
            exported: self.child(n, Kind::Visibility).is_some(),
            view: self.has(n, Kind::View),
            generics: self.generics(n),
            tag,
            def,
            can: self.child(n, Kind::CanClause).map(|c| self.types(c)).unwrap_or_default(),
            like_c: self.children(n, Kind::Attribute).into_iter().any(|a| {
                let words: Vec<&str> = self.words(a);
                words == ["@", "repr", "(", "C", ")"]
            }),
        })
    }

    fn ability(&mut self, n: NodeId) -> Rc<AbilityDecl> {
        Rc::new(AbilityDecl {
            name: self.child_name(n),
            exported: self.child(n, Kind::Visibility).is_some(),
            generics: self.generics(n),
            supers: self.bounds(n),
            members: self.child(n, Kind::MemberList).map(|m| self.members(m)).unwrap_or_default(),
        })
    }

    fn impl_block(&mut self, n: NodeId) -> Rc<ImplBlock> {
        Rc::new(ImplBlock {
            generics: self.generics(n),
            ty: self.child_type(n).unwrap_or_else(|| self.error_type(n)),
            abilities: self.child(n, Kind::CanClause).map(|c| self.types(c)).unwrap_or_default(),
            members: self.child(n, Kind::MemberList).map(|m| self.members(m)),
            span: self.child(n, Kind::CanClause).map_or(self.span(n), |c| self.span(c)),
        })
    }

    fn members(&mut self, list: NodeId) -> Members {
        let mut out = Members::default();
        for m in self.nodes(list) {
            match self.kind(m) {
                Kind::FnDecl | Kind::Subscript => out.fns.push(self.fn_decl(m)),
                Kind::ConstDecl => out.consts.push(self.const_decl(m)),
                Kind::AssocType => {
                    let ty = self.child_type(m);
                    out.types.push((self.child_name(m), ty));
                }
                _ => {}
            }
        }
        out
    }

    fn const_decl(&mut self, n: NodeId) -> Rc<ConstDecl> {
        Rc::new(ConstDecl {
            name: self.child_name(n),
            exported: self.child(n, Kind::Visibility).is_some(),
            ty: self.child_type(n),
            value: self.child_expr(n),
            is_static: self.kind(n) == Kind::StaticDecl,
            mutable: self.has(n, Kind::Var),
        })
    }

    // ---- Types ------------------------------------------------------------

    fn error_type(&self, n: NodeId) -> TypeExpr {
        TypeExpr { kind: TypeExprKind::Error, span: self.span(n) }
    }

    fn child_type(&mut self, n: NodeId) -> Option<TypeExpr> {
        let t = self.nodes(n).into_iter().find(|c| is_type(self.kind(*c)))?;
        Some(self.ty(t))
    }

    fn types(&mut self, n: NodeId) -> Vec<TypeExpr> {
        let mut nodes = self.nodes(n);
        nodes.retain(|c| is_type(self.kind(*c)));
        nodes.into_iter().map(|c| self.ty(c)).collect()
    }

    fn boxed_type(&mut self, n: NodeId) -> Box<TypeExpr> {
        Box::new(self.child_type(n).unwrap_or_else(|| self.error_type(n)))
    }

    fn ty(&mut self, n: NodeId) -> TypeExpr {
        let kind = match self.kind(n) {
            Kind::PathType => {
                let path = self.child(n, Kind::Path).map(|p| self.path(p)).unwrap_or_default();
                let mut args = Vec::new();
                if let Some(list) = self.child(n, Kind::TypeArgs) {
                    for a in self.nodes(list) {
                        args.push(if is_type(self.kind(a)) {
                            self.ty(a)
                        } else {
                            TypeExpr { span: self.span(a), kind: TypeExprKind::Value(Rc::new(self.expr(a))) }
                        });
                    }
                }
                TypeExprKind::Path(path, args)
            }
            Kind::OptionalType => TypeExprKind::Optional(self.boxed_type(n)),
            Kind::SliceType => TypeExprKind::Slice(self.boxed_type(n)),
            Kind::ArrayType => {
                let of = self.boxed_type(n);
                TypeExprKind::Array(of, Rc::new(self.need_expr(n)))
            }
            Kind::TupleType => TypeExprKind::Tuple(self.types(n)),
            Kind::EscapingType => {
                let mut inner = *self.boxed_type(n);
                if let TypeExprKind::Fn { escaping, .. } = &mut inner.kind {
                    *escaping = true;
                }
                inner.kind
            }
            Kind::FnType => self.fn_type(n),
            Kind::RegionPtrType => TypeExprKind::RegionPtr(self.boxed_type(n)),
            Kind::RawPtrType => TypeExprKind::RawPtr { mutable: self.has(n, Kind::Var), to: self.boxed_type(n) },
            Kind::AnyType => TypeExprKind::Any(self.boxed_type(n)),
            Kind::SomeType => TypeExprKind::SomeOf(self.boxed_type(n)),
            Kind::OverflowType => TypeExprKind::Overflow {
                saturating: self.text(self.first_token(n)) == "sat",
                of: self.boxed_type(n),
            },
            // Where a value is allocated is checked later, on MIR.
            Kind::PlacedType => return *self.boxed_type(n),
            Kind::RangeType => {
                let of = self.boxed_type(n);
                TypeExprKind::Range(of, Rc::new(self.need_expr(n)))
            }
            Kind::FallibleType => {
                let errors = self.child(n, Kind::ErrorClause).map(|e| self.types(e)).unwrap_or_default();
                TypeExprKind::Fallible(self.boxed_type(n), errors)
            }
            _ => TypeExprKind::Error,
        };
        TypeExpr { kind, span: self.span(n) }
    }

    fn fn_type(&mut self, n: NodeId) -> TypeExprKind {
        let mut params = Vec::new();
        let mut ret = self.error_type(n);
        let mut convention = Convention::Read;
        let mut after_arrow = false;
        for child in &self.tree.node(n).children {
            match *child {
                Element::Token(t) => match self.tree.tokens[t as usize].kind {
                    Kind::Edit => convention = Convention::Edit,
                    Kind::Move => convention = Convention::Move,
                    Kind::Arrow => after_arrow = true,
                    _ => {}
                },
                Element::Node(c) if is_type(self.kind(c)) => {
                    let ty = self.ty(c);
                    if after_arrow {
                        ret = ty;
                    } else {
                        params.push((std::mem::replace(&mut convention, Convention::Read), ty));
                    }
                }
                _ => {}
            }
        }
        let errors = self.child(n, Kind::ErrorClause).map(|e| self.types(e)).unwrap_or_default();
        TypeExprKind::Fn { params, ret: Box::new(ret), errors, escaping: false }
    }

    // ---- Statements -------------------------------------------------------

    fn block(&mut self, n: NodeId) -> Block {
        let mut stmts = Vec::new();
        for s in self.nodes(n) {
            stmts.push(match self.kind(s) {
                Kind::LetStmt => {
                    let otherwise = self.child(s, Kind::LetElse).and_then(|e| self.child(e, Kind::Block));
                    Stmt::Let(Let {
                        mutable: self.has(s, Kind::Var),
                        pattern: self.child_pattern(s),
                        ty: self.child_type(s),
                        init: self.need_expr(s),
                        otherwise: otherwise.map(|b| self.block(b)),
                        span: self.span(s),
                    })
                }
                Kind::ConstDecl => Stmt::Const(self.const_decl(s)),
                Kind::ExprStmt => Stmt::Expr(self.need_expr(s)),
                Kind::AssignStmt => Stmt::Expr(self.expr(s)),
                _ => continue,
            });
        }
        Block { stmts, span: self.span(n) }
    }

    // ---- Expressions ------------------------------------------------------

    /// The parameters of a closure, or of a block after a call.
    fn lambda_params(&mut self, n: NodeId) -> Vec<LambdaParam> {
        let Some(list) = self.child(n, Kind::LambdaParams) else { return Vec::new() };
        let mut params = Vec::new();
        for p in self.children(list, Kind::LambdaParam) {
            let pattern = self.child_pattern(p);
            params.push(LambdaParam { convention: self.convention(p), pattern, ty: self.child_type(p) });
        }
        params
    }

    /// Child nodes that are expressions.
    fn exprs(&self, n: NodeId) -> Vec<NodeId> {
        use Kind::*;
        let mut nodes = self.nodes(n);
        nodes.retain(|c| {
            let k = self.kind(*c);
            !is_type(k)
                && !is_pattern(k)
                && !matches!(
                    k,
                    Name | Label | Path | ArgList | IndexArgs | ArmList | Guard | LetElse | LambdaParams | Attribute
                        | Visibility | GenericList | ParamList | ReturnType | FromClause | ErrorClause | EffectClause
                        | WhereClause | Bounds | CanClause | Error
                )
        });
        nodes
    }

    fn child_expr(&mut self, n: NodeId) -> Option<Expr> {
        let first = *self.exprs(n).first()?;
        Some(self.expr(first))
    }

    fn need_expr(&mut self, n: NodeId) -> Expr {
        match self.child_expr(n) {
            Some(e) => e,
            None => self.make(ExprKind::Error, self.span(n)),
        }
    }

    fn boxed(&mut self, n: NodeId) -> Box<Expr> {
        Box::new(self.need_expr(n))
    }

    fn make(&mut self, kind: ExprKind, span: Span) -> Expr {
        self.next_expr += 1;
        Expr { id: ExprId(self.next_expr - 1), kind, span }
    }

    fn expr(&mut self, n: NodeId) -> Expr {
        // `_.name.len()` is a closure around the whole chain.
        if self.starts_with_placeholder(n) {
            let span = self.span(n);
            let body = Box::new(self.expr_inner(n));
            let name = Name { text: "_".into(), span };
            let pattern = Pattern { kind: PatternKind::Bind { name, edit: false }, span };
            let params = vec![LambdaParam { convention: Convention::Read, pattern, ty: None }];
            return self.make(ExprKind::Lambda { params, body }, span);
        }
        self.expr_inner(n)
    }

    fn starts_with_placeholder(&self, mut n: NodeId) -> bool {
        while matches!(self.kind(n), Kind::FieldExpr | Kind::CallExpr | Kind::IndexExpr) {
            n = self.nodes(n)[0];
        }
        self.kind(n) == Kind::PlaceholderExpr
    }

    /// The receiver of a field, call or index: part of the same chain.
    fn chain(&mut self, n: NodeId) -> Box<Expr> {
        let first = self.nodes(n)[0];
        Box::new(self.expr_inner(first))
    }

    fn expr_inner(&mut self, n: NodeId) -> Expr {
        let span = self.span(n);
        let kind = match self.kind(n) {
            Kind::NameExpr | Kind::PlaceholderExpr => ExprKind::Name(self.text(self.first_token(n)).into()),
            Kind::LiteralExpr => self.literal(self.first_token(n)),
            Kind::StringExpr => self.string(n),
            Kind::ParenExpr => return self.need_expr(n),
            Kind::TupleExpr => ExprKind::Tuple(self.expr_list(n)),
            Kind::ArrayExpr => ExprKind::Array(self.expr_list(n)),
            Kind::RepeatArrayExpr => {
                let mut items = self.expr_list(n).into_iter();
                match (items.next(), items.next()) {
                    (Some(value), Some(count)) => ExprKind::ArrayRepeat(Box::new(value), Rc::new(count)),
                    _ => ExprKind::Error,
                }
            }
            Kind::FieldExpr => {
                let base = self.chain(n);
                ExprKind::Field { base, name: self.child_name(n), optional: self.has(n, Kind::QuestionDot) }
            }
            Kind::CallExpr => {
                let callee = self.chain(n);
                let mut args = self.child(n, Kind::ArgList).map(|a| self.args(a)).unwrap_or_default();
                if let Some(b) = self.nodes(n).into_iter().skip(1).find(|c| self.kind(*c) == Kind::Block) {
                    let params = self.lambda_params(b);
                    let block = self.block(b);
                    let span = block.span;
                    let body = Box::new(self.make(ExprKind::Block(block), span));
                    let value = self.make(ExprKind::Lambda { params, body }, span);
                    args.push(Arg { label: None, convention: Convention::Read, spread: false, trailing: true, value });
                }
                ExprKind::Call { callee, args }
            }
            Kind::IndexExpr => {
                let base = self.chain(n);
                let mut args = Vec::new();
                for a in self.child(n, Kind::IndexArgs).map(|a| self.nodes(a)).unwrap_or_default() {
                    args.push(if is_type(self.kind(a)) {
                        IndexArg::Type(self.ty(a))
                    } else {
                        IndexArg::Expr(Rc::new(self.expr(a)))
                    });
                }
                ExprKind::Index { base, args }
            }
            Kind::PrefixExpr => {
                let op = match self.first_token(n).kind {
                    Kind::Minus => UnaryOp::Neg,
                    Kind::Tilde => UnaryOp::BitNot,
                    Kind::Caret => UnaryOp::Alloc,
                    _ => UnaryOp::Deref,
                };
                ExprKind::Unary(op, self.boxed(n))
            }
            Kind::NotExpr => ExprKind::Unary(UnaryOp::Not, self.boxed(n)),
            Kind::BinaryExpr => match (binary_op(self.first_token(n).kind), self.pair(n)) {
                (Some(op), Some((a, b))) => ExprKind::Binary(op, a, b),
                _ => ExprKind::Error,
            },
            Kind::RangeExpr => {
                let inclusive = self.has(n, Kind::DotDotEq);
                let (mut start, mut end) = (None, None);
                let mut after = false;
                for child in &self.tree.node(n).children {
                    match *child {
                        Element::Node(c) if after => end = Some(Box::new(self.expr(c))),
                        Element::Node(c) => start = Some(Box::new(self.expr(c))),
                        Element::Token(t) => after |= !self.tree.tokens[t as usize].kind.is_trivia(),
                    }
                }
                ExprKind::Range { start, end, inclusive }
            }
            Kind::CopyExpr => ExprKind::Copy(self.boxed(n)),
            Kind::MoveExpr => ExprKind::Move(self.boxed(n)),
            Kind::AtExpr => {
                let region = self.child(n, Kind::Path).map(|p| self.path(p)).unwrap_or_default();
                ExprKind::At(self.boxed(n), region)
            }
            Kind::IsExpr => ExprKind::Is(self.boxed(n), self.child_pattern(n)),
            Kind::TryExpr => ExprKind::Try(self.boxed(n)),
            Kind::FailExpr => ExprKind::Fail(self.boxed(n)),
            Kind::ElseExpr => match self.pair(n) {
                Some((a, b)) => ExprKind::Else(a, b),
                None => ExprKind::Error,
            },
            Kind::PipeExpr => match self.pair(n) {
                Some((a, b)) => ExprKind::Pipe(a, b),
                None => ExprKind::Error,
            },
            Kind::CatchExpr => {
                let value = self.boxed(n);
                let handler = match self.child(n, Kind::ArmList) {
                    Some(list) => Handler::Arms(self.arms(list)),
                    None => {
                        let block = *self.nodes(n).last().unwrap();
                        Handler::Block(self.block(block))
                    }
                };
                ExprKind::Catch(value, handler)
            }
            Kind::IfExpr => {
                let parts = self.exprs(n);
                let cond = Box::new(self.expr(parts[0]));
                let then = self.block(parts[1]);
                let otherwise = parts.get(2).map(|e| Box::new(self.expr(*e)));
                ExprKind::If { cond, then, otherwise }
            }
            Kind::WhenExpr => {
                let value = self.boxed(n);
                let arms = self.child(n, Kind::ArmList).map(|l| self.arms(l)).unwrap_or_default();
                ExprKind::When { value, arms }
            }
            Kind::ForExpr | Kind::WhileExpr | Kind::RepeatExpr => {
                let label = self.child(n, Kind::Label).map(|l| self.name(l));
                self.loop_expr(n, label, LoopMode::Plain)
            }
            Kind::ParExpr | Kind::SimdExpr => {
                let label = self.child(n, Kind::Label).map(|l| self.name(l));
                let mode = if self.kind(n) == Kind::ParExpr { LoopMode::Parallel } else { LoopMode::Simd };
                match self.exprs(n).first() {
                    Some(&l) if self.kind(l) == Kind::ForExpr => self.loop_expr(l, label, mode),
                    Some(&call) => return self.expr(call),
                    None => ExprKind::Error,
                }
            }
            Kind::BreakExpr => {
                let label = self.child(n, Kind::Label).map(|l| self.name(l));
                ExprKind::Break(label, self.child_expr(n).map(Box::new))
            }
            Kind::ContinueExpr => ExprKind::Continue(self.child(n, Kind::Label).map(|l| self.name(l))),
            Kind::ReturnExpr => ExprKind::Return(self.child_expr(n).map(Box::new)),
            Kind::YieldExpr => ExprKind::Yield(self.child_expr(n).map(Box::new)),
            Kind::ScopeExpr => ExprKind::Scope(self.child_block(n)),
            Kind::SpawnExpr => ExprKind::Spawn(self.boxed(n)),
            Kind::SelectExpr => {
                let mut arms = Vec::new();
                for a in self.children(n, Kind::SelectArm) {
                    let parts = self.exprs(a);
                    let (Some(&source), Some(&body)) = (parts.first(), parts.get(1)) else { continue };
                    arms.push(SelectArm { pattern: self.child_pattern(a), source: self.expr(source), body: self.expr(body) });
                }
                ExprKind::Select(arms)
            }
            Kind::TrustExpr => ExprKind::Trust(self.child_block(n)),
            Kind::RegionExpr => {
                let backing = self.exprs(n).into_iter().rev().nth(1).map(|b| Box::new(self.expr(b)));
                ExprKind::Region { name: self.child_name(n), backing, body: self.child_block(n) }
            }
            Kind::ComptimeExpr => ExprKind::Comptime(self.boxed(n)),
            Kind::LambdaExpr => {
                ExprKind::Lambda { params: self.lambda_params(n), body: self.boxed(n) }
            }
            Kind::Block => ExprKind::Block(self.block(n)),
            Kind::AssignStmt => {
                let op = match self.first_token(n).kind {
                    Kind::PlusEq => Some(BinaryOp::Add),
                    Kind::MinusEq => Some(BinaryOp::Sub),
                    Kind::StarEq => Some(BinaryOp::Mul),
                    Kind::SlashEq => Some(BinaryOp::Div),
                    Kind::PercentEq => Some(BinaryOp::Rem),
                    Kind::AmpEq => Some(BinaryOp::BitAnd),
                    Kind::PipeEq => Some(BinaryOp::BitOr),
                    Kind::CaretEq => Some(BinaryOp::BitXor),
                    Kind::ShlEq => Some(BinaryOp::Shl),
                    Kind::ShrEq => Some(BinaryOp::Shr),
                    _ => None,
                };
                match self.pair(n) {
                    Some((place, value)) => ExprKind::Assign { op, place, value },
                    None => ExprKind::Error,
                }
            }
            _ => ExprKind::Error,
        };
        self.make(kind, span)
    }

    fn pair(&mut self, n: NodeId) -> Option<(Box<Expr>, Box<Expr>)> {
        let parts = self.exprs(n);
        let (a, b) = (*parts.first()?, *parts.get(1)?);
        Some((Box::new(self.expr(a)), Box::new(self.expr(b))))
    }

    fn expr_list(&mut self, n: NodeId) -> Vec<Expr> {
        self.exprs(n).into_iter().map(|e| self.expr(e)).collect()
    }

    fn child_block(&mut self, n: NodeId) -> Block {
        match self.nodes(n).into_iter().rfind(|c| self.kind(*c) == Kind::Block) {
            Some(b) => self.block(b),
            None => Block { stmts: Vec::new(), span: self.span(n) },
        }
    }

    fn loop_expr(&mut self, n: NodeId, label: Option<Name>, mode: LoopMode) -> ExprKind {
        match self.kind(n) {
            Kind::ForExpr => ExprKind::For {
                label,
                edit: self.has(n, Kind::Edit),
                pattern: self.child_pattern(n),
                iter: self.boxed(n),
                body: self.child_block(n),
                mode,
            },
            Kind::WhileExpr => ExprKind::While { label, cond: self.boxed(n), body: self.child_block(n) },
            _ => ExprKind::Repeat { label, body: self.child_block(n) },
        }
    }

    fn args(&mut self, list: NodeId) -> Vec<Arg> {
        let mut out = Vec::new();
        for a in self.children(list, Kind::Arg) {
            out.push(Arg {
                label: self.child(a, Kind::Label).map(|l| self.name(l)),
                convention: self.convention(a),
                spread: self.has(a, Kind::DotDot),
                trailing: false,
                value: self.need_expr(a),
            });
        }
        out
    }

    fn arms(&mut self, list: NodeId) -> Vec<Arm> {
        let mut out = Vec::new();
        for a in self.children(list, Kind::Arm) {
            let pattern = (!self.has(a, Kind::Else)).then(|| self.child_pattern(a));
            let guard = self.child(a, Kind::Guard).map(|g| self.need_expr(g));
            out.push(Arm { pattern, guard, body: self.need_expr(a), span: self.span(a) });
        }
        out
    }

    // ---- Literals ---------------------------------------------------------

    fn literal(&self, t: Token) -> ExprKind {
        let text = self.text(t);
        match t.kind {
            Kind::Int => {
                let (digits, suffix) = split_suffix(text);
                let digits = digits.replace('_', "");
                let value = match digits.get(..2) {
                    Some("0x") => u128::from_str_radix(&digits[2..], 16),
                    Some("0o") => u128::from_str_radix(&digits[2..], 8),
                    Some("0b") => u128::from_str_radix(&digits[2..], 2),
                    _ => digits.parse(),
                };
                // Too large for any type; the range check reports it.
                ExprKind::Int(value.unwrap_or(u128::MAX), suffix)
            }
            Kind::Float => {
                let (digits, suffix) = split_suffix(text);
                ExprKind::Float(digits.replace('_', "").into(), suffix)
            }
            Kind::Char => ExprKind::Char(unescape(&text[1..text.len() - 1]).chars().next().unwrap_or('\0')),
            Kind::Byte => ExprKind::Byte(unescape(&text[2..text.len() - 1]).chars().next().unwrap_or('\0') as u8),
            Kind::ByteStr => ExprKind::ByteStr(unescape(&text[2..text.len() - 1]).into()),
            Kind::RawStr => {
                let hashes = text[1..].bytes().take_while(|b| *b == b'#').count();
                ExprKind::Str(text[hashes + 2..text.len() - hashes - 1].into())
            }
            Kind::True => ExprKind::Bool(true),
            Kind::False => ExprKind::Bool(false),
            Kind::Null => ExprKind::Null,
            _ => ExprKind::Error,
        }
    }

    fn string(&mut self, n: NodeId) -> ExprKind {
        let mut parts: Vec<StrPart> = Vec::new();
        let multiline = self.text(self.first_token(n)).len() == 3;
        for child in &self.tree.node(n).children {
            match *child {
                Element::Token(t) => {
                    let t = self.tree.tokens[t as usize];
                    if t.kind == Kind::StrText {
                        parts.push(StrPart::Text(self.text(t).into()));
                    }
                }
                Element::Node(i) => {
                    let spec = self.tokens(i).find(|t| t.kind == Kind::FmtSpec).map_or("", |t| &self.text(t)[1..]);
                    let value = self.need_expr(i);
                    parts.push(StrPart::Value(value, spec.into()));
                }
            }
        }
        if multiline {
            strip_indent(&mut parts);
        }
        for part in &mut parts {
            if let StrPart::Text(t) = part {
                *t = unescape(&t.replace("{{", "{").replace("}}", "}")).into();
            }
        }
        match parts.as_slice() {
            [] => ExprKind::Str("".into()),
            [StrPart::Text(t)] => ExprKind::Str(t.clone()),
            _ => ExprKind::Interpolated(parts),
        }
    }

    // ---- Patterns ---------------------------------------------------------

    fn child_pattern(&mut self, n: NodeId) -> Pattern {
        match self.nodes(n).into_iter().find(|c| is_pattern(self.kind(*c))) {
            Some(p) => self.pattern(p),
            None => Pattern { kind: PatternKind::Error, span: self.span(n) },
        }
    }

    fn pattern(&mut self, n: NodeId) -> Pattern {
        let kind = match self.kind(n) {
            Kind::WildcardPat => PatternKind::Wildcard,
            Kind::BindPat => {
                let edit = self.has(n, Kind::Edit);
                PatternKind::Bind { name: if edit { self.child_name(n) } else { self.name(n) }, edit }
            }
            Kind::LiteralPat => match self.pattern_literals(n).pop() {
                Some(e) => PatternKind::Literal(Box::new(e)),
                None => PatternKind::Error,
            },
            Kind::RangePat => {
                let mut bounds = self.pattern_literals(n).into_iter();
                match (bounds.next(), bounds.next()) {
                    (Some(a), Some(b)) => PatternKind::Range(Box::new(a), Box::new(b), self.has(n, Kind::DotDotEq)),
                    _ => PatternKind::Error,
                }
            }
            Kind::PathPat => {
                let path = self.child(n, Kind::Path).map(|p| self.path(p)).unwrap_or_default();
                PatternKind::Path { path, args: self.child(n, Kind::PatArgs).map(|a| self.pattern_args(a)) }
            }
            Kind::TuplePat => PatternKind::Tuple(self.pattern_args(n)),
            Kind::SlicePat => PatternKind::Slice(self.pattern_args(n)),
            Kind::OrPat => {
                PatternKind::Or(self.nodes(n).into_iter().map(|p| self.pattern(p)).collect())
            }
            Kind::AsPat => PatternKind::As(Box::new(self.child_pattern(n)), self.child_name(n)),
            _ => PatternKind::Error,
        };
        Pattern { kind, span: self.span(n) }
    }

    fn pattern_literals(&mut self, n: NodeId) -> Vec<Expr> {
        let mut out = Vec::new();
        let mut minus: Option<Token> = None;
        for child in &self.tree.node(n).children {
            match *child {
                Element::Token(t) => {
                    let t = self.tree.tokens[t as usize];
                    let mut span = Span { start: t.start, end: t.end };
                    match t.kind {
                        k if k.is_trivia() || matches!(k, Kind::DotDotEq | Kind::DotDotLt) => {}
                        Kind::Minus => minus = Some(t),
                        _ => {
                            let mut e = self.make(self.literal(t), span);
                            if let Some(m) = minus.take() {
                                span.start = m.start;
                                e = self.make(ExprKind::Unary(UnaryOp::Neg, Box::new(e)), span);
                            }
                            out.push(e);
                        }
                    }
                }
                Element::Node(s) => out.push(self.expr(s)),
            }
        }
        out
    }

    fn pattern_args(&mut self, n: NodeId) -> Vec<PatArg> {
        let mut out = Vec::new();
        for a in self.nodes(n) {
            out.push(match self.kind(a) {
                Kind::RestPat => PatArg::Rest(self.child(a, Kind::Name).map(|n| self.name(n)), self.span(a)),
                _ => PatArg::Pattern(self.child(a, Kind::Label).map(|l| self.name(l)), self.child_pattern(a)),
            });
        }
        out
    }
}

fn binary_op(k: Kind) -> Option<BinaryOp> {
    use BinaryOp::*;
    Some(match k {
        Kind::Plus => Add,
        Kind::Minus => Sub,
        Kind::Star => Mul,
        Kind::Slash => Div,
        Kind::Percent => Rem,
        Kind::Shl => Shl,
        Kind::Shr => Shr,
        Kind::Amp => BitAnd,
        Kind::Pipe => BitOr,
        Kind::Caret => BitXor,
        Kind::EqEq => Eq,
        Kind::BangEq => Ne,
        Kind::Lt => Lt,
        Kind::LtEq => Le,
        Kind::Gt => Gt,
        Kind::GtEq => Ge,
        Kind::And => And,
        Kind::Or => Or,
        _ => return None,
    })
}

fn split_suffix(text: &str) -> (&str, Option<Rc<str>>) {
    let hex = text.starts_with("0x");
    // `e` and hex digits belong to the number itself.
    match text.char_indices().skip(2.min(text.len() - 1)).chain(text.char_indices().nth(1)).filter(|(_, c)| {
        matches!(c, 'u' | 'i') || *c == 'f' && !hex
    }).map(|(i, _)| i).min() {
        Some(i) => (&text[..i], Some(text[i..].into())),
        None => (text, None),
    }
}

/// Decodes escapes. The lexer has already rejected invalid ones.
fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('0') => out.push('\0'),
            Some('x') => {
                let hex: String = chars.by_ref().take(2).collect();
                out.push(u8::from_str_radix(&hex, 16).unwrap_or(0) as char);
            }
            Some('u') => {
                let hex: String = chars.by_ref().skip(1).take_while(|c| *c != '}').collect();
                out.push(u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32).unwrap_or('\u{FFFD}'));
            }
            Some(c) => out.push(c),
            None => {}
        }
    }
    out
}

/// `"""` strings drop the first newline, the last line if it is blank, and the
/// indentation that all lines share.
fn strip_indent(parts: &mut [StrPart]) {
    if let Some(StrPart::Text(t)) = parts.first_mut()
        && let Some(rest) = t.strip_prefix("\r\n").or(t.strip_prefix('\n'))
    {
        *t = format!("\n{rest}").into();
    }
    let mut indent = usize::MAX;
    let last = parts.len().wrapping_sub(1);
    for (i, part) in parts.iter().enumerate() {
        let StrPart::Text(t) = part else { continue };
        let lines: Vec<&str> = t.split('\n').skip(1).collect();
        for (j, line) in lines.iter().enumerate() {
            let blank = line.trim().is_empty();
            let before_value = j + 1 == lines.len() && i != last;
            if !blank || before_value || (i == last && j + 1 == lines.len()) {
                indent = indent.min(line.len() - line.trim_start_matches([' ', '\t']).len());
            }
        }
    }
    for (i, part) in parts.iter_mut().enumerate() {
        let StrPart::Text(t) = part else { continue };
        let mut text = String::new();
        for (j, line) in t.split('\n').enumerate() {
            if j > 0 {
                text.push('\n');
            }
            text.push_str(if j == 0 { line } else { line.get(indent.min(line.len())..).unwrap_or(line) });
        }
        if i == 0 && text.starts_with('\n') {
            text.remove(0);
        }
        if i == last && let Some(end) = text.rfind('\n') && text[end..].trim().is_empty() {
            text.truncate(end);
        }
        *t = text.into();
    }
}
