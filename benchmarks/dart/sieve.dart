import 'dart:typed_data';

void main() {
  const n = 40000000;
  final prime = Uint8List(n)..fillRange(0, n, 1);
  prime[0] = prime[1] = 0;
  for (var i = 2; i * i < n; i++) {
    if (prime[i] == 1) {
      for (var j = i * i; j < n; j += i) {
        prime[j] = 0;
      }
    }
  }
  var count = 0;
  for (var i = 0; i < n; i++) {
    count += prime[i];
  }
  print(count);
}
