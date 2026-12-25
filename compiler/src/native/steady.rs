//! Loops that count don't have to check each sum for itself.
//!
//! `+`, `*` and `/` by a constant never get smaller if a number that goes in
//! gets larger, as long as none is negative. So if nothing overflows for the
//! last number that a loop counts to, nothing does for the others. A loop
//! whose sums are all like this gets a second version without checks. Before
//! the loop starts, the sums are done once for the last number: if they fit,
//! the second version runs, and if not, the first one, which stops the
//! program at the right place. The C compiler can do several rounds of the
//! second version at a time.
//!
//! C compilers find out by themselves that `i + 1` fits if `i` is less than
//! something. So this is only done if the counted number is multiplied, or
//! goes into a function that does.
//!
//! This works on the C code of whole functions, like `unroll`.

use std::collections::HashMap;
use std::fmt::Write;

/// Loops with fewer rounds aren't worth the test.
const FEWEST: u32 = 8;
/// Statements in a loop or function that gets a second version
const MOST: usize = 80;
const WHOLE: [&str; 10] =
    ["int8_t", "int16_t", "int32_t", "int64_t", "i128", "uint8_t", "uint16_t", "uint32_t", "uint64_t", "u128"];

fn signed(ty: &str) -> bool {
    ty.starts_with('i')
}

/// The number of a variable: `l12` is 12.
fn local(s: &str) -> Option<u32> {
    s.strip_prefix('l').filter(|n| n.bytes().all(|b| b.is_ascii_digit()))?.parse().ok()
}

fn digit_at(text: &str, i: usize) -> bool {
    text.as_bytes().get(i).is_some_and(u8::is_ascii_digit)
}

/// How often a line has `before`, the variable, and `after`
fn uses(line: &str, before: &str, l: u32, after: &str) -> usize {
    let name = format!("{before}l{l}{after}");
    let alone = |i: usize| {
        let first = i == 0 || !(line.as_bytes()[i - 1].is_ascii_alphanumeric() || line.as_bytes()[i - 1] == b'_');
        first && (!after.is_empty() || !digit_at(line, i + name.len()))
    };
    line.match_indices(&name).filter(|(i, _)| alone(*i)).count()
}

/// The types of a function's variables, if they are whole numbers
fn types<'a>(head: &'a str, lines: &[&'a str]) -> HashMap<u32, &'a str> {
    let mut found = HashMap::new();
    let params = head.split_once('(').map_or("", |h| h.1).trim_end_matches(") {");
    let declared = lines.iter().take_while(|l| **l != "b0:;").filter_map(|l| l.strip_prefix("    ")?.strip_suffix(';'));
    for d in params.split(", ").chain(declared) {
        let d = d.strip_suffix(" = 0").unwrap_or(d);
        if let Some((ty, name)) = d.split_once(' ')
            && WHOLE.contains(&ty)
            && let Some(l) = local(name)
        {
            found.insert(l, ty);
        }
    }
    found
}

/// A function that gets a second version
struct Leaf {
    /// The type of each parameter, or nothing if it isn't a whole number
    params: Vec<Option<String>>,
    /// The type of the result, if it only grows as well
    out: Option<String>,
}

/// What is known about the statements of a loop or function
struct Walk<'a> {
    types: &'a HashMap<u32, &'a str>,
    /// All statements of the function, and those that are looked at
    all: &'a [&'a str],
    here: &'a [&'a str],
    /// Whether variables that are only set elsewhere count
    outside: bool,
    /// Variables that only grow, in the order in which they were found
    steady: Vec<u32>,
    constants: Vec<u32>,
    /// Variables that are different in each round
    moving: Vec<u32>,
    /// C code that does the sums for the largest numbers; `@stop` if one fails
    tests: String,
    fast: Vec<String>,
    /// Whether a product that is different in each round needs no check
    worth: bool,
}

