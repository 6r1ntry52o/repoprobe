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
    "repoprobe.makeIndex", "repoprobe.cancelJob"
  ]) assert.ok(commands.includes(command), `missing command: ${command}`);
}

module.exports = { run };
