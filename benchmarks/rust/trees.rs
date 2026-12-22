struct Tree { left: Option<Box<Tree>>, right: Option<Box<Tree>> }

fn build(depth: i32) -> Tree {
    if depth == 0 {
        Tree { left: None, right: None }
    } else {
        Tree { left: Some(Box::new(build(depth - 1))), right: Some(Box::new(build(depth - 1))) }
    }
}

fn count(t: &Tree) -> i32 {
    1 + t.left.as_deref().map_or(0, count) + t.right.as_deref().map_or(0, count)
}

fn main() {
    let mut total = 0;
    for _ in 0..60 {
        total += count(&build(16));
    }
    println!("{total}");
}
