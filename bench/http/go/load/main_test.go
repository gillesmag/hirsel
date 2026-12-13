package main

import (
	"bufio"
	"bytes"
	"fmt"
	"net/http"
	"testing"

	"hirsel-http-bench/payload"
)

// check parses one wire reply and validates it as the route's response.
func check(route string, length int, kind string, body []byte) error {
	var wire bytes.Buffer
	fmt.Fprintf(&wire, "HTTP/1.1 200 OK\r\nContent-Type: %s\r\nContent-Length: %d\r\n\r\n", kind, length)
	wire.Write(body)
	response, err := http.ReadResponse(bufio.NewReader(&wire), nil)
	if err != nil {
		return err
	}
	e, _ := expect(route)
	t := target{path: "/" + route, expect: e}
	return t.verify(response, make([]byte, t.expect.limit))
}

func TestBulkValidation(t *testing.T) {
	const kind = "application/octet-stream"
	// The oracle is the formula itself, independent of payload.Bytes and its copy in the loader.
	exact := make([]byte, payload.Size)
	for i := range exact {
		exact[i] = byte(33 + uint64(i)*2654435761/65536%94)
	}
	if err := check("bulk", payload.Size, kind, exact); err != nil {
		t.Fatalf("exact reply rejected: %v", err)
	}
	corrupt := bytes.Clone(exact)
	corrupt[payload.Size-1] ^= 1
	short := exact[:payload.Size-1]
	long := append(bytes.Clone(exact), '!')
	for name, c := range map[string]struct {
		length int
		kind   string
		body   []byte
	}{
		"final byte corrupted":     {payload.Size, kind, corrupt},
		"truncated before the end": {payload.Size, kind, short},
		"shorter Content-Length":   {payload.Size - 1, kind, short},
		"longer Content-Length":    {payload.Size + 1, kind, long},
		"wrong content type":       {payload.Size, "text/plain", exact},
	} {
		if check("bulk", c.length, c.kind, c.body) == nil {
			t.Errorf("%s: reply accepted", name)
		}
	}
}

func TestSmallRoutesKeepTheirLimit(t *testing.T) {
	if err := check("plaintext", 12, "text/plain", []byte("Hello, world")); err != nil {
		t.Fatalf("plaintext reply rejected: %v", err)
	}
	padded := append([]byte("Hello, world"), bytes.Repeat([]byte(" "), 117)...)
	if check("plaintext", len(padded), "text/plain", padded) == nil {
		t.Fatal("129-byte plaintext reply accepted")
	}
}
