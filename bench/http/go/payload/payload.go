package payload

const Size = 100_000

// At returns byte i. Hirsel, Axum and the service probe compute the same
// printable byte with integer arithmetic that cannot overflow for i < Size.
func At(i uint64) byte {
	return byte(33 + i*2654435761/65536%94)
}

func Bytes() []byte {
	body := make([]byte, Size)
	for i := range body {
		body[i] = At(uint64(i))
	}
	return body
}
