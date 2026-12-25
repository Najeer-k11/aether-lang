// Quicksort, written the same way in each language: the middle one of three
// as pivot, and insertion sort for short pieces.
package main

import "fmt"

func sort(v []int32) {
	low, high := 0, len(v)
	for high-low > 16 {
		middle := low + (high-low)/2
		a, b, c := v[low], v[middle], v[high-1]
		pivot := max(min(a, b), min(max(a, b), c))
		i, j := low, high-1
		for {
			for v[i] < pivot {
				i++
			}
			for v[j] > pivot {
				j--
			}
			if i >= j {
				break
			}
			v[i], v[j] = v[j], v[i]
			i++
			j--
		}
		// The shorter piece is sorted by a call, the longer one by this loop.
		if i-low < high-i {
			sort(v[low:i])
			low = i
		} else {
			sort(v[i:high])
			high = i
		}
	}
	for k := low + 1; k < high; k++ {
		x := v[k]
		j := k
		for j > low && v[j-1] > x {
			v[j] = v[j-1]
			j--
		}
		v[j] = x
	}
}

func main() {
	var x int64 = 42
	var v []int32
	for i := 0; i < 2_000_000; i++ {
		x = (x*1103515245 + 12345) % 2147483648
		v = append(v, int32(x))
	}
	sort(v)
	var h int64
	for _, n := range v {
		h = (h*31 + int64(n)) % 1_000_000_007
	}
	fmt.Println(h)
}
