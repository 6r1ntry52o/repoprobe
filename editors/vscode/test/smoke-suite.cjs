const assert = require("node:assert/strict");
const vscode = require("vscode");

async function run() {
  const stub = process.env.REPOPROBE_STUB;
  assert.ok(stub);
  await vscode.workspace.getConfiguration("repoprobe").update("path", stub, vscode.ConfigurationTarget.Global);
  const extension = vscode.extensions.getExtension("6r1ntry52o.repoprobe");
  assert.ok(extension);
  await extension.activate();
  await vscode.commands.executeCommand("repoprobe.openWorkspaces");
  await vscode.commands.executeCommand("repoprobe.refresh");
  assert.ok(vscode.window.tabGroups.all.flatMap((group) => group.tabs).some((tab) => tab.label === "repoprobe"));
  const commands = await vscode.commands.getCommands(true);
  for (const command of [
    "repoprobe.switchPattern", "repoprobe.build", "repoprobe.makeDatabase",
    "repoprobe.makeIndex", "repoprobe.cancelJob", "repoprobe.prepareWorkspace"
  ]) assert.ok(commands.includes(command), `missing command: ${command}`);
  // Agents (VS Code's Copilot) see the tools the extension contributes.
  const tools = vscode.lm.tools.map((tool) => tool.name);
  for (const tool of ["repoprobe_prepare", "repoprobe_status", "repoprobe_check"]) {
    assert.ok(tools.includes(tool), `missing language model tool: ${tool}`);
  }
  console.log(`smoke: language model tools ${tools.filter((tool) => tool.startsWith("repoprobe_")).join(", ")}`);
  // The tool runs the CLI (`prepare --dry-run --json`) and gives the agent the summary.
  const result = await vscode.lm.invokeTool(
    "repoprobe_status",
    { input: { workspaceFile: "C:\\work\\app.code-workspace" }, toolInvocationToken: undefined },
    new vscode.CancellationTokenSource().token
  );
  const text = result.content.map((part) => part.value ?? "").join("");
  assert.match(text, /repoprobe state \(nothing was run\)/);
  assert.match(text, /\[ready\] App \(App-1a2b3c\)/);
  assert.match(text, /clangd reads the right database: correct/);
  console.log("smoke: repoprobe_status answered");
}

module.exports = { run };
