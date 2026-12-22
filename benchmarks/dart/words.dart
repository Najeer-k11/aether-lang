void main() {
  var x = 42;
  final m = <String, int>{};
  for (var i = 0; i < 2000000; i++) {
    x = (x * 1103515245 + 12345) % 2147483648;
    final word = 'word${x ~/ 64 % 100000}';
    m[word] = (m[word] ?? 0) + 1;
  }
  var length = 0, most = 0;
  m.forEach((word, count) {
    length += word.length;
    if (count > most) most = count;
  });
  print('${m.length} $length $most');
}
