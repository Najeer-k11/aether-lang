// A small HTTP server that counts, and a client that sends it many requests
// at once and then waits for all of the answers.
package main

import (
	"bytes"
	"fmt"
	"io"
	"net"
	"strings"
)

const batches = 4000
const together = 64

var emptyLine = []byte("\r\n\r\n")

// The first request in some bytes, if all of it is there: its path and size
func parseRequest(b []byte) (string, int) {
	end := bytes.Index(b, emptyLine)
	if end < 0 {
		return "", 0
	}
	head := string(b[:end])
	first, rest, _ := strings.Cut(head, "\r\n")
	method, others, _ := strings.Cut(first, " ")
	if method != "GET" {
		return "", end + 4
	}
	path, _, _ := strings.Cut(others, " ")
	for line := range strings.SplitSeq(rest, "\r\n") {
		name, value, found := strings.Cut(line, ":")
		if found && strings.EqualFold(name, "content-length") && strings.TrimSpace(value) != "0" {
			return "", end + 4
		}
	}
	return path, end + 4
}

func serve(listener net.Listener) error {
	stream, err := listener.Accept()
	if err != nil {
		return err
	}
	defer stream.Close()
	counts := make(map[string]int32)
	var buffer []byte
	chunk := make([]byte, 16384)
	for {
		n, err := stream.Read(chunk)
		if err == io.EOF {
			return nil
		} else if err != nil {
			return err
		}
		buffer = append(buffer, chunk[:n]...)
		var answers bytes.Buffer
		used := 0
		for {
			path, size := parseRequest(buffer[used:])
			if size == 0 {
				break
			}
			used += size
			if name, found := strings.CutPrefix(path, "/count/"); found {
				counts[name]++
				body := fmt.Sprintf("%d\n", counts[name])
				fmt.Fprintf(&answers, "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: %d\r\n\r\n%s", len(body), body)
			} else {
				answers.WriteString("HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")
			}
		}
		buffer = append(buffer[:0], buffer[used:]...)
		if _, err := stream.Write(answers.Bytes()); err != nil {
			return err
		}
	}
}

func ask(addr string) (int64, int, error) {
	stream, err := net.Dial("tcp", addr)
	if err != nil {
		return 0, 0, err
	}
	defer stream.Close()
	var x int64 = 42
	var sum int64
	size := 0
	chunk := make([]byte, 16384)
	for i := 0; i < batches; i++ {
		var requests bytes.Buffer
		for k := 0; k < together; k++ {
			x = (x*1103515245 + 12345) % 2147483648
			fmt.Fprintf(&requests, "GET /count/item%d HTTP/1.1\r\nHost: localhost\r\nAccept: text/plain\r\n\r\n", x/64%1000)
		}
		if _, err := stream.Write(requests.Bytes()); err != nil {
			return 0, 0, err
		}
		missing := together
		var buffer []byte
		for missing > 0 {
			n, err := stream.Read(chunk)
			if err != nil {
				return 0, 0, err
			}
			size += n
			buffer = append(buffer, chunk[:n]...)
			// Each answer ends with a number and a line end behind the empty line.
			used := 0
			for {
				i := bytes.Index(buffer[used:], emptyLine)
				if i < 0 {
					break
				}
				body := used + i + 4
				length := bytes.IndexByte(buffer[body:], '\n')
				if length < 0 {
					break
				}
				for _, b := range buffer[body : body+length] {
					sum += int64(b - '0')
				}
				used = body + length + 1
				missing--
			}
			buffer = append(buffer[:0], buffer[used:]...)
		}
	}
	return sum, size, nil
}

func main() {
	listener, err := net.Listen("tcp", "127.0.0.1:47715")
	if err != nil {
		panic(err)
	}
	done := make(chan error)
	go func() { done <- serve(listener) }()
	sum, size, err := ask("127.0.0.1:47715")
	if err != nil {
		panic(err)
	}
	fmt.Println(sum, size)
	if err := <-done; err != nil {
		panic(err)
	}
}
