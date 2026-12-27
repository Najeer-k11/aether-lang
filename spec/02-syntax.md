# 02: Syntax Specification

## 1. Design rules

1. **Say it with a word, not a symbol.** Mutation is `edit`, transfer is `move`, placement is `at`, an unchecked obligation is `trust`. Punctuation is kept for structure.
2. **One way to write a type.** `name: Type` everywhere, including return types: `area(s: Shape): f64`.
3. **Declarations read as sentences.** `Point has { ... }` adds methods. `Point can Display { ... }` adds an ability.
4. **Newlines end statements.** A `;` is allowed only to put several statements on one line. A line continues when it ends in a binary operator, `,`, `(`, `[`, `{`, `->`, `=>` or `=`, or when the next line starts with `.`, `?.`, `|` or `|>`. Inside `( )` and `[ ]` newlines have no meaning. `else` and `catch` go on the same line as the `}` before them.
5. **Braces delimit blocks.** Indentation has no meaning, so code survives copy and paste.
6. **Expression-oriented.** `if`, `when` and blocks yield the value of their last expression.
7. **Case carries meaning.** Types, abilities, variants and constants start with an uppercase letter. Functions, variables, fields and modules start with a lowercase one. Built-in scalar types (`u8`, `f64`, `str`, `bool`, ...) are reserved lowercase names. The compiler enforces this, because the grammar relies on it (§5.3).

## 2. Lexical structure

```
identifier   = (letter | "_") { letter | digit | "_" }       // Unicode XID
int_literal  = ( dec | "0x" hex | "0o" oct | "0b" bin ) [ suffix ]   // "_" separators allowed
float_lit    = ( dec "." dec [ exp ] | dec exp ) [ suffix ]
suffix       = "u8" ... "u128" | "usize" | "i8" ... "i128" | "isize" | "f32" | "f64"   // 0u32, 2.5f32
word_literal = "true" | "false" | "null"                     // reserved; `null` is for raw pointers
string       = '"' { char | "{" expr [ ":" fmt ] "}" } '"'   // interpolated; "{{" and "}}" are literal braces
raw_string   = 'r"' ... '"' | 'r#"' ... '"#'
multiline    = '"""' ... '"""'                               // common indentation is stripped
char         = "'" char "'"                                  // a Unicode scalar; b'x' is a u8
bytes        = 'b"' ... '"'                                  // [u8], not interpolated
comment      = "//" ... | "/*" ... "*/" (nestable) | "///" doc
```

Integer literals adapt to their context type. A literal that doesn't fit is a compile error. With no context, an integer literal is `i64` and a float literal is `f64`.

### Keywords (42)

```
let var const static comptime type ability
if else when for in while repeat break continue return yield is
and or not
try catch fail
edit move out copy
region scope spawn select par simd view
trust extern any some
import export
```

These words are *contextual*, reserved only in their position: `has can at from uses forbids pure where as distinct subscript escaping self Self`.

After a `.`, and as the name of a method, a keyword is an ordinary name: `core.simd`, `mask.select(a, b)`. After a `.`, digits are a field number, so `pair.0.1` is two field accesses.

Functions need no keyword. At item level, a lowercase name followed by `(` or `[` can only be a function declaration. Functions can't be declared inside other functions; closures (§5.4) cover that need, which keeps a declaration distinct from a call.

### Strings

A literal without interpolation is a `str` view of static data. An interpolated literal is a `Format` value: passed to `print`, `write_fmt` or any other `Format` parameter it is written straight to the destination without allocating. Where a `String` or a `str` is expected, it is built in the current region (`uses alloc`); a `str` is then a view of it, as in `show("{n} files")`. A `String` can be passed wherever a `str` view is read.

## 3. Modules and packages

- A **package** is a directory with an `aether.toml` file. It is the unit of versioning and compilation.
- A **module** is a file. Its path comes from the file path: `src/net/http.ae` → `pkgname.net.http`. Files have no `module` header.
- Everything is private to its module by default. `export` makes an item visible to all importers. `export(pkg)` makes it visible within the package only.