impl Walk<'_> {
    /// Whether a variable is set by one statement only, and by nothing else
    fn once(&self, l: u32) -> bool {
        self.types.contains_key(&l)
            && self.all.iter().map(|s| uses(s, "", l, " = ")).sum::<usize>() == 1
            && self.all.iter().all(|s| uses(s, "&", l, "") == 0)
    }

    fn grows(&mut self, l: u32) -> bool {
        if self.steady.contains(&l) {
            return true;
        }
        let Some(ty) = self.types.get(&l).filter(|_| self.outside) else { return false };
        if self.here.iter().any(|s| uses(s, "", l, " = ") > 0) || self.all.iter().any(|s| uses(s, "&", l, "") > 0) {
            return false;
        }
        let _ = write!(self.tests, "m{l} = l{l}; ");
        if signed(ty) {
            let _ = write!(self.tests, "if (m{l} < 0) @stop; ");
        }
        self.steady.push(l);
        true
    }

    /// `x = l1, y = l2; ` at the start of a calculation with a type
    fn operands<'b>(&mut self, e: &'b str, ty: &str) -> Option<(u32, u32, &'b str)> {
        let (a, rest) = e.strip_prefix(ty)?.strip_prefix(" x = ")?.split_once(", y = ")?;
        let (b, rest) = rest.split_once("; ")?;
        let (a, b) = (local(a)?, local(b)?);
        (self.grows(a) && self.grows(b)).then_some((a, b, rest))
    }

    /// Returns the statement without its checks, if they can't fail.
    fn set(&mut self, to: u32, e: &str) -> Option<String> {
        if !self.once(to) {
            return None;
        }
        let ty = self.types[&to];
        if let Some(from) = local(e) {
            if self.types.get(&from) != Some(&ty) || !self.grows(from) {
                return None;
            }
            if self.constants.contains(&from) {
                self.constants.push(to);
            }
            if self.moving.contains(&from) {
                self.moving.push(to);
            }
            let _ = write!(self.tests, "m{to} = m{from}; ");
            self.steady.push(to);
            return None;
        }
        if let Some(n) = e.strip_prefix('(').and_then(|e| e.strip_prefix(ty)?.strip_prefix(')')?.strip_suffix("ll")) {
            if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            if n != "0" {
                self.constants.push(to);
            }
            let _ = write!(self.tests, "m{to} = {e}; ");
            self.steady.push(to);
            return None;
        }
        let (a, b, rest) = self.operands(e.strip_prefix("({ ")?, ty)?;
        let moves = self.moving.contains(&a) || self.moving.contains(&b);
        for (name, symbol) in [("add", '+'), ("mul", '*')] {
            let check = format!("{ty} r; if (AE_UNLIKELY(__builtin_{name}_overflow(x, y, &r))) ae_overflow(");
            if rest.starts_with(&check) {
                let _ = write!(self.tests, "if (__builtin_{name}_overflow(m{a}, m{b}, &m{to})) @stop; ");
                self.steady.push(to);
                if moves {
                    self.moving.push(to);
                    self.worth |= symbol == '*';
                }
                return Some(format!("    {{ l{to} = ({ty})(l{a} {symbol} l{b}); }}"));
            }
        }
        if rest.starts_with("if (AE_UNLIKELY(y == 0)) ae_by_zero(x, \"/\", ") && self.constants.contains(&b) {
            let _ = write!(self.tests, "m{to} = m{a} / m{b}; ");
            self.steady.push(to);
            if moves {
                self.moving.push(to);
            }
            return Some(format!("    {{ l{to} = ({ty})(l{a} / l{b}); }}"));
        }
        None
    }

    /// `double t1 = f_a_2(amb, l3, l4); l5 = t1;`
    fn call(&mut self, inner: &str, leaf: &mut dyn FnMut(&str) -> Option<Leaf>) -> Option<String> {
        let (before, rest) = inner.split_once('(')?;
        let (kept, name) = before.rsplit_once(' ')?;
        let (args, after) = rest.split_once("); ")?;
        let kept = kept.strip_suffix(" =")?.rsplit_once(' ')?.1;
        let to = local(after.strip_suffix(&format!(" = {kept};"))?)?;
        let Leaf { params, out } = leaf(name)?;
        let args: Vec<&str> = args.split(", ").skip(1).collect();
        if args.len() != params.len() {
            return None;
        }
        let (mut most, mut moves) = (Vec::new(), false);
        for (a, ty) in args.iter().zip(&params) {
            if let Some(ty) = ty {
                let a = local(a)?;
                if self.types.get(&a) != Some(&ty.as_str()) || !self.grows(a) {
                    return None;
                }
                most.push(format!("m{a}"));
                moves |= self.moving.contains(&a);
            }
        }
        if let Some(ty) = out {
            if self.types.get(&to) != Some(&ty.as_str()) || !self.once(to) {
                return None;
            }
            most.push(format!("&m{to}"));
            self.steady.push(to);
            if moves {
                self.moving.push(to);
            }
        }
        let _ = write!(self.tests, "if (!fits_{name}({})) @stop; ", most.join(", "));
        self.worth |= moves;
        Some(format!("    {{ {} }}", inner.replacen(&format!("{name}("), &format!("fast_{name}("), 1)))
    }

    /// Looks at each statement. Returns whether it is worth it, and no check
    /// of a sum is left.
    fn run(&mut self, leaf: &mut dyn FnMut(&str) -> Option<Leaf>) -> bool {
        for &line in self.here {
            let inner = line.strip_prefix("    { ").and_then(|l| l.strip_suffix(" }")).unwrap_or("");
            let set = inner.strip_suffix(';').and_then(|s| s.split_once(" = ")).and_then(|(to, e)| Some((local(to)?, e)));
            let fast = match set {
                Some((to, e)) => self.set(to, e),
                None => self.call(inner, leaf),
            };
            self.fast.push(fast.unwrap_or_else(|| line.to_string()));
        }
        self.worth && !self.fast.iter().any(|l| l.contains("ae_overflow("))
    }

    /// Declares what the tests calculate with, except for some.
    fn declared(&self, except: &[u32]) -> String {
        self.steady.iter().filter(|l| !except.contains(l)).map(|l| format!("{} m{l}; ", self.types[l])).collect()
    }
}

