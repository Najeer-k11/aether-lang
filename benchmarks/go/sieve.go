package main

import "fmt"

func main() {
	n := 40_000_000
	prime := make([]bool, n)
	for i := range prime {
		prime[i] = true
	}
	prime[0] = false
	prime[1] = false
	for i := 2; i*i < n; i++ {
		if prime[i] {
			for j := i * i; j < n; j += i {
				prime[j] = false
			}
		}
	}
	count := 0
	for _, p := range prime {
		if p {
			count++
		}
	}
	fmt.Println(count)
}
