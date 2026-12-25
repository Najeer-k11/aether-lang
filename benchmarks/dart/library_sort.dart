import 'dart:typed_data';

void main() {
  var x = 42;
  final v = Int32List(2000000);
  for (var i = 0; i < v.length; i++) {
    x = (x * 1103515245 + 12345) % 2147483648;
    v[i] = x;
  }
  v.sort();
  var h = 0;
  for (final n in v) {
    h = (h * 31 + n) % 1000000007;
  }
  print(h);
}
