const vscode = require('vscode');
const cp = require('child_process');

function runFpt(query, cwd) {
  const args = query ? ['--filter', query] : ['--list', '.'];
  const out = cp.execFileSync('fpt', args, { cwd, input: '', encoding: 'utf8' });
  return out.split(/\r?\n/).filter(Boolean);
}

exports.activate = function activate(context) {
  context.subscriptions.push(vscode.commands.registerCommand('fpt.search', async () => {
    const query = await vscode.window.showInputBox({ prompt: 'fpt query' });
    if (query === undefined) return;
    const folder = vscode.workspace.workspaceFolders?.[0]?.uri.fsPath || process.cwd();
    try {
      const files = runFpt(query, folder);
      if (!files.length) return vscode.window.showInformationMessage('fpt: no matches');
      const picked = files.length === 1 ? files[0] : await vscode.window.showQuickPick(files, { placeHolder: 'Select file' });
      if (picked) await vscode.window.showTextDocument(vscode.Uri.file(`${folder}/${picked}`));
    } catch (err) {
      vscode.window.showErrorMessage(`fpt failed: ${err.message}`);
    }
  }));
};
