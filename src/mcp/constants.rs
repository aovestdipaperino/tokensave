//! Named JSON-RPC method identifiers used by the MCP server.

/// MCP method for listing URI templates. TokenSave has no templates, but
/// clients may probe this method when the server advertises resources.
pub(crate) const RESOURCE_TEMPLATES_LIST_METHOD: &str = "resources/templates/list";
