# repoprobe 導入手順

Windows x64 の VS Code で、C/C++ の `.code-workspace` の各リポジトリを clangd で解析できる
ようにする手順です。拡張機能を入れて 1 回「解析できるようにする」を実行するか、AI
エージェントに頼めば、登録・コンパイルデータベース（DB）・必要ならビルド・写し（mixenc）・
clangd の索引・clangd の設定・確認までをまとめて行います。

## 1. 必要なもの

| 項目 | 必要な理由 |
|---|---|
| Windows x64 | VSIX と同梱の実行ファイルが Windows x64 用です |
| VS Code | repoprobe 拡張機能の実行先です |
| Git | リポジトリと管理対象ファイルの検出に使います |
| Visual Studio 2022 Build Tools 以降／MSBuild | `.sln`、`.slnx`、`.vcxproj` から DB を作り、ビルドします |
| `clangd.exe` | 索引の生成と、エディタが正しい DB を読むかの確認に使います |

clangd は次のどれかで用意します（repoprobe が自動で探します）。

- VS Code の clangd 拡張機能（`llvm-vs-code-extensions.vscode-clangd`）を入れ、コマンド
  パレットで **clangd: Download language server** を実行する
- Visual Studio に付属する LLVM/clangd
- Mason などが管理する clangd

見つからない場合は `clangd.path` または環境変数 `REPOPROBE_CLANGD` を設定します。

## 2. VSIX を入れる

