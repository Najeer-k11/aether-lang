package main

import "fmt"

func main() {
	var x int64 = 42
	m := make(map[int32]int32)
	for i := 0; i < 5_000_000; i++ {
		x = (x*1103515245 + 12345) % 2147483648
		m[int32(x/64%500_000)]++
	}
	var h int64
	for key := int32(0); key < 500_000; key++ {
		h = (h*31 + int64(m[key])) % 1_000_000_007
	}
	fmt.Println(len(m), h)
}
