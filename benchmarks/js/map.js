let x = 42;
const m = new Map();
for (let i = 0; i < 5_000_000; i++) {
  x = (Math.imul(x, 1103515245) + 12345) & 0x7fffffff;
  const key = (x >> 6) % 500_000;
  m.set(key, (m.get(key) ?? 0) + 1);
}
let h = 0;
for (let key = 0; key < 500_000; key++) h = (h * 31 + (m.get(key) ?? 0)) % 1_000_000_007;
console.log(`${m.size} ${h}`);
