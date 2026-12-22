void main() {
  var x = 42;
  final m = <int, int>{};
  for (var i = 0; i < 5000000; i++) {
    x = (x * 1103515245 + 12345) % 2147483648;
    final key = x ~/ 64 % 500000;
    m[key] = (m[key] ?? 0) + 1;
  }
  var h = 0;
  for (var key = 0; key < 500000; key++) {
    h = (h * 31 + (m[key] ?? 0)) % 1000000007;
  }
  print('${m.length} $h');
}
