Time in milliseconds, median:

|  | C | AETHER | Rust | Rust checked | Zig safe | Zig fast | Dart | Node |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| hello | 0.6 | 0.8 | 0.7 | 0.6 | 0.5 | 0.5 | 2.0 | 20.2 |
| fib | 202 | 125 | 238 | 334 | 354 | 210 | 462 | 621 |
| nbody | 98 | 124 | 111 | 111 | 101 | 101 | 150 | 225 |
| spectral | 132 | 170 | 133 | 147 | 150 | 132 | 167 | 239 |
| matmul | 57 | 56 | 56 | 56 | 128 | 97 | 244 | 352 |
| sieve | 179 | 183 | 180 | 180 | 180 | 175 | 196 | 224 |
| sort | 200 | 21 | 39 | 39 | 182 | 155 | 154 | 152 |
| map | 68 | 67 | 73 | 74 | 68 | 64 | 135 | 203 |
| words | 112 | 117 | 126 | 127 | 95 | 89 | 192 | 270 |
| trees | 144 | 46 | 186 | 184 | 161 | 115 | 74 | 122 |
| **compared to C** | **1.00x** | **0.69x** | **0.90x** | **0.95x** | **1.17x** | **0.98x** | **1.45x** | **1.97x** |

Peak memory in MB:

|  | C | AETHER | Rust | Rust checked | Zig safe | Zig fast | Dart | Node |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| hello | 2 | 4 | 2 | 2 | 1 | 1 | 8 | 49 |
| fib | 2 | 6 | 2 | 2 | 1 | 1 | 7 | 56 |
| nbody | 2 | 6 | 2 | 2 | 1 | 1 | 8 | 59 |
| spectral | 2 | 6 | 2 | 2 | 1 | 1 | 8 | 59 |
| matmul | 13 | 18 | 13 | 13 | 12 | 12 | 22 | 71 |
| sieve | 40 | 44 | 40 | 40 | 39 | 39 | 46 | 95 |
| sort | 17 | 22 | 18 | 18 | 10 | 10 | 16 | 67 |
| map | 14 | 22 | 16 | 16 | 14 | 14 | 32 | 85 |
| words | 13 | 15 | 10 | 10 | 6 | 5 | 50 | 88 |
| trees | 6 | 6 | 6 | 6 | 3 | 3 | 48 | 94 |

Size of the hello program in KB, without symbols:

|  | C | AETHER | Rust | Rust checked | Zig safe | Zig fast | Dart | Node |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| hello | 14 | 14 | 329 | 329 | 588 | 491 | 6410 | - |

Widest 95% confidence interval: 8.2% of the median.