```aether
import std.io
import std.{fs, time.Instant}
import json = vendor.fastjson          // alias
import c "zlib.h"                      // C import, translated at compile time
```

Modules in the same package may import each other in a cycle, because names are resolved per declaration. Packages may not.

## 4. Declarations

```aether
// Constants: evaluated at compile time
const PAGE: usize = 4096
export const VERSION = "1.4.0"

// Statics: exactly one instance in the program; the type must be Sync.
// `static var` (mutable) can only be accessed inside `trust`. Each thread has its own.
static REQUESTS: Atomic[u64] = Atomic.new(0)

// Functions
add(a: i32, b: i32): i32 = a + b                             // expression body
greet(name: str, greeting: str = "Hello") { print("{greeting}, {name}") }

// Parameter conventions: the word is written at both ends
scale(edit v: Vec3, by k: f32) { v.x *= k; v.y *= k; v.z *= k }   // `by` = external label
store(move item: Item, edit into db: Db) { db.items.push(move item) }
make(out buf: [u8; 4096]) { buf.fill(0) }

// Records
type Point { x: f64, y: f64 }
type UserId(u64) can Eq, Hash, Ord, Debug                    // positional fields, derived abilities

// Variants
type Shape =
    | Circle(r: f64)
    | Rect(w: f64, h: f64)
    | Poly(Vec[Point])

type Dir: u8 = North | East | South | West                   // explicit tag type

// Newtypes and aliases
type Meters = distinct f64
type Bytes  = Vec[u8]

// View types may hold views, and are second-class themselves (03 §3.5)
view type Token = Ident(str) | Number(f64) | Op(char) | Eof
```

A right-hand side containing `|` always declares variants. A type with a single variant uses a leading `|`. This is what separates variants from aliases.

### 4.1 Methods and abilities

```aether
Point has {
    origin(): Point = Point(x: 0, y: 0)                      // no `self` = associated function
    len(self): f64 = (self.x * self.x + self.y * self.y).sqrt()
    translate(edit self, dx: f64, dy: f64) { self.x += dx; self.y += dy }
}

ability Display {
    fmt(self, edit w: Formatter)
}

Point can Display {
    fmt(self, edit w: Formatter) = w.write("({self.x}, {self.y})")
}

Point can Eq, Hash                                           // no body = derived

[T: Display] Vec[T] can Display { ... }                      // "for any T that can Display"
```

Type parameters of a `has` or `can` block are introduced by a leading `[...]`. They are never guessed from unknown names, so a typo in a type name is an error and not an accidental generic.

### 4.2 Function signatures in full

```
name[Generics](params): Ret from views ! Errors uses Effects forbids Effects where Constraints { body }
```

Every clause after `)` is optional, and private functions infer all of them. Example:

```aether
export read_config[P: AsPath](path: P): Config ! (io.Error | ParseError) uses io, alloc { ... }
```

`! _` asks the compiler to infer the error set. A function that can fail but returns nothing is written `save(d: Doc) ! io.Error { ... }`.

### 4.3 Uniform calls

An external label (`by k: f32`) is part of the call and must be written: `scale(edit v, by: 2)`. For other parameters, `name: value` is allowed but optional.

`f(x, y)` ≡ `x.f(y)` when `f` is in scope and `x` has no method `f`. When the first parameter is `edit` or `move`, the receiver isn't marked: `v.push(1)`, not `(edit v).push(1)`. This is the one place where a mutation has no word at the call site. The language server highlights such receivers.

### 4.4 C functions

```aether
extern "c" from "SDL3" {
    type Window                                    // only SDL knows what is in it
    type Rect { x: f32, y: f32, w: f32, h: f32 }   // laid out as in C

    init(what: u32): bool = "SDL_Init"             // the name in C, if it is another one
    set_title(window: *var Window, title: str): bool = "SDL_SetWindowTitle"
    next_event(edit event: Event): bool = "SDL_PollEvent"
}
```

`from` names the library to link with; without it, the function comes from the C library. Types written outside the block need `@repr(C)`. Nothing checks these declarations against the header, so calling such a function needs `trust`. Usually a module keeps the C functions private and exports safe ones.

