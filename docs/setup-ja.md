# repoprobe 導入手順

Windows x64 の VS Code で、C/C++ の `.code-workspace` を repoprobe に登録し、
コンパイルデータベース（DB）、clangd 索引、clangd が使う DB の正しさを確かめる手順です。

## 1. 必要なもの

次を先に用意してください。

| 項目 | 必要な理由 |
|---|---|
| Windows x64 | 公開中の VSIX と同梱実行ファイルが Windows x64 用です |
| VS Code | repoprobe 拡張機能の実行先です |
| Git | リポジトリと管理対象ファイルの検出に使います |
| Visual Studio 2022 Build Tools 以降／MSBuild | `.sln`、`.slnx`、`.vcxproj` から DB を生成します |
| `clangd.exe` | background index の生成と、エディタが正しい DB を読むかの確認に使います |
| VS Code の clangd 拡張機能または同等のエディタ設定 | 通常のエディタ操作で clangd を使います |

VS Code 用の推奨 clangd は、次のいずれかです。

- VS Code の `llvm-vs-code-extensions.vscode-clangd`
- Visual Studio に付属する LLVM/clangd
- Mason などが管理する clangd

repoprobe はそれらを自動探索します。見つからない場合は `clangd.path` または
環境変数 `REPOPROBE_CLANGD` を設定します。

## 2. VSIX を入れる

