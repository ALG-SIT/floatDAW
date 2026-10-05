/** Builds the Streamable HTTP connection descriptor shown in the MCP settings. */
export function buildHttpMcpDescriptor(url: string | null, token: string | null): string {
  return JSON.stringify({
    type: "streamable-http",
    url: url ?? "http://127.0.0.1:PORT/mcp",
    headers: { Authorization: `Bearer ${token ?? "YOUR_TOKEN"}` },
  }, null, 2);
}

/** Builds the Claude Desktop stdio server configuration shown in the MCP settings. */
export function buildStdioMcpConfig(executablePath: string | null, projectPath: string | null): string {
  return JSON.stringify({
    mcpServers: {
      "float-daw": {
        command: executablePath ?? "float-desktop",
        args: ["--mcp-stdio", "--project", projectPath ?? "/path/to/project"],
      },
    },
  }, null, 2);
}
