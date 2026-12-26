package main

import "fmt"

type Tree struct{ left, right *Tree }

func build(depth int32) *Tree {
	if depth == 0 {
		return &Tree{}
	}
	return &Tree{build(depth - 1), build(depth - 1)}
}

func count(t *Tree) int32 {
	n := int32(1)
	if t.left != nil {
		n += count(t.left)
	}
	if t.right != nil {
		n += count(t.right)
	}
	return n
}

func main() {
	var total int32
	for i := 0; i < 60; i++ {
		total += count(build(16))
	}
	fmt.Println(total)
}
