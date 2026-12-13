package main

import (
	"bufio"
	"bytes"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"io"
	"log"
	"net"
	"net/http"
	"os"
	"runtime"
	"strconv"
	"syscall"
	"time"

	hdr "github.com/HdrHistogram/hdrhistogram-go"

	"hirsel-http-bench/payload"
)

const requestTimeout = 5 * time.Second

type target struct {
	address string
	path    string
	wire    string
	expect  expectation
}

// An expectation bounds the Content-Length and checks the content type and every body byte.
type expectation struct {
	kind   string
	limit  int
	accept func([]byte) bool
}

var small = map[string]expectation{
	"plaintext": {"text/plain", 128, func(body []byte) bool { return string(body) == "Hello, world" }},
	"json": {"application/json", 128, func(body []byte) bool {
		return string(body) == `{"message":"Hello, world"}`
	}},
	"store": {"text/plain", 128, func(body []byte) bool {
		value, err := strconv.ParseUint(string(body), 10, 64)
		return err == nil && value > 0
	}},
}

// expect builds the route's expectation. Only the opt-in bulk route, a
// precomputed reply larger than every server's writer buffer, builds its body.
func expect(route string) (expectation, bool) {
	if route == "bulk" {
		bulk := payload.Bytes()
		return expectation{"application/octet-stream", payload.Size,
			func(body []byte) bool { return bytes.Equal(body, bulk) }}, true
	}
	e, known := small[route]
	return e, known
}

type sample struct {
	latency        time.Duration
	sentLate       time.Duration
	completed      bool
	beforeStop     bool
	requestFailure string
}

// verify reads the body into buffer, which holds expect.limit bytes.
func (t target) verify(response *http.Response, buffer []byte) error {
	defer response.Body.Close()
	if response.StatusCode != http.StatusOK || response.Close ||
		response.ContentLength < 1 || response.ContentLength > int64(t.expect.limit) {
		return fmt.Errorf("unexpected response status or framing: %s, length %d",
			response.Status, response.ContentLength)
	}
	body := buffer[:response.ContentLength]
	if _, err := io.ReadFull(response.Body, body); err != nil {
		return err
	}
	kind := response.Header.Get("Content-Type")
	if kind == t.expect.kind && t.expect.accept(body) {
		return nil
	}
	return fmt.Errorf("unexpected %s response: %q, %d bytes %.128q", t.path, kind, len(body), body)
}

func (t target) exchange(conn net.Conn, reader *bufio.Reader, buffer []byte, at, stop time.Time) (sample, error) {
	deadline := at.Add(requestTimeout)
	if err := conn.SetDeadline(deadline); err != nil {
		return sample{}, err
	}
	late := time.Since(at)
	if _, err := io.WriteString(conn, t.wire); err != nil {
		return sample{}, err
	}
	response, err := http.ReadResponse(reader, nil)
	if err != nil {
		return sample{}, err
	}
	if err := t.verify(response, buffer); err != nil {
		return sample{}, err
	}
	now := time.Now()
	return sample{latency: now.Sub(at), sentLate: late, completed: true, beforeStop: now.Before(stop)}, nil
}

func worker(t target, initial net.Conn, jobs <-chan time.Time, out chan<- sample, stop time.Time) {
	conn := initial
	reader := bufio.NewReader(conn)
	buffer := make([]byte, t.expect.limit)
	defer func() {
		if conn != nil {
			conn.Close()
		}
	}()
	for scheduled := range jobs {
		left := scheduled.Add(requestTimeout).Sub(time.Now())
		if left <= 0 {
			out <- sample{requestFailure: "arrival expired in client queue"}
			continue
		}
		if conn == nil {
			var err error
			conn, err = net.DialTimeout("tcp4", t.address, left)
			if err != nil {
				out <- sample{requestFailure: err.Error()}
				continue
			}
			reader.Reset(conn)
		}
		observation, err := t.exchange(conn, reader, buffer, scheduled, stop)
		if err != nil {
			conn.Close()
			conn = nil
			observation.requestFailure = err.Error()
		}
		out <- observation
	}
	out <- sample{requestFailure: ""}
}

