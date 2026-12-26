// Writes a JSON text, parses it into a tree, and writes the tree again.
package main

import (
	"fmt"
	"strconv"
	"strings"
)

// Value is nil, bool, float64, string, []Value or []Member.
type Value any

type Member struct {
	name  string
	value Value
}

type Bad int // where the text isn't JSON

func (b Bad) Error() string { return fmt.Sprintf("not JSON at %d", int(b)) }

type Parser struct {
	text string
	at   int
}

func (p *Parser) peek() byte {
	if p.at < len(p.text) {
		return p.text[p.at]
	}
	return 0
}

func (p *Parser) spaces() {
	for p.peek() == ' ' || p.peek() == '\n' || p.peek() == '\t' || p.peek() == '\r' {
		p.at++
	}
}

func (p *Parser) expect(b byte) error {
	p.spaces()
	if p.peek() != b {
		return Bad(p.at)
	}
	p.at++
	return nil
}

func (p *Parser) word(w string) error {
	if !strings.HasPrefix(p.text[p.at:], w) {
		return Bad(p.at)
	}
	p.at += len(w)
	return nil
}

func (p *Parser) value() (Value, error) {
	p.spaces()
	switch p.peek() {
	case '{':
		p.at++
		var members []Member
		p.spaces()
		if p.peek() == '}' {
			p.at++
			return members, nil
		}
		for {
			p.spaces()
			name, err := p.str()
			if err != nil {
				return nil, err
			}
			if err := p.expect(':'); err != nil {
				return nil, err
			}
			v, err := p.value()
			if err != nil {
				return nil, err
			}
			members = append(members, Member{name, v})
			p.spaces()
			if p.peek() != ',' {
				break
			}
			p.at++
		}
		return members, p.expect('}')
	case '[':
		p.at++
		var items []Value
		p.spaces()
		if p.peek() == ']' {
			p.at++
			return items, nil
		}
		for {
			v, err := p.value()
			if err != nil {
				return nil, err
			}
			items = append(items, v)
			p.spaces()
			if p.peek() != ',' {
				break
			}
			p.at++
		}
		return items, p.expect(']')
	case '"':
		return p.str()
	case 't':
		return true, p.word("true")
	case 'f':
		return false, p.word("false")
	case 'n':
		return nil, p.word("null")
	}
	start := p.at
	for b := p.peek(); b >= '0' && b <= '9' || b == '-' || b == '+' || b == '.' || b == 'e' || b == 'E'; b = p.peek() {
		p.at++
	}
	n, err := strconv.ParseFloat(p.text[start:p.at], 64)
	if err != nil {
		return nil, Bad(start)
	}
	return n, nil
}

func (p *Parser) str() (string, error) {
	if p.peek() != '"' {
		return "", Bad(p.at)
	}
	p.at++
	var to strings.Builder
	start := p.at
	for {
		b := p.peek()
		if p.at >= len(p.text) {
			return "", Bad(p.at)
		}
		if b == '"' {
			break
		}
		if b == '\\' {
			to.WriteString(p.text[start:p.at])
			p.at++
			switch p.peek() {
			case 'n':
				to.WriteByte('\n')
			case 't':
				to.WriteByte('\t')
			case '"':
				to.WriteByte('"')
			case '\\':
				to.WriteByte('\\')
			default:
				return "", Bad(p.at)
			}
			p.at++
			start = p.at
		} else {
			p.at++
		}
	}
	to.WriteString(p.text[start:p.at])
	p.at++
	return to.String(), nil
}

func writeText(to []byte, text string) []byte {
	to = append(to, '"')
	for _, c := range text {
		switch c {
		case '\n':
			to = append(to, `\n`...)
		case '\t':
			to = append(to, `\t`...)
		case '"':
			to = append(to, `\"`...)
		case '\\':
			to = append(to, `\\`...)
		default:
			to = append(to, string(c)...)
		}
	}
	return append(to, '"')
}

func write(to []byte, v Value) []byte {
	switch v := v.(type) {
	case nil:
		return append(to, "null"...)
	case bool:
		return strconv.AppendBool(to, v)
	case float64:
		return strconv.AppendFloat(to, v, 'f', 3, 64)
	case string:
		return writeText(to, v)
	case []Value:
		to = append(to, '[')
		for i, x := range v {
			if i > 0 {
				to = append(to, ',')
			}
			to = write(to, x)
		}
		return append(to, ']')
	case []Member:
		to = append(to, '{')
		for i, m := range v {
			if i > 0 {
				to = append(to, ',')
			}
			to = writeText(to, m.name)
			to = append(to, ':')
			to = write(to, m.value)
		}
		return append(to, '}')
	}
	panic("no other values")
}

func sum(v Value) float64 {
	total := 0.0
	switch v := v.(type) {
	case float64:
		return v
	case []Value:
		for _, x := range v {
			total += sum(x)
		}
	case []Member:
		for _, m := range v {
			total += sum(m.value)
		}
	}
	return total
}

func main() {
	var text strings.Builder
	var x int64 = 42
	text.WriteByte('[')
	for i := 0; i < 20_000; i++ {
		x = (x*1103515245 + 12345) % 2147483648
		if i > 0 {
			text.WriteString(",\n")
		}
		fmt.Fprintf(&text, "{\"id\": %d, \"name\": \"user %d\", \"score\": %d.%d, \"tags\": [\"a\\tb\", \"say \\\"hi\\\"\", \"äöü\"], ", i, x%1000, x%100000, x/7%10)
		fmt.Fprintf(&text, "\"active\": %t, \"parent\": null, \"place\": {\"x\": %d, \"y\": -%d.5}}", x%2 == 0, x%360, x%90)
	}
	text.WriteByte(']')
	total, length := 0.0, 0
	for i := 0; i < 12; i++ {
		p := Parser{text: text.String()}
		v, err := p.value()
		if err != nil {
			fmt.Println(err)
			return
		}
		total += sum(v)
		length += len(write(nil, v))
	}
	fmt.Printf("%d %.1f %d\n", text.Len(), total, length)
}