/// The part of the code that ends with one function: what stands before it,
/// its first line, and the others without the last `}`
fn parts(chunk: &str) -> Option<(&str, Vec<&str>)> {
    let lines: Vec<&str> = chunk.strip_suffix("\n}\n")?.lines().collect();
    let first = lines.iter().rposition(|l| l.ends_with(" {") && !l.starts_with([' ', '}']))?;
    Some((lines[first], lines[first + 1..].to_vec()))
}

/// The name of the function that a line starts
fn name_of(head: &str) -> &str {
    head.split_once('(').and_then(|h| h.0.rsplit_once(' ')).map_or("", |h| h.1)
}

/// The two functions that a function without branches gets: `fits_f` says
/// whether nothing overflows for some numbers or smaller ones, and `fast_f`
/// is the function without checks. Also returns their first lines.
fn second_version(chunk: &str) -> Option<(Leaf, String, String)> {
    let (head, lines) = parts(chunk)?;
    let head = head.strip_prefix("static ")?;
    let start = lines.iter().position(|l| *l == "b0:;")? + 1;
    let here = lines[start..].strip_suffix(&["    return l0;"])?;
    if here.len() > MOST || !here.iter().all(|l| l.starts_with("    { ")) {
        return None;
    }
    let types = types(head, &lines);
    let listed: Vec<&str> = head.split_once('(')?.1.strip_suffix(") {")?.split(", ").skip(1).collect();
    let (mut params, mut steady, mut given) = (Vec::new(), Vec::new(), Vec::new());
    for p in &listed {
        let l = p.rsplit_once(' ').and_then(|(_, n)| local(n))?;
        let ty = types.get(&l);
        if let Some(ty) = ty {
            if here.iter().any(|s| uses(s, "", l, " = ") + uses(s, "&", l, "") > 0) {
                return None;
            }
            steady.push(l);
            given.push(format!("{ty} m{l}"));
        }
        params.push(ty.map(|t| t.to_string()));
    }
    let own = steady.clone();
    let mut w = Walk {
        types: &types,
        all: here,
        here,
        outside: false,
        moving: steady.clone(),
        steady,
        constants: Vec::new(),
        tests: String::new(),
        fast: Vec::new(),
        worth: false,
    };
    if !w.run(&mut |_| None) {
        return None;
    }
    let out = types.get(&0).filter(|_| w.steady.contains(&0)).map(|t| t.to_string());
    let mut last = String::new();
    if let Some(ty) = &out {
        given.push(format!("{ty}* out"));
        last = "*out = m0; ".into();
    }
    let name = name_of(head);
    let fits = format!("__attribute__((always_inline)) static inline bool fits_{name}({})", given.join(", "));
    let fast = head.strip_suffix(" {")?.replacen(&format!("{name}("), &format!("fast_{name}("), 1);
    let fast = format!("__attribute__((always_inline)) static inline {fast}");
    let mut code = format!("{fits} {{\n    {}{}{last}return true;\n}}\n", w.declared(&own), w.tests.replace("@stop", "return false"));
    let _ = writeln!(code, "{fast} {{");
    for l in lines[..start].iter().copied().chain(w.fast.iter().map(String::as_str)) {
        let _ = writeln!(code, "{l}");
    }
    code += "    return l0;\n}\n";
    Some((Leaf { params, out }, format!("{fits};\n{fast};\n"), code))
}

/// `{ if (l1.next < l1.end) l2 = l1.next++; else goto b3; goto b4; }` as the
/// numbers 1, 2, 3 and 4
fn counting(line: &str) -> Option<[u32; 4]> {
    let rest = line.strip_prefix("    { if (")?;
    let (state, rest) = rest.split_once(".next < ")?;
    let rest = rest.strip_prefix(state)?.strip_prefix(".end) ")?;
    let (item, rest) = rest.split_once(" = ")?;
    let (end, body) = rest.strip_prefix(state)?.strip_prefix(".next++; else goto b")?.strip_suffix("; }")?.split_once("; goto b")?;
    Some([local(state)?, local(item)?, end.parse().ok()?, body.parse().ok()?])
}