| AETHER | C |
|---|---|
| `i8` to `i64`, `u8` to `u64`, `usize`, `f32`, `f64`, `bool` | the same |
| `str` | `const char*`; a copy with a zero at the end, which is gone after the call |
| `[T]` | a pointer to the first element; the length is a parameter of its own |
| `edit x: T`, `out x: T` | `T*` |
| `*T`, `*var T` | a pointer, which may be `null` |
| a record | the `struct`, passed by value |

`ptr.text(p)` copies text that C returns into a `String`, and `ptr.of(edit x)` gives the address of a variable. Not available yet: functions that C can call back, functions with any number of arguments such as `printf`, `union`, and `import c "zlib.h"`.

## 5. Statements and expressions

### 5.1 Bindings and construction

```aether
let x = 5                          // immutable
var y = 5                          // mutable
let (a, b) = pair                  // destructuring
let p = Point(x: 1, y: 2)          // construction is a call: named or positional
let q = Point(1, 2)
let r = Point(..p, y: 9)           // the rest of the fields come from `p`
let s = xs[2..<5]                  // a view binding (second-class)
```

Construction never uses braces, so `if x == Point(1, 2) { ... }` needs no extra parentheses. The field constructor is available only where all fields are visible. Other types offer named constructors such as `Vec.new()`.

### 5.2 Control flow

```aether
let kind = if n < 0 { "neg" } else if n == 0 { "zero" } else { "pos" }

for x in xs { ... }                      // read-only element views
for edit x in xs { x *= 2 }              // mutable element projections (`xs` must be a var)
for (i, x) in xs.enumerate() { ... }
for i in 0..<n { ... }                   // half-open; `0..=n` is inclusive
while cond { ... }
repeat { if done { break } }
outer: for row in grid { for x in row { if x < 0 { continue outer } } }

let found = repeat { if ready() { break value } }   // `break` with a value
```

In `break name`, the name is a label if an enclosing loop has that label, and a value otherwise.

### 5.3 Pattern matching

```aether
when shape {
    Circle(r)               -> PI * r * r
    Rect(w, h) if w == h    -> w * w           // guard
    Rect(w, h)              -> w * h
    Poly(pts) if pts.len < 3 -> 0.0
    Poly(pts)               -> shoelace(pts)
}

// `is`: a pattern test that binds variables in the following scope
if msg is Data(bytes) and bytes.len > 0 { handle(bytes) }
while queue.pop() is Some(job) { run(job) }
let Some(cfg) = load() else { fail MissingConfig }   // refutable let-else
```

Patterns: literals, ranges (`'a'..='z'`), the wildcard `_`, bindings, variants `Circle(r)`, records `Point(x, y: 0, ..)`, tuples, slices `[first, ..mid, last]`, alternatives `a | b`, and `pattern as name`.

**Names in patterns.** An uppercase name is always a variant or constant, and a lowercase name is always a new binding. A misspelled variant is therefore an "unknown variant" error and never becomes a silent catch-all.

**`let ... else`.** When the pattern contains an uppercase name, a literal or a slice, it can fail to match, and `else { ... }` belongs to the `let`: the block must leave the function or loop. With only lowercase names, as in `let x = f() else { 0 }`, the `else` is the ordinary fallback operator (§5.5).

**Pointers in patterns.** Patterns, field access and method calls see through `^T`, `Own[T]` and, inside `trust`, `*T`. `Mul(Num(0), _)` therefore matches an `Expr` whose first child is a `^Expr`.

**Variant lookup.** A bare variant is looked up in the expected type first, then in scope: `let s: Shape = Circle(2)`. Without an expected type, qualify it: `let s = Shape.Circle(2)`.

Every `when` must be exhaustive. Integers use range coverage analysis, and `else` is required only when coverage can't be proven.

### 5.4 Closures

```aether
let double = x => x * 2
let add = (a, b) => a + b
let log_it = (msg: str) => { log.info(msg); msg.len }
xs.sort_by((a, b) => a.age.cmp(b.age))
xs.map(_.name)                                      // `_.field` shorthand for a one-parameter closure
state.with(edit s => s.count += 1)                  // the closure receives a mutable view
```

