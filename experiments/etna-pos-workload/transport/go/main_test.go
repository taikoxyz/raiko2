package main

import (
	"bytes"
	"encoding/binary"
	"fmt"
	"testing"
)

func sample(magic, blocks, blobs string, tail []byte) []byte {
	meta := fmt.Sprintf(`{"schema":"raiko2-etna-request-v9","payload":{"input":{"range":{"blocks":[{},{}]},"consensus":{"original_blocks":%s}},"data_source":{"blob_commitments":[{}],"tx_data_from_blob":%s}},"id":18446744073709551615}`, blocks, blobs)
	p := binary.LittleEndian.AppendUint32([]byte(magic), uint32(len(meta)))
	return append(append(p, meta...), tail...)
}

func TestInterop(t *testing.T) {
	tail := []byte{1, 0, 0, 0, 99}
	ref := sample("ETN9", "[[1,2,3,4],[255]]", "[[5,6,7,8,9]]", tail)
	frames := []byte{
		4, 0, 0, 0, 1, 2, 3, 4,
		1, 0, 0, 0, 255, 0, 0, 0,
		5, 0, 0, 0, 5, 6, 7, 8, 9, 0, 0, 0, 0, 0, 0, 0,
	}
	packet := sample("ETX1", "[]", "[]", append(frames, tail...))
	_, decoded, rest, err := decodeETX1(packet)
	if err != nil || len(decoded) != 3 || !bytes.Equal(decoded[1], []byte{255}) || !bytes.Equal(rest, tail) {
		t.Fatalf("independent ETX1 decode failed: %v", err)
	}
	out, err := reencode(ref, packet)
	if err != nil {
		t.Fatal(err)
	}
	if !bytes.Contains(out, []byte("18446744073709551615")) || !bytes.HasSuffix(out, append(frames, tail...)) {
		t.Fatal("number or frame bytes changed")
	}
	if _, err := reencode(ref, out); err != nil {
		t.Fatal(err)
	}

	start := len(packet) - len(tail) - len(frames)
	for _, i := range []int{0, 7, start, start + 4, start + 15, start + 20, len(packet) - 1} {
		bad := bytes.Clone(packet)
		bad[i] ^= 0xff
		if _, err := reencode(ref, bad); err == nil {
			t.Errorf("accepted mutation at offset %d", i)
		}
	}
	for _, bad := range [][]byte{
		packet[:start+3], packet[:start+25], append(bytes.Clone(packet), 0),
		bytes.Replace(packet, []byte("615"), []byte("614"), 1),
		sample("ETX1", "[[1]]", "[]", append(frames, tail...)),
	} {
		if _, err := reencode(ref, bad); err == nil {
			t.Error("accepted malformed or different packet")
		}
	}
	for _, blocks := range []string{"null", "[[1,2,3,4]]", "[[1,2,3,4],[256]]", "[[1,2,3,4],[null]]", `[[1,2,3,4],"/w=="]`} {
		if _, err := reencode(sample("ETN9", blocks, "[[5,6,7,8,9]]", tail), packet); err == nil {
			t.Errorf("accepted invalid ETN9 blocks %s", blocks)
		}
	}
}

func TestMultipleBlobs(t *testing.T) {
	// Exercise ordering at the transport layer with small stand-ins for blobs.
	makePacket := func(magic, blocks, blobs string, tail []byte) []byte {
		p := sample(magic, blocks, blobs, nil)
		p = bytes.Replace(p, []byte(`"blob_commitments":[{}]`), []byte(`"blob_commitments":[{},{}]`), 1)
		binary.LittleEndian.PutUint32(p[4:8], uint32(len(p)-8))
		return append(p, tail...)
	}
	ref := makePacket("ETN9", "[[1],[2]]", "[[3],[4]]", nil)
	var frames []byte
	for i := byte(1); i <= 4; i++ {
		frames = append(frames, 1, 0, 0, 0, i, 0, 0, 0)
	}
	if _, err := reencode(ref, makePacket("ETX1", "[]", "[]", frames)); err != nil {
		t.Fatal(err)
	}
	frames[20], frames[28] = frames[28], frames[20]
	if _, err := reencode(ref, makePacket("ETX1", "[]", "[]", frames)); err == nil {
		t.Fatal("accepted swapped blob frames")
	}
}
