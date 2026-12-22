//! Checks the shape of trees and the wording of common errors.

use aetherc::parse;
use aetherc::syntax::Kind;

/// The tree of one expression, fully bracketed.
fn expr(code: &str) -> String {
    let src = format!("f() {{\n{code}\n}}");
    let parsed = parse(&src);
    assert!(parsed.errors.is_empty(), "{code}: {:#?}", parsed.errors);
    let block = parsed.tree.sexpr(&src, Kind::Block).unwrap();
    let mut out = block.strip_prefix("(Block { ").unwrap().strip_suffix(" })").unwrap().to_string();
    for (long, short) in
        [("NameExpr ", ""), ("LiteralExpr ", ""), ("BinaryExpr ", ""), ("ExprStmt ", ""), ("Name ", ""), ("BindPat ", "")]
    {
        out = out.replace(long, short);
    }
    // `(a)` around a single word is noise.
    let mut result = String::new();
    let mut rest = out.as_str();
    while let Some(i) = rest.find('(') {
        result.push_str(&rest[..i]);
        rest = &rest[i + 1..];
        match rest.find([' ', '(', ')']) {
            Some(end) if end > 0 && rest[end..].starts_with(')') => {
                result.push_str(&rest[..end]);
                rest = &rest[end + 1..];
            }
            _ => result.push('('),
        }
    }
    result + rest
}

fn item(src: &str, kind: Kind) -> String {
    let parsed = parse(src);
    assert!(parsed.errors.is_empty(), "{src}: {:#?}", parsed.errors);
    parsed.tree.sexpr(src, kind).unwrap_or_else(|| panic!("no {kind:?} in {src}"))
}

fn first_error(src: &str) -> String {
    let e = parse(src).errors.into_iter().next().unwrap_or_else(|| panic!("no error in {src}"));
    match e.help {
        Some(help) => format!("{} | {help}", e.message),
        None => e.message,
    }
}

#[test]
fn precedence() {
    assert_eq!(expr("a + b * c"), "((a + (b * c)))");
    assert_eq!(expr("a - b - c"), "(((a - b) - c))");
    assert_eq!(expr("a & M == 0"), "(((a & M) == 0))");
    assert_eq!(expr("a | b ^ c & d << 1"), "((a | (b ^ (c & (d << 1)))))");
    assert_eq!(expr("a or b and c == d"), "((a or (b and (c == d))))");
    assert_eq!(expr("not a == b and c"), "(((NotExpr not (a == b)) and c))");
    assert_eq!(expr("-a * b"), "(((PrefixExpr - a) * b))");
    assert_eq!(expr("0..<n + 1"), "((RangeExpr 0 ..< (n + 1)))");
    assert_eq!(expr("a |> f |> g"), "((PipeExpr (PipeExpr a |> f) |> g))");
    assert_eq!(expr("a else b else c"), "((ElseExpr a else (ElseExpr b else c)))");
    assert_eq!(expr("try a else b"), "((ElseExpr (TryExpr try a) else b))");
    assert_eq!(expr("a is B and c"), "(((IsExpr a is (PathPat (Path B))) and c))");
    assert_eq!(expr("copy a.b at heap"), "((AtExpr (CopyExpr copy (FieldExpr a . b)) at (Path heap)))");
    assert_eq!(expr("-a.b"), "((PrefixExpr - (FieldExpr a . b)))");
}

#[test]
fn newlines() {
    assert_eq!(expr("a\n-b"), "(a) ((PrefixExpr - b))");
    assert_eq!(expr("a -\nb"), "((a - b))");
    assert_eq!(expr("a\n.b"), "((FieldExpr a . b))");
    assert_eq!(expr("a\n|> b"), "((PipeExpr a |> b))");
    assert_eq!(expr("(a\n- b)"), "((ParenExpr ( (a - b) )))");
    assert_eq!(expr("a\n(b)"), "(a) ((ParenExpr ( b )))");
    assert_eq!(expr("return\na"), "((ReturnExpr return)) (a)");
    // A block inside parentheses has statements again.
    assert_eq!(expr("f(x => { a\nb })").matches("Block").count(), 1);
}

