package cmd

import (
	"context"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"testing"

	"github.com/interloom/cli/internal/client"
	mcpsdk "github.com/modelcontextprotocol/go-sdk/mcp"
)

func TestAgentRequestReads(t *testing.T) {
	const request = `{"id":"a/b","state":"pending","kind":"single_choice"}`
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method != http.MethodGet {
			t.Errorf("unexpected method: %s", r.Method)
		}
		switch r.URL.EscapedPath() {
		case "/api/v1/public/agent-requests/a%2Fb":
			_, _ = w.Write([]byte(request))
		case "/api/v1/public/agent-requests":
			if r.URL.Query().Get("limit") != "1" {
				t.Errorf("unexpected limit: %s", r.URL)
			}
			if r.URL.Query().Get("cursor") == "" {
				_, _ = w.Write([]byte(`{"data":[],"has_more":true,"next_cursor":"page-2"}`))
			} else if r.URL.Query().Get("cursor") == "page-2" {
				_, _ = w.Write([]byte(`{"data":[` + request + `],"has_more":false}`))
			} else {
				t.Errorf("unexpected cursor: %s", r.URL)
			}
		default:
			t.Errorf("unexpected path: %s", r.URL)
		}
	}))
	defer server.Close()
	setDatabaseTestEnv(t, server.URL)
	session := newTestMCPSession(t, client.New(server.URL, "test-key"))
	for _, tc := range []struct {
		action string
		flags  []string
		args   map[string]any
		want   string
	}{
		{"list", []string{"--all", "--limit", "1"}, map[string]any{"all": true, "limit": 1}, `{"data":[` + request + `]}`},
		{"get", []string{usageTestID}, map[string]any{"id": usageTestID}, request},
	} {
		t.Run(tc.action, func(t *testing.T) {
			out, err := os.CreateTemp(t.TempDir(), "stdout")
			if err != nil {
				t.Fatal(err)
			}
			original := os.Stdout
			os.Stdout = out
			t.Cleanup(func() { os.Stdout = original; _ = out.Close() })
			root := newRootCmd()
			root.SetArgs(append([]string{resourceAgentRequests, tc.action}, tc.flags...))
			if err := root.Execute(); err != nil {
				t.Fatal(err)
			}
			assertInvocationOutput(t, out, tc.want)
			result, err := session.CallTool(context.Background(), &mcpsdk.CallToolParams{Name: resourceAgentRequests + "_" + tc.action, Arguments: tc.args})
			if err != nil {
				t.Fatal(err)
			}
			assertSkillJSON(t, toolResultText(t, result), tc.want)
		})
	}
}

func TestAgentRequestActions(t *testing.T) {
	for _, tc := range []struct {
		name     string
		action   string
		flags    []string
		args     map[string]any
		body     string
		response string
	}{
		{"options", "answer", []string{"--selected-option-ids", "second,third", "--answer-text", "Both"}, map[string]any{"selected_option_ids": []string{"second", "third"}, "answer_text": "Both"}, `{"selected_option_ids":["second","third"],"answer_text":"Both"}`, `{"id":"a/b","state":"resolved"}`},
		{"text", "answer", []string{"--data", `{"answer_text":"Other","selected_option_ids":[]}`}, map[string]any{"data": map[string]any{"answer_text": "Other", "selected_option_ids": []string{}}}, `{"answer_text":"Other","selected_option_ids":[]}`, `{"id":"a/b","state":"resolved"}`},
		{"dismiss", "dismiss", nil, map[string]any{}, "", `{"id":"a/b","state":"dismissed","closure_reason":"human_dismissed"}`},
	} {
		t.Run(tc.name, func(t *testing.T) {
			server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				if r.Method != http.MethodPost || r.URL.EscapedPath() != "/api/v1/public/agent-requests/a%2Fb/"+tc.action {
					t.Errorf("unexpected request: %s %s", r.Method, r.URL)
				}
				body, err := io.ReadAll(r.Body)
				if err != nil {
					t.Error(err)
				}
				if tc.body == "" {
					if len(body) != 0 {
						t.Errorf("dismiss body: %s", body)
					}
				} else {
					assertSkillJSON(t, string(body), tc.body)
				}
				_, _ = w.Write([]byte(tc.response))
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
			root.SetArgs(append([]string{resourceAgentRequests, tc.action, usageTestID}, tc.flags...))
			if err := root.Execute(); err != nil {
				t.Fatal(err)
			}
			assertInvocationOutput(t, out, tc.response)
			session := newTestMCPSession(t, client.New(server.URL, "test-key"))
			tc.args["id"] = usageTestID
			result, err := session.CallTool(context.Background(), &mcpsdk.CallToolParams{Name: resourceAgentRequests + "_" + tc.action, Arguments: tc.args})
			if err != nil {
				t.Fatal(err)
			}
			assertSkillJSON(t, toolResultText(t, result), tc.response)
		})
	}
}
