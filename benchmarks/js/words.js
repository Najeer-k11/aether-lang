let x = 42;
const m = new Map();
for (let i = 0; i < 2_000_000; i++) {
  x = (Math.imul(x, 1103515245) + 12345) & 0x7fffffff;
  const word = `word${(x >> 6) % 100_000}`;
  m.set(word, (m.get(word) ?? 0) + 1);
}
let length = 0, most = 0;
for (const [word, count] of m) {
  length += word.length;
  if (count > most) most = count;
}
console.log(`${m.size} ${length} ${most}`);