type result struct {
	Offered      int
	Completed    int
	OnTime       int
	Dropped      int
	Failed       int
	FirstFailure string
	P50NS        int64
	P99NS        int64
	P999NS       int64
	MaxNS        int64
	SendP99NS    int64
	// ClientCPU is the generator's user and system CPU time over the arrival window's wall time.
	ClientCPU float64
}

func collect(samples <-chan sample, workers int, done chan<- result) {
	histogram := hdr.New(1, int64(requestTimeout), 3)
	sendDelay := hdr.New(1, int64(requestTimeout), 3)
	var r result
	for workers > 0 {
		s := <-samples
		switch {
		case s.completed:
			r.Completed++
			if s.beforeStop {
				r.OnTime++
			}
			r.MaxNS = max(r.MaxNS, int64(s.latency))
			if histogram.RecordValue(int64(s.latency)) != nil ||
				sendDelay.RecordValue(max(1, int64(s.sentLate))) != nil {
				r.Failed++
				r.FirstFailure = "sample exceeded request timeout"
			}
		case s.requestFailure == "":
			workers--
		default:
			r.Failed++
			if r.FirstFailure == "" {
				r.FirstFailure = s.requestFailure
			}
		}
	}
	r.P50NS = histogram.ValueAtQuantile(50)
	r.P99NS = histogram.ValueAtQuantile(99)
	r.P999NS = histogram.ValueAtQuantile(99.9)
	r.SendP99NS = sendDelay.ValueAtQuantile(99)
	done <- r
}

func cpuTime() time.Duration {
	var usage syscall.Rusage
	if err := syscall.Getrusage(syscall.RUSAGE_SELF, &usage); err != nil {
		log.Fatal(err)
	}
	return time.Duration(usage.Utime.Nano() + usage.Stime.Nano())
}

func run(t target, rate, seconds, workers int) (result, error) {
	connections := make([]net.Conn, 0, workers)
	for range workers {
		conn, err := net.DialTimeout("tcp4", t.address, requestTimeout)
		if err != nil {
			for _, previous := range connections {
				previous.Close()
			}
			return result{}, err
		}
		connections = append(connections, conn)
	}
	jobs := make(chan time.Time, 4096)
	samples := make(chan sample, workers)
	done := make(chan result, 1)
	start := time.Now().Add(250 * time.Millisecond)
	stop := start.Add(time.Duration(seconds) * time.Second)
	go collect(samples, workers, done)
	for _, conn := range connections {
		go worker(t, conn, jobs, samples, stop)
	}
	// The CPU share covers only the arrival window, not connection setup.
	time.Sleep(time.Until(start))
	cpu := cpuTime()
	offered := rate * seconds
	dropped := 0
	for index := 0; index < offered; index++ {
		scheduled := start.Add(time.Duration(int64(index) * int64(time.Second) / int64(rate)))
		if delay := time.Until(scheduled); delay > 0 {
			time.Sleep(delay)
		}
		select {
		case jobs <- scheduled:
		default:
			dropped++
		}
	}
	close(jobs)
	r := <-done
	r.Offered, r.Dropped = offered, dropped
	r.ClientCPU = float64(cpuTime()-cpu) / float64(time.Since(start))
	if r.Completed == 0 {
		return r, errors.New("no complete responses")
	}
	return r, nil
}

func main() {
	runtime.GOMAXPROCS(1)
	address := flag.String("address", "", "loopback listener address")
	route := flag.String("route", "", "plaintext, json, store or bulk")
	rate := flag.Int("rate", 0, "fixed arrivals per second")
	seconds := flag.Int("seconds", 0, "duration of the arrival schedule")
	workers := flag.Int("connections", 64, "number of persistent TCP connections")
	flag.Parse()
	if *address == "" || *rate < 1 || *rate > 1_000_000 || *seconds < 1 ||
		*seconds > 7200 || *workers < 1 || *workers > 256 {
		log.Fatal("invalid load configuration")
	}
	expectation, known := expect(*route)
	if !known {
		log.Fatal("unknown route")
	}
	path := "/" + *route
	r, err := run(target{*address, path,
		"GET " + path + " HTTP/1.1\r\nHost: localhost\r\nConnection: keep-alive\r\n\r\n", expectation},
		*rate, *seconds, *workers)
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
	}
	if err := json.NewEncoder(os.Stdout).Encode(r); err != nil {
		log.Fatal(err)
	}
}
