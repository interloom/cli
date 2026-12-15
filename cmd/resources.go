package cmd

const resourceOutboundNetworks = "outbound-networks"

// apiResources is the shared catalog for REST-backed resources. Keep resource
// shape here so Cobra commands and MCP tools do not drift.
func apiResources() []resource {
	return []resource{
		{name: resourceAgentRequests, singular: "agent request", readOnly: true},
		{name: resourceSkills, singular: "skill", idempotentCreate: true, idempotentUpdate: true, filters: []filter{
			{name: "scope", usage: "discovery (default), managed, eligible, or equipped"},
			{name: "search", usage: "search skill metadata"},
			{name: keyAgentID, usage: "agent context for skill permissions and assignments"},
		}, fields: []field{
			{name: keyName, usage: "Skill name", onCreate: true, onUpdate: true, required: true},
			{name: keyDescription, usage: "Skill description", onCreate: true, onUpdate: true, required: true},
			{name: "instructions", usage: "Skill instructions; empty string clears them on update, null is rejected", onCreate: true, onUpdate: true, required: true},
			{name: "manager_id", usage: "transfer ownership to an active human member; owner only; cannot combine with content or idempotency key", onUpdate: true},
		}},
		{name: resourceSpaces, singular: "space", hasRelationships: true, fields: []field{
			{name: keyName, usage: "Space name", onCreate: true, onUpdate: true, required: true},
			{name: keyDescription, usage: "Space description", onCreate: true, onUpdate: true},
			{name: "is_public", usage: "give everyone in the organization access and membership; cannot change after creation", boolean: true, onCreate: true},
		}},
		{name: resourceCases, singular: "case", hasRelationships: true, idempotentCreate: true, filters: []filter{
			filterSpaceID,
			{name: keyParentCaseID, usage: "filter by parent Case ID"},
			{name: keyAssigneeID, usage: "filter by assignee User ID"},
			{name: keyStatus, usage: "filter by status (repeatable): open, started, completed, cancelled, blocked", multi: true},
			{name: keySort, usage: "sort field: position, created_at, or updated_at"},
			filterDirection,
		}, fields: []field{
			{name: keyTitle, usage: "Case title", onCreate: true, onUpdate: true, required: true},
			{name: keyDescription, usage: "Case description", onCreate: true, onUpdate: true},
			{name: keySpaceID, usage: "owning Space ID (exactly one of space-id or parent-case-id)", onCreate: true, onUpdate: true},
			{name: keyParentCaseID, usage: "parent Case ID (exactly one of space-id or parent-case-id)", onCreate: true, onUpdate: true},
			{name: keyAssigneeID, usage: "assignee User ID", onCreate: true, onUpdate: true},
			{name: "due_at", usage: "due date (RFC3339 timestamp)", onCreate: true, onUpdate: true},
			{name: "external_id", usage: "external identifier", onCreate: true},
			{name: keyStatus, usage: "status: open, started, completed, cancelled, blocked", onUpdate: true},
			fieldTags,
			{name: "attached_file_ids", usage: "attached File IDs (repeatable)", multi: true, onCreate: true},
		}},
		{name: "notes", singular: "note", hasRelationships: true, idempotentCreate: true, filters: []filter{
			filterSpaceID,
			filterCaseID,
			{name: keyThreadID, usage: "filter by thread ID"},
			filterSort,
			filterDirection,
		}, fields: []field{
			{name: keyTitle, usage: "Note title", onCreate: true, onUpdate: true, required: true},
			{name: "body", usage: "Note body", onCreate: true, onUpdate: true},
			{name: keySpaceID, usage: "owning Space ID (exactly one of space-id or case-id)", onCreate: true, onUpdate: true},
			{name: keyCaseID, usage: "owning Case ID (exactly one of space-id or case-id)", onCreate: true, onUpdate: true},
			fieldTags,
		}},
		{name: "procedures", singular: "procedure", hasRelationships: true, filters: []filter{
			filterSpaceID,
		}, fields: []field{
			{name: keyTitle, usage: "Procedure name", onCreate: true, onUpdate: true, required: true},
			{name: keySpaceID, usage: "owning Space ID", onCreate: true, required: true},
		}},
		{name: "agents", singular: "agent", noDelete: true, hasRelationships: true, fields: []field{
			{name: keyName, usage: "Agent name", onCreate: true, onUpdate: true, required: true},
			{name: "job_description", usage: "Agent job description", onCreate: true, onUpdate: true},
			{name: "skill_ids", usage: "Skill IDs to equip on the new agent (maximum 100)", multi: true, onCreate: true},
			{name: "model", usage: "model the agent uses", onCreate: true, onUpdate: true},
			{name: keyReasoningEffort, usage: "reasoning effort: LOW, MEDIUM, HIGH, or XHIGH", onCreate: true, onUpdate: true},
		}},
		{name: resourceModels, singular: "model", readOnly: true, noGet: true, noPaging: true},
		{name: resourceOutboundNetworks, singular: "outbound network", readOnly: true, noGet: true, noPaging: true},
		{name: resourceTools, singular: "tool", noDelete: true, fields: []field{
			{name: keyName, usage: "Tool name", onCreate: true, onUpdate: true, required: true},
			{name: keyDescription, usage: "Tool description", onCreate: true, onUpdate: true, required: true},
			{name: keyScript, usage: "Python tool script", onCreate: true, onUpdate: true, required: true},
			{name: "outbound_network", usage: "sandbox network ID: internet, disabled, or an ID from outbound-networks list", onCreate: true, onUpdate: true},
			{name: keySecretIDs, usage: "associated Secret IDs (repeatable); newly attached secrets must be ones you created", multi: true, onCreate: true, onUpdate: true},
			{name: "manager_id", usage: "new owner User ID; owner only; cannot combine with other fields", onUpdate: true},
		}},
		{name: resourceSecrets, singular: "secret", noGet: true, noUpdate: true, fields: []field{
			{name: keyName, usage: "Secret name", onCreate: true, required: true},
			{name: "value", usage: "Secret value", onCreate: true, required: true},
		}},
		{name: "files", singular: "file", noCreate: true, hasRelationships: true, filters: []filter{
			filterSpaceID,
			filterCaseID,
			filterSort,
			filterDirection,
		}, fields: []field{
			{name: keyName, usage: "new file name, including extension (cannot be empty)", onUpdate: true},
			fieldSpaceID,
			fieldCaseID,
			fieldTags,
		}},
		{name: "users", singular: "user", readOnly: true, hasRelationships: true},
	}
}

func apiResource(name string) resource {
	for _, r := range apiResources() {
		if r.name == name {
			return r
		}
	}
	panic("unknown API resource: " + name)
}
