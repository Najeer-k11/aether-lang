import 'dart:typed_data';

void main() {
  const n = 700;
  final a = Float64List(n * n), b = Float64List(n * n), c = Float64List(n * n);
  for (var i = 0; i < n; i++) {
    for (var j = 0; j < n; j++) {
      a[i * n + j] = (i * j % 7 + 1).toDouble();
      b[i * n + j] = ((i + j) % 5 + 1).toDouble();
    }
  }
  for (var i = 0; i < n; i++) {
    for (var k = 0; k < n; k++) {
      final x = a[i * n + k];
      for (var j = 0; j < n; j++) {
        c[i * n + j] += x * b[k * n + j];
      }
    }
  }
  var sum = 0.0;
  for (final x in c) {
    sum += x;
  }
  print(sum.toStringAsFixed(0));
}
