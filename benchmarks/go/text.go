// Reads a log: takes each line apart, counts words without regard to case,
// and replaces a part of the text.
package main

import (
	"cmp"
	"fmt"
	"slices"
	"strings"
)

var syllables = [12]string{"ba", "Ko", "ri", "te", "mu", "La", "so", "ne", "vi", "Da", "pe", "gu"}
var levels = [4]string{"INFO", "WARN", "ERROR", "DEBUG"}

type Count struct {
	word  string
	times int32
}

func main() {
	var x int64 = 42
	var b strings.Builder
	for i := 0; i < 120_000; i++ {
		x = (x*1103515245 + 12345) % 2147483648
		fmt.Fprintf(&b, "2026-12-%02d %s worker-%d: ", x/64%28+1, levels[x/4096%4], x/64%16)
		for w := 0; w < 8; w++ {
			x = (x*1103515245 + 12345) % 2147483648
			if w > 0 {
				b.WriteByte(' ')
			}
			for s := int64(0); s < x/65536%3+1; s++ {
				b.WriteString(syllables[(x/64>>(s*5))%12])
			}
			if x/1024%9 == 0 {
				b.WriteByte(',')
			}
		}
		b.WriteString(".\n")
	}
	log := b.String()

	counts := make(map[string]int32)
	lines, errors := 0, 0
	for line := range strings.Lines(log) {
		lines++
		head, message, found := strings.Cut(strings.TrimSuffix(line, "\n"), ": ")
		if !found {
			continue
		}
		if strings.Contains(head, "ERROR") {
			errors++
		}
		for part := range strings.SplitSeq(message, " ") {
			word, cut := strings.CutSuffix(part, ".")
			if !cut {
				word = strings.TrimSuffix(part, ",")
			}
			if word != "" {
				counts[strings.ToLower(word)]++
			}
		}
	}
	all := make([]Count, 0, len(counts))
	for word, times := range counts {
		all = append(all, Count{word, times})
	}
	slices.SortFunc(all, func(a, b Count) int {
		if a.times != b.times {
			return cmp.Compare(b.times, a.times)
		}
		return strings.Compare(a.word, b.word)
	})
	for _, c := range all[:5] {
		fmt.Println(c.word, c.times)
	}

	// `ERROR` becomes `FAILURE`.
	var changed strings.Builder
	rest := log
	for {
		i := strings.Index(rest, "ERROR")
		if i < 0 {
			break
		}
		changed.WriteString(rest[:i])
		changed.WriteString("FAILURE")
		rest = rest[i+5:]
	}
	changed.WriteString(rest)
	fmt.Println(lines, errors, len(all), len(log), changed.Len())
}
