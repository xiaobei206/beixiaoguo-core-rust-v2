package main

import (
	"crypto/sha256"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"os"
	"time"

	core "github.com/xiaobei206/beixiaoguo-core"
	"github.com/xiaobei206/beixiaoguo-core/internal/v103sign"
)

const (
	expectedSourceSHA = "b4e4685d1f41246b2d418c68322853c4b88a3541"
	registerOrigin    = "https://register.example.invalid"
	activationOrigin  = "https://activation.example.invalid"
	fixedTimestampMS  = int64(1796292672345)
	playbackStartedMS = int64(1799999000000)
	playbackTimestampMS = int64(1800000000123)
)

type requestSnapshot struct {
	Method      string            `json:"method"`
	URL         string            `json:"url"`
	Headers     map[string]string `json:"headers"`
	BodyBase64  string            `json:"body_base64"`
	BodySHA256  string            `json:"body_sha256"`
}

type playbackV5Snapshot struct {
	Name    string            `json:"name"`
	Query   string            `json:"query"`
	Headers map[string]string `json:"headers"`
}

type oracleSnapshot struct {
	SourceSHA    string          `json:"source_sha"`
	Registration requestSnapshot `json:"registration"`
	Heartbeat    requestSnapshot `json:"heartbeat"`
	PlaybackV5   []playbackV5Snapshot `json:"playback_v5"`
}

func main() {
	if len(os.Args) != 2 {
		fail("usage: oracle <synthetic-profile.json>")
	}
	sourceSHA := os.Getenv("BXG_GO_CORE_SHA")
	if sourceSHA != expectedSourceSHA {
		fail("Go source SHA mismatch: got %q, expected %q", sourceSHA, expectedSourceSHA)
	}
	profileBytes, err := os.ReadFile(os.Args[1])
	if err != nil {
		fail("read profile fixture: %v", err)
	}
	var profile core.DeviceProfile
	if err := json.Unmarshal(profileBytes, &profile); err != nil {
		fail("decode profile fixture: %v", err)
	}
	if err := profile.Validate(); err != nil {
		fail("validate profile fixture: %v", err)
	}

	protocol := core.V103DeviceProtocol{
		RegisterOrigin:   registerOrigin,
		ActivationOrigin: activationOrigin,
	}
	now := time.UnixMilli(fixedTimestampMS).UTC()
	registrationRequest, err := protocol.BuildRegistrationRequest(profile, now)
	if err != nil {
		fail("build registration request: %v", err)
	}
	registeredProfile := profile
	registeredProfile.DeviceID = "7100000000000011"
	registeredProfile.InstallID = "7200000000000022"
	heartbeatRequest, err := protocol.BuildHeartbeatRequest(registeredProfile, now)
	if err != nil {
		fail("build heartbeat request: %v", err)
	}
	registration, err := snapshot(registrationRequest)
	if err != nil {
		fail("snapshot registration request: %v", err)
	}
	heartbeat, err := snapshot(heartbeatRequest)
	if err != nil {
		fail("snapshot heartbeat request: %v", err)
	}
	playbackV5, err := buildPlaybackV5Snapshots()
	if err != nil {
		fail("build PlaybackV5 vectors: %v", err)
	}
	if err := json.NewEncoder(os.Stdout).Encode(oracleSnapshot{
		SourceSHA: sourceSHA, Registration: registration, Heartbeat: heartbeat,
		PlaybackV5: playbackV5,
	}); err != nil {
		fail("encode oracle output: %v", err)
	}
}

func buildPlaybackV5Snapshots() ([]playbackV5Snapshot, error) {
	signer := v103sign.NewPlaybackV5Signer(playbackStartedMS)
	entropy := &v103sign.Entropy{
		EnvLaunch:     103,
		EnvPID:        11691,
		NowSecs:       1800000000,
		MessageRandom: 0x12345678,
		Random:        0x87654321,
		PackedRandom:  0x11223344,
		GorgonRandom:  0x1234,
		HeliosRandom:  0x55667788,
		ArgusNonce:    0x10203040,
		LadonNonce:    0x50607080,
	}
	common := [][2]string{
		{"aid", "8662"},
		{"device_id", "7100000000000011"},
		{"iid", "7200000000000022"},
		{"device_type", "25053RT47C"},
		{"device_brand", "Redmi"},
		{"os_version", "16"},
		{"version_name", "7.4.3.32"},
		{"channel", "update_64"},
		{"_rticket", ""},
	}
	emptyBody := make([]byte, 0)
	postBody := []byte(`{"video_id":"123"}`)
	shortRank := [][2]string{
		{"aid", "8662"},
		{"device_id", "7100000000000011"},
		{"iid", "7200000000000022"},
		{"cell_id", "7470092475068071998"},
		{"_rticket", ""},
	}
	cases := []struct {
		name  string
		pairs [][2]string
		body  []byte
	}{
		{name: "video_tab_empty_body", pairs: common, body: emptyBody},
		{name: "single_v5_post", pairs: common, body: postBody},
		{name: "short_rank_bodyless", pairs: shortRank, body: nil},
	}
	out := make([]playbackV5Snapshot, 0, len(cases))
	for _, test := range cases {
		query, headers, err := signer.Sign(test.pairs, playbackTimestampMS, test.body, entropy)
		if err != nil {
			return nil, fmt.Errorf("%s: sign PlaybackV5: %w", test.name, err)
		}
		stable := map[string]string{
			"x-khronos":    headers["x-khronos"],
			"x-gorgon":     headers["x-gorgon"],
			"x-helios":     headers["x-helios"],
			"x-xs-from-web": headers["x-xs-from-web"],
		}
		if stub, ok := headers["x-ss-stub"]; ok {
			stable["x-ss-stub"] = stub
		}
		out = append(out, playbackV5Snapshot{
			Name: test.name, Query: query, Headers: stable,
		})
	}
	return out, nil
}

func snapshot(request *http.Request) (requestSnapshot, error) {
	body, err := io.ReadAll(request.Body)
	if err != nil {
		return requestSnapshot{}, err
	}
	if err := request.Body.Close(); err != nil {
		return requestSnapshot{}, err
	}
	sum := sha256.Sum256(body)
	return requestSnapshot{
		Method: request.Method,
		URL: request.URL.String(),
		Headers: map[string]string{
			"accept":                     request.Header.Get("Accept"),
			"user-agent":                 request.Header.Get("User-Agent"),
			"content-type":               request.Header.Get("Content-Type"),
			"log-encode-type":            request.Header.Get("log-encode-type"),
			"sdk-version":                request.Header.Get("sdk-version"),
			"passport-sdk-version":        request.Header.Get("passport-sdk-version"),
			"x-vc-bdturing-sdk-version":   request.Header.Get("x-vc-bdturing-sdk-version"),
			"x-ss-dp":                    request.Header.Get("x-ss-dp"),
			"x-ss-stub":                  request.Header.Get("X-SS-STUB"),
		},
		BodyBase64: base64.StdEncoding.EncodeToString(body),
		BodySHA256: hex.EncodeToString(sum[:]),
	}, nil
}

func fail(format string, args ...any) {
	fmt.Fprintf(os.Stderr, format+"\n", args...)
	os.Exit(1)
}
