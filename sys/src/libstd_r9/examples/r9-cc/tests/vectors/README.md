# Pinned minimega RON/gob golden vectors

These vectors were generated with Go's `encoding/gob` from the pinned
minimega `internal/ron` package at commit:

```
3284a63ba8f1486c46a88be06f8abb3fc7d15d53
```

They are upstream-derived fixtures for `r9-cc`'s safe-Rust RON/gob codec.
Do not regenerate them from a moving minimega checkout.

## Files

- `type-definitions.bin` — concatenated gob messages with the complete
  type descriptors emitted by first encoding a zero `ron.Message`
  (type IDs 64..76; `Message` value type ID 64).
- `type-definitions.json` — byte-level description of each message in the
  first encode (descriptor IDs, lengths, hex and value frame).
- `01-handshake.gob` — independent gob stream: descriptors + client
  handshake `Message` (`MESSAGE_CLIENT`, version `"v1"`).
- `02-command.gob` — descriptors + `MESSAGE_COMMAND` carrying two
  commands, including slices, maps, nested structs, `time.Duration`
  timeout, `*log.Level`, `ConnTest`, and `Filter`.
- `03-file-chunk.gob` — descriptors + `MESSAGE_FILE` chunk with binary
  data, permissions, offset/size/hash.
- `04-file-request.gob` — descriptors + client file request
  (`File.Data == nil`, `Offset == 0`, `Name`, `Size`, `Hash`).
- `05-heartbeat.gob` — descriptors + `MESSAGE_HEARTBEAT` version `"v1"`.
- `06-client-heartbeat.gob` — descriptors + state heartbeat with responses,
  empty non-nil `Processes`/`Tags` maps, and `LastCommandID`.
- `generate.go.txt` — the Go generator source that produced the `.gob`
  files. It imports `github.com/sandia-minimega/minimega/v2/internal/ron`
  and `.../pkg/minilog` from the pinned commit and prints the files above.

## Regeneration sketch

Run the generator from a checkout at the pinned commit (with the module
path available), passing the output directory:

```sh
go run generate.go.txt ./vectors
```

Core of the generator:

```go
func mk(name string, v any) []byte {
    var buf bytes.Buffer
    e := gob.NewEncoder(&buf)
    if err := e.Encode(v); err != nil {
        panic(err)
    }
    data := buf.Bytes()
    if err := os.WriteFile(filepath.Join(dir, name+".gob"), data, 0644); err != nil {
        panic(err)
    }
    return data
}

level := log.INFO
handshake := &ron.Message{
    Type: ron.MESSAGE_CLIENT,
    UUID: "11111111-2222-3333-4444-555555555555",
    Client: &ron.Client{
        UUID: "11111111-2222-3333-4444-555555555555",
        Arch: "aarch64", OS: "plan9", Version: "r9-cc-0.1.0",
        Hostname: "cpu01",
        IPs: []string{"10.0.0.1", "fe80::1"},
        MACs: []string{"02:00:00:00:00:01"},
        Capabilities: []string{"exec", "files"},
        SHA256: "abc0123",
        Processes: map[int]*ron.Process{
            42: {PID: 42, Command: []string{"/bin/rc", "-c", "sleep 100"}},
        },
        Tags: map[string]string{"role": "cpu"},
        Responses: []*ron.Response{},
        LastCommandID: 0,
    },
    Version: "v1",
}
mk("01-handshake", handshake)
```

See `generate.go.txt` for the complete values used for files 02..06,
including the exact command, file, request, heartbeat, and response
fixtures.

## Pinning notes

- Go map iteration order is intentionally non-deterministic; in
  `02-command.gob` the two-key `map[int]*ron.Command` happened to encode
  key 8 before key 7. `r9-cc` decodes this vector field-for-field and
  re-encodes maps in deterministic sorted key order, so re-encoding that
  one vector is verified by a decode/compare round trip rather than raw
  byte equality. The other vectors are compared byte-for-byte as well.
- Go gob omits zero-valued fields. `File.Data` is represented as
  `Option<Vec<u8>>` so an absent field decodes as `None` (file request)
  while an explicitly encoded zero-length field decodes as `Some(vec![])`
  (empty file chunk).