#[test]
fn literals_and_strings() {
    let fields = expr("x.0.1");
    assert_eq!(fields, "((FieldExpr (FieldExpr x . 0) . 1))");
    assert_eq!(expr("30.s"), "((FieldExpr 30 . s))");
    assert_eq!(expr("[0u8; 4]"), "((RepeatArrayExpr [ 0u8 ; 4 ]))");
    assert_eq!(expr("\"a{x:.2}b\""), "((StringExpr \" a (Interpolation { x :.2 }) b \"))");
    assert_eq!(expr("\"{{x}}\""), "((StringExpr \" {{x}} \"))");
    assert!(expr("\"{m.get(\"k\")}\"").contains("CallExpr"));
    assert!(expr("\"{f(x => { x })}\"").contains("LambdaExpr"));
    assert!(expr("\"\"\"\n  {a}\n  \"b\"\n\"\"\"").contains("Interpolation"));
    expr(r##"r#"a "quoted" \n"#"##);
    expr("0xFF_u8 + 0b10 + 1e-3 + 1_000 + 2.5f32");
    expr("'\\u{1F600}'");
}

#[test]
fn calls_blocks_and_heads() {
    assert!(expr("run(1) { a }").contains("(CallExpr run (ArgList ( (Arg 1) )) (Block { (a) }))"));
    // In a head, `{` opens the body.
    assert!(expr("if ready(1) { a }").starts_with("((IfExpr if (CallExpr ready (ArgList ( (Arg 1) ))) (Block"));
    assert!(expr("if (run(1) { a }) { b }").contains("ParenExpr"));
    assert_eq!(expr("a[i] = b"), "(AssignStmt (IndexExpr a (IndexArgs [ i ])) = b)");
    assert!(expr("m.with(edit s => s.n += 1)").contains("AssignStmt"));
}

#[test]
fn types_inside_index_brackets() {
    assert!(expr("Vec[^Node?].new()").contains("OptionalType"));
    assert!(expr("p.cast[*var T]()").contains("RawPtrType"));
    assert!(expr("Vec[Own[any Area]].new()").contains("AnyType"));
    assert!(expr("Vec[(A) -> B].new()").contains("FnType"));
    assert_eq!(expr("a[*p]"), "((IndexExpr a (IndexArgs [ (PrefixExpr * p) ])))");
    assert!(expr("a[i..]").contains("(RangeExpr i ..)"));
    assert!(expr("a[..]").contains("(IndexArgs [ .. ])") || expr("a[..]").contains("RangeExpr .."));
}

#[test]
fn let_else_or_fallback() {
    assert!(expr("let Some(x) = f() else { return }").contains("(LetElse else (Block"));
    assert!(expr("let x = f() else { return }").contains("(ElseExpr (CallExpr"));
    assert!(expr("let (a, b) = f() else { (1, 2) }").contains("ElseExpr"));
    assert!(expr("let Some(x) = if a { b } else { c } else { return }").contains("LetElse"));
}

#[test]
fn catch_arms_or_block() {
    assert!(expr("a catch { E(x) -> x }").contains("ArmList"));
    assert!(expr("a catch { A\n| B -> 1 }").contains("OrPat"));
    assert!(expr("a catch { b(); c }").contains("CatchExpr a catch (Block"));
    assert!(expr("a catch { when b { C -> 1 } }").contains("CatchExpr a catch (Block"));
}

#[test]
fn labels() {
    assert!(expr("outer: repeat { break outer }").contains("(BreakExpr break (Label outer)"));
    assert!(expr("outer: repeat { break outer 5 }").contains("(BreakExpr break (Label outer) 5)"));
    assert!(expr("repeat { break value }").contains("(BreakExpr break value)"));
}

#[test]
fn declarations() {
    assert!(item("type A = B | C", Kind::TypeDecl).contains("VariantList"));
    assert!(item("type A = | B", Kind::TypeDecl).contains("VariantList"));
    assert!(item("type A = Vec[u8]", Kind::TypeDecl).contains("PathType"));
    assert!(item("[T: Display] Vec[T] can Display { }", Kind::CanBlock).contains("GenericList"));
    assert!(!item("[u8] can Display { }", Kind::CanBlock).contains("GenericList"));
    assert!(item("f(x: ^T?) { }", Kind::Param).contains("(OptionalType (RegionPtrType"));
    let f = item("export f[T](move a: T, by k: i32 = 1): T from a ! (A | B) uses io, trust forbids alloc where T: X + Y { }", Kind::FnDecl);
    for part in ["Visibility", "GenericList", "Label by", "FromClause", "ErrorClause", "forbids", "Bounds"] {
        assert!(f.contains(part), "{part} missing in {f}");
    }
    // Keywords are plain names after a `.` and for methods.
    item("import core.simd.f32x8", Kind::ImportDecl);
    assert!(item("A has { select(self) { } }", Kind::FnDecl).contains("(Name select)"));
}

#[test]
fn error_messages() {
    assert!(first_error("fn add(a: i32) { }").contains("functions need no keyword"));
    assert!(first_error("f() -> i32 { }").contains("written with `:`"));
    assert!(first_error("f() { a && b }").contains("use `and`"));
    assert!(first_error("f() { !a }").contains("use `not`"));
    assert!(first_error("f() { a < b < c }").contains("can't be chained"));
    assert!(first_error("f() { 0..n }").contains("`..<` or `..=`"));
    assert!(first_error("f() { if a { }\nelse { } }").contains("same line"));
    assert!(first_error("type point { }").contains("uppercase"));
    assert!(first_error("Add(a: i32) { }").contains("lowercase"));
    assert!(first_error("f() { trust { } }").contains("reason"));
    assert!(first_error("f() { when a { B => 1 } }").contains("uses `->`"));
    assert!(first_error("f() { \"abc }\n").contains("isn't closed"));
    assert!(first_error("f() { 5abc }").contains("suffix"));
}

#[test]
fn one_mistake_gives_one_error_and_later_items_survive() {
    for broken in ["f() { a && b }", "f() { a || b }", "f() { a::b }", "f( { }", "f() { let = 5 }", "f() { a b }", "type A { x }", "f(a: ) { }", "f() { g(1 2) }", "f() { \"{a\" }", "f() {"] {
        let src = format!("{broken}\n\nexport good(): i32 = 1\n");
        let parsed = parse(&src);
        assert_eq!(parsed.errors.len(), 1, "{broken}: {:#?}", parsed.errors);
        assert!(parsed.tree.dump(&src, false).contains("LIdent \"good\""));
        let good = parsed.tree.nodes.iter().filter(|n| n.kind == Kind::Visibility).count();
        assert_eq!(good, 1, "{broken}: the next declaration was lost");
    }
}
