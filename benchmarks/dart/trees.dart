class Tree {
  final Tree? left, right;
  Tree(this.left, this.right);
}

Tree build(int depth) => depth == 0 ? Tree(null, null) : Tree(build(depth - 1), build(depth - 1));

int count(Tree t) {
  final l = t.left, r = t.right;
  return 1 + (l == null ? 0 : count(l)) + (r == null ? 0 : count(r));
}

void main() {
  var total = 0;
  for (var i = 0; i < 60; i++) {
    total += count(build(16));
  }
  print(total);
}