1. [最新の Release](https://github.com/6r1ntry52o/repoprobe/releases/latest) から
   `repoprobe-win32-x64-<版>.vsix` をダウンロードします。
2. 端末で `code --install-extension repoprobe-win32-x64-<版>.vsix` を実行するか、拡張機能
   画面（`Ctrl+Shift+X`）右上の `...` → **VSIX からのインストール** で入れます。
3. VS Code の窓を読み込み直します（コマンドパレット → **Developer: Reload Window**）。

VSIX には `repoprobe.exe`、`lazymsbuild.exe`、`LazyMsBuild.Logger.dll`、`mixenc.exe` が
入っています。別に入れる必要はありません。拡張機能を入れた後に開いた VS Code の端末では
`repoprobe` を名前だけで呼べます。また `%LOCALAPPDATA%\repoprobe\bin` が同梱のフォルダを
指すようになり、拡張機能を更新しても同じパスで呼べます。

続けて 1 回だけ、コマンドパレットで **repoprobe: エージェントと git に入れる（MCP・スキル・フック）**
を実行します（端末なら `repoprobe install`）。次のものが入ります（何度実行しても同じ・
`repoprobe install --remove` で外れます）:

- MCP の口 `repoprobe mcp`: Claude Code（ユーザーの階層）・Copilot CLI（`~/.copilot/mcp-config.json`）・
  VS Code（ユーザーの `mcp.json`）。書き換えるファイルは控えを残します
- エージェント向けの手順（スキル）: `~/.claude/skills/repoprobe`・`~/.copilot/skills/repoprobe`
- git のフック: 登録したリポ（`.sln`/`.slnx` のある git の根）で、ブランチの切り替え・merge・
  rebase の後に、裏で DB・写し・索引を直します（既にあるフックは先に呼びます。
  `repoprobe hooks uninstall <リポ>` で外せます）

## 3. まとめて用意する（ボタン 1 つ）

1. 対象のリポジトリを `.code-workspace` として開きます。
2. コマンドパレットで **repoprobe: このワークスペースを解析できるようにする** を実行します
   （repoprobe の「この窓のリポ」の上のボタンでも同じ）。

右下に進み具合が出ます。大きいリポジトリでは、ビルドと索引に数分かかります。途中で中止も
できます。詳しい記録は出力パネルの「repoprobe」に出ます。

各リポジトリについて、次を順に行います。

| 順 | すること |
|---|---|
| 1 | パターンを決める: 指定がなければ、エディタが今読んでいるもの（▶）。無ければ一番浅い `.sln`/`.slnx` の `Debug\|x64`（無ければ `Debug\|Win32` などの近いもの）。隠した・外したものは選ばない |
| 2 | DB を作る（無い・空・古いプロジェクトがある時） |
| 3 | 切り替える（clangd のユーザー設定に、リポジトリごとの節を書く。clangd はファイルのパスで DB を選ぶので、複数のリポジトリの窓でも各リポジトリが自分の DB を読む） |
| 4 | DB が名前を挙げる生成物（MIDL のヘッダなど）が無ければビルドする |
| 5 | UTF-8 でないファイルがあれば、mixenc で写しを作る |
| 6 | clangd の索引を更新する（無い・古い・DB より古い時。読めない索引や古い clangd の索引は作り直す） |
| 7 | clangd の設定を直す（下の表。ユーザー設定の `--compile-commands-dir` も `.code-workspace` 側で上書きする） |
| 8 | 確かめる（clangd が正しい DB を読むか・漏れ） |

直す設定と、その前に取る控え:

| ファイル | 直すこと |
|---|---|
| 開いている `.code-workspace` とユーザー設定 | `clangd.arguments` の `--compile-commands-dir` を外す。ユーザー設定にあれば、それを除いた引数を `.code-workspace` に書いて上書きする（ユーザー設定は書き換えない・1 つの DB で全部のリポジトリは読めない）。写しが要るリポジトリがあれば、`clangd.path` を mixenc の入口（`${env:LOCALAPPDATA}\repoprobe\bin\mixenc.exe`）にし、`clangd.arguments` の先頭を `clangd` にする |
| `~/.copilot/lsp-config.json`（Copilot CLI を使っている時だけ） | clangd が無ければ足す（写しが要れば mixenc の入口） |

コメントやほかの設定はそのままです。変える前のファイルは
`%LOCALAPPDATA%\repoprobe\backups\<日時>\` に写し、終わった後の報告に、変えたファイル・
控えの場所・変えた内容が出ます。設定を書かせたくない時は、CLI の `--no-settings` を使います。

終わると clangd を再起動します（設定を読み直すため）。

CLI でも同じです。

```console
repoprobe prepare --workspace C:\path\to\project.code-workspace
```

`--json` で機械向けの結果、`--dry-run` で何も動かさずに今の状態と予定、`--all-patterns` で
ほかの対象パターンの DB も、`--build always|never` でビルドの扱いを替えられます。

## 4. AI エージェントに頼む

VS Code の Copilot（エージェント）には、拡張機能が道具を 3 つ渡します。

| 道具 | すること |
|---|---|
| `repoprobe_prepare` | 3 と同じ（実行の前に VS Code が確認を出します） |
| `repoprobe_status` | 何も動かさずに、各リポジトリを解析できるかと残りを返す |
| `repoprobe_check` | 1 つのパターンの漏れ（ファイル名つき・種類ごとに 20 件まで） |

頼み方の例（拡張機能がまだ入っていなくても、このまま貼れます）:

```text
https://github.com/6r1ntry52o/repoprobe の VS Code 拡張機能を入れて、
今開いているワークスペースの C/C++ のリポを clangd で解析できるようにして。
README の「For AI agents」の手順で進め、最後に READY かどうか、各リポの状態、
変えた設定ファイル（控えの場所も）、残った作業（next）を報告して。
ビルドの設定・ソースの文字コード・repoprobe の方針（隠す・外す）は変えずに提案だけにして。
```

拡張機能を入れた直後で窓を読み込み直していない時は、道具がまだ見えません。その時エージェント
は同梱の CLI（`%USERPROFILE%\.vscode\extensions\6r1ntry52o.repoprobe-*\bin\repoprobe.exe`）
で `prepare` を実行します（README の「For AI agents」）。

Copilot CLI など端末だけのエージェントも、同じ CLI と `--json` で動きます。`~/.copilot` が
あれば、`prepare` が Copilot CLI の clangd（LSP）も設定するので、その後は Copilot CLI が
clangd で参照や定義を引けます。

用意ができたら、エージェントは repoprobe の MCP の道具で解析します（2 で入れた場合）。
`find_symbol`・`definition`・`references`・`call_hierarchy`・`type_hierarchy`・`outline`・
`search` などが、どのリポのどのパターン（`Debug|x64` など）でも、エディタのパターンを替えずに
答えます。答えの先頭に「漏れ」の行（`gaps 0 (complete)` など）が付き、`references` は文字列の
検索で見つかったほかの行も理由つきで出し、仮想関数は基底経由の呼び出しも集めます。
索引を作っている途中は答えずに `incomplete` と返します。

頼み方の例:

```text
repoprobe の道具で、リポ ○○ の XX.sln Release|x64 で、Engine::Init を呼んでいる所を全部
（基底クラス経由も）file:line で挙げて。漏れの行も添えて。
```

MCP の口が無いエージェントは、clangd で解析します（VS Code では参照・定義・呼び出し階層
などのエディタの機能、Copilot CLI では LSP）。

## 5. 結果の読み方

画面の管理画面（**ワークスペースを開く**）と、`prepare` の報告で見ます。報告の主な項目:

| 項目 | 意味 |
|---|---|
| `ready` | 全部のリポジトリで、DB があり、今のパターンで、索引が新しく、clangd が正しい DB を読む |
| `repos[].clangd` | `correct`＝正しい DB を読む・`entry`＝mixenc の入口から写しの DB を読む |
| `repos[].gaps` | 残った漏れの種類と数（`complete` は漏れも 0） |
| `repos[].next` | 人か AI が次にすること |
| `settings` | 変えたファイル・控え・変えた内容 |
| `restart_clangd` | clangd の再起動が要る（拡張機能のボタンと道具は自分で再起動する） |

人の判断が要るもの（自動では変えません）:

- Makefile などで lazymsbuild が DB を作れないプロジェクト（`unbuildable_project`）
- ビルドに失敗して作られなかった生成物（`missing_generated`）・見つからない include
- `/clr`・`#import` など clang が読めない書き方（`clang_unreadable`）
- 写しで読み方を決めきれない・推定のファイル（`mixenc read` で見比べ、`mixenc override` で
  決める）
- 隠す・外すなどの方針、探さないフォルダ
- 環境やソースが原因のビルドの失敗

## 6. 個別に操作する

画面の管理画面で行を選び、**DB を作る**・**切り替え**・**索引を更新（増分）**・
**索引を作り直す（全部）**・**ビルド** を押すか、
CLI を使います。

ワークスペース一覧の行では、**読み直す** で `.code-workspace` の内容を読み直し、
**登録を外す** で登録だけを外せます。登録を外してもリポジトリのデータは消えません。

```console
repoprobe workspace add C:\path\to\project.code-workspace
repoprobe status --workspace C:\path\to\project.code-workspace --json --refresh
repoprobe db REPO_ID Demo.sln "Debug|x64" --wait --json
repoprobe switch REPO_ID Demo.sln "Debug|x64" --json
repoprobe mirror REPO_ID --wait --json
repoprobe index REPO_ID Demo.sln "Debug|x64" --wait --json
repoprobe index REPO_ID Demo.sln "Debug|x64" --rebuild --wait --json
repoprobe check REPO_ID Demo.sln "Debug|x64" --json
```

### 「写し」「clangd の DB」列

この 2 列はリポジトリ単位の結果です。そのリポジトリの今のパターン（`▶` が付く行）に一度
だけ表示され、ほかの構成の行は `-` のままです。

「写し」列:

| 表示 | 意味 |
|---|---|
| `✓ 要らない・0` | UTF-8 以外を写す必要がなく、写しの問題が 0 件です |
| `✓ MM/DD HH:mm` | mixenc の写しが生成済みです |
| `! 保留 n` / `! 推定 n` / `! 古い n` | 判断または再同期が必要です |
| `✕ 失敗 n` / `✕ 未作成` | 写しの生成または同期が失敗／未実行です |
| `? 未確認` | CLI の status に写しの情報がありません |

「clangd の DB」列:

| 表示 | 意味 |
|---|---|
| `✓ 正しい・0` | clangd が今のパターンの DB を読み、問題が 0 件です |
| `✓ 入口・0` | mixenc の入口から写しの DB を読み、問題が 0 件です |
| `✕ 別の DB` | `clangd.arguments` などで別の DB を読んでいます |
| `✕ DB なし` | clangd がコンパイル DB を見つけませんでした |
| `✕ 入口でない` | 写しが必要なのに mixenc の入口を使っていません |
| `✕ clangd が無い` | `clangd.path` の先、または mixenc の入口がありません |
| `? 不明` | clangd の起動または判定に失敗しました |
| `- 未判定` | 今のパターンに検査できる DB または翻訳単位がありません |

`wrong` の reason:

| reason | 意味 | 直し方 |
|---|---|---|
| `other_database` | clangd が別の `compile_commands.json` を読みました | `prepare`（窓とユーザーの `--compile-commands-dir` を外す） |
| `no_database` | clangd が DB を見つけませんでした | `prepare`（DB と切り替え） |
| `not_entry` | 写しが必要なのに mixenc の入口を使っていません | `prepare`（`clangd.path` を入口に） |
| `clangd_path_missing` | `clangd.path` が実在する実行ファイルを指していません | `prepare`（その設定を消し、vscode-clangd の既定に戻す） |
| `entry_missing` | `clangd.path` が指す mixenc の入口がありません | `repoprobe install --only bin`（安定の置き場を張り替え、窓を読み込み直す） |
| `no_mirror` | 写しが無いか、検査するファイルが写しにありません | `repoprobe mirror REPO --wait` |

`.code-workspace` の JSONC を読めないときは、一覧と管理画面の赤い行に行・列とその行の中身、
［ファイルを開く］、［直す］、［準備する］を出します。`repoprobe repair --workspace FILE`
は `settings` の中の「プロパティの間にはみ出した 1 行」だけを安全に消し、ほかの壊れは書き換えずに
位置を返して止まります。DB・ビルド・索引をしません。`--dry-run` で先に確認できます。

## 7. よくある状態

### 手入れ（自動）

`repoprobe fix` が、DB の作り直し・写し・索引をまとめて走らせ、残った漏れを「AI が解ける（ai）」
「人の手が要る（human）」に分けて返します。git のフック・登録したワークスペースを開いた時
（設定 `repoprobe.autoFix`）・頼んだ DB とビルドの後・エージェントのセッションの始めに、
裏で自動で走ります。

### clangd が見つからない（`tools.clangd` が `null`）

1 の方法で clangd を用意し、もう一度 `prepare` を実行します。

### ビルドが「Intermediate directory ... cannot reside under the Temporary directory」で失敗する

リポジトリが一時フォルダ（`%TEMP%` の下）にあります。一時フォルダの外に置きます。

### `restart_clangd` が `true` のまま clangd の答えが古い

コマンドパレットで **clangd: Restart language server** を実行するか、窓を読み込み直します。

### すべて自動で直らない

5 の「人の判断が要るもの」です。AI はこれらを黙って変えず、漏れと理由を報告します。

詳細は [`ai-agent.md`](ai-agent.md)、公開 JSON の仕様は [`formats.md`](formats.md) を
参照してください。
