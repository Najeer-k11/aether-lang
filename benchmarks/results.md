Time in milliseconds, median:

|  | C | AETHER | Rust | Rust checked | Zig safe | Zig fast | Dart | Node |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| hello | 0.5 | 0.8 | 0.6 | 0.6 | 0.5 | 0.5 | 2.0 | 20.3 |
| fib | 205 | 317 | 238 | 335 | 355 | 210 | 463 | 637 |
| nbody | 98 | 124 | 112 | 112 | 101 | 102 | 151 | 226 |
| spectral | 133 | 171 | 133 | 148 | 151 | 133 | 168 | 242 |
| matmul | 63 | 64 | 62 | 62 | 131 | 98 | 246 | 355 |
| sieve | 163 | 151 | 166 | 166 | 159 | 156 | 180 | 213 |
| sort | 201 | 102 | 39 | 40 | 183 | 156 | 154 | 153 |
| map | 68 | 81 | 74 | 76 | 69 | 64 | 136 | 205 |
| words | 116 | 155 | 127 | 128 | 98 | 91 | 196 | 273 |
| trees | 145 | 157 | 186 | 185 | 162 | 116 | 78 | 122 |
| **compared to C** | **1.00x** | **1.08x** | **0.90x** | **0.95x** | **1.15x** | **0.97x** | **1.44x** | **1.96x** |

Peak memory in MB:

|  | C | AETHER | Rust | Rust checked | Zig safe | Zig fast | Dart | Node |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| hello | 2 | 4 | 2 | 2 | 1 | 1 | 8 | 49 |
| fib | 2 | 4 | 2 | 2 | 1 | 1 | 8 | 56 |
| nbody | 2 | 4 | 2 | 2 | 1 | 1 | 8 | 59 |
| spectral | 2 | 4 | 2 | 2 | 1 | 1 | 8 | 59 |
| matmul | 13 | 16 | 13 | 13 | 12 | 12 | 22 | 70 |
| sieve | 40 | 42 | 40 | 40 | 39 | 39 | 46 | 95 |
| sort | 17 | 20 | 18 | 18 | 10 | 10 | 16 | 67 |
| map | 14 | 20 | 16 | 16 | 14 | 14 | 32 | 85 |
| words | 13 | 14 | 10 | 10 | 6 | 5 | 50 | 87 |
| trees | 6 | 10 | 6 | 6 | 3 | 3 | 48 | 94 |

Size of the hello program in KB, without symbols:

|  | C | AETHER | Rust | Rust checked | Zig safe | Zig fast | Dart | Node |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| hello | 14 | 14 | 329 | 329 | 588 | 491 | 6410 | - |

Widest 95% confidence interval: 12.1% of the median.
