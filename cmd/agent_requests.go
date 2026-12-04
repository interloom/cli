package cmd

import (
	"context"
	"net/url"

	mcpsdk "github.com/modelcontextprotocol/go-sdk/mcp"
	"github.com/spf13/cobra"
)

const (
	resourceAgentRequests   = "agent-requests"
	answerAgentRequestHelp  = "Answer a pending agent request as the API key owner. Closes the request for everyone and resumes the agent. Send selected_option_ids and/or answer_text; binary and single_choice requests accept at most one option. Repeating the same answer returns the resolved request. Closed or obsolete requests return 409."
	dismissAgentRequestHelp = "Dismiss a pending agent request as the API key owner. Closes the request for everyone without an answer. The agent does not resume, and a waiting stage becomes blocked. Repeating the dismissal returns the dismissed request. Closed or obsolete requests return 409."
)

func agentRequestAnswerBody() resource {
	return resource{fields: []field{
		{name: "answer_text", usage: "free-form answer text", onCreate: true},
		{name: "selected_option_ids", usage: "chosen option IDs; may be empty when answer text is set", multi: true, onCreate: true},
	}}
}

func newAgentRequestsCmd() *cobra.Command {
	cmd := newResourceCmd(apiResource(resourceAgentRequests))
	cmd.Long = "Read and answer agent requests. List returns only pending requests in the API key owner's Inbox, newest first. Get can read requests in accessible cases and Odin chats."
	for _, action := range []string{"answer", "dismiss"} {
		help := dismissAgentRequestHelp
		if action == "answer" {
			help = answerAgentRequestHelp
		}
		child := &cobra.Command{
			Use: action + " <id>", Short: action + " an agent request", Long: help,
			Args: cobra.ExactArgs(1),
			RunE: func(cmd *cobra.Command, args []string) error {
				c, err := newClient()
				if err != nil {
					return err
				}
				var body []byte
				if action == "answer" {
					body, err = agentRequestAnswerBody().body(cmd, true)
					if err != nil {
						return err
					}
				}
				raw, err := c.Create(cmd.Context(), resourceAgentRequests+"/"+url.PathEscape(args[0])+"/"+action, body)
				if err != nil {
					return err
				}
				return printResult(raw)
			},
		}
		if action == "answer" {
			agentRequestAnswerBody().addFieldFlags(child, true)
			addBodyFlags(child)
		}
		cmd.AddCommand(child)
	}
	return cmd
}

func (s *mcpService) registerAgentRequestTools(server *mcpsdk.Server) {
	for _, action := range []string{"answer", "dismiss"} {
		help := dismissAgentRequestHelp
		schema := objectSchema(map[string]any{"id": stringSchema("agent request ID")}, "id")
		if action == "answer" {
			help = answerAgentRequestHelp
			schema = bodyInputSchema(agentRequestAnswerBody(), true)
			props, _ := schema["properties"].(map[string]any)
			props["id"] = stringSchema("agent request ID")
			schema["required"] = []string{"id"}
		}
		server.AddTool(&mcpsdk.Tool{
			Name: resourceAgentRequests + "_" + action, Description: help, InputSchema: schema,
		}, func(ctx context.Context, req *mcpsdk.CallToolRequest) (*mcpsdk.CallToolResult, error) {
			args, err := parseToolArgs(req)
			if err != nil {
				return toolErrorResult(err), nil
			}
			id, err := args.requiredString("id")
			if err != nil {
				return toolErrorResult(err), nil
			}
			var body []byte
			if action == "answer" {
				body, err = bodyFromArgs(args, agentRequestAnswerBody(), true)
				if err != nil {
					return toolErrorResult(err), nil
				}
			}
			raw, err := s.client.Create(ctx, resourceAgentRequests+"/"+url.PathEscape(id)+"/"+action, body)
			if err != nil {
				return toolErrorResult(err), nil
			}
			return toolJSONResult(raw), nil
		})
	}
}
