// Command go checks a Rust ETX1 export against its trusted ETN9 fixture and
// emits a Go encoding of the same request. The existing code/node tail is opaque.
package main

import (
	"bytes"
	"encoding/binary"
	"encoding/json"
	"fmt"
	"io"
	"log"
	"os"
	"reflect"
	"unicode/utf8"
)

const (
	maxPacket = 512 << 20
	maxMeta   = 64 << 20 // Includes the magic and length.
)

func packet(data []byte, magic string) (map[string]any, []byte, error) {
	if len(data) < 8 || len(data) > maxPacket || string(data[:4]) != magic {
		return nil, nil, fmt.Errorf("invalid %s packet", magic)
	}
	n := binary.LittleEndian.Uint32(data[4:])
	if n > maxMeta-8 || n > uint32(len(data)-8) {
		return nil, nil, fmt.Errorf("invalid %s metadata length", magic)
	}
	raw := data[8 : 8+n]
	d := json.NewDecoder(bytes.NewReader(raw))
	d.UseNumber() // Preserve uint64s, including values above 2^53.
	var meta map[string]any
	if !utf8.Valid(raw) || !json.Valid(raw) || d.Decode(&meta) != nil || meta["schema"] != "raiko2-etna-request-v9" {
		return nil, nil, fmt.Errorf("invalid %s metadata", magic)
	}
	return meta, data[8+n:], nil
}

func extract(owner map[string]any, key string, counts any) ([][]byte, error) {
	items, ok := owner[key].([]any)
	index, valid := counts.([]any)
	if !ok || !valid || len(items) != len(index) {
		return nil, fmt.Errorf("invalid %s frame count", key)
	}
	frames := make([][]byte, len(items))
	for i, item := range items {
		octets, ok := item.([]any)
		if !ok {
			return nil, fmt.Errorf("expected octet array at %s[%d]", key, i)
		}
		frames[i] = make([]byte, len(octets))
		for j, octet := range octets {
			number, _ := octet.(json.Number)
			v, err := number.Int64()
			if err != nil || v < 0 || v > 255 {
				return nil, fmt.Errorf("invalid octet at %s[%d][%d]", key, i, j)
			}
			frames[i][j] = byte(v)
		}
	}
	owner[key] = []any{}
	return frames, nil
}

// decodeETX1 reads the new groups independently of the reference packet.
// It leaves the existing execution code and trie node tail untouched.
func decodeETX1(data []byte) (map[string]any, [][]byte, []byte, error) {
	meta, rest, err := packet(data, "ETX1")
	if err != nil {
		return nil, nil, nil, err
	}
	payload, _ := meta["payload"].(map[string]any)
	input, _ := payload["input"].(map[string]any)
	span, _ := input["range"].(map[string]any)
	consensus, _ := input["consensus"].(map[string]any)
	source, _ := payload["data_source"].(map[string]any)
	blocks, okB := span["blocks"].([]any)
	blobs, okC := source["blob_commitments"].([]any)
	originals, okO := consensus["original_blocks"].([]any)
	inline, okI := source["tx_data_from_blob"].([]any)
	if !okB || !okC || !okO || !okI || len(originals) != 0 || len(inline) != 0 {
		return nil, nil, nil, fmt.Errorf("invalid frame metadata")
	}
	var frames [][]byte
	for i := 0; i < len(blocks)+len(blobs); i++ {
		if len(rest) < 4 || binary.LittleEndian.Uint32(rest) > uint32(len(rest)-4) {
			return nil, nil, nil, fmt.Errorf("invalid frame %d", i)
		}
		end := 4 + int(binary.LittleEndian.Uint32(rest))
		padded := (end + 7) &^ 7
		if padded > len(rest) || !bytes.Equal(rest[end:padded], make([]byte, padded-end)) {
			return nil, nil, nil, fmt.Errorf("invalid padding in frame %d", i)
		}
		frames = append(frames, rest[4:end])
		rest = rest[padded:]
	}
	return meta, frames, rest, nil
}

func reencode(ref, candidate []byte) ([]byte, error) {
	meta, tail, err := packet(ref, "ETN9")
	if err != nil {
		return nil, err
	}
	got, frames, rest, err := decodeETX1(candidate)
	if err != nil {
		return nil, err
	}
	payload, _ := meta["payload"].(map[string]any)
	input, _ := payload["input"].(map[string]any)
	span, _ := input["range"].(map[string]any)
	consensus, _ := input["consensus"].(map[string]any)
	source, _ := payload["data_source"].(map[string]any)
	blocks, err := extract(consensus, "original_blocks", span["blocks"])
	if err != nil {
		return nil, err
	}
	blobs, err := extract(source, "tx_data_from_blob", source["blob_commitments"])
	if err != nil {
		return nil, err
	}
	if !reflect.DeepEqual(meta, got) {
		return nil, fmt.Errorf("ETX1 metadata differs from stripped ETN9")
	}
	raw, err := json.Marshal(meta)
	overhead := len(candidate) - int(binary.LittleEndian.Uint32(candidate[4:8]))
	if err != nil || len(raw) > maxMeta-8 || len(raw)+overhead > maxPacket {
		return nil, fmt.Errorf("cannot encode metadata within ETX1 limits")
	}
	out := binary.LittleEndian.AppendUint32([]byte("ETX1"), uint32(len(raw)))
	out = append(out, raw...)
	// Padding is relative to each frame's start, even for unaligned JSON.
	for i, frame := range append(blocks, blobs...) {
		n := len(frame)
		pad := make([]byte, -(4+n)&7)
		if !bytes.Equal(frames[i], frame) {
			return nil, fmt.Errorf("mismatched ETX1 frame %d", i)
		}
		out = binary.LittleEndian.AppendUint32(out, uint32(n))
		out = append(out, frame...)
		out = append(out, pad...)
	}
	if !bytes.Equal(rest, tail) {
		return nil, fmt.Errorf("ETX1 code/node tail differs from ETN9")
	}
	return append(out, tail...), nil
}

func read(path string) []byte {
	f, err := os.Open(path)
	if err != nil {
		log.Fatal(err)
	}
	defer f.Close()
	b, err := io.ReadAll(io.LimitReader(f, maxPacket+1))
	if err != nil {
		log.Fatal(err)
	}
	if len(b) > maxPacket {
		log.Fatalf("%s exceeds the packet limit", path)
	}
	return b
}

func main() {
	if len(os.Args) != 4 {
		log.Fatal("usage: go run . reference.etn9 candidate.etx1 reencoded.etx1")
	}
	out, err := reencode(read(os.Args[1]), read(os.Args[2]))
	if err != nil {
		log.Fatal(err)
	}
	f, err := os.OpenFile(os.Args[3], os.O_WRONLY|os.O_CREATE|os.O_EXCL, 0600)
	if err != nil {
		log.Fatal(err)
	}
	if _, err := f.Write(out); err != nil {
		log.Fatal(err)
	}
	if err := f.Close(); err != nil {
		log.Fatal(err)
	}
}
