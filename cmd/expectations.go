package cmd

import (
	"context"
	"net/url"
	"strings"

	mcpsdk "github.com/modelcontextprotocol/go-sdk/mcp"
	"github.com/spf13/cobra"
)

const (
	commandExpectations     = "expectations"
	resourceStages          = "stages"
	resourceProcedureStages = "procedure-stages"
	resourceProcedures      = "procedures"
	expectationsFeatureHelp = "Case and procedure targets require the pro-2194-allow-creating-expectations-for-an-entire feature flag."
	expectationsHelp        = "Read the directly attached root suite and ordered checks; does not evaluate or combine stage expectations. Returns 404 when no accessible suite exists. " + expectationsFeatureHelp
	expectationsGradingHelp = "Returns 409 expectations_being_graded during grading; try again shortly."
	setExpectationsHelp     = "Create or replace the complete definition for a STAGE, PROCEDURE_STAGE, CASE, or PROCEDURE target. Output assertions support only stages and procedure stages. Requires edit permission. Omitted mode and is_gating reset to all and false. Identical submissions leave the suite unchanged; changed check lists receive new IDs. " + expectationsFeatureHelp + " " + expectationsGradingHelp
	deleteExpectationsHelp  = "Delete a stage, procedure-stage, case, or procedure root suite and its owned checks by suite ID, not target ID. Requires target edit permission. Dismisses pending human reviews; a waiting stage or case can then continue. Recorded results remain in history. Missing or inaccessible suites, unsupported owner types, and repeated deletion return 404. " + expectationsFeatureHelp + " " + expectationsGradingHelp
)

func newExpectationsWriteCmd() *cobra.Command {
	cmd := &cobra.Command{Use: commandExpectations, Short: "Manage expectations"}
	addConfigNameFlag(cmd)
	r := resource{name: commandExpectations, singular: "expectation suite"}
	set := r.createCmd()
	set.Use = "set"
	set.Short = "Create or replace a target's complete expectation definition"
	set.Long = setExpectationsHelp
	remove := r.deleteCmd()
	remove.Use = "delete <suite-id>"
	remove.Long = deleteExpectationsHelp
	cmd.AddCommand(set, remove)
	return cmd
}

func newExpectationsCmd(name, singular string) *cobra.Command {
	return &cobra.Command{
		Use:   commandExpectations + " <" + singular + "-id>",
		Short: "Get " + singular + " expectations",
		Long:  expectationsHelp,
		Args:  cobra.ExactArgs(1),
		RunE: func(cmd *cobra.Command, args []string) error {
			c, err := newClient()
			if err != nil {
				return err
			}
			raw, err := c.List(cmd.Context(), name+"/"+url.PathEscape(args[0])+"/"+commandExpectations, nil)
			if err != nil {
				return err
			}
			return printResult(raw)
		},
	}
}

func newStageExpectationsCmd(name, singular string) *cobra.Command {
	cmd := &cobra.Command{Use: name, Short: "Read " + singular + " expectations"}
	addConfigNameFlag(cmd)
	cmd.AddCommand(newExpectationsCmd(name, singular))
	return cmd
}

func (s *mcpService) registerExpectationsTools(server *mcpsdk.Server) {
	server.AddTool(&mcpsdk.Tool{
		Name:        "expectations_set",
		Description: setExpectationsHelp,
		InputSchema: objectSchema(map[string]any{keyData: dataSchema("complete definition: target, checks, optional mode and is_gating")}, keyData),
	}, s.createResourceHandler(resource{name: commandExpectations}))
	server.AddTool(&mcpsdk.Tool{
		Name:        "expectations_delete",
		Description: deleteExpectationsHelp,
		InputSchema: objectSchema(map[string]any{"id": stringSchema("root suite ID, not the target ID")}, "id"),
	}, s.deleteResourceHandler(resource{name: commandExpectations}))
	for _, name := range []string{resourceCases, resourceProcedures, resourceStages, resourceProcedureStages} {
		server.AddTool(&mcpsdk.Tool{
			Name:        strings.ReplaceAll(name, "-", "_") + "_expectations",
			Description: expectationsHelp,
			InputSchema: objectSchema(map[string]any{"id": stringSchema("target resource ID")}, "id"),
		}, func(ctx context.Context, req *mcpsdk.CallToolRequest) (*mcpsdk.CallToolResult, error) {
			args, err := parseToolArgs(req)
			if err != nil {
				return toolErrorResult(err), nil
			}
			id, err := args.requiredString("id")
			if err != nil {
				return toolErrorResult(err), nil
			}
			raw, err := s.client.List(ctx, name+"/"+url.PathEscape(id)+"/"+commandExpectations, nil)
			if err != nil {
				return toolErrorResult(err), nil
			}
			return toolJSONResult(raw), nil
		})
	}
}
