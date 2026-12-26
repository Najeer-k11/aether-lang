package main

import "fmt"

func main() {
	var x int64 = 42
	m := make(map[string]int32)
	for i := 0; i < 2_000_000; i++ {
		x = (x*1103515245 + 12345) % 2147483648
		m[fmt.Sprintf("word%d", x/64%100_000)]++
	}
	length := 0
	var most int32
	for w, n := range m {
		length += len(w)
		if n > most {
			most = n
		}
	}
	fmt.Println(len(m), length, most)
}