The arrows have separate jobs: `=>` makes a closure, and `->` maps a pattern to a result or an argument type to a result type.

The body of a closure or a `when` arm may be an assignment, as in the last example.

**Trailing blocks.** A block after a call's argument list is passed as a final closure: `rt.Local.run() { serve() }`. If the closure has parameters, the block starts with them: `list(count) { i => row(i) }` or `each(pairs) { (key, value) => ... }`. Without other arguments, the parentheses can be left out: `column { ... }`. In the head of `if`, `while`, `for` or `when`, a `{` always opens the body, so a trailing block there must be put in parentheses.

A function type says how each parameter is passed: `(edit State) -> ()` takes a closure that may change its argument. Where a type argument is expected, `T ! E` stands for a value that may be an error, as in `Generator[str ! io.Error]`.

A closure argument is **non-escaping** by default and may use the caller's variables as views. Closures stored in fields or returned are `escaping` and capture by move or copy only:

```aether
type Button { on_click: escaping () -> () uses io }
```

### 5.5 Errors and optionals

```aether
let n = try parse(s)                 // propagate the error
let n = parse(s) else 0              // fallback on error or none
let n = parse(s) catch {             // handle by error case
    Empty       -> 0
    BadDigit(i) -> { warn("bad digit at {i}"); 0 }
}
fail Overflow                        // return an error
close(fd) else ()                    // ignore an error on purpose; ignoring it silently is a compile error
let city = user?.address?.city       // optional chaining
```

### 5.6 Operators and precedence (high to low)

| Level | Operators | Associativity |
|---|---|---|
| 1 | `.` `?.` call `()` index `[]` | left |
| 2 | unary `-` `~` `^` (allocate in region) `*` (read a raw pointer, inside `trust`), `copy`, `move` | prefix |
| 3 | `*` `/` `%` | left |
| 4 | `+` `-` | left |
| 5 | `<<` `>>` | left |
| 6 | `&` | left |
| 7 | `^` (xor) | left |
| 8 | `\|` | left |
| 9 | `..<` `..=`, and the open forms `a..` `..<b` `..=b` `..` | none |
| 10 | `at` (placement) | left |
| 11 | `==` `!=` `<` `<=` `>` `>=` `is` | none (chaining `a < b < c` is an error) |
| 12 | `not` | prefix |
| 13 | `and` | left |
| 14 | `or` | left |
| 15 | `try` | prefix |
| 16 | `else` `catch` | right |
| 17 | `\|>` | left |
| 18 | `=` `+=` `-=` ... | statement only |

`&` means bitwise-and and nothing else. `a..b` is an error, because it doesn't say whether `b` is included. `fail`, `return`, `break` and `yield` take everything to their right.

In types, prefixes bind tighter than `?`: `^Node?` is an optional `^Node`.

**Conversions are calls.** `u8(x)` is a **checked** conversion that traps on loss. `x.truncate[u8]()` and `x.wrap[u8]()` are the explicit lossy forms, and `try x.narrow[u8]()` is the fallible one.

**`name[...]`** is parsed as one node whether it is an index or a type argument. Name resolution decides which, so `parse[u32](s)` and `handlers[0](s)` need no extra marker.

### 5.7 Memory and concurrency forms

```aether
region r { ... }
let name = copy user.name at heap
let e = ^Num(1)                                          // allocate in the current region
scope { let a = spawn f(); let b = spawn g(); combine(a.join(), b.join()) }
par for i in 0..<n { dst[i] = f(src[i]) }
simd for (a, edit c) in zip(xs, edit ys) { c += a * k }
select {
    job = rx.recv()  -> run(job)
    _ = timer.tick() -> flush()
}
trust "base address from datasheet, section 4.2" { UART0.write(0x01) }
```

`return`, and `try` on an error that isn't caught, end the nearest function **or `spawn` block**. A task's result, including its error, is delivered by `join`. If a task that is never joined fails, the error is raised when its `scope` ends, so it can't be lost.

