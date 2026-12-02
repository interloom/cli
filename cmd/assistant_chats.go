package cmd

import (
	"net/http"

	"github.com/spf13/cobra"
)

const resourceAssistantChats = "assistant-chats"

func newAssistantChatsCmd() *cobra.Command {
	cmd := &cobra.Command{
		Use:   resourceAssistantChats,
		Short: "List, create, or delete chats with your personal Odin assistant",
	}
	addConfigNameFlag(cmd)
	r := resource{name: resourceAssistantChats, singular: "assistant chat"}
	create := &cobra.Command{
		Use:   "create",
		Short: "Create an empty chat with your personal Odin assistant",
		Long: "Create an empty chat without a request body. Use the returned thread ID\n" +
			"with threads events and threads messages create. Assistant replies arrive asynchronously.",
		Args: cobra.NoArgs,
		RunE: func(cmd *cobra.Command, _ []string) error {
			c, err := newClient()
			if err != nil {
				return err
			}
			headers := http.Header{}
			if cmd.Flags().Changed(flagIdempotency) {
				key, _ := cmd.Flags().GetString(flagIdempotency)
				headers.Set(headerIdempotency, key)
			}
			raw, err := c.Create(cmd.Context(), resourceAssistantChats, nil, headers)
			if err != nil {
				return err
			}
			return printResult(raw)
		},
	}
	create.Flags().String(flagIdempotency, "", idempotencyHelp)
	remove := r.deleteCmd()
	remove.Use = "delete <chat-id>"
	remove.Long = "Permanently delete your Odin chat and its thread. Use the chat ID, not the thread ID. Stops runs in progress. Missing, other users', and already deleted chats return 404."
	cmd.AddCommand(r.listCmd(), create, remove)
	return cmd
}
