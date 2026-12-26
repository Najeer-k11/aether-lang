package main

import (
	"fmt"
	"slices"
)

func main() {
	var x int64 = 42
	var v []int32
	for i := 0; i < 2_000_000; i++ {
		x = (x*1103515245 + 12345) % 2147483648
		v = append(v, int32(x))
	}
	slices.Sort(v)
	var h int64
	for _, n := range v {
		h = (h*31 + int64(n)) % 1_000_000_007
	}
	fmt.Println(h)
}