### 5.8 Attributes

`@name` or `@name(args)` before an item or statement. The compiler's own set is closed. Attributes only adjust layout, codegen hints or test registration. They **never change semantics**, with two documented exceptions: `@repr(...)` is a layout contract, and `@reassoc` permits float reassociation. Packages can define attributes as comptime functions over typed syntax.

## 6. Grammar (EBNF, core subset)

The parser in [`compiler/`](../compiler/) implements this grammar. It is tested on all `examples/` and on every code block in these chapters.

`uident` starts with an uppercase letter, `lident` with a lowercase one.

```ebnf
file        = { import } { item } ;
import      = "import" [ lident "=" ] path [ ".{" path { "," path } "}" ]
            | "import" "c" string ;
item        = { attribute } [ "export" [ "(" "pkg" ")" ] ]
              ( fn_decl | type_decl | ability_decl | has_block | can_block
              | const_decl | static_decl | extern_decl ) ;
attribute   = "@" path [ "(" args ")" ] ;

const_decl  = "const" uident [ ":" type ] "=" expr ;
static_decl = "static" [ "var" ] uident ":" type "=" expr ;
extern_decl = "extern" string [ "from" string ] ( "{" { fn_sig [ "=" string ] nl | type_decl } "}" | fn_decl ) ;

fn_decl     = [ "comptime" ] fn_sig ( block | "=" expr ) ;
fn_sig      = lident [ generics ] "(" [ params ] ")"
              [ ":" type [ "from" lident { "," lident } ] ] [ "!" error_set ]
              [ "pure" | "uses" effects ] [ "forbids" effects ] [ "where" constraints ] ;
params      = param { "," param } [ "," ] ;
param       = [ "edit" | "move" | "out" | "comptime" ] [ lident ] lident ":" type [ "=" expr ]
            | [ "edit" | "move" ] "self" ;
generics    = "[" generic { "," generic } "]" ;
generic     = ( uident | lident ) [ ":" bounds ] | "comptime" uident ":" type ;
bounds      = type { "+" type } ;
error_set   = type | "(" type { "|" type } ")" | "_" ;
effects     = effect { "," effect } | "nothing" ;
effect      = path | "trust" ;
constraints = constraint { "," constraint } ;
constraint  = expr [ ":" bounds ] ;                          (* `T: Eq` or `N > 0` *)

type_decl   = [ "view" ] "type" uident [ generics ] [ ":" type ] type_body [ "can" type { "," type } ] ;
type_body   = "{" [ field { sep field } ] "}"
            | "(" type { "," type } ")"
            | "=" "distinct" type
            | "=" variants
            | "=" type ;
field       = { attribute } [ "export" ] lident ":" type [ "=" expr ] ;
variants    = "|" variant { "|" variant } | variant "|" variant { "|" variant } ;
variant     = uident [ "(" vfield { "," vfield } ")" ] ;
vfield      = [ lident ":" ] type ;

ability_decl= [ "trust" ] "ability" uident [ generics ] [ ":" bounds ] "{" { ability_item } "}" ;
ability_item= fn_sig [ block | "=" expr ] | "type" uident | "const" uident ":" type ;
has_block   = [ generics ] type "has" [ "where" constraints ] "{" { member } "}" ;
can_block   = [ generics ] type "can" type { "," type } [ "where" constraints ] [ "{" { member } "}" ] ;
member      = { attribute } [ "export" ] ( fn_decl | const_decl | subscript | "type" uident "=" type ) ;
subscript   = "subscript" "(" params ")" ":" type block ;

type        = path [ "[" type_arg { "," type_arg } "]" ]
            | type "?" | "[" type "]" | "[" type ";" expr "]"
            | "(" [ type { "," type } ] ")"
            | "^" type | "*" [ "var" ] type
            | "any" type | "some" type
            | [ "escaping" ] "(" [ [ "edit" | "move" ] type { "," [ "edit" | "move" ] type } ] ")" "->" type [ "!" error_set ] [ "uses" effects ]
            | type "at" region
            | type "in" range_expr
            | ( "wrap" | "sat" ) type ;

stmt        = ( "let" | "var" ) pattern [ ":" type ] "=" expr [ "else" block ]
            | "region" lident [ "=" expr ] block
            | const_decl
            | assign | expr ;
assign      = place assign_op expr ;
block       = "{" { stmt ( newline | ";" ) } "}" ;
expr        = literal | path | block | "(" [ args ] ")" | "[" [ args ] "]" | "[" expr ";" expr "]"
            | unary_op expr | expr binary_op expr | [ expr ] range_op [ expr ]
            | expr ( "." | "?." ) ( lident | int ) | call | expr "[" args "]"
            | "if" [ "comptime" ] expr block [ "else" ( block | if_expr ) ]
            | [ "comptime" ] "when" expr "{" { arm sep } "}"
            | [ lident ":" ] loop
            | "try" expr | "fail" expr | "not" expr
            | expr "else" expr | expr "catch" ( "{" { arm sep } "}" | block )
            | "scope" block | "spawn" expr | "par" [ "(" args ")" ] ( for | call )
            | "select" "{" { pattern "=" expr "->" expr sep } "}"
            | "trust" string block
            | lambda | expr "|>" expr | expr "is" pattern | expr "at" region
            | "copy" expr | "move" expr | "^" expr | "comptime" ( expr | block )
            | "return" [ expr ] | "break" [ lident ] [ expr ] | "continue" [ lident ] ;
loop        = [ "comptime" | "simd" ] for | "while" expr block | "repeat" block ;
for         = "for" [ "edit" ] pattern "in" expr block ;
arm         = ( pattern [ "if" expr ] | "else" ) "->" ( expr | assign ) ;
call        = expr "(" [ args ] ")" [ call_block ] | expr call_block ;          (* the second only after a name *)
call_block  = block | "{" lparam_list "=>" { stmt ( newline | ";" ) } "}" ;
arg         = [ lident ":" ] [ "edit" | "move" | "out" ] expr | ".." expr ;
args        = arg { "," arg } [ "," ] ;
lparam_list = [ "edit" | "move" ] ident | "(" [ lparams ] ")" ;
lambda      = lparam_list "=>" ( expr | assign ) ;
pattern     = pat_atom { "|" pat_atom } [ "as" lident ] ;
pat_atom    = "_" | literal | literal ( "..=" | "..<" ) literal
            | [ "edit" ] lident
            | path [ "(" pat_arg { "," pat_arg } ")" ]          (* path ends in uident *)
            | "(" pattern { "," pattern } ")"
            | "[" [ pat_arg { "," pat_arg } ] "]" ;
pat_arg     = [ lident ":" ] pattern | ".." [ lident ] ;
sep         = "," | newline ;
```