1. [GitHub Release 0.1.0](https://github.com/6r1ntry52o/repoprobe/releases/tag/0.1.0)
   から `repoprobe-win32-x64-0.1.0.vsix` をダウンロードします。
2. VS Code で `Ctrl+Shift+X` を押します。
3. 拡張機能画面右上の `...` から **VSIX からのインストール** を選びます。
4. ダウンロードした VSIX を指定して、VS Code を再読み込みします。

この VSIX には次が入っています。

- `repoprobe.exe`
- `lazymsbuild.exe`
- `LazyMsBuild.Logger.dll`
- `mixenc.exe`

これらを別に VSIX の近くへコピーする必要はありません。`clangd.exe`、Git、MSBuild
は VSIX に入っていないため、環境側に必要です。

## 3. clangd の場所を設定する

### 自動探索できる場合

通常は設定不要です。repoprobe は設定済みのパス、環境変数、Mason、VS Code clangd
拡張、Visual Studio の順で `clangd.exe` を探します。

### 明示的に指定する場合

開いている `.code-workspace` または VS Code のユーザー設定に追加します。

```json
{
  "settings": {
    "clangd.path": "C:\\path\\to\\clangd.exe"
  }
}
```

コンパイル DB の場所を固定したい場合は `clangd.arguments` も確認します。
誤った `--compile-commands-dir` は repoprobe の警告対象になります。

AI や端末だけから repoprobe を使う場合は、プロセスを起動する前に環境変数でも
指定できます。

```powershell
$env:REPOPROBE_CLANGD = "C:\path\to\clangd.exe"
```

## 4. ワークスペースを登録する

対象を `.code-workspace` として開きます。

1. アクティビティバーの repoprobe を開きます。
2. **ワークスペース** の **登録** を押します。
3. 対象の `.code-workspace` を選びます。

または、同梱 CLI を使える端末から次を実行します。

```console
repoprobe workspace add C:\path\to\project.code-workspace
```

登録後、Git リポジトリ、`.sln`／`.slnx`、構成、プラットフォームが検出されます。
リポジトリ名とコードベースの内容だけではなく、`.code-workspace` 自体も重要です。
repoprobe はそのファイルから実際のエディタ用 `clangd.path` と
`clangd.arguments` を確認します。

## 5. 最初の状態を確認する

画面で対象のワークスペースを選び、**更新** を押します。

CLI では次で全状態を JSON に出せます。

```console
repoprobe status --workspace C:\path\to\project.code-workspace --json --refresh
```

最初に見る項目は次です。

- `db` が `null` でないか
- `db.entries` が 0 より大きいか
- `coverage[0]` と `coverage[1]` が一致しているか
- `index.files` が 0 より大きいか
- `repo.clangd.state` が `correct` または `entry` か
- `gaps.kinds` に解消可能な項目が残っていないか

AI への連携や機械確認では、画面ではなく `status --json` を使います。

## 6. DB・索引・clangd の確認を入れる

対象パターンごとに、次の順で進めます。

### 6.1 プロジェクトの DB を作る

画面で対象行を選び、**DB を作る** を押します。

CLI 例:

```console
repoprobe db REPO_ID Demo.sln "Debug|x64" --wait --json
```

成功すると `compile_commands.json` が生成され、`db.entries` と `coverage`
に数値が入ります。

### 6.2 パターンに切り替える

画面の **切り替え**、または次を使います。

```console
repoprobe switch REPO_ID Demo.sln "Debug|x64" --json
```

DB と索引が無い場合は、次のように準備をまとめて要求できます。

```console
repoprobe switch REPO_ID Demo.sln "Debug|x64" --prepare --json
```

### 6.3 必要なら mixenc の写しを作る

`mirror.needed` が `true` のリポジトリでは先に実行します。

```console
repoprobe mirror REPO_ID --wait --json
```

UTF-8 でないファイルがある場合、通常のリポジトリファイルではなく mixenc
の写しを clangd へ渡す必要があります。

### 6.4 clangd 索引を作る

画面で **索引を作る** を押すか、次を実行します。

```console
repoprobe index REPO_ID Demo.sln "Debug|x64" --wait --json
```

完了すると DB フォルダの `.cache\clangd\index` に `.idx` が生成され、
`index.files` と索引の解析数が入ります。

### 6.5 「写し」「clangd の DB」列を見る

この2列はリポジトリ単位の結果です。そのリポジトリの **active pattern**（`▶`
が付く行）に一度だけ表示され、ほかの構成の行は `-` のままです。別の構成の行を
見ている場合は、まず `▶` の付いた active pattern 行を探してください。

「写し」列:

| 表示 | 意味 |
|---|---|
| `✓ 要らない・0` | UTF-8 以外を写す必要がなく、写しの問題が0件です |
| `✓ MM/DD HH:mm` | mixenc の写しが生成済みです |
| `! 保留 n` / `! 推定 n` / `! 古い n` | 判断または再同期が必要です |
| `✕ 失敗 n` / `✕ 未作成` | mirror の生成または同期が失敗／未実行です |
| `? 未確認` | CLI の status に写しの情報がありません |

「clangd の DB」列:

| 表示 | 意味 |
|---|---|
| `✓ 正しい・0` | clangd が active pattern の DB を読み、問題が0件です |
| `✓ 入口・0` | mixenc の入口から写しの DB を読み、問題が0件です |
| `✕ 別の DB` | `clangd.arguments` などで別のDBを読んでいます |
| `✕ DB なし` | clangd がコンパイルDBを見つけませんでした |
| `✕ 入口でない` | 写しが必要なのに mixenc の入口を使っていません |
| `? 不明` | clangd の起動または判定に失敗しました |
| `- 未判定` | active pattern に検査できるDBまたは翻訳単位がありません |

セルにマウスを置くと、期待したDB、実際に読んだDB、判定時刻などの詳細が出ます。
表示がすべて `-` の場合は、対象パターンを active にして **更新** を押します。

## 7. 完了を確認する

更新後、対象パターンの gap がなくなることを確認します。

```console
repoprobe check REPO_ID Demo.sln "Debug|x64" --json
repoprobe jobs --all --json
repoprobe status --workspace C:\path\to\project.code-workspace --json --refresh
```

望ましい主な状態は次です。

- `db.entries > 0`
- `index.files > 0`
- `repo.clangd.state == "correct"`、mirror が必要なら `"entry"`
- active pattern の `gaps.total == 0`
- `gaps.checked` に `db`、`files`、`index`、`read`、`clangd` が入る

`wrong` の場合は reason を確認します。

| reason | 意味 |
|---|---|
| `other_database` | clangd が別の `compile_commands.json` を読みました |
| `no_database` | clangd が DB を見つけませんでした |
| `not_entry` | mirror が必要なのに、clangd が mixenc の入口を使っていません |
| `no_mirror` | mirror または mirror 内の検査対象ファイルがありません |

## 8. AI に依頼する

AI が端末を実行できるなら、次のように依頼できます。

```text
この .code-workspace を repoprobe に登録し、status --json を確認してください。
target の active pattern について、必要な mirror、DB、switch、index を順に実行し、
失敗は止めずに原因を報告してください。
最後に status と check を再実行し、db.entries > 0、index.files > 0、
repo.clangd.state が correct/entry、gaps.total == 0 であることを確認してください。
方針、skip、文字コード判断、ソースコードの変更が必要な場合は、勝手に変えず提案してください。
```

重要:

- 現在は MCP サーバーではなく、AI が CLI と JSON を使う構成です。
- VSIX 内の CLI を AI が見つけられない場合は、`repoprobe.path` または
  安定した `PATH` を設定してください。
- VSIX だけでは MSBuild、Git、clangd は導入されません。

## 9. よくある状態

### `db` が `null`

まだ DB を作っていません。対象パターンの **DB を作る** を実行します。

### `index` が `null`

DB はあっても clangd background index はまだありません。
clangd の場所を確認して **索引を作る** を実行します。

### `wrong / other_database`

`.code-workspace` の `clangd.arguments` に、別リポジトリや古い DB を指す
`--compile-commands-dir` がある可能性があります。switch 後に status を再確認します。

### `mirror.needed == true` なのに `not_entry`

VS Code の `clangd.path` と `clangd.arguments` が mixenc の入口になっているか
確認します。

### すべて自動で直らない

Makefileプロジェクト、生成ファイル、`/clr`、`#import`、未知の文字コード、
方針の変更などは人の判断が必要です。AIはこれらを黙って変更せず、gap と理由を
列挙すべきです。

詳細は [`ai-agent.md`](ai-agent.md)、公開JSONの仕様は
[`formats.md`](formats.md) を参照してください。
