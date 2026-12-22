class Tree {
  constructor(left, right) { this.left = left; this.right = right; }
}

const build = (depth) => (depth === 0 ? new Tree(null, null) : new Tree(build(depth - 1), build(depth - 1)));
const count = (t) => 1 + (t.left ? count(t.left) : 0) + (t.right ? count(t.right) : 0);

let total = 0;
for (let i = 0; i < 60; i++) total += count(build(16));
console.log(total);
