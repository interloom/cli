package cmd

import (
	"context"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"testing"

	"github.com/interloom/cli/internal/client"
	mcpsdk "github.com/modelcontextprotocol/go-sdk/mcp"
)

func TestDictationTranscribe(t *testing.T) {
	const response = `{"text":"hello"}`
	audio := filepath.Join(t.TempDir(), "clip.M4A")
	if err := os.WriteFile(audio, []byte("raw-aac-bytes"), 0o600); err != nil {
		t.Fatal(err)
	}
	for _, tc := range []struct {
		name, contentType, query string
		cli                      []string
		args                     map[string]any
	}{
		{
			name: "inferred type and options", contentType: "audio/mp4",
			query: "languages=de&languages=en&recorded_seconds=2.5&thread_id=thread-1",
			cli:   []string{"--languages", "de,en", "--recorded-seconds", "2.5", "--thread-id", "thread-1"},
			args:  map[string]any{keyLanguages: []string{"de", "en"}, keyRecordedSeconds: 2.5, keyThreadID: "thread-1"},
		},
		{
			name: "explicit type", contentType: "audio/webm",
			cli:  []string{"--content-type", "audio/webm"},
			args: map[string]any{keyContentType: "audio/webm"},
		},
	} {
		t.Run(tc.name, func(t *testing.T) {
			server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				body, _ := io.ReadAll(r.Body)
				if r.Method != http.MethodPost || r.URL.Path != "/api/v1/public/dictation/transcriptions" ||
					r.URL.RawQuery != tc.query || r.Header.Get("Content-Type") != tc.contentType || string(body) != "raw-aac-bytes" {
					t.Errorf("unexpected request: %s %s type=%q body=%q", r.Method, r.URL, r.Header.Get("Content-Type"), body)
				}
				_, _ = w.Write([]byte(response))
			}))
			defer server.Close()
			setDatabaseTestEnv(t, server.URL)
			out, err := os.CreateTemp(t.TempDir(), "stdout")
			if err != nil {
				t.Fatal(err)
			}
			original := os.Stdout
			os.Stdout = out
			t.Cleanup(func() { os.Stdout = original; _ = out.Close() })
			root := newRootCmd()
			root.SetArgs(append([]string{"dictation", "transcribe", audio}, tc.cli...))
			if err := root.Execute(); err != nil {
				t.Fatal(err)
			}
			assertInvocationOutput(t, out, response)
			session := newTestMCPSession(t, client.New(server.URL, "test-key"))
			tc.args[keyAudio] = audio
			result, err := session.CallTool(context.Background(), &mcpsdk.CallToolParams{Name: "dictation_transcribe", Arguments: tc.args})
			if err != nil {
				t.Fatal(err)
			}
			assertSkillJSON(t, toolResultText(t, result), response)
		})
	}
}

func TestDictationTranscribeRejectsUnknownExtension(t *testing.T) {
	setDatabaseTestEnv(t, "http://127.0.0.1:1")
	audio := filepath.Join(t.TempDir(), "clip.bin")
	if err := os.WriteFile(audio, []byte("x"), 0o600); err != nil {
		t.Fatal(err)
	}
	root := newRootCmd()
	root.SetArgs([]string{"dictation", "transcribe", audio})
	if err := root.Execute(); err == nil {
		t.Fatal("expected an error for an unknown audio extension")
	}
}