## 7. How this differs from Rust on the page

| Rust | AETHER |
|---|---|
| `fn area(s: &Shape) -> f64` | `area(s: Shape): f64` |
| `struct P { .. }` / `enum S { A, B }` | `type P { .. }` / `type S = A \| B` |
| `trait T` / `impl T for P` / `impl P` | `ability T` / `P can T` / `P has` |
| `#[derive(Eq, Hash)]` | `can Eq, Hash` |
| `match x { P => e }` | `when x { P -> e }` |
| `&mut x` | `edit x` |
| `unsafe { }` | `trust "reason" { }` |
| `x as u8` (silently truncates) | `u8(x)` (checked) |
| `Point { x: 1, y: 2 }` | `Point(x: 1, y: 2)` |
| `#[inline]` | `@inline` |
| `Result<T, E>` with `?` | `T ! E` with `try` |
| `Vec<T>`, `parse::<u32>()` | `Vec[T]`, `parse[u32]()` |
| `pub`, `loop`, `!x` | `export`, `repeat`, `not x` |

Braces, `let`, `for x in` and the names `Vec` and `Rc` are kept because they are widely understood and changing them would add nothing.

## 8. Editions

Syntax can evolve through **editions** declared per package (`edition = "2027"`). All editions compile to the same HIR, and packages on different editions interoperate. An edition may change syntax and lints, but never runtime semantics.
