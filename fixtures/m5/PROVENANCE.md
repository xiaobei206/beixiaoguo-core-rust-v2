# M5 Fixture Provenance

Work item: M5-MEDIA-CENC-RANGE-001

All data are independently generated synthetic test inputs. Plaintext is invented; the AES-CTR ciphertext was generated with an independent Python cryptography AES-128-CTR implementation using only the synthetic key and IV in encrypted_sample.json. MP4 metadata bytes describe a minimal ftyp/moov/mvhd/trak/mdia/hdlr tree and contain no media samples.

- No Go source/tests, captured service response, commercial media, identifiers, account credentials, cookies, tokens, device profile, or production DRM material were used.
- source_hex places the ciphertext after an 11-byte synthetic prefix and before an 8-byte suffix to test non-zero file offsets.
- boxes_hex and malformed box headers are synthetic parser-boundary tests.
- Verification target: cargo run -p parity-cli -- verify-m5 fixtures/m5; workspace tests and full Rust Fast CI.
- These fixtures provide offline synthetic parser/crypto/range evidence only; they do not establish live-upstream behavior or physical-device playback.
