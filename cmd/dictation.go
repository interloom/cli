package cmd

import (
	"context"
	"encoding/json"
	"fmt"
	"net/url"
	"os"
	"path/filepath"
	"strconv"
	"strings"

	"github.com/interloom/cli/internal/client"
	mcpsdk "github.com/modelcontextprotocol/go-sdk/mcp"
	"github.com/spf13/cobra"
)

const (
	resourceDictation      = "dictation/transcriptions"
	keyAudio               = "audio"
	keyContentType         = "content_type"
	keyLanguages           = "languages"
	keyRecordedSeconds     = "recorded_seconds"
	transcribeHelp         = "Transcribe one local audio clip (up to 25,000,000 bytes) with the organization's voice model and return {\"text\": ...}. The service does not store the audio or the transcript. Returns 403 dictation_unavailable when voice dictation is off or no voice model is set, 400 empty_audio, 413 audio_too_large, 415 unsupported_audio_type, 502 transcription_failed, and 504 transcription_timed_out."
	contentTypeHelp        = "audio MIME type: audio/flac, audio/mp4, audio/mpeg, audio/ogg, audio/wav, audio/webm, or audio/x-wav; default from the file extension"
	languagesHelp          = "up to five likely ISO 639-1 codes, most likely first; omit for automatic detection"
	recordedSecondsHelp    = "clip duration measured by the client, 0 to 86400 seconds"
	dictationThreadIDHelp  = "case conversation thread ID, used only for usage metrics"
	dictationNoContentType = "cannot infer the audio type from %q; pass the content type"
)

var audioTypesByExtension = map[string]string{
	".flac": "audio/flac",
	".m4a":  "audio/mp4",
	".mp4":  "audio/mp4",
	".aac":  "audio/mp4",
	".mp3":  "audio/mpeg",
	".ogg":  "audio/ogg",
	".oga":  "audio/ogg",
	".opus": "audio/ogg",
	".wav":  "audio/wav",
	".webm": "audio/webm",
}

func newDictationCmd() *cobra.Command {
	cmd := &cobra.Command{Use: "dictation", Short: "Transcribe voice dictation"}
	addConfigNameFlag(cmd)
	transcribe := &cobra.Command{
		Use:   "transcribe <audio-path>",
		Short: "Transcribe a local audio clip",
		Long:  transcribeHelp,
		Args:  cobra.ExactArgs(1),
		RunE: func(cmd *cobra.Command, args []string) error {
			c, err := newClient()
			if err != nil {
				return err
			}
			contentType, _ := cmd.Flags().GetString("content-type")
			languages, _ := cmd.Flags().GetStringSlice(keyLanguages)
			threadID, _ := cmd.Flags().GetString("thread-id")
			seconds := ""
			if cmd.Flags().Changed("recorded-seconds") {
				v, _ := cmd.Flags().GetFloat64("recorded-seconds")
				seconds = strconv.FormatFloat(v, 'f', -1, 64)
			}
			raw, err := transcribeDictation(cmd.Context(), c, args[0], contentType, languages, seconds, threadID)
			if err != nil {
				return err
			}
			return printResult(raw)
		},
	}
	transcribe.Flags().String("content-type", "", contentTypeHelp)
	transcribe.Flags().StringSlice(keyLanguages, nil, languagesHelp+" (repeatable)")
	transcribe.Flags().Float64("recorded-seconds", 0, recordedSecondsHelp)
	transcribe.Flags().String("thread-id", "", dictationThreadIDHelp)
	cmd.AddCommand(transcribe)
	return cmd
}

func transcribeDictation(ctx context.Context, c *client.Client, path, contentType string, languages []string, seconds, threadID string) (json.RawMessage, error) {
	if contentType == "" {
		contentType = audioTypesByExtension[strings.ToLower(filepath.Ext(path))]
		if contentType == "" {
			return nil, fmt.Errorf(dictationNoContentType, path)
		}
	}
	f, err := os.Open(path)
	if err != nil {
		return nil, err
	}
	defer func() { _ = f.Close() }()
	q := url.Values{}
	for _, lang := range languages {
		q.Add(keyLanguages, lang)
	}
	if seconds != "" {
		q.Set(keyRecordedSeconds, seconds)
	}
	if threadID != "" {
		q.Set(keyThreadID, threadID)
	}
	return c.CreateRaw(ctx, resourceDictation, q, f, contentType)
}

func (s *mcpService) registerDictationTools(server *mcpsdk.Server) {
	server.AddTool(&mcpsdk.Tool{
		Name:        "dictation_transcribe",
		Description: transcribeHelp,
		InputSchema: objectSchema(map[string]any{
			keyAudio:           stringSchema("path to the local audio file, such as /tmp/clip.m4a"),
			keyContentType:     stringSchema(contentTypeHelp),
			keyLanguages:       stringArraySchema(languagesHelp),
			keyRecordedSeconds: map[string]any{schemaKeyType: "number", schemaKeyDesc: recordedSecondsHelp},
			keyThreadID:        stringSchema(dictationThreadIDHelp),
		}, keyAudio),
	}, func(ctx context.Context, req *mcpsdk.CallToolRequest) (*mcpsdk.CallToolResult, error) {
		args, err := parseToolArgs(req)
		if err != nil {
			return toolErrorResult(err), nil
		}
		path, err := args.requiredString(keyAudio)
		if err != nil {
			return toolErrorResult(err), nil
		}
		contentType, _, err := args.string(keyContentType)
		if err != nil {
			return toolErrorResult(err), nil
		}
		languages, _, err := args.stringSlice(keyLanguages)
		if err != nil {
			return toolErrorResult(err), nil
		}
		threadID, _, err := args.string(keyThreadID)
		if err != nil {
			return toolErrorResult(err), nil
		}
		seconds := ""
		if args.has(keyRecordedSeconds) {
			raw, _ := args.raw(keyRecordedSeconds)
			var v float64
			if err := json.Unmarshal(raw, &v); err != nil {
				return toolErrorResult(fmt.Errorf("%s must be a number", keyRecordedSeconds)), nil
			}
			seconds = strconv.FormatFloat(v, 'f', -1, 64)
		}
		raw, err := transcribeDictation(ctx, s.client, path, contentType, languages, seconds, threadID)
		if err != nil {
			return toolErrorResult(err), nil
		}
		return toolJSONResult(raw), nil
	})
}
