const n = 700;
const a = new Float64Array(n * n), b = new Float64Array(n * n), c = new Float64Array(n * n);
for (let i = 0; i < n; i++) {
  for (let j = 0; j < n; j++) {
    a[i * n + j] = ((i * j) % 7) + 1;
    b[i * n + j] = ((i + j) % 5) + 1;
  }
}
for (let i = 0; i < n; i++) {
  for (let k = 0; k < n; k++) {
    const x = a[i * n + k];
    for (let j = 0; j < n; j++) c[i * n + j] += x * b[k * n + j];
  }
}
let sum = 0;
for (const x of c) sum += x;
console.log(sum.toFixed(0));
