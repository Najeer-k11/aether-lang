let x = 42;
const v = new Int32Array(2_000_000);
for (let i = 0; i < v.length; i++) {
  x = (Math.imul(x, 1103515245) + 12345) & 0x7fffffff;
  v[i] = x;
}
v.sort();
let h = 0;
for (const n of v) h = (h * 31 + n) % 1_000_000_007;
console.log(h);
