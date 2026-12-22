import 'dart:math';
import 'dart:typed_data';

double a(int i, int j) => 1.0 / ((i + j) * (i + j + 1) ~/ 2 + i + 1);

void times(Float64List v, Float64List out) {
  for (var i = 0; i < v.length; i++) {
    var sum = 0.0;
    for (var j = 0; j < v.length; j++) {
      sum += a(i, j) * v[j];
    }
    out[i] = sum;
  }
}

void timesTransposed(Float64List v, Float64List out) {
  for (var i = 0; i < v.length; i++) {
    var sum = 0.0;
    for (var j = 0; j < v.length; j++) {
      sum += a(j, i) * v[j];
    }
    out[i] = sum;
  }
}

void main() {
  const n = 2000;
  final u = Float64List(n)..fillRange(0, n, 1.0);
  final v = Float64List(n), t = Float64List(n);
  for (var k = 0; k < 10; k++) {
    times(u, t);
    timesTransposed(t, v);
    times(v, t);
    timesTransposed(t, u);
  }
  var uv = 0.0, vv = 0.0;
  for (var i = 0; i < n; i++) {
    uv += u[i] * v[i];
    vv += v[i] * v[i];
  }
  print(sqrt(uv / vv).toStringAsFixed(9));
}
