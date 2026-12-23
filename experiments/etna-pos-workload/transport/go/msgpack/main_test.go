package main

import (
	"bytes"
	"encoding/binary"
	"encoding/json"
	"testing"

	"github.com/vmihailenco/msgpack/v5"
)

func TestConvert(t *testing.T) {
	meta := []byte(`{"schema":"raiko2-etna-request-v9","ids":[18446744073709551615,-1]}`)
	meta = append(meta, bytes.Repeat([]byte(" "), -len(meta)&7)...)
	packet := binary.LittleEndian.AppendUint32([]byte("EPX1"), uint32(len(meta)))
	tail := []byte{4, 0, 0, 0, 255, 1, 2, 3}
	packet = append(append(packet, meta...), tail...)
	out, err := convert(packet)
	if err != nil {
		t.Fatal(err)
	}
	n := binary.LittleEndian.Uint32(out[4:8])
	if string(out[:4]) != "EPX2" || n%8 != 0 || !bytes.Equal(out[8+n:], tail) {
		t.Fatal("invalid EPX2 framing")
	}
	raw := bytes.NewReader(out[8 : 8+n])
	var decoded struct {
		IDs []any `msgpack:"ids"`
	}
	if err := msgpack.NewDecoder(raw).Decode(&decoded); err != nil {
		t.Fatal(err)
	}
	if len(decoded.IDs) != 2 || decoded.IDs[0] != ^uint64(0) || decoded.IDs[1] != int8(-1) {
		t.Fatalf("changed numbers %v", decoded.IDs)
	}
	if raw.Len() >= 8 || !bytes.Equal(out[8+n-uint32(raw.Len()):8+n], make([]byte, raw.Len())) {
		t.Fatal("incorrect padding")
	}
	for _, bad := range []json.Number{"18446744073709551616", "1.5"} {
		if _, err := normalize(bad); err == nil {
			t.Fatalf("accepted %s", bad)
		}
	}
	if _, err := convert(packet[:9]); err == nil {
		t.Fatal("accepted truncated metadata")
	}
}
