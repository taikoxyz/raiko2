// Command msgpack converts the aligned EPX1 control to EPX2 for SP1 only.
// Input is trusted output of the Rust benchmark packer.
package main

import (
	"bytes"
	"encoding/binary"
	"encoding/json"
	"fmt"
	"log"
	"os"
	"strconv"

	"github.com/vmihailenco/msgpack/v5"
)

// Preserve integers exactly, including uint64 identifiers above 2^53.
// A float or an out-of-range value requires a new experiment.
func normalize(v any) (any, error) {
	switch x := v.(type) {
	case json.Number:
		if n, err := strconv.ParseUint(x.String(), 10, 64); err == nil {
			return n, nil
		}
		return x.Int64()
	case []any:
		for i, item := range x {
			n, err := normalize(item)
			if err != nil {
				return nil, err
			}
			x[i] = n
		}
	case map[string]any:
		for k, item := range x {
			n, err := normalize(item)
			if err != nil {
				return nil, err
			}
			x[k] = n
		}
	}
	return v, nil
}

func convert(packet []byte) ([]byte, error) {
	if len(packet) < 8 || len(packet) > 512<<20 || string(packet[:4]) != "EPX1" {
		return nil, fmt.Errorf("expected aligned EPX1 packet")
	}
	n := binary.LittleEndian.Uint32(packet[4:8])
	if n%8 != 0 || n > (64<<20)-8 || n > uint32(len(packet)-8) {
		return nil, fmt.Errorf("invalid metadata length")
	}
	raw := packet[8 : 8+n]
	d := json.NewDecoder(bytes.NewReader(raw))
	d.UseNumber()
	var meta map[string]any
	if !json.Valid(raw) || d.Decode(&meta) != nil || meta["schema"] != "raiko2-etna-request-v9" {
		return nil, fmt.Errorf("invalid EPX1 metadata")
	}
	if _, err := normalize(meta); err != nil {
		return nil, err
	}
	var buf bytes.Buffer
	enc := msgpack.NewEncoder(&buf).SetSortMapKeys(true)
	enc.UseCompactInts(true)
	if err := enc.Encode(meta); err != nil {
		return nil, err
	}
	size := (buf.Len() + 7) &^ 7
	tail := packet[8+n:]
	if 8+size > 64<<20 || 8+size+len(tail) > 512<<20 {
		return nil, fmt.Errorf("EPX2 packet too large")
	}
	out := binary.LittleEndian.AppendUint32([]byte("EPX2"), uint32(size))
	out = append(out, buf.Bytes()...)
	out = append(out, make([]byte, size-buf.Len())...)
	return append(out, tail...), nil
}

func main() {
	if len(os.Args) != 3 {
		log.Fatal("usage: msgpack control.epx1 output.epx2")
	}
	data, err := os.ReadFile(os.Args[1])
	if err != nil {
		log.Fatal(err)
	}
	packet, err := convert(data)
	if err != nil {
		log.Fatal(err)
	}
	out, err := os.OpenFile(os.Args[2], os.O_WRONLY|os.O_CREATE|os.O_EXCL, 0600)
	if err != nil {
		log.Fatal(err)
	}
	if _, err := out.Write(packet); err != nil {
		log.Fatal(err)
	}
	if err := out.Close(); err != nil {
		log.Fatal(err)
	}
}