/// Adds second versions of the loops of one function. Returns nothing if there
/// are none.
fn loops(chunk: &str, leaf: &mut dyn FnMut(&str) -> Option<Leaf>) -> Option<String> {
    let (head, lines) = parts(chunk)?;
    let types = types(head, &lines);
    let mut changed: Vec<String> = Vec::new();
    let mut added = String::new();
    for (i, line) in lines.iter().enumerate() {
        let Some([state, item, end, body]) = counting(line) else { continue };
        let Some(block) = lines[i - 1].strip_prefix('b').and_then(|l| l.strip_suffix(":;")) else { continue };
        let back = format!("    {{ goto b{block}; }}");
        let Some(n) = lines[i + 1..].iter().position(|l| *l == back) else { continue };
        let here = &lines[i + 2..i + 1 + n.max(1)];
        // The way into the loop changes, but not a text that looks like it.
        let way = format!("goto b{block};");
        if lines.iter().any(|l| l.contains('"') && l.contains(&way)) {
            continue;
        }
        let simple = |l: &&str| l.starts_with("    { ") && !l.contains("goto ") && !l.contains("return") && !l.contains(&format!("l{state}."));
        let Some(ty) = types.get(&item) else { continue };
        if !(2..=MOST).contains(&n) || lines[i + 1] != format!("b{body}:;") || !here.iter().all(simple) {
            continue;
        }
        let mut tests = format!("if (l{state}.next >= l{state}.end || l{state}.end - l{state}.next < {FEWEST}) @stop; ");
        if signed(ty) {
            tests = format!("if (l{state}.next < 0) @stop; {tests}");
        }
        let _ = write!(tests, "m{item} = l{state}.end - 1; ");
        let mut w = Walk {
            types: &types,
            all: &lines,
            here,
            outside: true,
            steady: vec![item],
            constants: Vec::new(),
            moving: vec![item],
            tests,
            fast: Vec::new(),
            worth: false,
        };
        // The number that is counted is only set by the loop.
        if !w.once(item) || !w.run(leaf) {
            continue;
        }
        if changed.is_empty() {
            changed = lines.iter().map(|l| l.to_string()).collect();
        }
        for (k, l) in changed.iter_mut().enumerate() {
            if k != i + 1 + n {
                *l = l.replace(&way, &format!("goto g{block};"));
            }
        }
        let _ = write!(
            added,
            "g{block}:;\n    {{ {}{}goto q{block}; }}\nq{block}:;\n    {{ if (l{state}.next < l{state}.end) l{item} = l{state}.next++; else goto b{end}; }}\n",
            w.declared(&[]),
            w.tests.replace("@stop", &format!("goto b{block}"))
        );
        for l in &w.fast {
            let _ = writeln!(added, "{l}");
        }
        let _ = writeln!(added, "    {{ goto q{block}; }}");
    }
    if changed.is_empty() {
        return None;
    }
    let before = &chunk[..chunk.find(head).unwrap_or(0)];
    Some(format!("{before}{head}\n{}\n{added}}}\n", changed.join("\n")))
}

/// Gives the loops of a program second versions. Returns new declarations and
/// the changed code.
pub(super) fn second_versions(code: String) -> (String, String) {
    const END: &str = "\n}\n";
    let chunks: Vec<&str> = code.split_inclusive(END).collect();
    let small = |c: &&str| c.contains("ae_overflow(") && !c.contains("\nb1:;");
    let names: HashMap<&str, usize> =
        chunks.iter().enumerate().filter(|(_, c)| small(c)).filter_map(|(i, c)| Some((name_of(parts(c)?.0), i))).collect();
    // What was found out about functions, and whether a loop needs them
    let mut leaves: HashMap<usize, Option<(Leaf, String, String)>> = HashMap::new();
    let mut heads = String::new();
    let mut out = String::with_capacity(code.len() + code.len() / 16);
    let mut later = String::new();
    for chunk in &chunks {
        if !chunk.contains(".next++; else goto b") {
            out += chunk;
            continue;
        }
        let mut wanted = Vec::new();
        let mut leaf = |name: &str| {
            let i = *names.get(name)?;
            let found = leaves.entry(i).or_insert_with(|| second_version(chunks[i])).as_ref()?;
            wanted.push(i);
            Some(Leaf { params: found.0.params.clone(), out: found.0.out.clone() })
        };
        match loops(chunk, &mut leaf) {
            Some(changed) => {
                out += &changed;
                for i in wanted {
                    if let Some(Some((_, head, code))) = leaves.get_mut(&i) {
                        heads += &std::mem::take(head);
                        later += &std::mem::take(code);
                    }
                }
            }
            None => out += chunk,
        }
    }
    (heads, out + &later)
}
